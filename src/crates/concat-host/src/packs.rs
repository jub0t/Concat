// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! The library's packs: effect packages beyond the ones that ship with
//! the app, fetched from the Hub and kept on this computer.
//!
//! The Hub lists its packs, and each pack is one document that carries
//! its packages whole - a manifest and a shader are small text, so there
//! is nothing to fetch per effect. [`sync`] asks for the list, fetches
//! every pack whose version is not the one kept, checks each file against
//! the digest beside it and writes the packages into [`effects`], a folder
//! each, where the catalogue reads them beside the user's own
//! (`Catalogue::install`). What was fetched once is there with no
//! connection, and a Hub that does not answer leaves it as it is: nothing
//! here is needed to edit.
//!
//! A pack is not trusted for being ours. Its packages are read by the same
//! loader a package dropped in by hand is, and the window runs each
//! shader's trial before it offers it; [`Trials`] remembers the ones that
//! passed, so a library of hundreds is not tried again at every start.
//!
//! Settings › Add-ons is this module seen from the window: [`installed`]
//! is its list of rows, [`remove`] takes one off this computer, and
//! [`install_document`] takes in a pack's document picked by hand, as
//! [`sync`] takes one the Hub lists. The document's shape is
//! `docs/ADDONS.md`.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::account::Hub;
use crate::dirs::AppDirs;
use crate::net::Trust;

/// The pack format this build reads; a pack of a later one is passed over.
const FORMAT: u32 = 1;
/// The most a list, a pack, a package and a file may be, and how many
/// packages and files: the Hub's own limits, held to here as well, so an
/// answer that is not the Hub's cannot fill the disk.
const MAX_LIST_BYTES: u64 = 4 * 1024 * 1024;
const MAX_PACK_BYTES: u64 = 32 * 1024 * 1024;
const MAX_PACKAGE_BYTES: usize = 4 * 1024 * 1024;
const MAX_FILE_BYTES: usize = 2 * 1024 * 1024;
const MAX_FILES: usize = 8;
const MAX_PACKAGES: usize = 2000;

const CONNECT: Duration = Duration::from_secs(15);
const READ: Duration = Duration::from_secs(60);

/// Where the packs' effect packages are kept, a folder each: the second
/// folder `Catalogue::install` reads.
pub fn effects(dirs: &AppDirs) -> PathBuf {
    dirs.packs().join("effects")
}

/// One pack as the Hub lists it.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct Listed {
    /// The pack's name for good.
    pub slug: String,
    /// Changes when its contents do.
    pub version: String,
    /// Where its document is.
    pub manifest: String,
}

/// A pack's document: what of it this build reads.
#[derive(Deserialize)]
struct Pack {
    format: u32,
    /// The pack's name for good, what to call it on the add-ons page, and
    /// which version this document is. A pack the Hub lists always has
    /// them; one picked by hand may not, and is refused for the slug.
    #[serde(default)]
    slug: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    version: String,
    packages: Vec<Packed>,
}

#[derive(Deserialize)]
struct Packed {
    id: String,
    files: Vec<PackedFile>,
}

#[derive(Deserialize)]
struct PackedFile {
    path: String,
    sha256: String,
    text: String,
}

/// What is kept, by pack: `effects.json` beside the folder.
#[derive(Default, Serialize, Deserialize)]
struct Kept {
    #[serde(default)]
    packs: BTreeMap<String, KeptPack>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct KeptPack {
    version: String,
    /// What the pack calls itself; empty in a note written before this
    /// was kept, which the add-ons page reads as the slug.
    #[serde(default)]
    name: String,
    /// The build that took it. A later build takes the pack again: it may
    /// read a package this one could not.
    #[serde(default)]
    build: String,
    /// The packages of the pack that are in the folder as its own.
    #[serde(default)]
    packages: Vec<String>,
}

/// How a sync went.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Synced {
    /// Whether the folder changed, so the catalogue is worth reading again.
    pub changed: bool,
    /// The packs the Hub lists.
    pub listed: usize,
    /// The packs taken this time.
    pub taken: usize,
}

/// Brings [`effects`] level with the packs `hub` lists. An error is the
/// list not arriving; a pack that will not arrive, or will not read, is
/// logged and waits for the next sync with the version kept still in place.
pub fn sync(hub: &Hub, dirs: &AppDirs) -> Result<Synced, String> {
    let listed = list(hub)?;
    let plain = hub.base().starts_with("http://");
    Ok(take(&dirs.packs(), &listed, &mut |address| {
        if !(address.starts_with("https://") || plain && address.starts_with("http://")) {
            return Err(format!(
                "{address} is not an address a pack is fetched from"
            ));
        }
        fetch(address, MAX_PACK_BYTES)
    }))
}

