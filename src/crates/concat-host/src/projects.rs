// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah and Concat contributors

//! Project folders on disk, and the list of recently opened ones.
//!
//! A project is a directory containing `concat.json`. That file is written the
//! moment the project is created, so a project is a real thing from the start
//! rather than a promise the app keeps only if you remember to save.
//!
//! The recents list lives in the app's config directory, not in any project.
//! It describes this machine's history, and copying a project folder to
//! another machine should not drag one person's recent files along with it.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

const MANIFEST: &str = "concat.json";
/// The manifest's earlier names, newest first. Projects created before a
/// rename keep theirs forever: the manifest is read and written under the
/// name it has, and only brand-new projects get the current one. A rename
/// must never orphan an edit.
const LEGACY_MANIFESTS: &[&str] = &["wolfcut.json"];

/// The manifest file this project actually uses: the current name, a legacy
/// name if that is what exists, the current name for a fresh folder.
pub fn manifest_path(root: &Path) -> PathBuf {
    let current = root.join(MANIFEST);
    if current.is_file() {
        return current;
    }
    for legacy in LEGACY_MANIFESTS {
        let candidate = root.join(legacy);
        if candidate.is_file() {
            return candidate;
        }
    }
    current
}

/// Whether `root` holds a project: any manifest, current or legacy.
pub fn is_project(root: &Path) -> bool {
    manifest_path(root).is_file()
}

const RECENTS: &str = "recents.json";
/// Locked by whichever process is changing the recents list.
const RECENTS_LOCK: &str = "recents.lock";
/// Long enough to be a working set of projects, short enough that the
/// launch screen's grid stays scannable - and past a page of it, the screen
/// has a search and a sort to find one by.
const MAX_RECENTS: usize = 40;

/// Everything needed to reopen a project.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ProjectInfo {
    /// The project folder.
    pub path: String,
    /// The name shown in the title bar and the recents list.
    pub name: String,
    /// Output width in pixels.
    pub width: u32,
    /// Output height in pixels.
    pub height: u32,
    /// Frame rate as an exact fraction; the decimal is never stored.
    pub rate_num: i64,
    /// Denominator of the frame rate.
    pub rate_den: i64,
    /// What shows where no picture covers the frame, for a project's first
    /// timeline; see `VideoSettings::canvas`. Opaque black for a recents
    /// entry written before there was one.
    #[serde(
        default = "opaque_black",
        deserialize_with = "concat_export::rgba::array"
    )]
    pub canvas: [u8; 4],
    /// Milliseconds since the epoch.
    pub opened_at: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Manifest {
    /// The version of the app that wrote the file, under whichever name the
    /// app had at the time. Informational: nothing reads it back.
    #[serde(alias = "wolfcut")]
    concat: String,
    name: String,
    video: Video,
    /// Everything else in the file is ignored when reading settings for the
    /// recents list. `flatten` keeps it from being dropped on a rewrite.
    #[serde(flatten)]
    #[allow(dead_code)]
    rest: serde_json::Map<String, serde_json::Value>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Video {
    width: u32,
    height: u32,
    rate_num: i64,
    rate_den: i64,
    /// `#rrggbb` or `#rrggbbaa`, left out while opaque black; see
    /// `VideoSettings::canvas`.
    #[serde(
        default = "opaque_black",
        skip_serializing_if = "is_black",
        with = "concat_export::rgba::hex"
    )]
    canvas: [u8; 4],
}

fn opaque_black() -> [u8; 4] {
    concat_export::rgba::OPAQUE_BLACK
}

fn is_black(rgba: &[u8; 4]) -> bool {
    *rgba == concat_export::rgba::OPAQUE_BLACK
}

fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0)
}

/// Why making a project failed: the words every caller shows, and, when
/// a write is what failed, that write's error kind and its own words,
/// carried from the attempt itself. A caller that classifies failures
/// (the API's NotWritable) reads the kind from here instead of making
/// the write again to see how it fails (#598).
#[derive(Debug)]
pub struct CreateError {
    message: String,
    kind: Option<std::io::ErrorKind>,
    source: Option<String>,
}

impl CreateError {
    /// A failure no write caused, in words only.
    fn in_words(message: String) -> CreateError {
        CreateError {
            message,
            kind: None,
            source: None,
        }
    }

    /// A write's failure: its words, and the write's kind and own words
    /// carried with them.
    fn from_write(message: String, error: &std::io::Error) -> CreateError {
        CreateError {
            message,
            kind: Some(error.kind()),
            source: Some(error.to_string()),
        }
    }

    /// The kind of the write that failed, when a write is what failed.
    pub fn kind(&self) -> Option<std::io::ErrorKind> {
        self.kind
    }

    /// The failed write's own words, when a write is what failed.
    pub fn source(&self) -> Option<&str> {
        self.source.as_deref()
    }
}

impl std::fmt::Display for CreateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for CreateError {}

impl From<CreateError> for String {
    fn from(error: CreateError) -> String {
        error.message
    }
}

/// Creates the project folder and writes its manifest.
///
/// Refuses to touch a folder that already holds a manifest. Overwriting
/// someone's edit because they reused a name is not a recoverable mistake.
pub fn create(
    location: &str,
    name: &str,
    width: u32,
    height: u32,
    rate_num: i64,
    rate_den: i64,
    canvas: [u8; 4],
) -> Result<ProjectInfo, CreateError> {
    let root = Path::new(location).join(folder_name(name));
    let manifest = root.join(MANIFEST);

    // Any name counts as an existing project - a legacy folder must be
    // just as safe from being clobbered as a new one.
    if is_project(&root) {
        return Err(CreateError::in_words(format!(
            "a Concat project already exists at {}",
            root.display()
        )));
    }

    std::fs::create_dir_all(&root).map_err(|error| {
        // create_dir_all makes any missing folder itself, so a NotFound
        // from it is not a folder that is missing: it is a write refused
        // in that disguise, which is how a sandboxed location reports a
        // block (#598). Name the write that failed, not a missing file.
        let message = if error.kind() == std::io::ErrorKind::NotFound {
            format!("could not write to {}: {error}", location)
        } else {
            format!("could not create {}: {error}", root.display())
        };
        CreateError::from_write(message, &error)
    })?;

    // Settings only: a fresh project has no edit yet. The full document -
    // timelines included - is written by the session's save from the first
    // change.
    let document = Manifest {
        concat: env!("CARGO_PKG_VERSION").to_owned(),
        name: name.to_owned(),
        video: Video {
            width,
            height,
            rate_num,
            rate_den,
            canvas,
        },
        rest: serde_json::Map::new(),
    };

    let encoded = serde_json::to_vec_pretty(&document).map_err(|error| {
        CreateError::in_words(format!("could not encode the manifest: {error}"))
    })?;
    std::fs::write(&manifest, encoded).map_err(|error| {
        CreateError::from_write(
            format!("could not write {}: {error}", manifest.display()),
            &error,
        )
    })?;

    Ok(ProjectInfo {
        path: root.to_string_lossy().into_owned(),
        name: name.to_owned(),
        width,
        height,
        rate_num,
        rate_den,
        canvas,
        opened_at: now_millis(),
    })
}

