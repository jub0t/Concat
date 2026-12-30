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

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use concat_doc::save::SaveError;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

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

/// Maximum number of rolling backup snapshots retained per project under
/// `AppDirs::data/backups/<project-id>/`.
pub const MAX_BACKUPS_PER_PROJECT: usize = 20;

/// Minimum elapsed time between automatic rolling backup snapshots of the same
/// project unless forced (e.g. first save or emergency recovery).
pub const BACKUP_INTERVAL: Duration = Duration::from_secs(60);

/// Metadata for a single off-project backup snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BackupInfo {
    /// Stable project identifier owning this backup folder.
    pub project_id: String,
    /// Full path to the `.concat` snapshot file.
    pub path: PathBuf,
    /// Creation timestamp extracted from the snapshot filename, in ms since epoch.
    pub created_at_ms: u64,
    /// Snapshot size on disk in bytes.
    pub size_bytes: u64,
}

/// Sidecar metadata stored in `AppDirs::data/backups/<project-id>/meta.json` so
/// [`restore_backup`] can rebuild `concat.json` even if the original project
/// folder was completely deleted.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BackupMeta {
    /// Stable project identifier.
    pub project_id: String,
    /// Last known project display name.
    pub name: String,
    /// Original project folder path when the backup was written.
    pub original_path: String,
    /// Output frame width in pixels.
    pub width: u32,
    /// Output frame height in pixels.
    pub height: u32,
    /// Frame rate numerator.
    pub rate_num: i64,
    /// Frame rate denominator.
    pub rate_den: i64,
    /// Canvas background color as RGBA bytes.
    #[serde(
        default = "opaque_black",
        deserialize_with = "concat_export::rgba::array"
    )]
    pub canvas: [u8; 4],
    /// Lowercase hex SHA-256 of the most recently written snapshot bytes, used
    /// to skip duplicate backups without re-reading the snapshot file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_sha256: Option<String>,
}

/// Structured error returned when saving a project document fails.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProjectSaveError {
    /// The project directory no longer exists. No ghost folder was recreated;
    /// an emergency snapshot was written to `recovery_path` when possible.
    FolderVanished {
        /// The missing project directory.
        folder: PathBuf,
        /// Path of the emergency recovery snapshot, if writing it succeeded.
        recovery_path: Option<PathBuf>,
        /// Error message if writing the emergency recovery snapshot failed.
        recovery_error: Option<String>,
    },
    /// Any other failure while writing the document or manifest.
    Io(String),
}

impl std::fmt::Display for ProjectSaveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ProjectSaveError::FolderVanished {
                folder,
                recovery_path: Some(path),
                ..
            } => write!(
                f,
                "project folder {} no longer exists; emergency recovery snapshot saved to {}",
                folder.display(),
                path.display()
            ),
            ProjectSaveError::FolderVanished {
                folder,
                recovery_path: None,
                recovery_error: Some(err),
            } => write!(
                f,
                "project folder {} no longer exists and emergency recovery failed: {err}",
                folder.display()
            ),
            ProjectSaveError::FolderVanished {
                folder,
                recovery_path: None,
                recovery_error: None,
            } => write!(f, "project folder {} no longer exists", folder.display()),
            ProjectSaveError::Io(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for ProjectSaveError {}

/// Evidence that `project.concat` vanished from an existing project rather
/// than belonging to a brand-new empty folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MissingDocumentError {
    /// The project folder whose `project.concat` is missing.
    pub folder: PathBuf,
    /// Concrete backup or recovery files discovered for this project.
    pub sources: Vec<PathBuf>,
    /// Existing project artifacts (such as `media/` or `cache/`) indicating
    /// the folder is not newly created.
    pub artifacts: Vec<String>,
}

impl MissingDocumentError {
    /// True when any recovery source or prior project artifact was found.
    pub fn is_empty(&self) -> bool {
        self.sources.is_empty() && self.artifacts.is_empty()
    }
}

impl std::fmt::Display for MissingDocumentError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "project.concat is missing in {}; refusing to open an empty timeline",
            self.folder.display()
        )?;
        if !self.sources.is_empty() {
            let list: Vec<String> = self
                .sources
                .iter()
                .map(|path| path.display().to_string())
                .collect();
            write!(f, " (recovery sources available: {})", list.join(", "))?;
        }
        if !self.artifacts.is_empty() {
            write!(
                f,
                " (existing project artifacts: {})",
                self.artifacts.join(", ")
            )?;
        }
        Ok(())
    }
}

