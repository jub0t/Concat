// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! The library's packs: effect packages beyond the ones that ship with
//! the app, fetched from the Hub and kept on this computer.
//!
//! The Hub hands out a signed index of its packs ([`index`]), and each
//! pack is one document that carries its packages whole - a manifest and
//! a shader are small text, so there is nothing to fetch per effect.
//! [`sync`] asks for the index, takes from it only what its signatures
//! cover, fetches every pack whose version is not the one kept, holds the
//! document to the digest the index gives and each file to the digest
//! beside it, and writes the packages into [`effects`], a folder each,
//! where the catalogue reads them beside the user's own
//! (`Catalogue::install`). What was fetched once is there with no
//! connection, and a Hub that does not answer leaves it as it is: nothing
//! here is needed to edit.
//!
//! Not every app takes a new version of a pack at once. The index offers
//! a version to a share of apps, and each app is in one of a hundred
//! buckets for good ([`Kept::bucket`]): a version that turns out wrong is
//! withdrawn having reached a few, and those few go back to the one
//! before at their next start. A package that must not run at all is
//! named in the index as recalled ([`recalled`]), and is then drawn by no
//! process, whether its copy came from a pack, with the app or in a
//! project.
//!
//! A pack is not trusted for being signed. Its packages are read by the
//! same loader a package dropped in by hand is, and the window runs each
//! shader's trial before it offers it; [`Trials`] remembers the ones that
//! passed, so a library of hundreds is not tried again at every start.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::account::Hub;
use crate::dirs::AppDirs;
use crate::net::Trust;

pub mod index;

pub use concat_effects::Recall;

/// The pack format this build reads; a pack of a later one is passed over.
const FORMAT: u32 = index::PACK_FORMAT;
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

/// One pack at the version this app takes, as the index gives it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listed {
    /// The pack's name for good.
    pub slug: String,
    /// Changes when its contents do.
    pub version: String,
    /// Where its document is.
    pub manifest: String,
    /// The SHA-256 of that document, in hex.
    pub sha256: String,
    /// The document's length.
    pub bytes: u64,
}