/// A snapshot's place in this process's write order.
///
/// Minted by [`ticket`] where a document is captured - on the thread that
/// captures it, before the write is handed to a worker - and carried to
/// [`save_ordered`], where the write happens. Two snapshots of one project
/// are written in ticket order, so a worker that finishes late cannot put an
/// older document back on disk after a newer one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Ticket(u64);

/// Mints the next ticket; see [`Ticket`].
///
/// The counter is process-wide, so tickets are monotonic for every project,
/// and therefore for each project on its own. It is not shared with another
/// process; see [`save_ordered`] for what that leaves unordered.
pub fn ticket() -> Ticket {
    Ticket(NEXT_TICKET.fetch_add(1, Ordering::Relaxed))
}

static NEXT_TICKET: AtomicU64 = AtomicU64::new(1);

/// What an ordered save did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Saved {
    /// The document is on disk.
    Written,
    /// A snapshot minted after this one was already written, so this older
    /// document was left alone rather than put back on disk. Nothing went
    /// wrong: the project is saved, to the newer document.
    Superseded,
}

/// One project's writes: the lock that runs them one at a time, and the
/// highest ticket already on disk.
struct Writes {
    /// Held for a whole write - the temporary file, its flush and the
    /// rename - so two workers never write one manifest at once.
    writing: Mutex<()>,
    /// The highest ticket whose document reached the manifest. Read and
    /// written under `writing`, so the check that skips an older snapshot
    /// and the write that follows it cannot be split by another writer.
    written: AtomicU64,
}

/// The per-project write state, keyed by the folder as the filesystem
/// spells it; see [`project_key`].
fn writes() -> &'static Mutex<HashMap<PathBuf, Arc<Writes>>> {
    static WRITES: OnceLock<Mutex<HashMap<PathBuf, Arc<Writes>>>> = OnceLock::new();
    WRITES.get_or_init(|| Mutex::new(HashMap::new()))
}

/// One key per project folder: the real path where the filesystem will say
/// it, so `/var` and `/private/var`, a trailing slash, a symlinked parent
/// and a different case on a case-insensitive volume all name one project.
/// The path as it was given when it cannot be resolved, which still names
/// the folder it was given.
fn project_key(root: &Path) -> PathBuf {
    std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf())
}

/// The write state for one project folder.
fn write_state(key: &Path) -> Arc<Writes> {
    let mut all = writes()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    Arc::clone(all.entry(key.to_path_buf()).or_insert_with(|| {
        Arc::new(Writes {
            writing: Mutex::new(()),
            written: AtomicU64::new(0),
        })
    }))
}

/// Writes the whole project document to the project's manifest, now.
///
/// The document is passed through as opaque JSON rather than being mirrored
/// into Rust types: the engine owns the canonical model and
/// produced this document, and the host has no decisions to make about its
/// contents beyond writing it safely.
///
/// The write is ordered like [`save_ordered`], with its ticket minted here: a
/// caller that captured the document and writes it at once - the API, a
/// template - is in call order already. A caller that captures a document on
/// one thread and writes it on another (the window's autosave) mints the
/// ticket where it captures the document and calls [`save_ordered`] instead.
pub fn save(path: &str, document: &serde_json::Value) -> Result<(), String> {
    save_ordered(path, document, ticket()).map(|_| ())
}

/// Writes a document captured at `ticket`, in this process's write order.
///
/// A snapshot older than the one already on disk is skipped whole - see
/// [`Saved`] - so a worker that finishes late cannot put an older document
/// back over a newer one, whatever order the two are scheduled in. A write
/// that fails is always a failure: a document that should have been written
/// and could not returns the error, never [`Saved::Superseded`].
///
/// The temporary file is this call's own (`create_new`), so two saves -
/// including ones in different processes on the same folder - never write one
/// another's bytes, and the rename over the manifest is atomic on a local
/// disk (not always on FAT or a network share, where it is still one call
/// that replaces or fails). What a folder shared between processes does not get is the
/// order: each process counts tickets on its own, so a stale snapshot in one
/// process can still land after a newer document written by another.
/// Ordering across processes would need a lock both honour, and a project
/// folder has none today.
pub fn save_ordered(
    path: &str,
    document: &serde_json::Value,
    ticket: Ticket,
) -> Result<Saved, String> {
    let root = PathBuf::from(path);
    std::fs::create_dir_all(&root)
        .map_err(|error| format!("could not create {}: {error}", root.display()))?;

    let state = write_state(&project_key(&root));
    // Held across the write: the check below and the write it decides are
    // one step, so two saves cannot both decide to write and have the older
    // one land second.
    let _writing = state
        .writing
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if ticket.0 < state.written.load(Ordering::Acquire) {
        return Ok(Saved::Superseded);
    }

    let encoded = serde_json::to_vec_pretty(document)
        .map_err(|error| format!("could not encode the project: {error}"))?;
    write_manifest(&root, &encoded)?;
    state.written.store(ticket.0, Ordering::Release);
    Ok(Saved::Written)
}

/// The temporary file a save writes: flushed and renamed into place on the
/// way through, removed on every other way out, so a failure leaves no
/// `.saving` file behind. The name is this call's own - process id and a
/// counter - so no two saves share it.
struct Temporary {
    path: PathBuf,
    file: Option<std::fs::File>,
    renamed: bool,
}