impl std::error::Error for MissingDocumentError {}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Manifest {
    /// The version of the app that wrote the file, under whichever name the
    /// app had at the time. Informational: nothing reads it back.
    #[serde(alias = "wolfcut")]
    concat: String,
    name: String,
    /// Stable identifier used for off-project backups and emergency recovery.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    project_id: Option<String>,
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
) -> Result<ProjectInfo, String> {
    let root = Path::new(location).join(folder_name(name));
    let manifest = root.join(MANIFEST);

    // Any name counts as an existing project - a legacy folder must be
    // just as safe from being clobbered as a new one.
    if is_project(&root) {
        return Err(format!(
            "a Concat project already exists at {}",
            root.display()
        ));
    }

    std::fs::create_dir_all(&root)
        .map_err(|error| format!("could not create {}: {error}", root.display()))?;

    // Settings only: a fresh project has no edit yet. The full document -
    // timelines included - is written by the session's save from the first
    // change.
    let document = Manifest {
        concat: env!("CARGO_PKG_VERSION").to_owned(),
        name: name.to_owned(),
        project_id: Some(project_id_for(&root, name)),
        video: Video {
            width,
            height,
            rate_num,
            rate_den,
            canvas,
        },
        rest: serde_json::Map::new(),
    };

    let encoded = serde_json::to_vec_pretty(&document)
        .map_err(|error| format!("could not encode the manifest: {error}"))?;
    // Whole like every later write of it: a crash here leaves no manifest
    // cut short, which would make the folder a project that cannot open.
    replace_whole(&manifest, &encoded)?;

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

/// Writes `document` as the manifest of the project folder `path`, making
/// the folder, and its parents, when it is not there. Ordered with this
/// process's other writes of the folder as a document captured now; see
/// [`save_ordered`].
///
/// The document is passed through as opaque JSON rather than being mirrored
/// into Rust types: the engine owns the canonical model and
/// produced this document, and the host has no decisions to make about its
/// contents beyond writing it safely.
///
/// Whole or not at all: the bytes go to a file of their own beside the
/// manifest, are flushed to the device, and are renamed over it, so a
/// reader only ever finds the old manifest or the new one, no save writes
/// into another's bytes, and the rename over the manifest is atomic on a local
/// disk (not always on FAT or a network share, where it is still one call
/// that replaces or fails). What a folder shared between processes does not get is the
/// order: each process keeps its own.
pub fn save(path: &str, document: &serde_json::Value) -> Result<(), String> {
    save_ordered(path, document, ticket()).map(|_| ())
}

/// [`save`] of a `document` captured at `ticket`, in this process's write
/// order for the folder: written alone, never beside another write of the
/// same folder, and skipped as [`Saved::Superseded`] when a document
/// captured later has been written there already.
pub fn save_ordered(
    path: &str,
    document: &serde_json::Value,
    ticket: Ticket,
) -> Result<Saved, String> {
    let root = Path::new(path);
    std::fs::create_dir_all(root)
        .map_err(|error| format!("could not create {}: {error}", root.display()))?;
    let order = write_order(root);
    let Some(mut turn) = order.turn(ticket) else {
        return Ok(Saved::Superseded);
    };
    let encoded = serde_json::to_vec_pretty(document)
        .map_err(|error| format!("could not encode the project: {error}"))?;
    replace_whole(&manifest_path(root), &encoded)?;
    turn.landed();
    Ok(Saved::Written)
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
    replace_whole(&opened_copy_path(Path::new(path)), bytes)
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
    replace_whole(&copy, bytes)?;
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
    save_document_ordered_checked(
        root,
        document_file,
        name,
        frame,
        document,
        ticket,
        None,
        None,
    )
    .map_err(|error| error.to_string())
}

/// [`save_document_ordered`] with vanished-folder protection, emergency
/// recovery snapshot writing, and optional off-project rolling backups.
///
/// Unlike legacy saves, this never recreates a deleted project directory with
/// `create_dir_all`. If `root` is no longer a directory on disk, it writes an
/// atomic emergency snapshot under `data_dir/recovery/` (when `data_dir` is
/// supplied) and returns [`ProjectSaveError::FolderVanished`].
#[allow(clippy::too_many_arguments)]
pub fn save_document_ordered_checked(
    root: &Path,
    document_file: &Path,
    name: &str,
    frame: &concat_doc::model::Frame,
    document: &concat_doc::Document<concat_doc::model::Model>,
    ticket: Ticket,
    data_dir: Option<&Path>,
    project_id: Option<&str>,
) -> Result<Saved, ProjectSaveError> {
    let resolved_id = project_id
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| resolve_project_id(root, name));

    if !root.is_dir() {
        let (recovery_path, recovery_error) = match data_dir {
            Some(dir) => {
                let encoded_doc = concat_doc::file::write(document);
                match write_emergency_recovery(dir, &resolved_id, encoded_doc.as_bytes()) {
                    Ok(path) => (Some(path), None),
                    Err(error) => (None, Some(error)),
                }
            }
            None => (None, None),
        };
        return Err(ProjectSaveError::FolderVanished {
            folder: root.to_path_buf(),
            recovery_path,
            recovery_error,
        });
    }

    let order = write_order(root);
    let Some(mut turn) = order.turn(ticket) else {
        return Ok(Saved::Superseded);
    };

    // Serialize once when we also need the bytes for a rolling backup.
    let serialized = data_dir.map(|_| concat_doc::file::write(document));
    let saved = match serialized.as_deref() {
        Some(text) => concat_doc::save::save(document_file, text.as_bytes()),
        None => concat_doc::save::save_document(document_file, document),
    };
    // On the disk now, in place or waiting beside it for the next open: an
    // older capture written after it would put an older edit back, so it
    // is the newest written whatever the rest of this save does.
    if matches!(
        saved,
        Ok(_) | Err(SaveError::Held { .. } | SaveError::FolderNotFlushed(_))
    ) {
        turn.landed();
    }
    saved.map_err(|error| {
        ProjectSaveError::Io(format!(
            "could not save {}: {error}",
            document_file.display()
        ))
    })?;
    let canvas = frame.canvas;
    // Preserve an existing projectId inside the manifest when present; leave
    // legacy manifests without one untouched.
    let manifest_file = manifest_path(root);
    let existing_project_id = read_project_id_from_file(&manifest_file);
    let manifest = Manifest {
        concat: env!("CARGO_PKG_VERSION").to_owned(),
        name: name.to_owned(),
        project_id: existing_project_id,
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
        .map_err(|error| ProjectSaveError::Io(format!("could not encode the manifest: {error}")))?;
    // Rewritten only when it says something new: most saves change the
    // edit and not the name.
    let current = std::fs::read(&manifest_file).ok();
    if current.as_deref() != Some(encoded.as_slice()) {
        replace_whole(&manifest_file, &encoded).map_err(ProjectSaveError::Io)?;
    }
    if let (Some(dir), Some(text)) = (data_dir, serialized.as_deref()) {
        let meta = BackupMeta {
            project_id: resolved_id.clone(),
            name: name.to_owned(),
            original_path: root.to_string_lossy().into_owned(),
            width: frame.width.get(),
            height: frame.height.get(),
            rate_num: i64::from(frame.rate.num()),
            rate_den: i64::from(frame.rate.den()),
            canvas: [canvas.r, canvas.g, canvas.b, canvas.a],
            last_sha256: None,
        };
        if let Err(error) = write_backup(
            dir,
            &resolved_id,
            text.as_bytes(),
            Some(&meta),
            BACKUP_INTERVAL,
            MAX_BACKUPS_PER_PROJECT,
        ) {
            log::warn!("project: writing rolling backup failed: {error}");
        }
    }
    Ok(Saved::Written)
}

// ── off-project rolling backups & recovery ──

/// Monotonic per-process counter disambiguating backup/recovery filenames
/// written within the same millisecond.
static BACKUP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Returns a stable identifier derived from `name` (sanitized slug) and a
/// SHA-256 prefix of `root`'s normalized path.
pub fn project_id_for(root: &Path, name: &str) -> String {
    let mut slug = String::new();
    let mut last_dash = false;
    for ch in name.trim().chars() {
        if slug.len() >= 32 {
            break;
        }
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            last_dash = false;
        } else if !last_dash && !slug.is_empty() {
            slug.push('-');
            last_dash = true;
        }
    }
    let slug = slug.trim_end_matches('-');
    let slug = if slug.is_empty() { "project" } else { slug };

    let identity = folder_identity(root);
    let mut hasher = Sha256::new();
    hasher.update(identity.to_string_lossy().as_bytes());
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(16);
    for byte in &digest[..8] {
        use std::fmt::Write as _;
        let _ = write!(hex, "{byte:02x}");
    }
    format!("{slug}-{hex}")
}

