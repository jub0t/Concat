// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! The library: effect packages and text presets beyond the ones that
//! ship with the app, listed by the Hub and taken from it one at a time.
//!
//! The Hub hands out a signed index of its packs ([`index`]), and each pack
//! is a catalogue: what is in it, by name, with the digest of each thing's
//! own document and of the picture its card shows. [`sync`] asks for the
//! index, takes from it only what its signatures cover, and keeps the
//! catalogues whose digests it gives. That is all that is fetched unasked,
//! but for the pictures ([`fetch_pictures`]) and for a later version of
//! something that is here already.
//!
//! A thing itself comes when a person asks for it ([`fetch_items`]): its
//! document, held to the digest the catalogue gives, each file in it to the
//! digest beside it, and for a text preset the font it is set in. It is
//! written into [`effects`] or [`texts`], a folder each, where it is read
//! beside the user's own (`Catalogue::install`), and is not fetched again:
//! what came once is there with no connection, for later builds of the app
//! too, and a library that no longer lists it does not take it away.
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
//! A package is not trusted for being signed. It is read by the same
//! loader a package dropped in by hand is, and the window runs each
//! shader's trial before it offers it; [`Trials`] remembers the ones that
//! passed, so a library of hundreds is not tried again at every start.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::account::Hub;
use crate::dirs::AppDirs;
use crate::net::Trust;

pub mod index;

pub use concat_effects::Recall;

/// The pack format this build reads; a pack of a later one is passed over.
const FORMAT: u32 = index::PACK_FORMAT;
/// The most an index, a catalogue, a package's document, a package, a file
/// and a picture may be, and how many packages and files: the Hub's own
/// limits, held to here as well, so an answer that is not the Hub's cannot
/// fill the disk.
const MAX_LIST_BYTES: u64 = 4 * 1024 * 1024;
const MAX_PACK_BYTES: u64 = 8 * 1024 * 1024;
const MAX_ITEM_BYTES: u64 = 8 * 1024 * 1024;
const MAX_PICTURE_BYTES: u64 = 256 * 1024;
const MAX_PACKAGE_BYTES: usize = 4 * 1024 * 1024;
const MAX_FILE_BYTES: usize = 2 * 1024 * 1024;
const MAX_FILES: usize = 8;
const MAX_PACKAGES: usize = 2000;
const MAX_FONTS: usize = 500;
const MAX_FONT_BYTES: u64 = 8 * 1024 * 1024;

const CONNECT: Duration = Duration::from_secs(15);
const READ: Duration = Duration::from_secs(60);

/// Where the packs' effect packages are kept, a folder each: the second
/// folder `Catalogue::install` reads.
pub fn effects(dirs: &AppDirs) -> PathBuf {
    dirs.packs().join("effects")
}

/// Where the packs' text presets are kept, a folder each.
pub fn texts(dirs: &AppDirs) -> PathBuf {
    dirs.packs().join("texts")
}

/// Where the fonts the packs' text presets are set in are kept.
pub fn fonts(dirs: &AppDirs) -> PathBuf {
    dirs.packs().join("fonts")
}

/// What a package is, by the file that says what it holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Effect,
    Text,
}

impl Kind {
    const ALL: [Kind; 2] = [Kind::Effect, Kind::Text];

    fn manifest(self) -> &'static str {
        match self {
            Kind::Effect => "effect.toml",
            Kind::Text => "preset.toml",
        }
    }

    fn folder(self, root: &Path) -> PathBuf {
        root.join(match self {
            Kind::Effect => "effects",
            Kind::Text => "texts",
        })
    }
}

/// Whether the package `id` is kept under `root`, whole.
fn is_kept(root: &Path, id: &str) -> bool {
    Kind::ALL
        .iter()
        .any(|kind| kind.folder(root).join(id).join(kind.manifest()).is_file())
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

/// A pack's catalogue: what of it this build reads.
#[derive(Deserialize)]
struct Pack {
    format: u32,
    packages: Vec<Packed>,
    #[serde(default)]
    fonts: Vec<PackedFont>,
}

/// A font a pack's text presets are set in: a file of the Hub's.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
struct PackedFont {
    /// Its name, which the presets go by and it is kept under.
    file: String,
    sha256: String,
    bytes: u64,
    /// Where it is on the Hub, from its root.
    path: String,
}

/// A package, as its pack's catalogue has it.
#[derive(Deserialize)]
struct Packed {
    id: String,
    kind: String,
    name: String,
    #[serde(default)]
    category: String,
    version: u32,
    #[serde(default)]
    order: Option<i64>,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    font: Option<String>,
    item: Remote,
    #[serde(default)]
    card: Option<Remote>,
}

/// A file on the Hub, named by what is in it.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
struct Remote {
    /// Where it is, from the Hub's root.
    path: String,
    sha256: String,
    bytes: u64,
}

impl Remote {
    /// Whether it is where files named `<sha256><end>` are, under the
    /// library's `shelf`: joined to the Hub's address, it can lead nowhere
    /// else.
    fn fits(&self, shelf: &str, end: &str, most: u64) -> bool {
        self.sha256.len() == 64
            && self
                .sha256
                .bytes()
                .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
            && (1..=most).contains(&self.bytes)
            && self.path
                == format!(
                    "/api/app/v1/library/doc/library/{shelf}/{}{end}",
                    self.sha256
                )
    }

    fn fetch(&self, hub: &Hub) -> Result<Vec<u8>, String> {
        fetch(&format!("{}{}", hub.base(), self.path), self.bytes)
    }

    /// `bytes`, when they are the file this names.
    fn held(&self, bytes: Vec<u8>) -> Result<Vec<u8>, String> {
        if hex_digest(&bytes) != self.sha256 {
            return Err("it is not the file its pack names".to_owned());
        }
        Ok(bytes)
    }
}

/// What a thing in the library is: the shelf it goes on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Shelf {
    /// A colour look.
    Filter,
    /// A picture effect.
    Effect,
    /// A sound effect.
    Audio,
    /// A transition.
    Transition,
    /// A look for a title.
    Text,
}