impl Temporary {
    /// Creates a fresh temporary beside the manifest. `create_new` never
    /// reuses or follows a name already there, so it cannot write through a
    /// symlink someone planted and fails rather than sharing a temporary
    /// with another save; a leftover from a crashed run makes it try another
    /// name.
    ///
    /// Named after the file it will replace, `name`, in the folder `dir`
    /// that file is in: a rename only stays atomic within one file system.
    fn open(dir: &Path, name: &str) -> Result<Temporary, String> {
        let mut attempts = 0;
        loop {
            let nonce = NEXT_TEMPORARY.fetch_add(1, Ordering::Relaxed);
            let path = dir.join(format!("{name}.saving.{}.{nonce}", std::process::id()));
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
            {
                Ok(file) => {
                    return Ok(Temporary {
                        path,
                        file: Some(file),
                        renamed: false,
                    });
                }
                Err(error)
                    if error.kind() == std::io::ErrorKind::AlreadyExists && attempts < 16 =>
                {
                    attempts += 1;
                }
                Err(error) => return Err(format!("could not write {}: {error}", path.display())),
            }
        }
    }

    /// Writes `encoded` and flushes its contents before the atomic rename.
    /// Atomic replacement and durability are distinct: flushing the file
    /// reduces power-loss risk, but does not also sync the parent directory.
    fn write(&mut self, encoded: &[u8]) -> Result<(), String> {
        let file = self.file.as_mut().expect("a fresh temporary");
        std::io::Write::write_all(file, encoded)
            .map_err(|error| format!("could not write {}: {error}", self.path.display()))?;
        file.sync_all()
            .map_err(|error| format!("could not flush {}: {error}", self.path.display()))
    }

    /// Closes the file and renames it over the manifest. Every path out but
    /// this one removes the temporary when the value drops.
    fn commit(&mut self, manifest: &Path) -> Result<(), String> {
        // Closed first, so the name is free for Windows to replace.
        self.file.take();
        // A scanner, a sync client or a backup tool holding the manifest a
        // moment makes Windows refuse the replace (access denied, sharing
        // violation). That passes; a close that failed on it would not.
        let mut wait = std::time::Duration::from_millis(50);
        let mut tries = 0;
        loop {
            match std::fs::rename(&self.path, manifest) {
                Ok(()) => break,
                Err(error) if tries < 5 && transient(&error) => {
                    tries += 1;
                    std::thread::sleep(wait);
                    wait *= 2;
                }
                Err(error) => {
                    return Err(format!("could not replace {}: {error}", manifest.display()));
                }
            }
        }
        self.renamed = true;
        Ok(())
    }
}