fn read_project_id_from_file(manifest_file: &Path) -> Option<String> {
    let bytes = std::fs::read(manifest_file).ok()?;
    let value: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    value
        .get("projectId")
        .and_then(serde_json::Value::as_str)
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
}

/// Reads the persisted `projectId` from `root`'s manifest if present.
pub fn read_project_id(root: &Path) -> Option<String> {
    read_project_id_from_file(&manifest_path(root))
}

/// Returns the persisted `projectId` from `root`'s manifest when present, or
/// computes a deterministic fallback via [`project_id_for`].
pub fn resolve_project_id(root: &Path, name: &str) -> String {
    read_project_id(root).unwrap_or_else(|| project_id_for(root, name))
}

fn sanitize_id_component(id: &str) -> String {
    let cleaned: String = id
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_'))
        .take(64)
        .collect();
    if cleaned.is_empty() {
        "project".to_owned()
    } else {
        cleaned
    }
}

/// Directory holding rolling backups for `project_id` under `data_dir`.
pub fn backups_dir(data_dir: &Path, project_id: &str) -> PathBuf {
    data_dir
        .join("backups")
        .join(sanitize_id_component(project_id))
}

/// Directory holding emergency recovery snapshots under `data_dir`.
pub fn recovery_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("recovery")
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut hex = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

fn read_backup_meta(dir: &Path) -> Option<BackupMeta> {
    let bytes = std::fs::read(dir.join("meta.json")).ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn parse_backup_timestamp(file_name: &str) -> Option<u64> {
    let stem = file_name.strip_suffix(".concat")?;
    let millis_part = stem.split('-').next()?;
    millis_part.parse::<u64>().ok()
}

/// Writes an atomic rolling backup snapshot under
/// `data_dir/backups/<project_id>/<timestamp>-<seq>.concat` and prunes old
/// snapshots so at most `max_keep` remain.
///
/// Returns `Ok(None)` when skipped due to `min_interval` throttling (once at
/// least one backup exists) or when `bytes` is identical to the latest backup.
pub fn write_backup(
    data_dir: &Path,
    project_id: &str,
    bytes: &[u8],
    meta: Option<&BackupMeta>,
    min_interval: Duration,
    max_keep: usize,
) -> Result<Option<PathBuf>, String> {
    let id = sanitize_id_component(project_id);
    let dir = backups_dir(data_dir, &id);
    let existing = list_backups(data_dir, &id);
    let now_ms = now_millis();

    if let Some(newest) = existing.first() {
        let min_ms = min_interval.as_millis() as u64;
        if min_ms > 0 && now_ms.saturating_sub(newest.created_at_ms) < min_ms {
            return Ok(None);
        }
        let digest = sha256_hex(bytes);
        if let Some(prev_meta) = read_backup_meta(&dir)
            && prev_meta.last_sha256.as_deref() == Some(digest.as_str())
        {
            return Ok(None);
        }
        if newest.size_bytes == bytes.len() as u64
            && std::fs::read(&newest.path).ok().as_deref() == Some(bytes)
        {
            return Ok(None);
        }
    }

    std::fs::create_dir_all(&dir)
        .map_err(|error| format!("could not create backup dir {}: {error}", dir.display()))?;

    let seq = BACKUP_SEQ.fetch_add(1, Ordering::Relaxed);
    let target = dir.join(format!("{now_ms:013}-{seq:06}.concat"));
    replace_whole(&target, bytes)?;

    if let Some(meta) = meta {
        let mut updated = meta.clone();
        updated.project_id = id.clone();
        updated.last_sha256 = Some(sha256_hex(bytes));
        if let Ok(encoded) = serde_json::to_vec_pretty(&updated) {
            let _ = replace_whole(&dir.join("meta.json"), &encoded);
        }
    }

    if max_keep > 0 {
        let all = list_backups(data_dir, &id);
        for old in all.into_iter().skip(max_keep) {
            let _ = std::fs::remove_file(&old.path);
        }
    }
    Ok(Some(target))
}

/// Writes an atomic emergency recovery snapshot under
/// `data_dir/recovery/<project_id>-<timestamp>-<seq>.concat`.
pub fn write_emergency_recovery(
    data_dir: &Path,
    project_id: &str,
    bytes: &[u8],
) -> Result<PathBuf, String> {
    let dir = recovery_dir(data_dir);
    std::fs::create_dir_all(&dir)
        .map_err(|error| format!("could not create recovery dir {}: {error}", dir.display()))?;
    let id = sanitize_id_component(project_id);
    let now_ms = now_millis();
    let seq = BACKUP_SEQ.fetch_add(1, Ordering::Relaxed);
    let target = dir.join(format!("{id}-{now_ms:013}-{seq:06}.concat"));
    replace_whole(&target, bytes)?;
    Ok(target)
}

/// Lists off-project rolling backups for `project_id`, newest first.
pub fn list_backups(data_dir: &Path, project_id: &str) -> Vec<BackupInfo> {
    let id = sanitize_id_component(project_id);
    let dir = backups_dir(data_dir, &id);
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut items: Vec<(String, BackupInfo)> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let file_name = entry.file_name().to_string_lossy().into_owned();
            if !file_name.ends_with(".concat") || file_name.contains(".saving") {
                return None;
            }
            let created_at_ms = parse_backup_timestamp(&file_name)?;
            let meta = entry.metadata().ok()?;
            if !meta.is_file() {
                return None;
            }
            Some((
                file_name,
                BackupInfo {
                    project_id: id.clone(),
                    path: entry.path(),
                    created_at_ms,
                    size_bytes: meta.len(),
                },
            ))
        })
        .collect();
    items.sort_by(|a, b| b.0.cmp(&a.0));
    items.into_iter().map(|(_, info)| info).collect()
}