/// A thing the library lists.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    /// Its package's id.
    pub id: String,
    /// The shelf it goes on.
    pub shelf: Shelf,
    /// What its card is called.
    pub name: String,
    /// Its place on its shelf, as its own manifest will name it.
    pub category: String,
    /// Goes up when it changes.
    pub version: u32,
    /// Where it stands among the others, lowest first; `i64::MAX` when its
    /// manifest does not say.
    pub order: i64,
    /// More words a search finds it by.
    pub tags: Vec<String>,
    item: Remote,
    card: Option<Remote>,
    font: Option<PackedFont>,
}

/// A package's own document.
#[derive(Deserialize)]
struct Document {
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
    /// The packs whose catalogues are here, in the order the index has them.
    #[serde(default)]
    listed: Vec<String>,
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
    /// The packages taken, each with the digest of the document it came as.
    #[serde(default)]
    items: BTreeMap<String, String>,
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

/// Held while what is kept is read, changed and written back: two things
/// asked for at once land one after the other.
static KEEPING: Mutex<()> = Mutex::new(());

fn keeping() -> std::sync::MutexGuard<'static, ()> {
    KEEPING.lock().unwrap_or_else(|held| held.into_inner())
}

/// How a sync went.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Synced {
    /// Whether what is recalled changed, so the packages are worth reading
    /// again.
    pub changed: bool,
    /// The packs the Hub lists.
    pub listed: usize,
    /// The catalogues taken this time.
    pub taken: usize,
}

/// The packages the newest index this app has taken says are recalled:
/// what every process that reads the catalogue leaves out of it
/// (`Catalogue::install`). Empty before any index was taken.
pub fn recalled(dirs: &AppDirs) -> Vec<Recall> {
    Kept::read(&dirs.packs()).recalled
}

/// Brings the catalogues level with the index `hub` hands out. An error is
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
    let keep = keeping();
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
    drop(keep);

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
    let mut synced = Synced {
        changed: recalls_changed,
        listed: found.packs.len(),
        taken: 0,
    };
    let mut here: Vec<String> = Vec::new();
    for pack in &listed {
        match document(root, pack, fetch) {
            Ok(came) => synced.taken += usize::from(came),
            Err(why) => {
                log::warn!(
                    "library: the pack {} at version {} was not taken: {why}; what is kept stays",
                    pack.slug,
                    pack.version
                );
                if !place(root, &pack.slug).is_file() {
                    continue;
                }
            }
        }
        here.push(pack.slug.clone());
    }
    // An index that offers nothing, from a Hub that is unwell or past its
    // date, leaves the catalogues there are.
    if !here.is_empty() {
        let _keep = keeping();
        let mut kept = Kept::read(root);
        kept.listed = here;
        kept.write(root);
    }
    Ok(synced)
}

/// Where the catalogue of the pack `slug` is kept.
fn place(root: &Path, slug: &str) -> PathBuf {
    root.join("documents").join(format!("{slug}.json"))
}

/// Sees that the catalogue kept of a pack is the one the index names: when
/// it is not, it is fetched, held to that name, read once to know it can
/// be, and kept in its place. Returns whether it came now.
fn document(
    root: &Path,
    pack: &Listed,
    fetch: &mut dyn FnMut(&Listed) -> Result<Vec<u8>, String>,
) -> Result<bool, String> {
    if !slug_ok(&pack.slug) {
        return Err("its name is not one a pack has".to_owned());
    }
    let named = |bytes: &[u8]| {
        bytes.len() as u64 == pack.bytes && hex_digest(bytes).eq_ignore_ascii_case(&pack.sha256)
    };
    let place = place(root, &pack.slug);
    if std::fs::read(&place).is_ok_and(|bytes| named(&bytes)) {
        return Ok(false);
    }
    let bytes = fetch(pack)?;
    if !named(&bytes) {
        return Err("it is not the document the index names".to_owned());
    }
    let things = read(&bytes)?.len();
    write_whole(&place, &bytes).map_err(|error| format!("it could not be kept: {error}"))?;
    log::info!(
        "library: the pack {} is at version {}, with {things} things in it",
        pack.slug,
        pack.version
    );
    Ok(true)
}