impl Drop for Temporary {
    fn drop(&mut self) {
        // The handle goes first: Windows will not take a file back while it
        // is open.
        self.file.take();
        if !self.renamed {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// Whether a failed replace is another program holding the file for a
/// moment: on Windows, access denied (5) or a sharing violation (32).
/// Elsewhere a rename is not refused that way, so nothing is retried.
fn transient(error: &std::io::Error) -> bool {
    cfg!(windows)
        && (error.kind() == std::io::ErrorKind::PermissionDenied
            || matches!(error.raw_os_error(), Some(5 | 32)))
}

static NEXT_TEMPORARY: AtomicU64 = AtomicU64::new(0);

/// Writes `encoded` to the project's manifest: a temporary of its own,
/// flushed to the disk, then renamed over the manifest, because a save
/// interrupted halfway is worse than no save at all - a truncated manifest
/// loses the project, while a failed rename leaves the previous one intact.
fn write_manifest(root: &Path, encoded: &[u8]) -> Result<(), String> {
    let manifest = manifest_path(root);
    let mut temporary = Temporary::open(root, MANIFEST)?;
    temporary.write(encoded)?;
    temporary.commit(&manifest)
}

/// True when a document carries no edit state at all - the settings-only
/// manifest `create` writes, in a project closed before its first save.
/// Such a document is a legitimately empty project. A document that claims
/// edit state the build then cannot load is a different thing: corrupt.
pub fn is_settings_only(document: &serde_json::Value) -> bool {
    document.is_object()
        && ["timelines", "tracks", "clips", "media"]
            .iter()
            .all(|key| document.get(key).is_none())
}

/// Reads the whole project document back: `None` when the folder has no
/// document yet, an error for one that is there and cannot be read or
/// parsed. The two are kept apart because a caller that treats them alike
/// opens a half-written document as an empty project and saves over it
/// (audit 2026-09-23, #1).
pub fn read_document(path: &str) -> Result<Option<serde_json::Value>, String> {
    read_document_as_stored(path).map(|read| read.map(|(document, _)| document))
}

/// [`read_document`], with the bytes the document was read from: what
/// [`keep_opened_copy`] keeps.
pub fn read_document_as_stored(path: &str) -> Result<Option<(serde_json::Value, Vec<u8>)>, String> {
    let manifest = manifest_path(Path::new(path));
    let bytes = match std::fs::read(&manifest) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("could not read {}: {error}", manifest.display())),
    };
    serde_json::from_slice(&bytes)
        .map(|document| Some((document, bytes)))
        .map_err(|error| format!("{} is not a Concat project: {error}", manifest.display()))
}

/// Where the copy of the document as it was last opened lives: beside the
/// manifest, under its name with `.opened` before the extension
/// (`concat.opened.json`). Never a manifest itself, so nothing that looks
/// for projects takes it for one.
pub fn opened_copy_path(root: &Path) -> PathBuf {
    let manifest = manifest_path(root);
    let stem = manifest
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_else(|| "concat".to_owned());
    root.join(format!("{stem}.opened.json"))
}

/// Keeps `bytes` - the document exactly as an open read it - beside the
/// manifest, replacing the copy the last open kept. Written before the
/// session's first save, so whatever that save and every one after it do,
/// the file as it stood before this run touched it is one rename away.
/// Written like the manifest: a temporary of its own, flushed, renamed.
pub fn keep_opened_copy(path: &str, bytes: &[u8]) -> Result<(), String> {
    let root = Path::new(path);
    let mut temporary = Temporary::open(root, MANIFEST)?;
    temporary.write(bytes)?;
    temporary.commit(&opened_copy_path(root))
}

/// Where the manifest of an earlier Concat's project is kept as it was
/// once its document has been made from it: beside the manifest, under its
/// name with `.earlier` before the extension (`concat.earlier.json`).
/// Never a manifest itself, so nothing that looks for projects takes it
/// for one.
pub fn earlier_copy_path(root: &Path) -> PathBuf {
    let manifest = manifest_path(root);
    let stem = manifest
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_else(|| "concat".to_owned());
    root.join(format!("{stem}.earlier.json"))
}

/// Keeps `bytes` - the manifest of an earlier Concat's project exactly as
/// it was read - at [`earlier_copy_path`], and returns where. A copy that
/// is already there is never replaced: the same bytes are left as they
/// are, and different bytes go beside it under the next free number
/// (`concat.earlier.2.json`), so no original is ever lost. Written like
/// the manifest: a temporary of its own, flushed, renamed.
pub fn keep_earlier_copy(path: &str, bytes: &[u8]) -> Result<PathBuf, String> {
    let root = Path::new(path);
    let first = earlier_copy_path(root);
    let stem = first
        .file_name()
        .map(|name| name.to_string_lossy().trim_end_matches(".json").to_owned())
        .unwrap_or_else(|| "concat.earlier".to_owned());
    let mut copy = first;
    for number in 2.. {
        match std::fs::read(&copy) {
            Ok(kept) if kept == bytes => return Ok(copy),
            Ok(_) => copy = root.join(format!("{stem}.{number}.json")),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => break,
            Err(error) => return Err(format!("could not read {}: {error}", copy.display())),
        }
    }
    let mut temporary = Temporary::open(root, MANIFEST)?;
    temporary.write(bytes)?;
    temporary.commit(&copy)?;
    Ok(copy)
}

/// Reads an existing project's settings.
pub fn open(path: &str) -> Result<ProjectInfo, String> {
    let root = PathBuf::from(path);
    let manifest = manifest_path(&root);

    let bytes = std::fs::read(&manifest)
        .map_err(|error| format!("could not read {}: {error}", manifest.display()))?;
    let document: Manifest = serde_json::from_slice(&bytes)
        .map_err(|error| format!("{} is not a Concat project: {error}", manifest.display()))?;

    if document.video.rate_den == 0 {
        return Err(format!("{} has an invalid frame rate", manifest.display()));
    }

    Ok(ProjectInfo {
        path: root.to_string_lossy().into_owned(),
        name: document.name,
        width: document.video.width,
        height: document.video.height,
        canvas: document.video.canvas,
        rate_num: document.video.rate_num,
        rate_den: document.video.rate_den,
        opened_at: now_millis(),
    })
}

/// Writes a project's document, captured at `ticket`, through
/// [`concat_doc::save::save_document`] - written beside the old one,
/// flushed, read back, the old save kept as `.prev`, swapped in - and then
/// the manifest with the project's `name` and the `frame` its showing
/// timeline is in, in this process's write order: a snapshot older than
/// one already written is skipped whole (see [`save_ordered`]).
pub fn save_document_ordered(
    root: &Path,
    document_file: &Path,
    name: &str,
    frame: &concat_doc::model::Frame,
    document: &concat_doc::Document<concat_doc::model::Model>,
    ticket: Ticket,
) -> Result<Saved, String> {
    std::fs::create_dir_all(root)
        .map_err(|error| format!("could not create {}: {error}", root.display()))?;
    let state = write_state(&project_key(root));
    let _writing = state
        .writing
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if ticket.0 < state.written.load(Ordering::Acquire) {
        return Ok(Saved::Superseded);
    }
    concat_doc::save::save_document(document_file, document)
        .map_err(|error| format!("could not save {}: {error}", document_file.display()))?;
    let canvas = frame.canvas;
    let manifest = Manifest {
        concat: env!("CARGO_PKG_VERSION").to_owned(),
        name: name.to_owned(),
        video: Video {
            width: frame.width.get(),
            height: frame.height.get(),
            rate_num: i64::from(frame.rate.num()),
            rate_den: i64::from(frame.rate.den()),
            canvas: [canvas.r, canvas.g, canvas.b, canvas.a],
        },
        rest: serde_json::Map::new(),
    };
    let encoded = serde_json::to_vec_pretty(&manifest)
        .map_err(|error| format!("could not encode the manifest: {error}"))?;
    // Rewritten only when it says something new: most saves change the
    // edit and not the name.
    let current = std::fs::read(manifest_path(root)).ok();
    if current.as_deref() != Some(encoded.as_slice()) {
        write_manifest(root, &encoded)?;
    }
    state.written.store(ticket.0, Ordering::Release);
    Ok(Saved::Written)
}

/// Moves a project to the front of the recents list.
pub fn remember(config: &Path, project: &ProjectInfo) -> Result<(), String> {
    let _changing = recents_lock(config);
    let mut entries = read_recents(config);
    entries.retain(|entry| !same_path(&entry.path, &project.path));
    entries.insert(0, project.clone());
    entries.truncate(MAX_RECENTS);
    write_recents(config, &entries)
}

/// The recents list, most recent first, with vanished folders dropped.
///
/// Filtering on read rather than pruning on write means a project on a drive
/// that happens to be unplugged comes back when the drive does.
pub fn list(config: &Path) -> Vec<ProjectInfo> {
    read_recents(config)
        .into_iter()
        .filter(|entry| is_project(Path::new(&entry.path)))
        .collect()
}

/// One row of the recents list as the launch screen shows it.
#[derive(Clone, Debug)]
pub struct Recent {
    /// What the list remembers of it.
    pub info: ProjectInfo,
    /// The folder is there and still holds a project. One on a drive that
    /// is unplugged is not, and the launch screen shows it as missing
    /// rather than dropping it, so the person sees where it went and can
    /// forget it - and it comes back by itself when the drive does.
    pub present: bool,
    /// When the project was last written, in milliseconds since the epoch:
    /// the manifest's own time, which every autosave moves. None for a
    /// missing folder, or a file system that keeps no times.
    pub edited_at: Option<u64>,
}

/// The recents list, most recent first, missing folders included and
/// marked. One stat per project, so it is read when the list changes and
/// not on every frame.
pub fn recents(config: &Path) -> Vec<Recent> {
    read_recents(config)
        .into_iter()
        .map(|info| {
            let manifest = manifest_path(Path::new(&info.path));
            let meta = std::fs::metadata(&manifest)
                .ok()
                .filter(|meta| meta.is_file());
            let edited_at = meta
                .as_ref()
                .and_then(|meta| meta.modified().ok())
                .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                .map(|elapsed| elapsed.as_millis() as u64);
            Recent {
                present: meta.is_some(),
                edited_at,
                info,
            }
        })
        .collect()
}

/// Removes one project from the list. The folder itself is left alone.
pub fn forget(config: &Path, path: &str) -> Result<(), String> {
    let _changing = recents_lock(config);
    let mut entries = read_recents(config);
    entries.retain(|entry| !same_path(&entry.path, path));
    write_recents(config, &entries)
}

fn read_recents(config: &Path) -> Vec<ProjectInfo> {
    // A missing or corrupt list is not an error worth showing anyone; it just
    // means there is no history yet.
    std::fs::read(config.join(RECENTS))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

/// Writes the list the way a manifest is written: a temporary of its own,
/// flushed, renamed over the list. Written in place, two writes at once -
/// the window and the API both remember projects - could leave the end of
/// a longer list behind a shorter one, a file that no longer reads, and so
/// a launch screen with no recents at all.
fn write_recents(config: &Path, entries: &[ProjectInfo]) -> Result<(), String> {
    std::fs::create_dir_all(config)
        .map_err(|error| format!("could not create {}: {error}", config.display()))?;

    let encoded = serde_json::to_vec_pretty(entries)
        .map_err(|error| format!("could not encode the recents list: {error}"))?;
    let mut temporary = Temporary::open(config, RECENTS)?;
    temporary.write(&encoded)?;
    temporary.commit(&config.join(RECENTS))
}

/// Held across a read of the list and the write made from it, so two
/// changes cannot both start from the same reading and the second drop
/// the first's project (#932). The window, `concat --mcp`, the CLI and a
/// second window are separate processes that each remember what they open,
/// so a mutex orders this process's threads and an OS lock on a file beside
/// the list orders the processes. A lock file that cannot be opened (a
/// read-only folder) leaves the mutex alone: no worse than before.
fn recents_lock(config: &Path) -> RecentsLock {
    static LOCK: Mutex<()> = Mutex::new(());
    let threads = LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let _ = std::fs::create_dir_all(config);
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(config.join(RECENTS_LOCK))
        .and_then(|file| file.lock().map(|()| file))
        .inspect_err(|error| {
            log::warn!(
                "projects: the recents list is changed without a lock other processes see: {error}"
            );
        })
        .ok();
    RecentsLock {
        _file: file,
        _threads: threads,
    }
}

/// The two holds `recents_lock` takes; the file's lock goes when it closes.
struct RecentsLock {
    _file: Option<std::fs::File>,
    _threads: std::sync::MutexGuard<'static, ()>,
}

/// Compares paths case-insensitively, because Windows does, and on Windows
/// with either slash, because a path typed or joined with `/` names the same
/// folder as the one the file dialog hands back with `\`. A trailing
/// separator names the same folder too.
fn same_path(left: &str, right: &str) -> bool {
    fn spelled(path: &str) -> String {
        let path = if cfg!(windows) {
            path.replace('/', "\\")
        } else {
            path.to_owned()
        };
        path.trim_end_matches(['/', '\\']).to_owned()
    }
    spelled(left).eq_ignore_ascii_case(&spelled(right))
}

/// Turns a project name into something a filesystem will accept. Also used
/// for template bundle folders and the files inside them.
pub fn folder_name(name: &str) -> String {
    let cleaned: String = name
        .trim()
        .chars()
        .map(|character| {
            if character.is_control() || r#"<>:"/\|?*"#.contains(character) {
                '-'
            } else {
                character
            }
        })
        .collect();

    // Windows refuses names ending in a dot or a space.
    let trimmed = cleaned.trim_matches(['.', ' ']);
    if trimmed.is_empty() {
        "Untitled project".to_owned()
    } else if is_device_name(trimmed) {
        // A folder called `NUL` is made, but nothing can be written in it.
        format!("_{trimmed}")
    } else {
        trimmed.to_owned()
    }
}

/// Whether Windows takes `name` for a device - `CON`, `NUL`, `COM1` and
/// the rest - rather than a file. Only the part before the first dot
/// counts, so `nul.mp4` is the device too.
fn is_device_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name).trim_end();
    let stem = stem.to_ascii_uppercase();
    let port = |prefix: &str| {
        stem.strip_prefix(prefix).is_some_and(|number| {
            matches!(number.as_bytes(), [b'0'..=b'9']) || matches!(number, "¹" | "²" | "³")
        })
    };
    matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL") || port("COM") || port("LPT")
}