/// Restores a backup or emergency recovery `.concat` snapshot into `dest_dir`.
///
/// Validates the snapshot before creating or modifying anything in `dest_dir`.
/// If `meta.json` sits beside `backup_path`, its project name, id, and frame
/// settings are restored into `concat.json`; otherwise frame settings are
/// derived from the document's showing sequence (or default 1920x1080@30fps).
pub fn restore_backup(
    backup_path: &Path,
    dest_dir: &Path,
    fallback_name: Option<&str>,
) -> Result<ProjectInfo, String> {
    let bytes = std::fs::read(backup_path)
        .map_err(|error| format!("could not read backup {}: {error}", backup_path.display()))?;
    let opened = concat_doc::file::read(&bytes)
        .map_err(|error| format!("backup {} is invalid: {error}", backup_path.display()))?;

    let sidecar = backup_path.parent().and_then(read_backup_meta);
    let doc_frame = opened
        .document
        .view
        .showing
        .and_then(|seq| opened.document.sequences.get(seq))
        .or_else(|| opened.document.sequences.iter().next().map(|(_, seq)| seq))
        .map(|seq| &seq.frame);

    let (name, width, height, rate_num, rate_den, canvas, project_id) = match sidecar {
        Some(meta) => (
            meta.name,
            meta.width,
            meta.height,
            meta.rate_num,
            meta.rate_den,
            meta.canvas,
            Some(meta.project_id),
        ),
        None => {
            let inferred_name = fallback_name
                .map(str::to_owned)
                .or_else(|| {
                    dest_dir
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                })
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "Restored project".to_owned());
            let (width, height, rate_num, rate_den, canvas) = match doc_frame {
                Some(frame) => (
                    frame.width.get(),
                    frame.height.get(),
                    i64::from(frame.rate.num()),
                    i64::from(frame.rate.den()),
                    [
                        frame.canvas.r,
                        frame.canvas.g,
                        frame.canvas.b,
                        frame.canvas.a,
                    ],
                ),
                None => (1920, 1080, 30, 1, opaque_black()),
            };
            (
                inferred_name,
                width,
                height,
                rate_num,
                rate_den,
                canvas,
                None,
            )
        }
    };

    std::fs::create_dir_all(dest_dir)
        .map_err(|error| format!("could not create {}: {error}", dest_dir.display()))?;
    let doc_target = crate::session::document_path(dest_dir);
    concat_doc::save::save(&doc_target, &bytes)
        .map_err(|error| format!("could not restore {}: {error}", doc_target.display()))?;

    let manifest = Manifest {
        concat: env!("CARGO_PKG_VERSION").to_owned(),
        name: name.clone(),
        project_id: Some(project_id.unwrap_or_else(|| project_id_for(dest_dir, &name))),
        video: Video {
            width,
            height,
            rate_num,
            rate_den,
            canvas,
        },
        rest: serde_json::Map::new(),
    };
    let encoded = serde_json::to_vec_pretty(&manifest)
        .map_err(|error| format!("could not encode restored manifest: {error}"))?;
    replace_whole(&manifest_path(dest_dir), &encoded)?;

    Ok(ProjectInfo {
        path: dest_dir.to_string_lossy().into_owned(),
        name,
        width,
        height,
        rate_num,
        rate_den,
        canvas,
        opened_at: now_millis(),
    })
}

/// Checks for recovery sources and prior project artifacts when
/// `project.concat` is missing from `root`.
pub fn missing_document_sources(
    root: &Path,
    data_dir: Option<&Path>,
    project_id: Option<&str>,
) -> MissingDocumentError {
    let mut sources = Vec::new();
    let mut artifacts = Vec::new();

    let doc_file = crate::session::document_path(root);
    let prev = concat_doc::save::companion(&doc_file, ".prev");
    if prev.is_file() {
        sources.push(prev);
    }
    let opened = crate::session::opened_copy_path(root);
    if opened.is_file() {
        sources.push(opened);
    }
    if let Some(dir) = data_dir {
        let id = project_id
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(|| read_project_id(root))
            .unwrap_or_else(|| project_id_for(root, "project"));
        for backup in list_backups(dir, &id) {
            sources.push(backup.path);
        }
    }

    for folder in ["media", "cache", "audio"] {
        if root.join(folder).is_dir() {
            artifacts.push(format!("{folder}/"));
        }
    }
    let earlier = earlier_copy_path(root);
    if earlier.is_file() {
        artifacts.push(
            earlier
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "concat.earlier.json".to_owned()),
        );
    }

    MissingDocumentError {
        folder: root.to_path_buf(),
        sources,
        artifacts,
    }
}