/// A pack's document: what of it this build reads.
#[derive(Deserialize)]
struct Pack {
    format: u32,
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

/// What is kept: `effects.json` beside the folder.
#[derive(Default, Serialize, Deserialize)]
struct Kept {
    #[serde(default)]
    packs: BTreeMap<String, KeptPack>,
    /// The highest serial of an index taken, and of its keys: an envelope
    /// below either is an old one handed out again, and is refused.
    #[serde(default)]
    index_serial: u64,
    #[serde(default)]
    keys_serial: u64,
    /// The packages the newest index taken says are recalled.
    #[serde(default)]
    recalled: Vec<Recall>,
    /// Which of a hundred this app is, drawn once and kept: what decides
    /// whether a version offered to a share of apps is offered to it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    bucket: Option<u8>,
}

impl Kept {
    fn read(root: &Path) -> Kept {
        std::fs::read(root.join("effects.json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    fn write(&self, root: &Path) {
        if let Err(error) = write_whole(
            &root.join("effects.json"),
            &serde_json::to_vec_pretty(self).unwrap_or_default(),
        ) {
            log::warn!("library: what was taken could not be noted down: {error}");
        }
    }

    /// This app's bucket, drawn the first time it is asked for.
    fn bucket(&mut self) -> u8 {
        *self.bucket.get_or_insert_with(|| {
            use std::hash::{BuildHasher, Hasher};
            // A hasher keyed at random by the standard library: as good a
            // draw as a bucket needs, with nothing new to depend on.
            let drawn = std::collections::hash_map::RandomState::new()
                .build_hasher()
                .finish();
            (drawn % 100) as u8
        })
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct KeptPack {
    version: String,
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

/// The packages the newest index this app has taken says are recalled:
/// what every process that reads the catalogue leaves out of it
/// (`Catalogue::install`). Empty before any index was taken.
pub fn recalled(dirs: &AppDirs) -> Vec<Recall> {
    Kept::read(&dirs.packs()).recalled
}

/// Brings [`effects`] level with the index `hub` hands out. An error is
/// the index not arriving, not standing, or being older than one already
/// taken; a pack that will not arrive, or will not read, is logged and
/// waits for the next sync with the version kept still in place.
pub fn sync(hub: &Hub, dirs: &AppDirs) -> Result<Synced, String> {
    let address = format!("{}/api/app/v1/library/effects", hub.base());
    let envelope = fetch(&address, MAX_LIST_BYTES)?;
    let plain = hub.base().starts_with("http://");
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    bring_level(&dirs.packs(), &envelope, index::ROOTS, now, &mut |pack| {
        let address = &pack.manifest;
        if !(address.starts_with("https://") || plain && address.starts_with("http://")) {
            return Err(format!(
                "{address} is not an address a pack is fetched from"
            ));
        }
        fetch(address, MAX_PACK_BYTES.min(pack.bytes))
    })
}

/// [`sync`], from the envelope on: what it is once the index has arrived.
fn bring_level(
    root: &Path,
    envelope: &[u8],
    roots: &[&str],
    now: u64,
    fetch: &mut dyn FnMut(&Listed) -> Result<Vec<u8>, String>,
) -> Result<Synced, String> {
    let verified = index::verify(envelope, roots)?;
    let mut kept = Kept::read(root);
    if verified.keys_serial < kept.keys_serial {
        return Err(format!(
            "its keys are number {}, and number {} was taken before",
            verified.keys_serial, kept.keys_serial
        ));
    }
    let found = verified.index;
    if found.serial < kept.index_serial {
        return Err(format!(
            "it is index number {}, and number {} was taken before",
            found.serial, kept.index_serial
        ));
    }
    let bucket = kept.bucket();
    // What is recalled holds whatever else comes of this sync, and so is
    // noted down before a pack is asked for.
    let recalls_changed = kept.recalled != found.recalled;
    kept.keys_serial = verified.keys_serial;
    kept.index_serial = found.serial;
    kept.recalled = found.recalled.clone();
    kept.write(root);

    let listed: Vec<Listed> = if now > found.expires {
        log::warn!(
            "library: index number {} ran out; nothing new is taken from it",
            found.serial
        );
        Vec::new()
    } else {
        found
            .packs
            .iter()
            .filter_map(|pack| {
                let offered = pack.offered(bucket)?;
                Some(Listed {
                    slug: pack.slug.clone(),
                    version: offered.version.clone(),
                    manifest: offered.manifest.clone(),
                    sha256: offered.sha256.clone(),
                    bytes: offered.bytes,
                })
            })
            .collect()
    };
    let mut synced = take(root, &listed, &mut |pack| {
        use sha2::{Digest, Sha256};
        let bytes = fetch(pack)?;
        let digest: String = Sha256::digest(&bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        if bytes.len() as u64 != pack.bytes || !digest.eq_ignore_ascii_case(&pack.sha256) {
            return Err("it is not the document the index names".to_owned());
        }
        Ok(bytes)
    });
    synced.listed = found.packs.len();
    synced.changed |= recalls_changed;
    Ok(synced)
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
    fetch: &mut dyn FnMut(&Listed) -> Result<Vec<u8>, String>,
) -> Synced {
    let folder = root.join("effects");
    let staging = root.join("staging");
    let mut kept = Kept::read(root);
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
        let packages = match fetch(pack).and_then(|bytes| read_pack(&bytes)) {
            Ok(packages) => packages,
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
                build: build.to_owned(),
                packages: own,
            },
        );
        synced.taken += 1;
        // After each pack, so a sync cut short keeps what it finished.
        kept.write(root);
    }
    let _ = std::fs::remove_dir_all(&staging);
    synced
}

/// A package out of a pack: its id, and its files by name and text.
type Unpacked = (String, Vec<(String, String)>);

/// A pack's document as its packages, each an id and its files, in the
/// document's order. A package that breaks a rule - a name that is not
/// one, a file that does not match its digest, a manifest that is not this
/// package's or that this build cannot read - is left out and logged; the
/// rest of the pack stands. An error is a document that is no pack.
fn read_pack(bytes: &[u8]) -> Result<Vec<Unpacked>, String> {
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
    Ok(packages)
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
pub(crate) fn fingerprint(folder: &Path) -> Option<String> {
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
            sha256: String::new(),
            bytes: 0,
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
        let errors = catalogue.load_library(&root.path().join("effects"), &[], &mut Vec::new());
        assert!(errors.is_empty(), "{errors:?}");
        let loaded = catalogue.get("concat.pack-one").expect("loaded");
        assert!(loaded.library && loaded.folder.is_some());

        let again = take(root.path(), &list, &mut |_| panic!("nothing to fetch"));
        assert_eq!((again.changed, again.taken), (false, 0));
    }

    /// An index entry for `document` as version `version`, offered to
    /// `share` in a hundred apps.
    fn offer(version: &str, share: u8, document: &[u8]) -> serde_json::Value {
        serde_json::json!({
            "version": version,
            "share": share,
            "needs": { "pack": 1, "package": concat_effects::FORMAT, "abilities": [] },
            "manifest": format!("https://example.test/{version}/pack.json"),
            "sha256": digest(std::str::from_utf8(document).expect("text")),
            "bytes": document.len(),
        })
    }

    /// A signed index arrives, its pack is taken and what it recalls is
    /// kept; the index before it, handed out again, is refused and takes
    /// nothing away; and an index that has run out still says what is
    /// recalled, and offers nothing.
    #[test]
    fn a_signed_index_brings_the_folder_level() {
        use index::tests::{envelope, index as indexed, key, public};
        let root = tempfile::tempdir().expect("a folder");
        let (master, working) = (key(1), key(2));
        let roots = [public(&master)];
        let roots: Vec<&str> = roots.iter().map(String::as_str).collect();
        let one = pack(&[package("concat.pack-one")]);
        let two = pack(&[package("concat.pack-one"), package("concat.pack-two")]);

        let first = envelope(
            &master,
            &working,
            1,
            &indexed(
                4,
                serde_json::json!([{ "slug": "concat-library", "versions": [offer("1", 100, &one)] }]),
            ),
        );
        let synced = bring_level(root.path(), &first, &roots, 10, &mut |_| Ok(one.clone()))
            .expect("it stands");
        assert_eq!((synced.listed, synced.taken, synced.changed), (1, 1, true));
        assert!(there(root.path(), "concat.pack-one"));
        let kept = Kept::read(root.path());
        assert_eq!((kept.index_serial, kept.keys_serial), (4, 1));
        assert!(
            kept.recalled
                .iter()
                .any(|recall| recall.names("concat.gone", 1))
        );
        assert!(kept.bucket.is_some_and(|bucket| bucket < 100));

        // A document that is not the one the index names is not a pack.
        let second = envelope(
            &master,
            &working,
            1,
            &indexed(
                5,
                serde_json::json!([{ "slug": "concat-library", "versions": [offer("2", 100, &two)] }]),
            ),
        );
        let wrong = bring_level(root.path(), &second, &roots, 10, &mut |_| Ok(one.clone()))
            .expect("the index stands");
        assert_eq!(wrong.taken, 0);
        assert!(!there(root.path(), "concat.pack-two"));
        let right = bring_level(root.path(), &second, &roots, 10, &mut |_| Ok(two.clone()))
            .expect("the index stands");
        assert_eq!(right.taken, 1);
        assert!(there(root.path(), "concat.pack-two"));

        // The earlier index, handed out again.
        let old = bring_level(root.path(), &first, &roots, 10, &mut |_| {
            panic!("nothing asked")
        });
        assert!(old.is_err_and(|why| why.contains("taken before")));
        assert!(there(root.path(), "concat.pack-two"));

        // Keys by anyone else.
        let forged = envelope(&key(7), &working, 9, &indexed(9, serde_json::json!([])));
        assert!(
            bring_level(root.path(), &forged, &roots, 10, &mut |_| panic!(
                "nothing asked"
            ))
            .is_err()
        );
        assert_eq!(Kept::read(root.path()).index_serial, 5);

        // Past its date: nothing new, nothing lost.
        let three = pack(&[package("concat.pack-three")]);
        let mut late = indexed(
            6,
            serde_json::json!([{ "slug": "concat-library", "versions": [offer("3", 100, &three)] }]),
        );
        late["expires"] = 5.into();
        late["recalled"] = serde_json::json!([{ "id": "concat.pack-one" }]);
        let late = envelope(&master, &working, 1, &late);
        let ran_out = bring_level(root.path(), &late, &roots, 10, &mut |_| {
            panic!("nothing asked")
        })
        .expect("the index stands");
        assert_eq!((ran_out.taken, ran_out.changed), (0, true));
        assert!(there(root.path(), "concat.pack-two"));
        let kept = Kept::read(root.path());
        assert_eq!(kept.index_serial, 6);
        assert!(
            kept.recalled
                .iter()
                .any(|recall| recall.names("concat.pack-one", 1))
        );
    }

    /// A version offered to a share of apps reaches an app inside the
    /// share and not one outside it, and an app that took it goes back to
    /// the version before when it is withdrawn.
    #[test]
    fn a_version_for_a_share_of_apps_is_taken_by_that_share_and_given_back() {
        use index::tests::{envelope, index as indexed, key, public};
        let (master, working) = (key(1), key(2));
        let roots = [public(&master)];
        let roots: Vec<&str> = roots.iter().map(String::as_str).collect();
        let old = pack(&[package("concat.pack-one")]);
        let new = pack(&[package("concat.pack-one"), package("concat.pack-two")]);
        let staged = envelope(
            &master,
            &working,
            1,
            &indexed(
                2,
                serde_json::json!([{ "slug": "concat-library", "versions": [offer("2", 10, &new), offer("1", 100, &old)] }]),
            ),
        );
        let withdrawn = envelope(
            &master,
            &working,
            1,
            &indexed(
                3,
                serde_json::json!([{ "slug": "concat-library", "versions": [offer("1", 100, &old)] }]),
            ),
        );
        let mut document = |pack: &Listed| {
            Ok(if pack.version == "2" {
                new.clone()
            } else {
                old.clone()
            })
        };
        for (bucket, early) in [(3_u8, true), (40, false)] {
            let root = tempfile::tempdir().expect("a folder");
            let kept = Kept {
                bucket: Some(bucket),
                ..Kept::default()
            };
            kept.write(root.path());
            bring_level(root.path(), &staged, &roots, 10, &mut document).expect("it stands");
            assert_eq!(
                there(root.path(), "concat.pack-two"),
                early,
                "bucket {bucket}"
            );
            assert!(there(root.path(), "concat.pack-one"));
            bring_level(root.path(), &withdrawn, &roots, 10, &mut document).expect("it stands");
            assert!(!there(root.path(), "concat.pack-two"), "bucket {bucket}");
            assert!(there(root.path(), "concat.pack-one"));
        }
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
            Ok(if address.manifest.contains("/first/") {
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
}