/// The SHA-256 of `bytes`, in hex.
fn hex_digest(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// The body at `address`, refused past `most` bytes.
fn fetch(address: &str, most: u64) -> Result<Vec<u8>, String> {
    use std::io::Read;
    let agent = crate::account::agent();
    let response =
        crate::net::get_kept(address, CONNECT, READ, Trust::System, AT_ONCE, &|request| {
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

/// A catalogue's things, in its order. One that breaks a rule - a name that
/// is not one, a file that is not where the library's are, a font its pack
/// does not have - is left out and logged; the rest stand. An error is a
/// document that is no catalogue.
pub fn read(bytes: &[u8]) -> Result<Vec<Item>, String> {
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
    let fonts: BTreeMap<&str, &PackedFont> = pack
        .fonts
        .iter()
        .take(MAX_FONTS)
        .filter(|font| {
            font_ok(&font.file)
                && font_path_ok(&font.path)
                && (1..=MAX_FONT_BYTES).contains(&font.bytes)
        })
        .map(|font| (font.file.as_str(), font))
        .collect();
    let mut things = Vec::new();
    for packed in pack.packages {
        let id = packed.id.clone();
        match listed_as(packed, &fonts) {
            Ok(item) => things.push(item),
            Err(why) => log::warn!("library: {id:?} is left out: {why}"),
        }
    }
    if things.is_empty() {
        return Err("it lists nothing this build can take".to_owned());
    }
    Ok(things)
}

/// A catalogue's entry as the thing it lists.
fn listed_as(packed: Packed, fonts: &BTreeMap<&str, &PackedFont>) -> Result<Item, String> {
    if !id_ok(&packed.id) {
        return Err("not an id a package has".to_owned());
    }
    let shelf = match packed.kind.as_str() {
        "filter" => Shelf::Filter,
        "effect" => Shelf::Effect,
        "audio" => Shelf::Audio,
        "transition" => Shelf::Transition,
        "text" => Shelf::Text,
        other => return Err(format!("this build has no shelf for {other:?}")),
    };
    if !packed.item.fits("item", ".json", MAX_ITEM_BYTES) {
        return Err("its document is not where the library's are".to_owned());
    }
    let font = match packed.font {
        Some(file) => Some(
            fonts
                .get(file.as_str())
                .map(|font| PackedFont::clone(font))
                .ok_or_else(|| format!("its font {file:?} is not in its pack"))?,
        ),
        None => None,
    };
    Ok(Item {
        id: packed.id,
        shelf,
        name: packed.name,
        category: packed.category,
        version: packed.version,
        order: packed.order.unwrap_or(i64::MAX),
        tags: packed.tags,
        item: packed.item,
        card: packed
            .card
            .filter(|card| card.fits("card", ".jpg", MAX_PICTURE_BYTES)),
        font,
    })
}

impl Item {
    /// The font it is set in, when that is not here.
    fn font_wanted(&self, root: &Path) -> Option<&PackedFont> {
        self.font.as_ref().filter(|font| !font_is_here(root, font))
    }

    /// The file its font has once it is here: two things with one font are
    /// one download.
    fn font_file(&self) -> Option<&str> {
        self.font.as_ref().map(|font| font.file.as_str())
    }

    /// Whether the library has a picture for its card.
    pub fn has_picture(&self) -> bool {
        self.card.is_some()
    }

    /// Where the picture its card shows until it is here is kept, once
    /// [`fetch_pictures`] has it.
    pub fn picture(&self, dirs: &AppDirs) -> Option<PathBuf> {
        Some(pictures(&dirs.packs()).join(format!("{}.jpg", self.card.as_ref()?.sha256)))
    }
}

/// How much there is to fetch for `items`, in bytes: their documents, and
/// each font they are set in that is not here, once.
pub fn bytes<'a>(dirs: &AppDirs, items: impl Iterator<Item = &'a Item>) -> u64 {
    let root = dirs.packs();
    let mut fonts = HashSet::new();
    items
        .map(|item| {
            let font = item
                .font
                .as_ref()
                .filter(|font| fonts.insert(font.file.as_str()) && !font_is_here(&root, font));
            item.item.bytes + font.map_or(0, |font| font.bytes)
        })
        .sum()
}

fn pictures(root: &Path) -> PathBuf {
    root.join("cards")
}

fn font_is_here(root: &Path, font: &PackedFont) -> bool {
    std::fs::metadata(root.join("fonts").join(&font.file))
        .is_ok_and(|there| there.len() == font.bytes)
}

/// What the library lists, whether it is here or not: each id once, from
/// the pack the index has first. Nothing of what is recalled.
pub fn listing(dirs: &AppDirs) -> Vec<Item> {
    listed_in(&dirs.packs())
}

fn listed_in(root: &Path) -> Vec<Item> {
    let kept = Kept::read(root);
    let mut seen = HashSet::new();
    kept.listed
        .iter()
        .filter(|slug| slug_ok(slug))
        .filter_map(|slug| std::fs::read(place(root, slug)).ok())
        .filter_map(|bytes| read(&bytes).ok())
        .flatten()
        .filter(|item| {
            !kept
                .recalled
                .iter()
                .any(|recall| recall.names(&item.id, item.version))
                && seen.insert(item.id.clone())
        })
        .collect()
}

/// Which of `items` are on this computer whole, font and all.
pub fn here(dirs: &AppDirs, items: &[Item]) -> HashSet<String> {
    let root = dirs.packs();
    items
        .iter()
        .filter(|item| is_kept(&root, &item.id) && item.font_wanted(&root).is_none())
        .map(|item| item.id.clone())
        .collect()
}

/// Those of `items` to fetch unasked: a thing that is here, taken as
/// another document than the one listed now, and one that ships with the
/// app and is listed at a later version, which is how it is put right.
pub fn behind(dirs: &AppDirs, items: &[Item]) -> Vec<Item> {
    behind_in(&dirs.packs(), items, &|id| {
        concat_effects::Catalogue::shipped_version(id)
    })
}

fn behind_in(root: &Path, items: &[Item], shipped: &dyn Fn(&str) -> Option<u32>) -> Vec<Item> {
    let kept = Kept::read(root);
    items
        .iter()
        .filter(|item| {
            if is_kept(root, &item.id) {
                kept.items.get(&item.id) != Some(&item.item.sha256)
            } else {
                shipped(&item.id).is_some_and(|shipped| shipped < item.version)
            }
        })
        .cloned()
        .collect()
}

/// How many files are asked for at once. They are a few kilobytes each, so
/// nearly all of the time one takes is the way there and back, and side by
/// side they share it: hundreds of cards are there in seconds.
const AT_ONCE: usize = 16;

/// Runs `one` for each of `all`, [`AT_ONCE`] at a time, and hands `after`
/// each answer as it comes. Stops asking once [`AT_ONCE`] in a row have
/// failed: the Hub is not there.
fn each<T: Sync>(
    all: &[T],
    one: &(dyn Fn(&T) -> Result<(), String> + Sync),
    after: &(dyn Fn(&T, Result<(), String>) + Sync),
) {
    let (next, failed) = (AtomicUsize::new(0), AtomicUsize::new(0));
    std::thread::scope(|scope| {
        for _ in 0..AT_ONCE.min(all.len()) {
            scope.spawn(|| {
                while failed.load(Ordering::Relaxed) < AT_ONCE
                    && let Some(this) = all.get(next.fetch_add(1, Ordering::Relaxed))
                {
                    let done = one(this);
                    if done.is_ok() {
                        failed.store(0, Ordering::Relaxed);
                    } else {
                        failed.fetch_add(1, Ordering::Relaxed);
                    }
                    after(this, done);
                }
            });
        }
    });
}

/// Fetches `items` and keeps them, calling `came` with the id of each as it
/// lands, from whichever thread it landed on. Returns how many did not
/// come; why is in the log, and each can be asked for again.
pub fn fetch_items(
    hub: &Hub,
    dirs: &AppDirs,
    items: &[Item],
    came: &(dyn Fn(&str) + Sync),
) -> usize {
    take(
        &dirs.packs(),
        items,
        &|item| item.item.fetch(hub),
        &|font| fetch(&format!("{}{}", hub.base(), font.path), font.bytes),
        came,
    )
}

fn take(
    root: &Path,
    items: &[Item],
    document: &(dyn Fn(&Item) -> Result<Vec<u8>, String> + Sync),
    font: &(dyn Fn(&PackedFont) -> Result<Vec<u8>, String> + Sync),
    came: &(dyn Fn(&str) + Sync),
) -> usize {
    let kept = AtomicUsize::new(0);
    // A font several of them are set in is fetched by the first; the others
    // wait for it.
    let fonts: BTreeMap<&str, Mutex<()>> = items
        .iter()
        .filter_map(|item| Some((item.font_file()?, Mutex::new(()))))
        .collect();
    each(
        items,
        &|item| {
            // One pressed while its whole shelf was on its way came alone.
            if is_kept(root, &item.id) && item.font_wanted(root).is_none() {
                let _keep = keeping();
                if Kept::read(root).items.get(&item.id) == Some(&item.item.sha256) {
                    return Ok(());
                }
            }
            if let Some(wanted) = &item.font {
                let _first = fonts[wanted.file.as_str()]
                    .lock()
                    .unwrap_or_else(|held| held.into_inner());
                if !font_is_here(root, wanted) {
                    keep_font(root, wanted, &font(wanted)?)?;
                }
            }
            let bytes = item.item.held(document(item)?)?;
            let (kind, files) = read_document(&item.id, &bytes)?;
            let _keep = keeping();
            write_package(&kind.folder(root), &root.join("staging"), &item.id, &files)?;
            let mut kept = Kept::read(root);
            kept.items.insert(item.id.clone(), item.item.sha256.clone());
            kept.write(root);
            Ok(())
        },
        &|item, done| match done {
            Ok(()) => {
                kept.fetch_add(1, Ordering::Relaxed);
                came(&item.id);
            }
            Err(why) => log::warn!("library: {} did not come: {why}", item.id),
        },
    );
    items.len() - kept.into_inner()
}

/// Keeps `bytes` as `font`, when they are the file its pack names.
fn keep_font(root: &Path, font: &PackedFont, bytes: &[u8]) -> Result<(), String> {
    if !hex_digest(bytes).eq_ignore_ascii_case(&font.sha256) {
        return Err(format!(
            "its font {} is not the file its pack names",
            font.file
        ));
    }
    // One at a time: two things set in it may be fetched side by side.
    let _keep = keeping();
    if font_is_here(root, font) {
        return Ok(());
    }
    // Beside its place, then moved: a font half written would be read as a
    // broken one.
    let folder = root.join("fonts");
    let part = folder.join(format!("{}.part", font.file));
    write_whole(&part, bytes)
        .and_then(|()| std::fs::rename(&part, folder.join(&font.file)))
        .map_err(|error| error.to_string())
}

/// Fetches those of the library's fonts that `paths` name, by their file's
/// name alone, and that are not here: what a project made on another
/// computer is set in. Returns how many came.
pub fn fetch_fonts(hub: &Hub, dirs: &AppDirs, items: &[Item], paths: &[String]) -> usize {
    let root = dirs.packs();
    let came = AtomicUsize::new(0);
    each(
        &fonts_named(&root, items, paths),
        &|font| {
            let bytes = fetch(&format!("{}{}", hub.base(), font.path), font.bytes)?;
            keep_font(&root, font, &bytes)
        },
        &|font, done| match done {
            Ok(()) => {
                came.fetch_add(1, Ordering::Relaxed);
            }
            Err(why) => log::warn!("library: the font {} did not come: {why}", font.file),
        },
    );
    came.into_inner()
}

/// The fonts of `items` that `paths` name and that are not here, once each.
fn fonts_named<'a>(root: &Path, items: &'a [Item], paths: &[String]) -> Vec<&'a PackedFont> {
    let names: HashSet<&str> = paths
        .iter()
        .filter_map(|path| path.rsplit(['/', '\\']).next())
        .collect();
    let mut seen = HashSet::new();
    items
        .iter()
        .filter_map(|item| item.font_wanted(root))
        .filter(|font| names.contains(font.file.as_str()) && seen.insert(font.file.as_str()))
        .collect()
}

/// Fetches the pictures of `items` that are not here yet, calling `came`
/// with the id of each as it lands, and lets go of the ones nothing in
/// `listing` shows any longer.
pub fn fetch_pictures(
    hub: &Hub,
    dirs: &AppDirs,
    items: &[Item],
    listing: &[Item],
    came: &(dyn Fn(&str) + Sync),
) {
    let (staging, cards) = (dirs.packs().join("staging"), pictures(&dirs.packs()));
    let shown: HashSet<PathBuf> = listing
        .iter()
        .filter_map(|item| item.picture(dirs))
        .collect();
    for old in std::fs::read_dir(&cards).into_iter().flatten().flatten() {
        if !shown.contains(&old.path()) {
            let _ = std::fs::remove_file(old.path());
        }
    }
    let wanted: Vec<(&Item, &Remote, PathBuf)> = items
        .iter()
        .filter_map(|item| Some((item, item.card.as_ref()?, item.picture(dirs)?)))
        .filter(|(_, _, place)| !place.is_file())
        .collect();
    each(
        &wanted,
        &|(_, card, place)| {
            let bytes = card.held(card.fetch(hub)?)?;
            // Beside its place, then moved: another round may be reading.
            let part = staging.join(format!("{}.{:?}", card.sha256, std::thread::current().id()));
            write_whole(&part, &bytes)
                .and_then(|()| {
                    std::fs::create_dir_all(&cards)?;
                    std::fs::rename(&part, place)
                })
                .map_err(|error| error.to_string())
        },
        &|(item, ..), done| match done {
            Ok(()) => came(&item.id),
            Err(why) => log::debug!("library: the picture of {} did not come: {why}", item.id),
        },
    );
}

/// The package `id` out of its own document: its kind, and its files by
/// name and text. An error is a file name that is not one, a file that does
/// not match its digest, or a manifest that is not this package's or that
/// this build cannot read.
fn read_document(id: &str, bytes: &[u8]) -> Result<(Kind, Vec<(String, String)>), String> {
    let packed: Document = serde_json::from_slice(bytes)
        .map_err(|error| format!("its document could not be read: {error}"))?;
    if packed.id != id {
        return Err(format!("its document is {:?}'s", packed.id));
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
        if !hex_digest(file.text.as_bytes()).eq_ignore_ascii_case(&file.sha256) {
            return Err(format!("{} is not the file its digest names", file.path));
        }
        files.push((file.path, file.text));
    }
    if total > MAX_PACKAGE_BYTES {
        return Err(format!("it is over {MAX_PACKAGE_BYTES} bytes"));
    }
    let Some((kind, manifest)) = Kind::ALL.into_iter().find_map(|kind| {
        let (_, text) = files.iter().find(|(path, _)| path == kind.manifest())?;
        Some((kind, text))
    }) else {
        return Err("it has no effect.toml and no preset.toml".to_owned());
    };
    // The folder is named by the id the pack gives; the catalogue goes by
    // the manifest's. One that says another, or that this build cannot
    // read, would be a folder that fails at every start.
    let own = match kind {
        Kind::Effect => {
            concat_effects::Manifest::parse(manifest)
                .map_err(|error| format!("its manifest does not read: {error}"))?
                .effect
                .id
        }
        Kind::Text => crate::text_presets::check(manifest)
            .map_err(|error| format!("its preset does not read: {error}"))?,
    };
    if own != packed.id {
        return Err(format!("its manifest is {own}'s"));
    }
    Ok((kind, files))
}

/// Whether `path` is a font's on the Hub: joined to its address, it can
/// lead nowhere else.
fn font_path_ok(path: &str) -> bool {
    path.strip_prefix("/library/fonts/").is_some_and(|name| {
        !name.is_empty()
            && !name.contains("..")
            && name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
    })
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

/// A bare font file's name: letters, digits, hyphens and underscores,
/// ending in one of the two kinds of font there are.
fn font_ok(name: &str) -> bool {
    let Some(stem) = [".ttf", ".otf"]
        .iter()
        .find_map(|end| name.strip_suffix(end))
    else {
        return false;
    };
    !stem.is_empty()
        && name.len() <= 100
        && stem
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        && !device(&stem.to_ascii_lowercase())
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

    /// The document a package of these files comes as.
    fn document_of(id: &str, files: &[(&str, &str)]) -> String {
        let files: Vec<_> = files
            .iter()
            .map(|(path, text)| {
                serde_json::json!({ "path": path, "sha256": digest(text), "text": text })
            })
            .collect();
        serde_json::json!({ "id": id, "files": files }).to_string()
    }

    fn package(id: &str) -> String {
        document_of(
            id,
            &[("effect.toml", &manifest(id)), ("effect.wgsl", SHADER)],
        )
    }

    fn remote(shelf: &str, end: &str, text: &str) -> serde_json::Value {
        let sha256 = digest(text);
        serde_json::json!({
            "path": format!("/api/app/v1/library/doc/library/{shelf}/{sha256}{end}"),
            "sha256": sha256,
            "bytes": text.len(),
        })
    }

    fn entry(id: &str, kind: &str, document: &str) -> serde_json::Value {
        serde_json::json!({
            "id": id,
            "kind": kind,
            "name": "Mono",
            "category": "Mono",
            "version": 1,
            "order": 7,
            "tags": ["grey"],
            "something-newer": true,
            "item": remote("item", ".json", document),
            "card": remote("card", ".jpg", id),
        })
    }

    fn pack_with(packages: &[serde_json::Value], fonts: &[serde_json::Value]) -> Vec<u8> {
        serde_json::json!({
            "format": 2,
            "slug": "concat-library",
            "name": "Concat Library",
            "version": "1",
            "packages": packages,
            "fonts": fonts,
        })
        .to_string()
        .into_bytes()
    }

    fn pack(ids: &[&str]) -> Vec<u8> {
        let packages: Vec<_> = ids
            .iter()
            .map(|id| entry(id, "filter", &package(id)))
            .collect();
        pack_with(&packages, &[])
    }

    fn listed(slug: &str, version: &str, document: &[u8]) -> Listed {
        Listed {
            slug: slug.to_owned(),
            version: version.to_owned(),
            manifest: format!("https://example.test/{slug}/{version}/catalogue.json"),
            sha256: hex_digest(document),
            bytes: document.len() as u64,
        }
    }

    fn there(root: &Path, id: &str) -> bool {
        root.join("effects").join(id).join("effect.toml").is_file()
    }

    fn ids(items: &[Item]) -> Vec<&str> {
        items.iter().map(|item| item.id.as_str()).collect()
    }

    fn no_font(_: &PackedFont) -> Result<Vec<u8>, String> {
        panic!("no font is asked for")
    }

    /// Takes the thing `id` off the listing, as its own document.
    fn fetch_one(root: &Path, id: &str) -> usize {
        let items: Vec<Item> = listed_in(root)
            .into_iter()
            .filter(|item| item.id == id)
            .collect();
        assert_eq!(items.len(), 1, "{id} is listed");
        take(
            root,
            &items,
            &|item| Ok(package(&item.id).into_bytes()),
            &no_font,
            &|_| {},
        )
    }

    /// An index entry for `document` as version `version`, offered to
    /// `share` in a hundred apps.
    fn offer(version: &str, share: u8, document: &[u8]) -> serde_json::Value {
        serde_json::json!({
            "version": version,
            "share": share,
            "needs": { "pack": 2, "package": concat_effects::FORMAT, "abilities": [] },
            "manifest": format!("https://example.test/{version}/catalogue.json"),
            "sha256": hex_digest(document),
            "bytes": document.len(),
        })
    }

    /// A folder whose index offers one pack, `document`.
    fn shelved(document: &[u8]) -> tempfile::TempDir {
        let root = tempfile::tempdir().expect("a folder");
        let pack = listed("concat-library", "1", document);
        document_in(root.path(), &pack, document);
        root
    }

    fn document_in(root: &Path, pack: &Listed, bytes: &[u8]) {
        assert!(document(root, pack, &mut |_| Ok(bytes.to_vec())).expect("it is a catalogue"));
        let mut kept = Kept::read(root);
        if !kept.listed.contains(&pack.slug) {
            kept.listed.push(pack.slug.clone());
        }
        kept.write(root);
    }

    /// What a catalogue lists is not here until it is asked for; the one
    /// asked for lands whole, alone, and the effects read it from there.
    #[test]
    fn a_thing_comes_when_it_is_asked_for_and_alone() {
        let root = shelved(&pack(&["concat.pack-one", "concat.pack-two"]));
        let items = listed_in(root.path());
        assert_eq!(ids(&items), ["concat.pack-one", "concat.pack-two"]);
        assert_eq!((items[0].shelf, items[0].order), (Shelf::Filter, 7));
        assert!(!there(root.path(), "concat.pack-one"), "nothing is unasked");

        assert_eq!(fetch_one(root.path(), "concat.pack-one"), 0);
        assert!(there(root.path(), "concat.pack-one") && !there(root.path(), "concat.pack-two"));
        assert!(
            behind_in(root.path(), &items, &|_| None).is_empty(),
            "it is not fetched again"
        );

        let mut catalogue = concat_effects::Catalogue::default();
        let errors = catalogue.load_library(&root.path().join("effects"), &[], &mut Vec::new());
        assert!(errors.is_empty(), "{errors:?}");
        let loaded = catalogue.get("concat.pack-one").expect("loaded");
        assert!(loaded.library && loaded.folder.is_some());
    }

    /// Everything at once: each is told of as it lands, one that fails is
    /// counted and the rest are not held up, and a Hub that is not there is
    /// given up on.
    #[test]
    fn a_shelf_of_things_comes_at_once() {
        let names: Vec<String> = (0..30).map(|n| format!("concat.pack-{n}")).collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let root = shelved(&pack(&names));
        let items = listed_in(root.path());
        let landed = Mutex::new(Vec::new());
        let missed = take(
            root.path(),
            &items,
            &|item| match item.id.as_str() {
                "concat.pack-3" => Err("no answer".to_owned()),
                "concat.pack-4" => Ok(b"{}".to_vec()),
                id => Ok(package(id).into_bytes()),
            },
            &no_font,
            &|id| landed.lock().expect("held").push(id.to_owned()),
        );
        assert_eq!((missed, landed.into_inner().expect("held").len()), (2, 28));
        assert!(there(root.path(), "concat.pack-29"));
        assert!(!there(root.path(), "concat.pack-3") && !there(root.path(), "concat.pack-4"));
        assert_eq!(Kept::read(root.path()).items.len(), 28, "each noted down");

        let asked = AtomicUsize::new(0);
        let nothing = shelved(&pack(&names));
        let missed = take(
            nothing.path(),
            &items,
            &|_| {
                asked.fetch_add(1, Ordering::Relaxed);
                Err("no answer".to_owned())
            },
            &no_font,
            &|_| {},
        );
        assert_eq!(missed, 30);
        assert!(
            asked.into_inner() < 2 * AT_ONCE,
            "it is not asked thirty times"
        );
    }

    /// A signed index arrives, its catalogue is kept and what it recalls is
    /// noted; the index before it, handed out again, is refused; and an
    /// index that has run out still says what is recalled, and offers
    /// nothing.
    #[test]
    fn a_signed_index_brings_the_catalogues_level() {
        use index::tests::{envelope, index as indexed, key, public};
        let root = tempfile::tempdir().expect("a folder");
        let (master, working) = (key(1), key(2));
        let roots = [public(&master)];
        let roots: Vec<&str> = roots.iter().map(String::as_str).collect();
        let one = pack(&["concat.pack-one"]);
        let two = pack(&["concat.pack-one", "concat.pack-two"]);
        let index_of = |serial, version, document: &[u8]| {
            envelope(
                &master,
                &working,
                1,
                &indexed(
                    serial,
                    serde_json::json!([{
                        "slug": "concat-library",
                        "versions": [offer(version, 100, document)],
                    }]),
                ),
            )
        };

        let first = index_of(4, "1", &one);
        let synced = bring_level(root.path(), &first, &roots, 10, &mut |_| Ok(one.clone()))
            .expect("it stands");
        assert_eq!((synced.listed, synced.taken, synced.changed), (1, 1, true));
        assert_eq!(ids(&listed_in(root.path())), ["concat.pack-one"]);
        let kept = Kept::read(root.path());
        assert_eq!((kept.index_serial, kept.keys_serial), (4, 1));
        assert!(
            kept.recalled
                .iter()
                .any(|recall| recall.names("concat.gone", 1))
        );
        assert!(kept.bucket.is_some_and(|bucket| bucket < 100));
        let again = bring_level(root.path(), &first, &roots, 10, &mut |_| {
            panic!("the catalogue is here")
        })
        .expect("it stands");
        assert_eq!((again.taken, again.changed), (0, false));

        // A document that is not the one the index names is not taken.
        let second = index_of(5, "2", &two);
        let wrong = bring_level(root.path(), &second, &roots, 10, &mut |_| Ok(one.clone()))
            .expect("the index stands");
        assert_eq!(wrong.taken, 0);
        assert_eq!(ids(&listed_in(root.path())), ["concat.pack-one"]);
        let right = bring_level(root.path(), &second, &roots, 10, &mut |_| Ok(two.clone()))
            .expect("the index stands");
        assert_eq!((right.taken, listed_in(root.path()).len()), (1, 2));

        // The earlier index, handed out again.
        let old = bring_level(root.path(), &first, &roots, 10, &mut |_| {
            panic!("nothing asked")
        });
        assert!(old.is_err_and(|why| why.contains("taken before")));

        // Keys by anyone else.
        let forged = envelope(&key(7), &working, 9, &indexed(9, serde_json::json!([])));
        assert!(
            bring_level(root.path(), &forged, &roots, 10, &mut |_| panic!(
                "nothing asked"
            ))
            .is_err()
        );
        assert_eq!(Kept::read(root.path()).index_serial, 5);

        // Past its date: nothing new, nothing lost, and what it recalls is
        // no longer offered.
        let mut late = indexed(
            6,
            serde_json::json!([{ "slug": "concat-library", "versions": [offer("3", 100, &one)] }]),
        );
        late["expires"] = 5.into();
        late["recalled"] = serde_json::json!([{ "id": "concat.pack-one" }]);
        let late = envelope(&master, &working, 1, &late);
        let ran_out = bring_level(root.path(), &late, &roots, 10, &mut |_| {
            panic!("nothing asked")
        })
        .expect("the index stands");
        assert_eq!((ran_out.taken, ran_out.changed), (0, true));
        assert_eq!(Kept::read(root.path()).index_serial, 6);
        assert_eq!(ids(&listed_in(root.path())), ["concat.pack-two"]);
    }

    /// A version offered to a share of apps reaches an app inside the share
    /// and not one outside it, and an app that took it goes back to the
    /// version before when it is withdrawn, with what it fetched from it.
    #[test]
    fn a_version_for_a_share_of_apps_is_taken_by_that_share_and_given_back() {
        use index::tests::{envelope, index as indexed, key, public};
        let (master, working) = (key(1), key(2));
        let roots = [public(&master)];
        let roots: Vec<&str> = roots.iter().map(String::as_str).collect();
        let old = pack(&["concat.pack-one"]);
        let changed = document_of(
            "concat.pack-one",
            &[
                ("effect.toml", &manifest("concat.pack-one")),
                ("effect.wgsl", &format!("{SHADER}\n// changed\n")),
            ],
        );
        let new = pack_with(&[entry("concat.pack-one", "filter", &changed)], &[]);
        let index_of = |serial, versions: serde_json::Value| {
            envelope(
                &master,
                &working,
                1,
                &indexed(
                    serial,
                    serde_json::json!([{ "slug": "concat-library", "versions": versions }]),
                ),
            )
        };
        let staged = index_of(
            2,
            serde_json::json!([offer("2", 10, &new), offer("1", 100, &old)]),
        );
        let withdrawn = index_of(3, serde_json::json!([offer("1", 100, &old)]));
        let mut catalogue = |pack: &Listed| {
            Ok(if pack.version == "2" {
                new.clone()
            } else {
                old.clone()
            })
        };
        for (bucket, early) in [(3_u8, true), (40, false)] {
            let root = tempfile::tempdir().expect("a folder");
            let root = root.path();
            let kept = Kept {
                bucket: Some(bucket),
                ..Kept::default()
            };
            kept.write(root);
            bring_level(root, &staged, &roots, 10, &mut catalogue).expect("it stands");
            let items = listed_in(root);
            let missed = take(
                root,
                &items,
                &|_| {
                    Ok(if early {
                        changed.clone().into_bytes()
                    } else {
                        package("concat.pack-one").into_bytes()
                    })
                },
                &no_font,
                &|_| {},
            );
            assert_eq!(missed, 0, "bucket {bucket} is given its own");
            bring_level(root, &withdrawn, &roots, 10, &mut catalogue).expect("it stands");
            let back = behind_in(root, &listed_in(root), &|_| None);
            assert_eq!(back.len(), usize::from(early), "bucket {bucket}");
        }
    }

    /// What is fetched unasked: a later version of what is here, and one of
    /// what ships with the app. Nothing else that is listed.
    #[test]
    fn only_a_later_version_of_what_is_here_is_behind() {
        let root = shelved(&pack(&["concat.pack-one", "concat.pack-two"]));
        let items = listed_in(root.path());
        fetch_one(root.path(), "concat.pack-one");
        assert!(behind_in(root.path(), &items, &|_| None).is_empty());
        assert!(behind_in(root.path(), &items, &|_| Some(1)).is_empty());
        let shipped = behind_in(root.path(), &items, &|id| {
            (id == "concat.pack-two").then_some(0)
        });
        assert_eq!(ids(&shipped), ["concat.pack-two"]);

        // Taken before as something else.
        let mut kept = Kept::read(root.path());
        kept.items
            .insert("concat.pack-one".to_owned(), "older".to_owned());
        kept.write(root.path());
        let behind = behind_in(root.path(), &items, &|_| None);
        assert_eq!(ids(&behind), ["concat.pack-one"]);
    }

    /// What was fetched stays whatever becomes of the library: a list that
    /// is empty, a catalogue that does not arrive or read, and one that no
    /// longer has it.
    #[test]
    fn nothing_that_was_fetched_is_lost() {
        let root = shelved(&pack(&["concat.kept"]));
        fetch_one(root.path(), "concat.kept");
        let next = pack(&["concat.comes"]);
        let list = listed("concat-library", "2", &next);
        assert!(document(root.path(), &list, &mut |_| Err("no answer".to_owned())).is_err());
        assert_eq!(ids(&listed_in(root.path())), ["concat.kept"]);
        for not_one in [&b"<html>"[..], br#"{"format":1,"packages":[]}"#] {
            let list = listed("concat-library", "2", not_one);
            assert!(document(root.path(), &list, &mut |_| Ok(not_one.to_vec())).is_err());
        }
        assert_eq!(ids(&listed_in(root.path())), ["concat.kept"]);

        document_in(root.path(), &list, &next);
        assert_eq!(ids(&listed_in(root.path())), ["concat.comes"]);
        assert!(there(root.path(), "concat.kept"), "it was asked for once");
    }

    /// A listing that breaks a rule is left out and the rest stand: an id
    /// that would leave the folder, a shelf there is not, a file anywhere
    /// but where the library's are.
    #[test]
    fn a_listing_that_breaks_a_rule_is_left_out_alone() {
        let good = |id: &str| entry(id, "filter", &package(id));
        let mut elsewhere = good("concat.elsewhere");
        elsewhere["item"]["path"] = "@elsewhere.test/a.json".into();
        let mut climbing = good("concat.climbing");
        climbing["item"]["path"] = "/api/app/v1/library/doc/library/item/../a.json".into();
        let mut huge = good("concat.huge");
        huge["item"]["bytes"] = (MAX_ITEM_BYTES + 1).into();
        let mut pictured = good("concat.pictured");
        pictured["card"]["path"] = "https://elsewhere.test/a.jpg".into();
        let items = read(&pack_with(
            &[
                good("../concat.escaping"),
                entry("concat.shelf", "sandwich", &package("concat.shelf")),
                elsewhere,
                climbing,
                huge,
                pictured,
                good("concat.good"),
            ],
            &[],
        ))
        .expect("a catalogue");
        assert_eq!(ids(&items), ["concat.pictured", "concat.good"]);
        assert!(items[0].card.is_none() && items[1].card.is_some());
    }

    /// A document that is not as it should be is not kept: another's bytes,
    /// a file its digest does not name, a file name that would leave the
    /// folder, a manifest that is another package's, or none.
    #[test]
    fn a_document_that_breaks_a_rule_is_not_kept() {
        let files = [
            ("effect.toml", manifest("concat.x")),
            ("effect.wgsl", SHADER.to_owned()),
        ];
        let whole = package("concat.x");
        assert!(read_document("concat.x", whole.as_bytes()).is_ok());
        let nested = document_of(
            "concat.x",
            &[("effect.toml", &files[0].1), ("../a.wgsl", SHADER)],
        );
        let bare = document_of("concat.x", &[("effect.wgsl", SHADER)]);
        let borrowed = document_of("concat.y", &[("effect.toml", &files[0].1)]);
        let swapped = whole.replace(&digest(SHADER), &digest("another"));
        for (id, document) in [
            ("concat.y", &whole),
            ("concat.x", &nested),
            ("concat.x", &bare),
            ("concat.y", &borrowed),
            ("concat.x", &swapped),
        ] {
            assert!(
                read_document(id, document.as_bytes()).is_err(),
                "{document}"
            );
        }
        let root = shelved(&pack(&["concat.x"]));
        let items = listed_in(root.path());
        let other = |_: &Item| Ok(package("concat.y").into_bytes());
        assert_eq!(take(root.path(), &items, &other, &no_font, &|_| {}), 1);
        assert!(!there(root.path(), "concat.x") && !there(root.path(), "concat.y"));
    }

    /// When two packs hold one id, the pack the index has first has it.
    #[test]
    fn the_pack_listed_first_has_an_id_two_packs_hold() {
        let first = pack(&["concat.shared", "concat.first"]);
        let changed = document_of("concat.shared", &[("effect.toml", "another")]);
        let second = pack_with(
            &[
                entry("concat.shared", "effect", &changed),
                entry("concat.second", "effect", &package("concat.second")),
            ],
            &[],
        );
        let root = tempfile::tempdir().expect("a folder");
        document_in(root.path(), &listed("first", "1", &first), &first);
        document_in(root.path(), &listed("second", "1", &second), &second);
        let items = listed_in(root.path());
        assert_eq!(
            ids(&items),
            ["concat.shared", "concat.first", "concat.second"]
        );
        assert_eq!(items[0].shelf, Shelf::Filter, "the first pack's");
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

    fn preset(id: &str) -> String {
        format!(
            "id = \"{id}\"\nname = \"One\"\ncategory = \"neon\"\nfont = \"One-Regular.ttf\"\n\
             [style]\ncontent = \"One\"\nfontFamily = \"One\"\n"
        )
    }

    fn text_entry(id: &str) -> serde_json::Value {
        let mut entry = entry(
            id,
            "text",
            &document_of(id, &[("preset.toml", &preset(id))]),
        );
        entry["font"] = "One-Regular.ttf".into();
        entry
    }

    fn font(file: &str, bytes: &str) -> serde_json::Value {
        serde_json::json!({
            "file": file,
            "sha256": digest(bytes),
            "bytes": bytes.len(),
            "path": "/library/fonts/One-Regular.0123456789ab.ttf",
            "licence": "OFL-1.1",
        })
    }

    /// A text preset lands in its own folder with its font, which is
    /// fetched once however many are set in it, and only as the file its
    /// pack names.
    #[test]
    fn a_text_preset_comes_with_its_font() {
        let home = tempfile::tempdir().expect("a folder");
        let dirs = AppDirs::under(home.path());
        let root = dirs.packs();
        let names: Vec<String> = (0..6).map(|n| format!("concat.text-{n}")).collect();
        let entries: Vec<_> = names.iter().map(|id| text_entry(id)).collect();
        let list = pack_with(&entries, &[font("One-Regular.ttf", "a font")]);
        document_in(&root, &listed("concat-text", "1", &list), &list);
        let items = listing(&dirs);
        assert_eq!(items.len(), 6);
        // What a project made on another computer names, once, and not
        // what the library has no font for.
        let named = [
            r"D:\packs\fonts\One-Regular.ttf".to_owned(),
            "/else/fonts/One-Regular.ttf".to_owned(),
            "/else/fonts/Own.ttf".to_owned(),
        ];
        assert_eq!(fonts_named(&root, &items, &named).len(), 1);
        assert!(fonts_named(&root, &items, &named[2..]).is_empty());
        let document = |item: &Item| {
            Ok(document_of(&item.id, &[("preset.toml", &preset(&item.id))]).into_bytes())
        };
        let offered = || {
            crate::text_presets::all(&dirs)
                .iter()
                .filter(|preset| preset.id.starts_with("concat.text-"))
                .count()
        };

        let wrong = take(
            &root,
            &items[..1],
            &document,
            &|_| Ok(b"b font".to_vec()),
            &|_| {},
        );
        assert_eq!((wrong, offered()), (1, 0), "another file is refused");
        assert!(!fonts(&dirs).join("One-Regular.ttf").exists());
        assert!(here(&dirs, &items).is_empty());
        let with_font = bytes(&dirs, items.iter());

        let asked = AtomicUsize::new(0);
        let missed = take(
            &root,
            &items,
            &document,
            &|_| {
                asked.fetch_add(1, Ordering::Relaxed);
                Ok(b"a font".to_vec())
            },
            &|_| {},
        );
        assert_eq!((missed, asked.into_inner(), offered()), (0, 1, 6));
        assert!(fonts_named(&root, &items, &named).is_empty(), "it is here");
        assert_eq!(here(&dirs, &items).len(), 6);
        assert_eq!(
            bytes(&dirs, items.iter()),
            with_font - 6,
            "one font, and it is here"
        );
        assert!(texts(&dirs).join("concat.text-0/preset.toml").is_file());
        assert!(!there(&root, "concat.text-0"));
    }

    /// A font whose name is a path, or that is anywhere but on the Hub, is
    /// not one, and what is set in it is not listed.
    #[test]
    fn a_font_that_is_not_where_it_should_be_is_refused() {
        let listed = |file: &str, path: Option<&str>| {
            let mut font = font(file, "a font");
            if let Some(path) = path {
                font["path"] = path.into();
            }
            let mut entry = text_entry("concat.text-one");
            entry["font"] = file.into();
            let plain = super::tests::entry("concat.plain", "filter", &package("concat.plain"));
            read(&pack_with(&[entry, plain], &[font]))
                .expect("a catalogue")
                .len()
        };
        assert_eq!(listed("One-Regular.ttf", None), 2);
        for name in ["../One.ttf", "One.exe", ".ttf", "con.ttf", "a/b.ttf"] {
            assert_eq!(listed(name, None), 1, "{name}");
        }
        for path in [
            "https://elsewhere.test/One.ttf",
            "/library/fonts/../One.ttf",
            "@elsewhere.test/One.ttf",
            "/library/fonts/",
        ] {
            assert_eq!(listed("One-Regular.ttf", Some(path)), 1, "{path}");
        }
    }
}