/// Removes regenerable cached artwork, waveforms, proxies and scratch data
/// from a project folder while keeping derived media (`freeze-*`, `enhance-*`,
/// `reverse-*`) and any file in `cache/` referenced by the saved document.
pub fn clear_cache(path: &str) -> Result<usize, String> {
    let root = Path::new(path);
    let cache_dir = root.join("cache");
    if !cache_dir.exists() {
        return Ok(0);
    }
    let referenced = referenced_paths(root);
    let (removed, empty) = sweep_dir(&cache_dir, &cache_dir, &referenced)?;
    if empty {
        std::fs::remove_dir(&cache_dir)
            .map_err(|error| format!("cannot remove {}: {error}", cache_dir.display()))?;
    }
    Ok(removed)
}

/// Paths inside the project's saved document (`media` and `fonts`) that must
/// not be swept if they live inside `cache/`.
fn referenced_paths(root: &Path) -> Vec<PathBuf> {
    let Ok(Some(document)) = crate::session::read_document(root) else {
        return Vec::new();
    };
    let resolve = |raw: &str| {
        let path = Path::new(raw);
        if path.is_absolute() {
            path.to_path_buf()
        } else {
            root.join(path)
        }
    };
    let mut paths: Vec<PathBuf> = document
        .media
        .iter()
        .filter(|(_, media)| !media.path.is_empty())
        .map(|(_, media)| resolve(&media.path))
        .collect();
    paths.extend(
        document
            .fonts
            .iter()
            .filter(|font| !font.path.is_empty())
            .map(|font| resolve(&font.path)),
    );
    paths
}