// ── the write order ──
//
// A save captures the document on the thread that owns it and writes it
// wherever it likes: the window's save lane, the window's own thread as it
// closes, the API's thread. Each capture takes a ticket, and a folder's
// writes take turns, so the last edit captured is the one on the disk
// whatever order the writes finish in.

/// Where a captured document stands in this process's write order: taken
/// the moment it is captured, so the order is the order of the edits. A
/// later ticket is greater; tickets are not shared between processes.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct Ticket(u64);

/// A ticket later than every one this process has taken before it.
pub fn ticket() -> Ticket {
    static TAKEN: AtomicU64 = AtomicU64::new(0);
    Ticket(TAKEN.fetch_add(1, Ordering::Relaxed) + 1)
}

/// How an ordered write ended, when it did not fail.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Saved {
    /// The document is on the disk.
    Written,
    /// Not written: a document captured later was on the disk already,
    /// and writing this one would have put an older edit back over it. Not
    /// a failure; the newer edit stays.
    Superseded,
}

/// This process's writes of one project folder.
#[derive(Default)]
struct FolderOrder {
    /// The ticket of the newest capture on the disk here. Locked for the
    /// whole of a write, so two writes of the folder never overlap; writes
    /// of other folders each have their own.
    newest: Mutex<Option<Ticket>>,
}

impl FolderOrder {
    /// Waits for the folder's turn to write the document captured at
    /// `ticket`, and holds it until the turn is dropped. `None` when a
    /// later capture is on the disk already. The same ticket again is
    /// written again: it is the same capture, as new as anything there.
    fn turn(&self, ticket: Ticket) -> Option<Turn<'_>> {
        let newest = self.newest.lock().unwrap_or_else(PoisonError::into_inner);
        (*newest <= Some(ticket)).then_some(Turn { newest, ticket })
    }
}

/// One write's turn at its folder; see [`FolderOrder::turn`].
struct Turn<'a> {
    newest: MutexGuard<'a, Option<Ticket>>,
    ticket: Ticket,
}

impl Turn<'_> {
    /// Says the capture is on the disk: no older one is written over it
    /// from now on. Never said of a write that left nothing behind, so a
    /// capture older than one that failed still lands.
    fn landed(&mut self) {
        *self.newest = (*self.newest).max(Some(self.ticket));
    }
}

/// The write order of the project folder `folder`, which exists: one for
/// each folder for as long as the process runs, however it is spelled.
fn write_order(folder: &Path) -> Arc<FolderOrder> {
    static ORDERS: Mutex<BTreeMap<PathBuf, Arc<FolderOrder>>> = Mutex::new(BTreeMap::new());
    let identity = folder_identity(folder);
    let mut orders = ORDERS.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(order) = orders.get(&identity) {
        return Arc::clone(order);
    }
    // Where the system resolves a path as spelled (Linux and Android) a
    // disk that ignores case (FAT, a case-folding mount) gives one folder
    // a path for each spelling. Only a path that differs from this one in
    // case alone, and is the very same directory now, is taken for it:
    // two folders sharing an order wrongly would skip a write.
    let twin = orders
        .iter()
        .find(|(known, _)| {
            differ_in_case_alone(known, &identity) && same_directory(known, &identity)
        })
        .map(|(_, order)| Arc::clone(order));
    let order = twin.unwrap_or_default();
    orders.insert(identity, Arc::clone(&order));
    order
}

/// What tells one folder from another: its real path as the file system
/// resolves it, links followed and `.` and `..` gone, so `/var` and
/// `/private/var` are one folder, and in the letter case the disk keeps
/// on macOS and Windows. A path that does not resolve is taken as spelled,
/// made absolute, without `.` parts or a trailing separator.
fn folder_identity(folder: &Path) -> PathBuf {
    std::fs::canonicalize(folder).unwrap_or_else(|_| {
        std::path::absolute(folder)
            .unwrap_or_else(|_| folder.to_path_buf())
            .components()
            .collect()
    })
}

fn differ_in_case_alone(one: &Path, other: &Path) -> bool {
    let (one, other) = (one.to_string_lossy(), other.to_string_lossy());
    one != other && one.to_lowercase() == other.to_lowercase()
}

/// Whether two paths name one directory on the disk at this moment.
#[cfg(unix)]
fn same_directory(one: &Path, other: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    match (std::fs::metadata(one), std::fs::metadata(other)) {
        (Ok(one), Ok(other)) => {
            one.is_dir() && one.dev() == other.dev() && one.ino() == other.ino()
        }
        _ => false,
    }
}

/// Windows resolves a path to the case the disk keeps, so a folder's
/// spellings meet in [`folder_identity`] already.
#[cfg(not(unix))]
fn same_directory(_one: &Path, _other: &Path) -> bool {
    false
}

// ── replacing a file whole ──

/// The files Concat keeps at the top of a project's folder, by how their
/// names begin.
const OWN_FILES: [&str; 3] = [MANIFEST, "project.", crate::lock::FILE];