/// One pack as it is kept on this computer: what the add-ons page lists.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Installed {
    /// The pack's name for good, which a removal goes by.
    pub slug: String,
    /// What its document called it; the slug, title-cased, when it said
    /// nothing - a note written by an earlier build has no name in it.
    pub name: String,
    /// The version recorded for this pack.
    pub version: String,
    /// The packages of it that are in the folder now.
    pub packages: usize,
    /// The bytes those packages take on disk.
    pub bytes: u64,
}

/// The packs kept under `dirs`, by slug: what the add-ons page lists.
///
/// A pack whose packages went missing is still listed, with the count it
/// has left: the page is where a person sees that a check is worth
/// running, and the check puts the missing ones back.
pub fn installed(dirs: &AppDirs) -> Vec<Installed> {
    let root = dirs.packs();
    let folder = root.join("effects");
    kept(&root)
        .packs
        .into_iter()
        .map(|(slug, pack)| {
            let mut packages = 0;
            let mut bytes = 0;
            for id in &pack.packages {
                if !id_ok(id) || !folder.join(id).is_dir() {
                    continue;
                }
                packages += 1;
                bytes += folder_bytes(&folder.join(id));
            }
            Installed {
                name: if pack.name.is_empty() {
                    title(&slug)
                } else {
                    pack.name
                },
                version: pack.version,
                packages,
                bytes,
                slug,
            }
        })
        .collect()
}

/// Takes the pack `slug` off this computer: the packages only it holds
/// leave the folder, and it leaves the note beside it. A package another
/// kept pack also lists stays, as it would after a sync that dropped the
/// pack. Returns how many packages were removed.
///
/// A package that will not go keeps its pack listed, with what is left of
/// it, so the page shows a pack still there to try again rather than one
/// gone with its files behind.
pub fn remove(dirs: &AppDirs, slug: &str) -> Result<usize, String> {
    let root = dirs.packs();
    let folder = root.join("effects");
    let mut kept = kept(&root);
    let Some(pack) = kept.packs.remove(slug) else {
        return Err(format!("no add-on named {slug} is kept here"));
    };
    let others: HashSet<&str> = kept
        .packs
        .values()
        .flat_map(|other| other.packages.iter().map(String::as_str))
        .collect();
    let mut removed = 0;
    let mut left = Vec::new();
    for id in &pack.packages {
        if others.contains(id.as_str()) || !id_ok(id) {
            continue;
        }
        let place = folder.join(id);
        if !place.is_dir() {
            continue;
        }
        match std::fs::remove_dir_all(&place) {
            Ok(()) => removed += 1,
            Err(error) => {
                log::warn!("library: the package {id} of {slug} could not be removed: {error}");
                left.push(id.clone());
            }
        }
    }
    if !left.is_empty() {
        kept.packs.insert(
            slug.to_owned(),
            KeptPack {
                packages: left,
                ..pack
            },
        );
    }
    write_whole(
        &root.join("effects.json"),
        &serde_json::to_vec_pretty(&kept).unwrap_or_default(),
    )
    .map_err(|error| format!("what is kept could not be noted down: {error}"))?;
    Ok(removed)
}

/// Takes a pack document a person picked by hand - the file the Hub
/// serves for a pack - and writes its packages into the folder, as a sync
/// would. A pack of the same slug already here is replaced: what its
/// newer version leaves out goes, and what it adds arrives. Returns the
/// pack's slug and how many packages were written.
pub fn install_document(dirs: &AppDirs, bytes: &[u8]) -> Result<(String, usize), String> {
    let pack: Pack = serde_json::from_slice(bytes)
        .map_err(|error| format!("its document could not be read: {error}"))?;
    if !slug_ok(&pack.slug) {
        return Err("it does not say which pack it is: a pack's document has a slug".to_owned());
    }
    if pack.version.is_empty() {
        return Err("it does not say which version it is".to_owned());
    }
    let (_, packages) = read_pack(bytes)?;
    let root = dirs.packs();
    let folder = root.join("effects");
    let staging = root.join("staging");
    let mut kept = kept(&root);
    let before = kept.packs.remove(&pack.slug).unwrap_or_default();
    let others: HashSet<&str> = kept
        .packs
        .values()
        .flat_map(|other| other.packages.iter().map(String::as_str))
        .collect();
    let mut own = Vec::new();
    for (id, files) in &packages {
        if others.contains(id.as_str()) {
            log::warn!(
                "library: the package {id} of {} belongs to another pack; it stays that one's",
                pack.slug
            );
            continue;
        }
        match write_package(&folder, &staging, id, files) {
            Ok(_) => own.push(id.clone()),
            Err(why) => log::warn!(
                "library: the package {id} of {} was not written: {why}",
                pack.slug
            ),
        }
    }
    let _ = std::fs::remove_dir_all(&staging);
    if own.is_empty() {
        return Err("none of its packages could be written".to_owned());
    }
    for gone in before.packages.iter().filter(|id| !own.contains(*id)) {
        if !others.contains(gone.as_str()) && id_ok(gone) {
            let _ = std::fs::remove_dir_all(folder.join(gone));
        }
    }
    kept.packs.insert(
        pack.slug.clone(),
        KeptPack {
            version: pack.version,
            name: pack.name,
            build: env!("CARGO_PKG_VERSION").to_owned(),
            packages: own.clone(),
        },
    );
    write_whole(
        &root.join("effects.json"),
        &serde_json::to_vec_pretty(&kept).unwrap_or_default(),
    )
    .map_err(|error| format!("what was taken could not be noted down: {error}"))?;
    Ok((pack.slug, own.len()))
}