/// Whether a top-level filename in `cache/` is project-owned derived media
/// rather than regenerable cache data. Preserved even when an edit has not
/// been saved to disk yet.
fn is_derived_media(name: &str) -> bool {
    !name.ends_with(".part")
        && (name.starts_with("freeze-")
            || name.starts_with("enhance-")
            || name.starts_with("reverse-"))
}

/// Whether `file` inside `cache_dir` should be spared by [`clear_cache`].
fn is_kept(file: &Path, cache_dir: &Path, referenced: &[PathBuf]) -> bool {
    if file.parent() == Some(cache_dir)
        && file
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(is_derived_media)
    {
        return true;
    }
    let file_str = file.to_string_lossy();
    let canonical = std::fs::canonicalize(file).ok();
    referenced.iter().any(|target| {
        if same_path(&file_str, &target.to_string_lossy()) {
            return true;
        }
        let Some(canon) = canonical.as_ref() else {
            return false;
        };
        std::fs::canonicalize(target).ok().as_ref() == Some(canon)
    })
}

/// Recursively removes regenerable files under `dir`, returning how many files
/// were removed and whether `dir` is now empty.
fn sweep_dir(
    dir: &Path,
    cache_dir: &Path,
    referenced: &[PathBuf],
) -> Result<(usize, bool), String> {
    let entries = std::fs::read_dir(dir)
        .map_err(|error| format!("cannot read {}: {error}", dir.display()))?;
    let mut removed = 0;
    let mut kept_any = false;
    for entry in entries {
        let entry = entry.map_err(|error| format!("cannot read {}: {error}", dir.display()))?;
        let entry_path = entry.path();
        let file_type = entry
            .file_type()
            .map_err(|error| format!("cannot inspect {}: {error}", entry_path.display()))?;
        if file_type.is_dir() {
            let (sub_removed, empty) = sweep_dir(&entry_path, cache_dir, referenced)?;
            removed += sub_removed;
            if empty {
                std::fs::remove_dir(&entry_path)
                    .map_err(|error| format!("cannot remove {}: {error}", entry_path.display()))?;
            } else {
                kept_any = true;
            }
        } else if is_kept(&entry_path, cache_dir, referenced) {
            kept_any = true;
        } else {
            std::fs::remove_file(&entry_path)
                .map_err(|error| format!("cannot remove {}: {error}", entry_path.display()))?;
            removed += 1;
        }
    }
    Ok((removed, !kept_any))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A recents list written while the canvas was three channels still
    /// reads, each entry opaque, and a four-channel one keeps its alpha
    /// (#456): a list that failed to read would be an empty Start screen.
    #[test]
    fn recents_with_a_three_channel_canvas_still_read() {
        let entry = |canvas: &str| {
            format!(
                r#"{{"path":"/p","name":"p","width":8,"height":8,"rateNum":30,"rateDen":1,"canvas":{canvas},"openedAt":1}}"#
            )
        };
        let list = format!("[{},{}]", entry("[0,177,64]"), entry("[0,0,0,0]"));
        let read: Vec<ProjectInfo> = serde_json::from_str(&list).expect("reads");
        assert_eq!(read[0].canvas, [0, 177, 64, 255]);
        assert_eq!(read[1].canvas, [0, 0, 0, 0]);
    }

    /// Processes remembering projects at once - the window and an agent's
    /// `concat --mcp`, say - lose none of them (#932): this test's own
    /// binary, run as children that each remember their own projects.
    #[test]
    fn recents_remembered_by_processes_at_once_all_land() {
        const EACH: usize = 10;
        if let Ok(child) = std::env::var("CONCAT_RECENTS_CHILD") {
            let (config, who) = child.split_once('|').expect("config|who");
            for round in 0..EACH {
                let info = ProjectInfo {
                    path: format!("/projects/{who}-{round}"),
                    name: format!("{who}-{round}"),
                    width: 8,
                    height: 8,
                    rate_num: 30,
                    rate_den: 1,
                    canvas: [0, 0, 0, 255],
                    opened_at: round as u64,
                };
                remember(Path::new(config), &info).expect("remembers");
            }
            return;
        }
        let config = scratch("recents-processes");
        let children: Vec<_> = (0..4)
            .map(|who| {
                std::process::Command::new(std::env::current_exe().expect("this test"))
                    .args([
                        "--exact",
                        "projects::tests::recents_remembered_by_processes_at_once_all_land",
                        "--test-threads=1",
                    ])
                    .env("CONCAT_RECENTS_CHILD", format!("{config}|{who}"))
                    .stdout(std::process::Stdio::null())
                    .spawn()
                    .expect("a child")
            })
            .collect();
        for mut child in children {
            assert!(child.wait().expect("waits").success(), "a child failed");
        }
        let read = read_recents(Path::new(&config));
        assert_eq!(read.len(), 4 * EACH, "every process's projects are kept");
    }

    /// Projects remembered from many threads at once leave a list that
    /// reads and holds every one of them, and no temporary behind.
    #[test]
    fn recents_remembered_at_once_all_land_and_still_read() {
        let config = PathBuf::from(scratch("recents-at-once"));
        let threads: Vec<_> = (0..8)
            .map(|thread| {
                let config = config.clone();
                std::thread::spawn(move || {
                    for round in 0..10 {
                        let info = ProjectInfo {
                            path: format!("/projects/{thread}-{round}-{}", "x".repeat(thread * 40)),
                            name: format!("{thread}-{round}"),
                            width: 8,
                            height: 8,
                            rate_num: 30,
                            rate_den: 1,
                            canvas: [0, 0, 0, 255],
                            opened_at: round,
                        };
                        remember(&config, &info).expect("remembers");
                    }
                })
            })
            .collect();
        for thread in threads {
            thread.join().expect("a thread");
        }
        let bytes = std::fs::read(config.join(RECENTS)).expect("a list");
        let read: Vec<ProjectInfo> = serde_json::from_slice(&bytes).expect("reads");
        assert_eq!(read.len(), 80.min(MAX_RECENTS));
        let left: Vec<_> = std::fs::read_dir(&config)
            .expect("the folder")
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().contains(".saving."))
            .collect();
        assert!(left.is_empty(), "no temporary is left behind");
    }

    #[test]
    fn sanitises_names_windows_would_reject() {
        assert_eq!(folder_name("My: Project?"), "My- Project-");
        assert_eq!(folder_name("  trailing.  "), "trailing");
        assert_eq!(folder_name("..."), "Untitled project");
        assert_eq!(folder_name(""), "Untitled project");
    }

    #[test]
    fn device_names_get_a_folder_windows_will_open() {
        for name in [
            "NUL", "con", "Aux", "prn", "COM1", "lpt9", "nul.mp4", "CON .txt",
        ] {
            assert_eq!(folder_name(name), format!("_{name}"));
        }
        // Only the device names themselves, not names that start like them.
        assert_eq!(folder_name("Console"), "Console");
        assert_eq!(folder_name("COM10"), "COM10");
        assert_eq!(folder_name("nul-and-void"), "nul-and-void");
    }

    #[test]
    fn a_project_named_nul_is_created_and_reads_back() {
        let location = scratch("device-name");
        let info = create(&location, "nul", 1920, 1080, 30, 1, [0, 0, 0, 255]).expect("creates");
        assert!(is_project(Path::new(&info.path)));
        assert_eq!(info.name, "nul");
    }

    #[test]
    fn a_legacy_manifest_keeps_its_name() {
        for legacy in LEGACY_MANIFESTS {
            let scratch = std::env::temp_dir().join(format!("concat-legacy-{legacy}-test"));
            let _ = std::fs::remove_dir_all(&scratch);
            std::fs::create_dir_all(&scratch).expect("scratch dir");
            // A fresh folder resolves to the current name...
            assert!(manifest_path(&scratch).ends_with(MANIFEST));
            assert!(!is_project(&scratch));
            // ...a pre-rename project keeps the manifest it has, forever...
            std::fs::write(scratch.join(legacy), b"{}").expect("writes");
            assert!(manifest_path(&scratch).ends_with(legacy));
            assert!(is_project(&scratch));
            // ...and the current name wins only where it actually exists.
            std::fs::write(scratch.join(MANIFEST), b"{}").expect("writes");
            assert!(manifest_path(&scratch).ends_with(MANIFEST));
            let _ = std::fs::remove_dir_all(&scratch);
        }
    }

    #[test]
    fn a_manifest_under_any_of_its_names_opens() {
        let scratch = std::env::temp_dir().join("concat-manifest-key-test");
        let _ = std::fs::remove_dir_all(&scratch);
        std::fs::create_dir_all(&scratch).expect("scratch dir");
        for key in ["concat", "wolfcut"] {
            let document = serde_json::json!({
                key: "0.2.0",
                "name": "Old",
                "video": { "width": 1920, "height": 1080, "rateNum": 30, "rateDen": 1 },
            });
            std::fs::write(
                scratch.join(MANIFEST),
                serde_json::to_vec(&document).unwrap(),
            )
            .expect("writes");
            let info = open(&scratch.to_string_lossy()).expect("opens");
            assert_eq!((info.width, info.height, info.rate_num), (1920, 1080, 30));
        }
        let _ = std::fs::remove_dir_all(&scratch);
    }

    #[test]
    fn a_fresh_manifest_is_settings_only_and_a_saved_edit_is_not() {
        // Exactly what `create` writes: settings, no edit state.
        let fresh = serde_json::json!({
            "concat": "0.2.0",
            "name": "Untitled project",
            "video": { "width": 1080, "height": 1920, "rateNum": 30, "rateDen": 1 },
        });
        assert!(is_settings_only(&fresh));
        // Any edit state present means the document must load or fail loudly.
        assert!(!is_settings_only(&serde_json::json!({ "tracks": [] })));
        assert!(!is_settings_only(
            &serde_json::json!({ "timelines": "garbage" })
        ));
        assert!(!is_settings_only(&serde_json::json!("nonsense")));
    }

    #[test]
    fn paths_compare_case_insensitively() {
        assert!(same_path("D:\\Work\\Film", "d:\\work\\film"));
        assert!(!same_path("D:\\Work\\Film", "D:\\Work\\Other"));
        assert!(same_path("/work/film/", "/work/film"));
    }

    #[cfg(windows)]
    #[test]
    fn either_slash_names_the_same_folder_on_windows() {
        assert!(same_path(
            "C:\\Temp\\.tmp1\\Round trip",
            "C:\\Temp\\.tmp1/Round trip"
        ));
        assert!(same_path("C:/Work/Film/", "c:\\work\\film"));
    }

    /// A project folder of this test's own, swept if it is already there.
    fn scratch(name: &str) -> String {
        let root =
            std::env::temp_dir().join(format!("concat-projects-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("scratch dir");
        root.to_string_lossy().into_owned()
    }

    /// A whole document, as a save writes one.
    fn document(marker: &str) -> serde_json::Value {
        serde_json::json!({ "marker": marker, "tracks": [] })
    }

    /// How many temporary files a folder holds: none, after any save.
    fn temporaries(root: &str) -> usize {
        std::fs::read_dir(root)
            .expect("reads the scratch")
            .filter_map(Result::ok)
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(&format!("{MANIFEST}.saving"))
            })
            .count()
    }

    #[test]
    fn a_late_snapshot_never_lands_after_a_newer_one() {
        let root = scratch("late-snapshot");
        let older = document("older");
        let newer = document("newer");
        // Minted where each document is captured: the older one first.
        let older_ticket = ticket();
        let newer_ticket = ticket();
        // The newer worker finishes first, the older one arrives after it -
        // the order two workers on the pool can take.
        assert_eq!(
            save_ordered(&root, &newer, newer_ticket).expect("writes"),
            Saved::Written
        );
        assert_eq!(
            save_ordered(&root, &older, older_ticket).expect("skips, it does not fail"),
            Saved::Superseded
        );
        assert_eq!(
            read_document(&root).expect("reads"),
            Some(newer),
            "the newer document stands"
        );
        assert_eq!(temporaries(&root), 0, "no temporary is left behind");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn concurrent_saves_keep_the_document_readable() {
        let root = scratch("concurrent");
        const SAVES: usize = 8;
        let documents: Vec<serde_json::Value> = (0..SAVES)
            .map(|index| document(&format!("doc-{index}")))
            .collect();
        let tickets: Vec<Ticket> = (0..SAVES).map(|_| ticket()).collect();
        std::thread::scope(|scope| {
            for (document, ticket) in documents.iter().zip(&tickets) {
                let root = root.clone();
                scope.spawn(move || {
                    save_ordered(&root, document, *ticket).expect("a save that cannot fail here");
                });
            }
        });
        assert_eq!(
            read_document(&root).expect("reads"),
            Some(documents[SAVES - 1].clone()),
            "the last ticket's document stands, whatever order the workers took"
        );
        assert_eq!(temporaries(&root), 0, "no temporary is left behind");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn an_older_ticket_is_skipped_and_a_real_failure_is_not() {
        let root = scratch("skip-or-fail");
        let first = ticket();
        let second = ticket();
        save_ordered(&root, &document("one"), first).expect("writes");
        save_ordered(&root, &document("two"), second).expect("writes");
        // An older ticket is a skip, told apart from a failure.
        assert_eq!(
            save_ordered(&root, &document("stale"), Ticket(first.0)).expect("not an error"),
            Saved::Superseded
        );
        assert_eq!(read_document(&root).expect("reads"), Some(document("two")));

        // A write that truly cannot happen is an error, never a skip.
        let blocked = scratch("skip-or-fail-blocked");
        let manifest = Path::new(&blocked).join(MANIFEST);
        std::fs::create_dir(&manifest).expect("the manifest spot");
        std::fs::write(manifest.join("kept"), b"kept").expect("something worth keeping");
        let error = save_ordered(&blocked, &document("three"), ticket())
            .expect_err("cannot replace a directory");
        assert!(!error.is_empty());
        assert!(
            manifest.join("kept").exists(),
            "what was there is untouched"
        );
        assert_eq!(
            temporaries(&blocked),
            0,
            "the temporary is cleaned up on failure"
        );
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&blocked);
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_save_keeps_the_document_it_had() {
        use std::os::unix::fs::PermissionsExt;

        let root = scratch("keeps-document");
        let saved = document("saved");
        save(&root, &saved).expect("first save");
        let manifest = Path::new(&root).join(MANIFEST);
        let before = std::fs::read(&manifest).expect("reads");

        // A folder that refuses new files: the temporary cannot be created.
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o555))
            .expect("read-only folder");
        let probe = Path::new(&root).join("probe");
        if std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&probe)
            .is_ok()
        {
            // A privileged account ignores the permission; nothing to test.
            let _ = std::fs::remove_file(&probe);
            let _ = std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o755));
            let _ = std::fs::remove_dir_all(&root);
            return;
        }

        let error = save(&root, &document("next")).expect_err("the folder refuses a temporary");
        assert!(!error.is_empty());
        assert_eq!(
            std::fs::read(&manifest).expect("reads"),
            before,
            "the document that was saved stands"
        );
        assert_eq!(temporaries(&root), 0, "no temporary is left behind");

        let _ = std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o755));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn clear_cache_preserves_derived_media_and_referenced_files() {
        use crate::test_doc::Doc;
        use concat_doc::model::{Media, MediaKind, Size};

        let root = scratch("clear-cache-keeps");
        let root_path = Path::new(&root);
        std::fs::write(root_path.join(MANIFEST), b"{}").expect("manifest");
        let cache = root_path.join("cache");
        std::fs::create_dir_all(cache.join("art")).expect("art dir");
        std::fs::create_dir_all(cache.join("audio")).expect("audio dir");

        let custom_still = cache.join("custom-still.png");
        let mut doc = Doc::new();
        doc.media(Media {
            path: custom_still.to_string_lossy().into_owned(),
            name: "custom-still.png".to_owned(),
            kind: MediaKind::Image,
            size: Size::new(16, 9),
            ..Media::default()
        });
        concat_doc::save::save_document(&crate::session::document_path(root_path), &doc.0)
            .expect("saves document");

        let kept = [
            cache.join("freeze-c1-500.png"),
            cache.join("freeze-c2-1000.jpg"),
            cache.join("enhance-deadbeef-2x.png"),
            cache.join("reverse-deadbeef-0-1000.mp4"),
            custom_still,
        ];
        let swept = [
            cache.join("poster.jpg"),
            cache.join("abc-b1000.peaks"),
            cache.join("art").join("thumb.jpg"),
            cache.join("audio").join("clip.pcm"),
            cache.join(".freeze-c1-0.png.1.0.part"),
            cache.join("freeze-partial.png.part"),
        ];
        for file in kept.iter().chain(swept.iter()) {
            std::fs::write(file, b"data").expect("writes file");
        }

        let removed = clear_cache(&root).expect("clears");
        assert_eq!(removed, swept.len());
        for file in &kept {
            assert!(
                file.is_file(),
                "expected {} to be preserved",
                file.display()
            );
        }
        for file in &swept {
            assert!(!file.exists(), "expected {} to be removed", file.display());
        }
        assert!(!cache.join("art").exists());
        assert!(!cache.join("audio").exists());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn clear_cache_removes_empty_cache_folder_when_nothing_is_kept() {
        let root = scratch("clear-cache-empty");
        let cache = Path::new(&root).join("cache");
        std::fs::create_dir_all(cache.join("art")).expect("art dir");
        std::fs::write(cache.join("poster.jpg"), b"poster").expect("poster");
        std::fs::write(cache.join("art").join("thumb.jpg"), b"thumb").expect("thumb");

        assert_eq!(clear_cache(&root).expect("clears"), 2);
        assert!(!cache.exists());
        assert_eq!(clear_cache(&root).expect("idempotent"), 0);

        let _ = std::fs::remove_dir_all(&root);
    }
}