/// Takes away the links in place of the files Concat keeps in a project's
/// folder: its document and what is beside it, and everything in its
/// cache. Concat never makes one, and a project someone sent can hold one
/// that leads to a file of the person's own, which the next write under
/// that name would then replace. A link is only ever unlinked, never
/// followed; a folder or a cache that is itself a link to another place -
/// a bigger disk - is left as it is and not looked into. Called as a
/// folder is taken, before anything is written in it.
pub(crate) fn unlink_planted(root: &Path) {
    fn sweep(folder: &Path, deeper: usize, ours: &dyn Fn(&str) -> bool) {
        let Ok(entries) = std::fs::read_dir(folder) else {
            return;
        };
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if !ours(&entry.file_name().to_string_lossy()) {
                continue;
            }
            if kind.is_symlink() {
                match std::fs::remove_file(entry.path()) {
                    Ok(()) => {
                        log::warn!("project: a link in place of one of its files was removed")
                    }
                    Err(error) => {
                        log::warn!("project: a link in place of one of its files stays: {error}")
                    }
                }
            } else if kind.is_dir() && deeper > 0 {
                sweep(&entry.path(), deeper - 1, &|_| true);
            }
        }
    }
    sweep(root, 0, &|name| {
        OWN_FILES.iter().any(|own| name.starts_with(own))
    });
    let cache = root.join("cache");
    if std::fs::symlink_metadata(&cache).is_ok_and(|meta| meta.is_dir()) {
        sweep(&cache, 8, &|_| true);
    }
}

/// How many more names a temporary tries when the one it wanted is taken.
const NAME_TRIES: u32 = 16;

/// Counts this process's temporaries, so no two of them share a name.
static TEMPORARIES: AtomicU64 = AtomicU64::new(0);

/// Replaces the file at `target` with `bytes`, whole: they are written to
/// a temporary beside it, flushed to the device, and renamed over it, so
/// `target` is at every moment the old file or the new one. For the
/// manifest and the small files kept beside a project or in the
/// configuration folder; the document has its own, in `concat_doc::save`.
pub(crate) fn replace_whole(target: &Path, bytes: &[u8]) -> Result<(), String> {
    let mut temporary = Temporary::create(target)?;
    temporary.fill(bytes)?;
    temporary.put_in_place(target)
}

/// A file being written beside the one it will replace, removed again on
/// every way out but [`Temporary::put_in_place`]: a save that fails leaves
/// the folder as it found it.
struct Temporary {
    path: PathBuf,
    /// Open until the rename: Windows cannot replace a file with one that
    /// is still open.
    file: Option<std::fs::File>,
    /// Set once it has become the target, and is no temporary to remove.
    placed: bool,
}

impl Temporary {
    /// A new, empty file beside `target`, named after it with this
    /// process's id and a count: `concat.json.saving.4127.3`. Beside it, in
    /// the folder it is in, because a rename only stays atomic within one
    /// file system. Always made new and never opened, so a name already
    /// there (a crash's leftover, another save's file, a link someone
    /// planted) is never written through; a fresh name is tried instead.
    fn create(target: &Path) -> Result<Temporary, String> {
        let (Some(dir), Some(name)) = (target.parent(), target.file_name()) else {
            return Err(format!(
                "could not write {}: it names no file",
                target.display()
            ));
        };
        let mut taken = 0;
        loop {
            let nonce = TEMPORARIES.fetch_add(1, Ordering::Relaxed);
            let mut spelled = name.to_os_string();
            spelled.push(format!(".saving.{}.{nonce}", std::process::id()));
            let path = dir.join(spelled);
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
            {
                Ok(file) => {
                    return Ok(Temporary {
                        path,
                        file: Some(file),
                        placed: false,
                    });
                }
                Err(error)
                    if error.kind() == std::io::ErrorKind::AlreadyExists && taken < NAME_TRIES =>
                {
                    taken += 1;
                }
                Err(error) => return Err(format!("could not write {}: {error}", path.display())),
            }
        }
    }

    /// Writes `bytes` and flushes them to the device, so the rename never
    /// names a file the disk does not hold yet.
    fn fill(&mut self, bytes: &[u8]) -> Result<(), String> {
        let Some(file) = self.file.as_mut() else {
            return Err(format!(
                "could not write {}: it is closed",
                self.path.display()
            ));
        };
        file.write_all(bytes)
            .map_err(|error| format!("could not write {}: {error}", self.path.display()))?;
        flush_to_device(file)
            .map_err(|error| format!("could not flush {}: {error}", self.path.display()))
    }

    /// Closes the file and renames it over `target`.
    fn put_in_place(mut self, target: &Path) -> Result<(), String> {
        self.file = None;
        // A scanner, a sync client or a backup tool holding the file a
        // moment makes Windows refuse the replace (access denied, sharing
        // violation). That passes; a close that failed on it would not.
        let mut wait = std::time::Duration::from_millis(50);
        let mut tries = 0;
        loop {
            match std::fs::rename(&self.path, target) {
                Ok(()) => break,
                Err(error) if tries < 5 && transient(&error) => {
                    tries += 1;
                    std::thread::sleep(wait);
                    wait *= 2;
                }
                Err(error) => {
                    return Err(format!("could not replace {}: {error}", target.display()));
                }
            }
        }
        self.placed = true;
        Ok(())
    }
}