/// What `effects.json` under `root` says is kept; empty when it cannot be
/// read, which is what a folder nothing was synced into looks like.
fn kept(root: &Path) -> Kept {
    std::fs::read(root.join("effects.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

/// The bytes the files in `folder` take: a package's files sit flat in
/// its folder, so one level is all there is to count.
fn folder_bytes(folder: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return 0;
    };
    entries
        .filter_map(Result::ok)
        .filter_map(|entry| entry.metadata().ok())
        .filter(|meta| meta.is_file())
        .map(|meta| meta.len())
        .sum()
}

/// A slug as a name: "concat-library" is "Concat Library", for a pack
/// whose note was written before the document's name was kept.
fn title(slug: &str) -> String {
    slug.split('-')
        .map(|word| {
            let mut chars = word.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// The effect packs the Hub lists, in its order.
fn list(hub: &Hub) -> Result<Vec<Listed>, String> {
    #[derive(Deserialize)]
    struct List {
        items: Vec<Listed>,
    }
    let address = format!("{}/api/app/v1/library?kind=effect", hub.base());
    let bytes = fetch(&address, MAX_LIST_BYTES)?;
    let list: List = serde_json::from_slice(&bytes)
        .map_err(|error| format!("the library's list could not be read: {error}"))?;
    Ok(list.items)
}

/// The body at `address`, refused past `most` bytes.
fn fetch(address: &str, most: u64) -> Result<Vec<u8>, String> {
    use std::io::Read;
    let agent = crate::account::agent();
    let response = crate::net::get(address, CONNECT, READ, Trust::System, &|request| {
        request.set("User-Agent", &agent)
    })
    .map_err(|failure| format!("{}: {failure}", failure.cause.describe()))?;
    let mut bytes = Vec::new();
    response
        .into_reader()
        .take(most + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("the answer stopped part way: {error}"))?;
    if bytes.len() as u64 > most {
        return Err(format!("the answer is over {most} bytes"));
    }
    Ok(bytes)
}

/// Takes the `listed` packs into the folder `root` (`AppDirs::packs`),
/// fetching a pack's document with `fetch` only when its version is not
/// the one kept. When two packs hold a package of one id, the pack listed
/// first has it. A pack no longer listed keeps its packages: only a newer
/// version of a pack takes any away, so an empty answer from a Hub that is
/// unwell removes nothing.
fn take(
    root: &Path,
    listed: &[Listed],
    fetch: &mut dyn FnMut(&str) -> Result<Vec<u8>, String>,
) -> Synced {
    let folder = root.join("effects");
    let staging = root.join("staging");
    let kept_path = root.join("effects.json");
    let mut kept: Kept = std::fs::read(&kept_path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    let build = env!("CARGO_PKG_VERSION");
    let mut synced = Synced {
        listed: listed.len(),
        ..Synced::default()
    };
    // The ids the packs listed before the one in hand have.
    let mut claimed: HashSet<String> = HashSet::new();
    for pack in listed {
        if !slug_ok(&pack.slug) {
            log::warn!(
                "library: a pack named {:?} is passed over: not a name a pack has",
                pack.slug
            );
            continue;
        }
        let before = kept.packs.get(&pack.slug).cloned().unwrap_or_default();
        let whole = before
            .packages
            .iter()
            .all(|id| folder.join(id).join("effect.toml").is_file());
        if before.version == pack.version && before.build == build && whole {
            claimed.extend(before.packages);
            continue;
        }
        let (name, packages) = match fetch(&pack.manifest).and_then(|bytes| read_pack(&bytes)) {
            Ok(read) => read,
            Err(why) => {
                log::warn!(
                    "library: the pack {} at version {} was not taken: {why}; what is kept stays",
                    pack.slug,
                    pack.version
                );
                claimed.extend(before.packages);
                continue;
            }
        };
        // Whose the ids in the folder are, this pack's own aside.
        let others: HashSet<&str> = kept
            .packs
            .iter()
            .filter(|(slug, _)| *slug != &pack.slug)
            .flat_map(|(_, other)| other.packages.iter().map(String::as_str))
            .collect();
        let mut own = Vec::new();
        for (id, files) in &packages {
            if claimed.contains(id) || others.contains(id.as_str()) && !before.packages.contains(id)
            {
                continue;
            }
            match write_package(&folder, &staging, id, files) {
                Ok(written) => {
                    synced.changed |= written;
                    own.push(id.clone());
                }
                Err(why) => log::warn!(
                    "library: the package {id} of the pack {} was not written: {why}",
                    pack.slug
                ),
            }
        }
        for gone in before.packages.iter().filter(|id| !own.contains(id)) {
            if !others.contains(gone.as_str()) && id_ok(gone) {
                let _ = std::fs::remove_dir_all(folder.join(gone));
                synced.changed = true;
            }
        }
        log::info!(
            "library: the pack {} is at version {}: {} of its {} packages kept here",
            pack.slug,
            pack.version,
            own.len(),
            packages.len()
        );
        claimed.extend(own.iter().cloned());
        kept.packs.insert(
            pack.slug.clone(),
            KeptPack {
                version: pack.version.clone(),
                name,
                build: build.to_owned(),
                packages: own,
            },
        );
        synced.taken += 1;
        // After each pack, so a sync cut short keeps what it finished.
        if let Err(error) = write_whole(
            &kept_path,
            &serde_json::to_vec_pretty(&kept).unwrap_or_default(),
        ) {
            log::warn!("library: what was taken could not be noted down: {error}");
        }
    }
    let _ = std::fs::remove_dir_all(&staging);
    synced
}

/// A package's id and its files, each a path and the digest it was
/// checked against.
type PackageFiles = (String, Vec<(String, String)>);

/// A pack's document as its name and its packages, each an id and its
/// files, in the document's order. A package that breaks a rule - a name
/// that is not one, a file that does not match its digest, a manifest that
/// is not this package's or that this build cannot read - is left out and
/// logged; the rest of the pack stands. An error is a document that is no
/// pack.
fn read_pack(bytes: &[u8]) -> Result<(String, Vec<PackageFiles>), String> {
    let pack: Pack = serde_json::from_slice(bytes)
        .map_err(|error| format!("its document could not be read: {error}"))?;
    if pack.format != FORMAT {
        return Err(format!(
            "its format is {}, and this build reads {FORMAT}",
            pack.format
        ));
    }
    if pack.packages.len() > MAX_PACKAGES {
        return Err(format!("it holds over {MAX_PACKAGES} packages"));
    }
    let name = pack.name;
    let mut seen = BTreeSet::new();
    let mut packages = Vec::new();
    for packed in pack.packages {
        let id = packed.id.clone();
        match read_package(packed) {
            Ok(files) if seen.insert(id.clone()) => packages.push((id, files)),
            Ok(_) => {
                log::warn!("library: the package {id} is in its pack twice; the first is kept")
            }
            Err(why) => log::warn!("library: the package {id:?} is left out: {why}"),
        }
    }
    if packages.is_empty() {
        return Err("none of its packages could be kept".to_owned());
    }
    Ok((name, packages))
}

fn read_package(packed: Packed) -> Result<Vec<(String, String)>, String> {
    use sha2::{Digest, Sha256};
    if !id_ok(&packed.id) {
        return Err("not an id a package has".to_owned());
    }
    if packed.files.is_empty() || packed.files.len() > MAX_FILES {
        return Err(format!("it has {} files", packed.files.len()));
    }
    let mut total = 0;
    let mut names = BTreeSet::new();
    let mut files = Vec::new();
    for file in packed.files {
        if !file_ok(&file.path) {
            return Err(format!(
                "{:?} is not a name a package's file has",
                file.path
            ));
        }
        if !names.insert(file.path.clone()) {
            return Err(format!("{} is there twice", file.path));
        }
        if file.text.len() > MAX_FILE_BYTES {
            return Err(format!("{} is over {MAX_FILE_BYTES} bytes", file.path));
        }
        total += file.text.len();
        let digest: String = Sha256::digest(file.text.as_bytes())
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        if !digest.eq_ignore_ascii_case(&file.sha256) {
            return Err(format!("{} is not the file its digest names", file.path));
        }
        files.push((file.path, file.text));
    }
    if total > MAX_PACKAGE_BYTES {
        return Err(format!("it is over {MAX_PACKAGE_BYTES} bytes"));
    }
    let Some((_, manifest)) = files.iter().find(|(path, _)| path == "effect.toml") else {
        return Err("it has no effect.toml".to_owned());
    };
    // The folder is named by the id the pack gives; the catalogue goes by
    // the manifest's. One that says another, or that this build cannot
    // read, would be a folder that fails at every start.
    let manifest = concat_effects::Manifest::parse(manifest)
        .map_err(|error| format!("its manifest does not read: {error}"))?;
    if manifest.effect.id != packed.id {
        return Err(format!("its manifest is {}'s", manifest.effect.id));
    }
    Ok(files)
}

/// Writes a package's files as `folder/<id>`, whole or not at all: into
/// `staging` first, then moved into place, so the catalogue never reads
/// half of one. Returns whether anything changed; a folder that already
/// holds exactly these files is left as it is, dates and all.
fn write_package(
    folder: &Path,
    staging: &Path,
    id: &str,
    files: &[(String, String)],
) -> Result<bool, String> {
    let said = |error: std::io::Error| error.to_string();
    let place = folder.join(id);
    if same(&place, files) {
        return Ok(false);
    }
    let staged = staging.join(id);
    let _ = std::fs::remove_dir_all(&staged);
    std::fs::create_dir_all(&staged).map_err(said)?;
    for (name, text) in files {
        write_whole(&staged.join(name), text.as_bytes()).map_err(said)?;
    }
    std::fs::create_dir_all(folder).map_err(said)?;
    if place.exists() {
        std::fs::remove_dir_all(&place).map_err(said)?;
    }
    std::fs::rename(&staged, &place).map_err(said)?;
    Ok(true)
}

/// Whether `place` holds exactly `files`.
fn same(place: &Path, files: &[(String, String)]) -> bool {
    let Ok(entries) = std::fs::read_dir(place) else {
        return false;
    };
    if entries.count() != files.len() {
        return false;
    }
    files.iter().all(|(name, text)| {
        std::fs::read(place.join(name)).is_ok_and(|bytes| bytes == text.as_bytes())
    })
}

fn write_whole(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut file = std::fs::File::create(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

/// Words of lowercase letters and digits joined by single hyphens.
fn words(text: &str) -> bool {
    !text.is_empty()
        && text.split('-').all(|word| {
            !word.is_empty()
                && word
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
        })
}

/// A name Windows keeps for a device, which no folder or file can take
/// there whatever follows its first dot.
fn device(stem: &str) -> bool {
    matches!(stem, "con" | "prn" | "aux" | "nul")
        || (stem.len() == 4
            && (stem.starts_with("com") || stem.starts_with("lpt"))
            && stem.as_bytes()[3].is_ascii_digit())
}

fn slug_ok(slug: &str) -> bool {
    slug.len() <= 60 && words(slug)
}

/// `author.name`, as a package's manifest has it: at least two parts
/// joined by dots, each of them [`words`]. It becomes a folder's name, so
/// nothing that could leave the folder or name a device is one.
fn id_ok(id: &str) -> bool {
    let mut parts = id.split('.');
    let first = parts.clone().next().unwrap_or_default();
    id.len() <= 80 && id.contains('.') && !device(first) && parts.all(words)
}

/// A bare file name a package may hold: lowercase letters, digits, dots,
/// hyphens and underscores, ending in one of the three kinds of text a
/// package is made of.
fn file_ok(name: &str) -> bool {
    let kind = [".toml", ".wgsl", ".cube"]
        .iter()
        .any(|end| name.ends_with(end));
    let plain = name.bytes().all(|byte| {
        byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'.' | b'-' | b'_')
    });
    let stem = name.split('.').next().unwrap_or_default();
    kind && plain
        && name.len() <= 64
        && name.as_bytes()[0].is_ascii_alphanumeric()
        && !name.contains("..")
        && !device(stem)
}

/// The library packages whose shaders have passed the window's trial, so
/// each is tried once and not at every start: a line each in `trials`
/// beside the folder, the digest of the package's files and of the build
/// that tried them. A package that changes, or a new build, is tried again.
pub struct Trials {
    path: PathBuf,
    passed: HashSet<String>,
    added: bool,
}

impl Trials {
    /// The trials remembered under `dirs`; none when the file is not there.
    pub fn open(dirs: &AppDirs) -> Trials {
        let path = dirs.packs().join("trials");
        let passed = std::fs::read_to_string(&path)
            .map(|text| text.lines().map(str::to_owned).collect())
            .unwrap_or_default();
        Trials {
            path,
            passed,
            added: false,
        }
    }

    /// Whether the package in `folder`, as it is now, passed before.
    pub fn passed(&self, folder: &Path) -> bool {
        fingerprint(folder).is_some_and(|print| self.passed.contains(&print))
    }

    /// Notes that the package in `folder` passed.
    pub fn pass(&mut self, folder: &Path) {
        if let Some(print) = fingerprint(folder) {
            self.added |= self.passed.insert(print);
        }
    }

    /// Writes the notes down, when there are new ones.
    pub fn save(&mut self) {
        if !std::mem::take(&mut self.added) {
            return;
        }
        let mut lines: Vec<&str> = self.passed.iter().map(String::as_str).collect();
        lines.sort_unstable();
        if let Err(error) = write_whole(&self.path, (lines.join("\n") + "\n").as_bytes()) {
            log::warn!("library: the shader trials passed could not be noted down: {error}");
        }
    }
}

/// The digest of a package folder's files, names and bytes, and of this
/// build; None when the folder cannot be read.
fn fingerprint(folder: &Path) -> Option<String> {
    use sha2::{Digest, Sha256};
    let mut names: Vec<PathBuf> = std::fs::read_dir(folder)
        .ok()?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.is_file())
        .collect();
    names.sort();
    let mut digest = Sha256::new();
    digest.update(env!("CARGO_PKG_VERSION").as_bytes());
    for path in names {
        digest.update(path.file_name()?.as_encoded_bytes());
        digest.update([0]);
        digest.update(std::fs::read(&path).ok()?);
        digest.update([0]);
    }
    Some(
        digest
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const MANIFEST: &str = include_str!("../../concat-effects/packages/concat.mono/effect.toml");
    const SHADER: &str = include_str!("../../concat-effects/packages/concat.mono/effect.wgsl");

    fn digest(text: &str) -> String {
        use sha2::{Digest, Sha256};
        Sha256::digest(text.as_bytes())
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }

    /// The built-in Mono under another id: a package a pack could hold.
    fn manifest(id: &str) -> String {
        assert!(MANIFEST.contains("id = \"concat.mono\""));
        MANIFEST
            .replace("id = \"concat.mono\"", &format!("id = \"{id}\""))
            .lines()
            .filter(|line| !line.starts_with("aliases"))
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn package(id: &str) -> serde_json::Value {
        let manifest = manifest(id);
        serde_json::json!({
            "id": id,
            "kind": "filter",
            "name": "Mono",
            "category": "Mono",
            "files": [
                { "path": "effect.toml", "sha256": digest(&manifest), "text": manifest },
                { "path": "effect.wgsl", "sha256": digest(SHADER), "text": SHADER },
            ],
        })
    }

    fn pack(packages: &[serde_json::Value]) -> Vec<u8> {
        serde_json::json!({
            "format": 1,
            "slug": "concat-library",
            "name": "Concat Library",
            "version": "1",
            "licence": "LicenseRef-Concat-Library",
            "credit": "",
            "something-newer": true,
            "packages": packages,
        })
        .to_string()
        .into_bytes()
    }

    fn listed(slug: &str, version: &str) -> Listed {
        Listed {
            slug: slug.to_owned(),
            version: version.to_owned(),
            manifest: format!("https://example.test/{slug}/{version}/pack.json"),
        }
    }

    fn there(root: &Path, id: &str) -> bool {
        root.join("effects").join(id).join("effect.toml").is_file()
    }

    /// A pack's packages land in the folder, the catalogue reads them from
    /// there under the built-ins' author, and a second sync of the same
    /// list fetches nothing and changes nothing.
    #[test]
    fn a_pack_is_taken_once_and_its_packages_load() {
        let root = tempfile::tempdir().expect("a folder");
        let document = pack(&[package("concat.pack-one"), package("concat.pack-two")]);
        let list = [listed("concat-library", "1")];
        let mut fetched = 0;
        let synced = take(root.path(), &list, &mut |_| {
            fetched += 1;
            Ok(document.clone())
        });
        assert_eq!((synced.changed, synced.taken, fetched), (true, 1, 1));
        assert!(there(root.path(), "concat.pack-one") && there(root.path(), "concat.pack-two"));
        assert!(
            !root.path().join("staging").exists(),
            "nothing left half way"
        );

        let mut catalogue = concat_effects::Catalogue::default();
        let errors = catalogue.load_library(&root.path().join("effects"));
        assert!(errors.is_empty(), "{errors:?}");
        let loaded = catalogue.get("concat.pack-one").expect("loaded");
        assert!(loaded.library && loaded.folder.is_some());

        let again = take(root.path(), &list, &mut |_| panic!("nothing to fetch"));
        assert_eq!((again.changed, again.taken), (false, 0));
    }

    /// A newer version replaces the pack: what it leaves out goes, what it
    /// keeps stays, what it adds arrives.
    #[test]
    fn a_newer_version_takes_away_what_it_leaves_out() {
        let root = tempfile::tempdir().expect("a folder");
        let first = pack(&[package("concat.stays"), package("concat.goes")]);
        take(root.path(), &[listed("concat-library", "1")], &mut |_| {
            Ok(first.clone())
        });
        let second = pack(&[package("concat.stays"), package("concat.comes")]);
        let synced = take(root.path(), &[listed("concat-library", "2")], &mut |_| {
            Ok(second.clone())
        });
        assert!(synced.changed);
        assert!(there(root.path(), "concat.stays") && there(root.path(), "concat.comes"));
        assert!(!there(root.path(), "concat.goes"));
    }

    /// A Hub that is unwell removes nothing: a pack that is no longer
    /// listed keeps its packages, and one whose document does not arrive
    /// or does not read stays at the version kept.
    #[test]
    fn nothing_is_lost_to_a_list_that_is_empty_or_a_pack_that_fails() {
        let root = tempfile::tempdir().expect("a folder");
        let document = pack(&[package("concat.kept")]);
        take(root.path(), &[listed("concat-library", "1")], &mut |_| {
            Ok(document.clone())
        });

        let emptied = take(root.path(), &[], &mut |_| panic!("nothing to fetch"));
        assert!(!emptied.changed && there(root.path(), "concat.kept"));

        let list = [listed("concat-library", "2")];
        let failed = take(root.path(), &list, &mut |_| Err("no answer".to_owned()));
        assert!(!failed.changed && there(root.path(), "concat.kept"));
        let garbled = take(root.path(), &list, &mut |_| Ok(b"<html>".to_vec()));
        assert!(!garbled.changed && there(root.path(), "concat.kept"));
        let later = take(root.path(), &list, &mut |_| {
            Ok(br#"{"format":2,"packages":[]}"#.to_vec())
        });
        assert!(!later.changed && there(root.path(), "concat.kept"));
    }

    /// A package that breaks a rule is left out and the rest of its pack
    /// is kept: a file that is not the one its digest names, an id or a
    /// file name that would leave the folder, a manifest that is another
    /// package's.
    #[test]
    fn a_package_that_breaks_a_rule_is_left_out_alone() {
        let root = tempfile::tempdir().expect("a folder");
        let mut swapped = package("concat.swapped");
        swapped["files"][1]["text"] = "fn main() {}".into();
        let mut escaping = package("concat.escaping");
        escaping["id"] = "../concat.escaping".into();
        let mut nested = package("concat.nested");
        nested["files"][1]["path"] = "../effect.wgsl".into();
        let mut borrowed = package("concat.borrowed");
        borrowed["id"] = "concat.not-its-own".into();
        let mut bare = package("concat.bare");
        bare["files"].as_array_mut().expect("files").remove(0);
        let document = pack(&[
            swapped,
            escaping,
            nested,
            borrowed,
            bare,
            package("concat.good"),
        ]);
        let synced = take(root.path(), &[listed("concat-library", "1")], &mut |_| {
            Ok(document.clone())
        });
        assert!(synced.changed);
        let kept: Vec<String> = std::fs::read_dir(root.path().join("effects"))
            .expect("the folder")
            .map(|entry| {
                entry
                    .expect("an entry")
                    .file_name()
                    .into_string()
                    .expect("a name")
            })
            .collect();
        assert_eq!(kept, ["concat.good"]);
        assert!(!root.path().join("concat.escaping").exists());
    }

    /// When two packs hold one id, the pack listed first has it, and the
    /// other pack's later version does not take it away.
    #[test]
    fn the_pack_listed_first_has_an_id_two_packs_hold() {
        let root = tempfile::tempdir().expect("a folder");
        let first = pack(&[package("concat.shared"), package("concat.first")]);
        let second = pack(&[package("concat.shared"), package("concat.second")]);
        let list = [listed("first", "1"), listed("second", "1")];
        take(root.path(), &list, &mut |address| {
            Ok(if address.contains("/first/") {
                first.clone()
            } else {
                second.clone()
            })
        });
        assert!(there(root.path(), "concat.shared"));
        // The second pack moves on without the shared package.
        let moved = pack(&[package("concat.second")]);
        let list = [listed("first", "1"), listed("second", "2")];
        take(root.path(), &list, &mut |_| Ok(moved.clone()));
        assert!(
            there(root.path(), "concat.shared"),
            "the first pack's still"
        );
        assert!(there(root.path(), "concat.first") && there(root.path(), "concat.second"));
    }

    /// A package folder that went missing is put back, and a pack taken by
    /// another build is taken again.
    #[test]
    fn a_missing_folder_or_another_build_takes_the_pack_again() {
        let root = tempfile::tempdir().expect("a folder");
        let document = pack(&[package("concat.kept")]);
        let list = [listed("concat-library", "1")];
        take(root.path(), &list, &mut |_| Ok(document.clone()));

        std::fs::remove_dir_all(root.path().join("effects/concat.kept")).expect("removed");
        let restored = take(root.path(), &list, &mut |_| Ok(document.clone()));
        assert!(restored.changed && there(root.path(), "concat.kept"));

        let noted = root.path().join("effects.json");
        let text = std::fs::read_to_string(&noted).expect("the note");
        let older = text.replace(env!("CARGO_PKG_VERSION"), "0.0.1");
        assert_ne!(text, older);
        std::fs::write(&noted, older).expect("written");
        let mut fetched = 0;
        let again = take(root.path(), &list, &mut |_| {
            fetched += 1;
            Ok(document.clone())
        });
        assert_eq!(
            (fetched, again.changed),
            (1, false),
            "fetched, and the same files"
        );
    }

    #[test]
    fn names_that_could_leave_the_folder_are_not_names() {
        for id in ["concat.neon-edge", "studio.a.b", "a1.b2"] {
            assert!(id_ok(id), "{id}");
        }
        for id in [
            "", "concat", "../x.y", "a/b.c", "a\\b.c", "a..b", ".a.b", "a.b.", "A.b", "a.b c",
            "con.x", "com1.x", "a.-b", "a.b--c",
        ] {
            assert!(!id_ok(id), "{id}");
        }
        for name in ["effect.toml", "effect.wgsl", "look_33.cube", "a-b.toml"] {
            assert!(file_ok(name), "{name}");
        }
        for name in [
            "",
            ".toml",
            "effect.exe",
            "../effect.toml",
            "a/effect.toml",
            "a\\effect.toml",
            "effect..toml",
            "Effect.toml",
            "nul.toml",
            "effect.toml ",
        ] {
            assert!(!file_ok(name), "{name}");
        }
    }

    /// A trial passed is remembered for the package as it is, and not for
    /// the same package once a file of it changes.
    #[test]
    fn a_trial_is_remembered_until_the_package_changes() {
        let root = tempfile::tempdir().expect("a folder");
        let dirs = AppDirs::under(root.path());
        let folder = root.path().join("packs/effects/concat.tried");
        std::fs::create_dir_all(&folder).expect("made");
        std::fs::write(folder.join("effect.wgsl"), "one").expect("written");
        let mut trials = Trials::open(&dirs);
        assert!(!trials.passed(&folder));
        trials.pass(&folder);
        trials.save();
        let reopened = Trials::open(&dirs);
        assert!(reopened.passed(&folder));
        std::fs::write(folder.join("effect.wgsl"), "two").expect("written");
        assert!(!reopened.passed(&folder));
    }

    /// The add-ons page lists what a sync kept, with the name its
    /// document gave it, and a removal takes its packages and its note
    /// away - a pack of the same slug then being one that is not here.
    #[test]
    fn installed_lists_what_is_kept_and_remove_takes_it_away() {
        let root = tempfile::tempdir().expect("a folder");
        let dirs = AppDirs::under(root.path());
        let document = pack(&[package("concat.one"), package("concat.two")]);
        take(&dirs.packs(), &[listed("concat-library", "1")], &mut |_| {
            Ok(document.clone())
        });

        let kept = installed(&dirs);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].slug, "concat-library");
        assert_eq!(kept[0].name, "Concat Library");
        assert_eq!(kept[0].version, "1");
        assert_eq!(kept[0].packages, 2);
        assert!(kept[0].bytes > 0, "the packages take room on disk");

        assert_eq!(remove(&dirs, "concat-library").expect("removed"), 2);
        assert!(!there(&dirs.packs(), "concat.one") && !there(&dirs.packs(), "concat.two"));
        assert!(installed(&dirs).is_empty());
        assert!(
            remove(&dirs, "concat-library").is_err(),
            "a pack that is not here cannot be removed"
        );
    }

    /// A removal takes that pack's packages and leaves another pack's
    /// alone: the note beside the folder still lists the one that stayed.
    #[test]
    fn remove_takes_only_its_own_pack() {
        let root = tempfile::tempdir().expect("a folder");
        let dirs = AppDirs::under(root.path());
        let first = pack(&[package("concat.one")]);
        let second = pack(&[package("concat.two")]);
        take(
            &dirs.packs(),
            &[listed("first", "1"), listed("second", "1")],
            &mut |address| {
                Ok(if address.contains("/first/") {
                    first.clone()
                } else {
                    second.clone()
                })
            },
        );
        assert_eq!(remove(&dirs, "first").expect("removed"), 1);
        assert!(!there(&dirs.packs(), "concat.one"));
        assert!(there(&dirs.packs(), "concat.two"));
        let left = installed(&dirs);
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].slug, "second");
    }

    /// A pack document picked by hand goes in as a sync's would, and one
    /// that is not a pack is refused without writing anything.
    #[test]
    fn a_picked_document_installs_like_a_sync() {
        let root = tempfile::tempdir().expect("a folder");
        let dirs = AppDirs::under(root.path());
        let document = pack(&[package("concat.picked")]);
        let (slug, count) = install_document(&dirs, &document).expect("installed");
        assert_eq!((slug.as_str(), count), ("concat-library", 1));
        assert!(there(&dirs.packs(), "concat.picked"));
        assert_eq!(installed(&dirs)[0].packages, 1);

        assert!(install_document(&dirs, b"<html>").is_err());
        let no_slug = serde_json::json!({ "format": 1, "packages": [] }).to_string();
        assert!(
            install_document(&dirs, no_slug.as_bytes()).is_err(),
            "a document with no slug names no pack"
        );
    }
}