impl Drop for Temporary {
    fn drop(&mut self) {
        // Closed first: Windows takes an open file away only once it closes.
        self.file = None;
        if !self.placed {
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

/// Flushes `file` to the device. On a Mac through the drive's own cache,
/// which an ordinary sync stops short of, so a power cut after the rename
/// cannot leave the new name on bytes the drive never kept; a disk with no
/// such flush (a network share, a FAT stick) gets the ordinary one.
fn flush_to_device(file: &std::fs::File) -> std::io::Result<()> {
    #[cfg(target_os = "macos")]
    {
        use std::os::fd::AsRawFd;
        // SAFETY: the descriptor is `file`'s own and stays open for the
        // call; F_FULLFSYNC takes no argument and touches no memory of ours.
        if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_FULLFSYNC) } != -1 {
            return Ok(());
        }
    }
    file.sync_all()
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
    replace_whole(&config.join(RECENTS), &encoded)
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

    /// A fresh, empty folder of a test's own under the system's temporary
    /// folder, removed when dropped. Its path reads as a string, which is
    /// what most of this module takes.
    struct Scratch(String);

    fn scratch(tag: &str) -> Scratch {
        static MADE: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "concat-projects-{tag}-{}-{}",
            std::process::id(),
            MADE.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("a scratch folder");
        Scratch(path.to_string_lossy().into_owned())
    }

    impl std::ops::Deref for Scratch {
        type Target = str;
        fn deref(&self) -> &str {
            &self.0
        }
    }

    impl AsRef<std::ffi::OsStr> for Scratch {
        fn as_ref(&self) -> &std::ffi::OsStr {
            self.0.as_ref()
        }
    }

    impl AsRef<Path> for Scratch {
        fn as_ref(&self) -> &Path {
            self.0.as_ref()
        }
    }

    impl std::fmt::Display for Scratch {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str(&self.0)
        }
    }

    /// The path alone: the folder is the caller's from then on, and stays.
    impl From<Scratch> for PathBuf {
        fn from(mut scratch: Scratch) -> PathBuf {
            PathBuf::from(std::mem::take(&mut scratch.0))
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            if !self.0.is_empty() {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
    }

    /// A document with `lanes` more lanes than a fresh timeline's, to tell
    /// two captures apart by.
    fn document_with(lanes: usize) -> concat_doc::Document<concat_doc::model::Model> {
        let mut doc = crate::test_doc::Doc::new();
        for _ in 0..lanes {
            doc.apply(concat_doc::commands::Command::AddTrack { bottom: false });
        }
        doc.0
    }

    fn lanes_on_disk(root: &Path) -> usize {
        crate::session::read_document(root)
            .expect("reads")
            .expect("a document")
            .lanes
            .len()
    }

    /// Writes `document`, captured at `ticket`, as the editor's save does.
    fn write_document(
        info: &ProjectInfo,
        document: &concat_doc::Document<concat_doc::model::Model>,
        ticket: Ticket,
    ) -> Result<Saved, String> {
        let root = Path::new(&info.path);
        let settings = crate::session::settings_of(info).expect("settings");
        save_document_ordered(
            root,
            &crate::session::document_path(root),
            &info.name,
            &settings.frame,
            document,
            ticket,
        )
    }

    /// The temporaries left in `folder`.
    fn temporaries_in(folder: &Path) -> Vec<String> {
        std::fs::read_dir(folder)
            .expect("lists the folder")
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.contains(".saving"))
            .collect()
    }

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

    /// The names the next temporaries for `target` would try, from the
    /// count as it stands.
    fn next_temporary_names(target: &str, how_many: u64) -> Vec<String> {
        let from = TEMPORARIES.load(Ordering::Relaxed);
        (from..from + how_many)
            .map(|nonce| format!("{target}.saving.{}.{nonce}", std::process::id()))
            .collect()
    }

    #[test]
    fn a_temporarys_name_already_taken_gives_way_and_is_left_alone() {
        let root = scratch("taken-names");
        let taken = next_temporary_names(MANIFEST, 4);
        for name in &taken {
            std::fs::write(Path::new(&root).join(name), b"someone else's").expect("plants");
        }
        let document = serde_json::json!({ "label": "landed" });
        save(&root, &document).expect("saves under a fresh name");
        assert_eq!(read_document(&root).expect("reads"), Some(document));
        let mut left = temporaries_in(Path::new(&root));
        left.sort();
        let mut planted = taken.clone();
        planted.sort();
        assert_eq!(left, planted, "only the files planted, none of this save's");
        for name in &taken {
            assert_eq!(
                std::fs::read(Path::new(&root).join(name)).expect("still there"),
                b"someone else's"
            );
        }
    }

    /// A link planted where a temporary is about to be made is never
    /// followed: whether the save finds a free name past them or gives up,
    /// the file the links point at is never written.
    #[cfg(unix)]
    #[test]
    fn a_link_planted_at_a_temporarys_name_is_never_written_through() {
        let root = scratch("planted-links");
        let elsewhere = scratch("planted-target");
        let victim = Path::new(&elsewhere).join("victim");
        std::fs::write(&victim, b"untouched").expect("a file elsewhere");
        let planted = next_temporary_names(MANIFEST, u64::from(NAME_TRIES) + 1);
        for name in &planted {
            std::os::unix::fs::symlink(&victim, Path::new(&root).join(name)).expect("plants");
        }

        match save(&root, &serde_json::json!({ "label": "past the links" })) {
            Ok(()) => assert!(Path::new(&root).join(MANIFEST).is_file()),
            Err(error) => assert!(error.starts_with("could not write"), "{error}"),
        }
        assert_eq!(std::fs::read(&victim).expect("reads"), b"untouched");
        for name in &planted {
            let link = std::fs::symlink_metadata(Path::new(&root).join(name)).expect("still there");
            assert!(
                link.file_type().is_symlink(),
                "{name} is still the link planted"
            );
        }
    }

    #[test]
    fn writes_of_one_folder_take_turns_and_other_folders_go_on() {
        let one = scratch("turns-one");
        let two = scratch("turns-two");
        let order = write_order(Path::new(&*one));
        let held = order.turn(ticket()).expect("the turn");
        let (done, finished) = std::sync::mpsc::channel();
        let (first, early, last) = std::thread::scope(|scope| {
            for (tag, path) in [("one", one.to_string()), ("two", two.to_string())] {
                let done = done.clone();
                scope.spawn(move || {
                    let saved = save(&path, &serde_json::json!({ "label": tag }));
                    done.send((tag, saved)).expect("reports");
                });
            }
            let wait = std::time::Duration::from_secs(30);
            let first = finished.recv_timeout(wait);
            let early = finished.recv_timeout(std::time::Duration::from_millis(300));
            // Let go before anything can fail, or the writer waits forever.
            drop(held);
            (first, early, finished.recv_timeout(wait))
        });
        assert_eq!(
            first,
            Ok(("two", Ok(()))),
            "another folder is written meanwhile"
        );
        assert!(early.is_err(), "this folder's write waits for its turn");
        assert_eq!(
            last,
            Ok(("one", Ok(()))),
            "and goes once the turn is let go"
        );
    }

    #[test]
    fn the_capture_last_written_may_be_written_again() {
        let root = scratch("same-ticket");
        let older = ticket();
        let once = ticket();
        let document = serde_json::json!({ "label": "again" });
        assert_eq!(save_ordered(&root, &document, once), Ok(Saved::Written));
        assert_eq!(save_ordered(&root, &document, once), Ok(Saved::Written));
        assert_eq!(
            save_ordered(&root, &serde_json::json!({ "label": "older" }), older),
            Ok(Saved::Superseded)
        );
        assert_eq!(read_document(&root).expect("reads"), Some(document));
    }

    #[test]
    fn tickets_taken_on_many_threads_are_all_different_and_rise_on_each() {
        let taken: Vec<Vec<Ticket>> = std::thread::scope(|scope| {
            let threads: Vec<_> = (0..8)
                .map(|_| scope.spawn(|| (0..1000).map(|_| ticket()).collect::<Vec<_>>()))
                .collect();
            threads
                .into_iter()
                .map(|thread| thread.join().expect("a thread"))
                .collect()
        });
        for tickets in &taken {
            assert!(tickets.windows(2).all(|pair| pair[0] < pair[1]));
        }
        let all: std::collections::BTreeSet<Ticket> = taken.iter().flatten().copied().collect();
        assert_eq!(all.len(), 8000);
    }

    #[test]
    fn one_folder_in_two_letter_cases_shares_one_order() {
        let location = scratch("letter-case");
        let root = Path::new(&location).join("Film");
        std::fs::create_dir_all(&root).expect("the folder");
        let other = Path::new(&location).join("FILM");
        if !other.is_dir() {
            // This disk tells the two apart: they are two folders.
            return;
        }
        let older = ticket();
        let newer = ticket();
        let label = |label: &str| serde_json::json!({ "label": label });
        assert_eq!(
            save_ordered(&other.to_string_lossy(), &label("newer"), newer),
            Ok(Saved::Written)
        );
        assert_eq!(
            save_ordered(&root.to_string_lossy(), &label("older"), older),
            Ok(Saved::Superseded)
        );
        assert_eq!(
            read_document(&root.to_string_lossy()).expect("reads"),
            Some(label("newer"))
        );
    }

    /// The document landed and the manifest after it could not be
    /// replaced: the save fails, yet the document on the disk is the
    /// newest, and a capture older than it, written late, leaves it there.
    #[test]
    fn a_document_on_the_disk_counts_though_its_manifest_failed() {
        let location = scratch("landed");
        let info = create(&location, "Landed", 1280, 720, 25, 1, [0, 0, 0, 255]).expect("creates");
        let root = PathBuf::from(&info.path);
        let older = ticket();
        let newer = ticket();
        let manifest = root.join(MANIFEST);
        std::fs::remove_file(&manifest).expect("the manifest goes");
        std::fs::create_dir(&manifest).expect("a folder in its place");
        std::fs::write(manifest.join("keep"), b"mine").expect("something in it");

        let error = write_document(&info, &document_with(2), newer).expect_err("fails");
        assert!(error.contains(MANIFEST), "{error}");
        let newest = document_with(2).lanes.len();
        assert_eq!(lanes_on_disk(&root), newest);
        assert_eq!(
            write_document(&info, &document_with(1), older),
            Ok(Saved::Superseded)
        );
        assert_eq!(lanes_on_disk(&root), newest, "the newer edit stays");
        assert!(temporaries_in(&root).is_empty());
        assert_eq!(std::fs::read(manifest.join("keep")).expect("kept"), b"mine");
    }

    /// A save the disk would not put in place waits beside the document
    /// for the next open; a capture older than it, written late, neither
    /// replaces the document nor takes the waiting save away.
    #[test]
    fn a_save_left_waiting_counts_and_the_next_open_takes_it_up() {
        let location = scratch("waiting");
        let info = create(&location, "Waiting", 1280, 720, 25, 1, [0, 0, 0, 255]).expect("creates");
        let root = PathBuf::from(&info.path);
        let file = crate::session::document_path(&root);
        std::fs::create_dir(&file).expect("a folder where the document goes");
        let older = ticket();
        let newer = ticket();

        let error = write_document(&info, &document_with(3), newer).expect_err("held");
        assert!(error.contains("the save waits at"), "{error}");
        assert_eq!(
            write_document(&info, &document_with(1), older),
            Ok(Saved::Superseded)
        );
        std::fs::remove_dir(&file).expect("the folder goes");
        let opened = concat_doc::save::open(&file).expect("opens");
        assert_eq!(opened.document.lanes.len(), document_with(3).lanes.len());
    }

    #[test]
    fn a_new_project_is_its_manifest_and_nothing_else() {
        let location = scratch("created");
        let info = create(&location, "Made", 1920, 1080, 30, 1, [0, 0, 0, 255]).expect("creates");
        let names: Vec<String> = std::fs::read_dir(&info.path)
            .expect("lists")
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, [MANIFEST]);
        assert_eq!(open(&info.path).expect("opens").name, "Made");
    }
}
