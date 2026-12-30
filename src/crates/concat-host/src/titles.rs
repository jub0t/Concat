// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah and Concat contributors

//! Titles and shapes, rendered and remembered.
//!
//! The flattener leaves text and shape clips out on purpose: the compositor
//! only knows pictures. This is where a title or a shape becomes one. Each
//! clip's style is painted by `concat-text` onto a frame-sized transparent
//! PNG in the app's data directory, and the clip rejoins the flattened list
//! as an image clip pointing at that file, carrying the clip's timing,
//! transform and opacity. The monitor, playback prefetch and the exporter
//! then treat it as any other still.
//!
//! The file is keyed by everything that changes the pixels - the style, the
//! frame size, the fonts the project carries - so a title that has not
//! changed is never painted twice, across sessions included. What a title
//! does *not* key on is where it sits or when it plays: moving one is free.
//! A shape is a title with no words, as far as this file is concerned.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use concat_core::frame::Frame;
use concat_core::shader::RevealMap;
use concat_media::SparseStill;

use concat_doc::model::{
    Color, Content, Item, ItemId, LineHead, Model, ShapeKind, ShapeStyle, StrokeAlign, StrokeDash,
    TextAlign, TextRun, Title, WordMotion, WordMotionKind, WordTime,
};
use concat_export::{ClipKind, ExportClip};
use concat_text::{Align, Figure, Fonts, TitleRun, TitleStyle, WordRect};

use crate::dirs::AppDirs;

/// One title or shape, ready for the compositor.
#[derive(Clone)]
pub struct TitleClip {
    /// The text or shape clip this was painted from.
    pub clip_id: ItemId,
    /// The image clip that stands in for it.
    pub clip: ExportClip,
    /// The painted block's size in frame pixels, for an outline on a monitor.
    pub block: (u32, u32),
    /// Where that block's centre is, as an offset in frame pixels from the
    /// clip's own centre: zero for a centred title, half a block to the
    /// right for a left-aligned one, whose block starts at the clip's
    /// position. See `concat_text::Align`.
    pub offset: (i32, i32),
    /// The pixels, when the title was painted in memory rather than to
    /// disk: what the monitor is to hold under `clip.path`, a name no file
    /// has, as the part of the canvas with ink. See [`Titles::clips_live`].
    pub held: Option<Arc<SparseStill>>,
}

/// What is painted: a title's words or a shape's figure. One painter for
/// both, since they are cached, keyed and handed on the same way.
#[derive(Clone, Copy)]
enum Painting<'a> {
    Title(&'a Title),
    /// A title while one of its timed words is said: each word in its
    /// look by where it stands against that one.
    Spoken(&'a Title, Moment),
    Shape(&'a ShapeStyle),
}

impl<'a> Painting<'a> {
    /// The title painted, for a title in either of its paintings.
    fn text(self) -> Option<&'a Title> {
        match self {
            Painting::Title(title) | Painting::Spoken(title, _) => Some(title),
            Painting::Shape(_) => None,
        }
    }
}

/// Which word of a title is being said, and what of the title is painted
/// for it.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Moment {
    /// The word said, counted among the title's timed words.
    word: usize,
    /// What is painted.
    layer: Layer,
    /// The spoken colour the title takes from its lane's variety, over
    /// its spoken look's.
    tint: Option<Color>,
}

/// What of a title is painted for a word said: all of it, or - where the
/// word comes in with a move of its own - all of it but that word, and
/// that word alone over it, which is what moves.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Layer {
    Whole,
    Without,
    Alone,
}

/// What one render left behind.
#[derive(Clone, Debug)]
struct Art {
    block: (u32, u32),
    offset: (i32, i32),
    /// The canvas the painting is on: the frame, or larger by the same
    /// margin either side where the title's ink runs past the frame's
    /// edges. See `concat_text::Rendered::overscan`.
    canvas: (u32, u32),
    /// The title's per-word reveal order, baked once here rather than on
    /// every clip build - see `concat_core::RevealMap`. `None` for shapes
    /// and titles with fewer than two words, whose reveal map would be all
    /// zeros (identical to [`RevealMap::identity`]).
    reveal: Option<Arc<RevealMap>>,
    /// The box round the spoken word, on the canvas, for a title painted
    /// while a word is said: what that word's move is about.
    focus: Option<WordRect>,
}

/// The title painter and its cache.
pub struct Titles {
    dir: PathBuf,
    /// Where the caption styles' sample cards are kept.
    previews: PathBuf,
    /// The system's faces plus the project's files, loaded once each.
    fonts: Mutex<Option<Fonts>>,
    /// Where Concat keeps fonts on this computer; see [`Titles::font_at`].
    font_folders: [PathBuf; 2],
    loaded_files: Mutex<HashSet<String>>,
    /// What is known to be on disk, by key, bounded least-recently-used.
    memo: Mutex<MemoCache>,
    /// Titles painted live, by key: every title on the timeline, and the
    /// most recently asked for of the rest, so a width dragged back and
    /// forth over the same values paints each once.
    live: Mutex<LivePaintings>,
    /// The live painting last shown of each clip, by its id and which of
    /// its words is said (zero for a title drawn whole): what stands in
    /// while its new look paints. See [`Titles::ready_live`].
    shown: Mutex<HashMap<(ItemId, usize), u64>>,
}

/// The live paintings kept, in bytes of pixels, beyond the ones the
/// timeline is showing; see [`LivePaintings`]. Each is held as the part of
/// its canvas with ink - a caption's line of words, a few hundred
/// kilobytes at 1080p, where the whole canvas was 8 MB - so this keeps
/// hundreds.
const LIVE_BYTES: usize = 128 * 1024 * 1024;

/// The most the paintings of the titles on the timeline may hold between
/// them, in bytes of pixels: well over a thousand captions' words. Past it
/// the first painted are kept and the rest painted again each time; see
/// [`LivePaintings::keep`].
const LIVE_CEILING: usize = 512 * 1024 * 1024;

/// A `1 / part` share of a machine's `total` memory, never less than
/// `floor`: what the live paintings may hold on a machine that has more
/// to give. On 16 GB, half a gigabyte kept and two in all; on 64 GB, two
/// and eight - several hundred captions at the monitor's size, held as a
/// drag repaints the one being moved, where a fixed ceiling painted every
/// caption past it again at each step.
fn live_share(total: Option<u64>, part: u64, floor: usize) -> usize {
    total
        .and_then(|total| usize::try_from(total / part).ok())
        .map_or(floor, |share| share.max(floor))
}

/// The most entries [`Titles::memo`] keeps in memory. Entries evicted from
/// memory stay on disk with their sidecar and are reloaded on demand.
const MEMO_MAX_ENTRIES: usize = 512;

/// The most reveal-map bytes [`Titles::memo`] keeps in memory.
const MEMO_MAX_BYTES: usize = 64 * 1024 * 1024;

/// Bytes held by an optional reveal map.
fn reveal_bytes(reveal: &Option<Arc<RevealMap>>) -> usize {
    reveal.as_ref().map_or(0, |map| map.bytes())
}

/// Bounded LRU cache for disk-backed [`Art`] metadata and reveal maps.
struct MemoCache {
    entries: HashMap<u64, (Art, usize, u64)>,
    tick: u64,
    bytes: usize,
    max_entries: usize,
    max_bytes: usize,
}

impl MemoCache {
    fn new(max_entries: usize, max_bytes: usize) -> Self {
        Self {
            entries: HashMap::new(),
            tick: 0,
            bytes: 0,
            max_entries,
            max_bytes,
        }
    }

    fn contains_key(&self, key: &u64) -> bool {
        self.entries.contains_key(key)
    }

    fn get(&mut self, key: &u64) -> Option<Art> {
        self.tick += 1;
        let tick = self.tick;
        let (art, _, used) = self.entries.get_mut(key)?;
        *used = tick;
        Some(art.clone())
    }

    fn insert(&mut self, key: u64, art: Art) {
        self.tick += 1;
        let size = reveal_bytes(&art.reveal);
        if let Some((_, old_size, _)) = self.entries.insert(key, (art, size, self.tick)) {
            self.bytes -= old_size;
        }
        self.bytes += size;
        self.shrink_to(self.max_entries, self.max_bytes);
    }

    fn shrink_to(&mut self, max_entries: usize, max_bytes: usize) {
        while self.entries.len() > max_entries || self.bytes > max_bytes {
            let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, (_, _, used))| *used)
                .map(|(key, _)| *key)
            else {
                break;
            };
            if let Some((_, size, _)) = self.entries.remove(&oldest) {
                self.bytes -= size;
            }
        }
    }

    fn clear(&mut self) {
        self.entries.clear();
        self.bytes = 0;
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.entries.len()
    }

    #[cfg(test)]
    fn reveal_bytes(&self) -> usize {
        self.entries.values().map(|(_, size, _)| *size).sum()
    }
}

/// One live painting, and the pass that last asked for it.
struct LivePainting {
    art: Art,
    held: Arc<SparseStill>,
    bytes: usize,
    used: u64,
}

/// The titles painted live, by key, least recently used out first.
///
/// Every live ask paints every title on the timeline in turn, the same
/// order each time. Kept first in, first out - and a hit not counting as a
/// use - past 64 half-size portrait titles each one asked for was the one
/// thrown out the step before, so every title was painted again on every
/// change, and the editor lagged (#261). Now what the pass in hand has
/// asked for is never thrown out for the byte budget: the floor is every
/// title on the timeline, up to [`LIVE_CEILING`].
struct LivePaintings {
    kept: HashMap<u64, LivePainting>,
    /// Which pass over the timeline this is; see [`LivePaintings::begin`].
    pass: u64,
    /// Bytes of pixels held.
    bytes: usize,
    /// What the paintings past passes asked for may hold.
    budget: usize,
    /// What all of them may hold.
    ceiling: usize,
}

impl LivePaintings {
    fn new(budget: usize, ceiling: usize) -> Self {
        LivePaintings {
            kept: HashMap::new(),
            pass: 0,
            bytes: 0,
            budget,
            ceiling,
        }
    }

    /// Starts a pass over the timeline: what it asks for is held whatever
    /// the budget.
    fn begin(&mut self) {
        self.pass += 1;
    }

    /// The painting under `key`, now the most recently used.
    fn get(&mut self, key: u64) -> Option<(Art, Arc<SparseStill>)> {
        let pass = self.pass;
        self.kept.get_mut(&key).map(|painting| {
            painting.used = pass;
            (painting.art.clone(), Arc::clone(&painting.held))
        })
    }

    /// Whether a painting is kept under `key`, without counting it a use.
    fn has(&self, key: u64) -> bool {
        self.kept.contains_key(&key)
    }

    /// Keeps a painting under `key`. Over the budget, the least recently
    /// used go first, never one this pass has asked for. Over the ceiling
    /// with nothing else left, the one just painted is not kept: the ones
    /// painted before it stay for the next pass, rather than each pushing
    /// out the one it will want next. The newest is always kept alone.
    fn keep(&mut self, key: u64, art: Art, held: Arc<SparseStill>) {
        let size = held.bytes() + reveal_bytes(&art.reveal);
        let painting = LivePainting {
            art,
            held,
            bytes: size,
            used: self.pass,
        };
        if let Some(old) = self.kept.insert(key, painting) {
            self.bytes -= old.bytes;
        }
        self.bytes += size;
        while self.bytes > self.budget {
            let oldest = self
                .kept
                .iter()
                .filter(|(_, painting)| painting.used < self.pass)
                .min_by_key(|(_, painting)| painting.used)
                .map(|(key, _)| *key);
            let Some(oldest) = oldest else { break };
            self.drop_key(oldest);
        }
        if self.bytes > self.ceiling && self.kept.len() > 1 {
            self.drop_key(key);
        }
    }

    fn trim(&mut self) {
        let pass = self.pass;
        let stale: Vec<u64> = self
            .kept
            .iter()
            .filter(|(_, painting)| painting.used < pass)
            .map(|(key, _)| *key)
            .collect();
        for key in stale {
            self.drop_key(key);
        }
    }

    fn clear(&mut self) {
        self.kept.clear();
        self.bytes = 0;
    }

    fn drop_key(&mut self, key: u64) {
        if let Some(gone) = self.kept.remove(&key) {
            self.bytes -= gone.bytes;
        }
    }
}

impl Titles {
    /// A painter that caches under the app's data directory.
    pub fn new(dirs: &AppDirs) -> Titles {
        let dir = dirs.data.join("titles");
        sweep(&dir, TITLES_KEPT);
        Titles {
            dir,
            previews: dirs.data.join("caption-previews"),
            fonts: Mutex::new(None),
            font_folders: [
                crate::text_presets::fonts_dir(dirs),
                crate::packs::fonts(dirs),
            ],
            loaded_files: Mutex::new(HashSet::new()),
            memo: Mutex::new(MemoCache::new(MEMO_MAX_ENTRIES, MEMO_MAX_BYTES)),
            live: Mutex::new(LivePaintings::new(
                live_share(crate::memory::total(), 32, LIVE_BYTES),
                live_share(crate::memory::total(), 8, LIVE_CEILING),
            )),
            shown: Mutex::new(HashMap::new()),
        }
    }

    /// Trims cached title metadata and live paintings not used by the most
    /// recent pass, leaving on-disk PNGs and sidecars untouched.
    pub fn trim(&self) {
        self.memo
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .shrink_to(MEMO_MAX_ENTRIES / 4, MEMO_MAX_BYTES / 4);
        self.live.lock().unwrap_or_else(|e| e.into_inner()).trim();
    }

    /// Drops all in-memory title metadata, live paintings, and last-shown
    /// placeholders, for when a project closes.
    pub fn clear(&self) {
        self.memo.lock().unwrap_or_else(|e| e.into_inner()).clear();
        self.live.lock().unwrap_or_else(|e| e.into_inner()).clear();
        self.shown.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }

    /// Every text and shape clip on the active timeline, as an image clip
    /// each, for a `width` × `height` frame. One that fails to paint is left
    /// out and said once on stderr; the rest of the edit still renders.
    pub fn clips(&self, project: &Model, width: u32, height: u32) -> Vec<TitleClip> {
        self.clips_with(project, width, height, false, true, None)
            .unwrap_or_default()
            .0
    }

    /// [`Titles::clips`] for a job that can be stopped while its titles
    /// paint - an export: hundreds of captions are seconds of painting on a
    /// phone. None once `cancel` is set, the paintings finished so far kept
    /// for the next time they are asked for.
    pub fn clips_unless(
        &self,
        project: &Model,
        width: u32,
        height: u32,
        cancel: &AtomicBool,
    ) -> Option<Vec<TitleClip>> {
        self.clips_with(project, width, height, false, true, Some(cancel))
            .map(|(clips, _)| clips)
    }

    /// [`Titles::clips`] without painting: the titles painted already, and
    /// whether that is every one. For the window, which must never wait on
    /// a painter (hundreds of captions are seconds of painting on a phone)
    /// and paints what is missing on a thread of its own, drawing what is
    /// there meanwhile.
    pub fn ready(&self, project: &Model, width: u32, height: u32) -> (Vec<TitleClip>, bool) {
        self.clips_with(project, width, height, false, false, None)
            .unwrap_or_default()
    }

    /// [`Titles::clips`] for a monitor showing a change as it is made:
    /// every title is painted in memory at `width` by `height` - the
    /// monitor's own size, not the output's - and comes back with its
    /// pixels under a name no file has, for the monitor to hold. Nothing
    /// touches the disk, which is what makes a drag smooth: a PNG per
    /// pointer step, encoded, written and decoded again, was the lag.
    pub fn clips_live(&self, project: &Model, width: u32, height: u32) -> Vec<TitleClip> {
        self.clips_with(project, width, height, true, true, None)
            .unwrap_or_default()
            .0
    }

    /// [`Titles::clips_live`] without painting: the titles painted in
    /// memory already, and whether that is every one - what a window draws
    /// while [`Titles::paint_live_all`] paints the rest off its thread.
    pub fn ready_live(&self, project: &Model, width: u32, height: u32) -> (Vec<TitleClip>, bool) {
        self.clips_with(project, width, height, true, false, None)
            .unwrap_or_default()
    }

    /// For a change in flight: [`Titles::clips_live`] when `most` titles or
    /// fewer are not painted in memory yet - the one being changed, and so
    /// painted on the spot - and [`Titles::ready_live`] otherwise, leaving
    /// a timeline of captions not yet painted to [`Titles::paint_live_all`]
    /// rather than holding the window while it paints them all.
    pub fn clips_live_within(
        &self,
        project: &Model,
        width: u32,
        height: u32,
        most: usize,
    ) -> (Vec<TitleClip>, bool) {
        let missing = {
            let live = self.live.lock().unwrap_or_else(|e| e.into_inner());
            let mut seen = HashSet::new();
            self.keys_of(project, width, height)
                .into_iter()
                .flatten()
                .filter(|(key, _)| seen.insert(*key) && !live.has(*key))
                .count()
        };
        if missing <= most {
            (self.clips_live(project, width, height), true)
        } else {
            self.ready_live(project, width, height)
        }
    }

    /// Paints in memory every title on the timeline not painted there yet,
    /// on every core: the work [`Titles::ready_live`] leaves.
    pub fn paint_live_all(&self, project: &Model, width: u32, height: u32) {
        let keys = self.keys_of(project, width, height);
        self.paint_ahead(project, width, height, true, &keys, &|| false);
        // One alone is left to the pass by paint_ahead; paint it here.
        for (key, painting) in keys.into_iter().flatten() {
            if !self.live.lock().unwrap_or_else(|e| e.into_inner()).has(key) {
                let mut fonts = self.fonts.lock().unwrap_or_else(|e| e.into_inner());
                let fonts = self.fonts_for(project, &mut fonts);
                if let Err(error) = self.paint_live(fonts, key, painting, width, height) {
                    log::warn!("title: {error}");
                }
            }
        }
    }

    /// A text preset's card: its own words in its own look, painted as a
    /// title is and sized to the card, on a dark ground, or a light one
    /// for a look too dark to be seen there; as the PNG's path. `font` is
    /// the file its face is in, for a face the app does not carry. Painted
    /// once and kept, as a caption style's is.
    pub fn text_card(&self, look: &Title, font: Option<&Path>) -> Result<PathBuf, String> {
        let mut style = title_style(look);
        style.max_width = 0.0;
        style.max_height = 0.0;
        let mut bytes = format!("text:{style:?}:{font:?}").into_bytes();
        bytes.extend_from_slice(&PREVIEW.0.to_le_bytes());
        bytes.extend_from_slice(&PREVIEW.1.to_le_bytes());
        // 1: the first of them.
        bytes.extend_from_slice(&1u32.to_le_bytes());
        let path = self
            .previews
            .join(format!("text-{:016x}.png", crate::media::fnv1a(&bytes)));
        if path.is_file() {
            return Ok(path);
        }
        let card = {
            let mut fonts = self.fonts.lock().unwrap_or_else(|e| e.into_inner());
            let fonts = fonts.get_or_insert_with(Fonts::new);
            if let Some(file) = font {
                let mut loaded = self.loaded_files.lock().unwrap_or_else(|e| e.into_inner());
                if loaded.insert(file.to_string_lossy().into_owned()) {
                    fonts.add_file(file);
                }
            }
            // Measured small, where the words sit on the lines they are
            // written in, then grown to the card. On a canvas twice as
            // wide, so words held at an edge have the room centred ones do.
            let small = PREVIEW_SIZE / style.font_size.max(0.001);
            grown(&mut style, small);
            let wide = PREVIEW.0 * 2;
            let measured = concat_text::render_frame(fonts, &style, wide, PREVIEW.1)
                .map_err(|error| error.to_string())?;
            let fill = |share: f64, of: u32, is: u32| share * f64::from(of) / f64::from(is.max(1));
            grown(
                &mut style,
                fill(PREVIEW_FILL.0, PREVIEW.0, measured.block_width).min(fill(
                    PREVIEW_FILL.1,
                    PREVIEW.1,
                    measured.block_height,
                )),
            );
            let painted = concat_text::render_frame(fonts, &style, wide, PREVIEW.1)
                .map_err(|error| error.to_string())?;
            card_of(&painted)
        };
        let png = crate::media::encode_png(&card)?;
        std::fs::create_dir_all(&self.previews).map_err(|error| error.to_string())?;
        std::fs::write(&path, png).map_err(|error| error.to_string())?;
        Ok(path)
    }

    /// A card showing caption style `package` with `line` on it: the line
    /// as two lines, one word said, on a dark neutral ground, as the PNG's
    /// path. Painted once, then kept under the data directory by
    /// everything that is drawn.
    pub fn caption_preview(
        &self,
        package: &crate::caption_styles::CaptionPackage,
        line: &str,
    ) -> Result<PathBuf, String> {
        // Two lines, whatever the style's layout: the card shows the
        // look, not the timing.
        let title = card_title(package, line);
        let moment = Moment {
            word: 1.min(title.words.len().saturating_sub(1)),
            layer: Layer::Whole,
            tint: card_tint(&title, 0),
        };
        let (mut style, _) = spoken_style(&title, moment);
        let mut bytes = format!("preview:{style:?}").into_bytes();
        bytes.extend_from_slice(&PREVIEW.0.to_le_bytes());
        bytes.extend_from_slice(&PREVIEW.1.to_le_bytes());
        // 2: the line is sized to fill the card.
        bytes.extend_from_slice(&2u32.to_le_bytes());
        let path = self
            .previews
            .join(format!("{:016x}.png", crate::media::fnv1a(&bytes)));
        if path.is_file() {
            return Ok(path);
        }
        let png = {
            let mut fonts = self.fonts.lock().unwrap_or_else(|e| e.into_inner());
            let fonts = fonts.get_or_insert_with(Fonts::new);
            let grow = card_grow(fonts, &style)?;
            grown(&mut style, grow);
            concat_text::render_over(fonts, &style, PREVIEW.0, PREVIEW.1, PREVIEW_GROUND)
                .map_err(|error| error.to_string())?
        };
        std::fs::create_dir_all(&self.previews).map_err(|error| error.to_string())?;
        std::fs::write(&path, png).map_err(|error| error.to_string())?;
        Ok(path)
    }

    /// Caption style `package` playing `line` on its card, word by word:
    /// the line cut into captions as the style cuts them, and a frame for
    /// each word as it is said - the whole caption, or for a style whose
    /// words move, the caption without the word and the word alone, for
    /// whoever plays the card to move. Painted once and kept, as the
    /// still is.
    pub fn caption_card(
        &self,
        package: &crate::caption_styles::CaptionPackage,
        line: &str,
    ) -> Result<CaptionCard, String> {
        let still = self.caption_preview(package, line)?;
        let moves = package
            .look
            .word_looks
            .as_ref()
            .and_then(|looks| looks.motion.as_ref())
            .is_some_and(|motion| !matches!(motion.kind, WordMotionKind::Unknown(_)));
        let pages = card_pages(line, package.layout);
        let mut bytes = format!(
            "card:{:?}:{:?}:{pages:?}:{moves}",
            package.title(PREVIEW_SIZE),
            package.layout
        )
        .into_bytes();
        bytes.extend_from_slice(&PREVIEW.0.to_le_bytes());
        bytes.extend_from_slice(&PREVIEW.1.to_le_bytes());
        // 1: the first frames.
        bytes.extend_from_slice(&1u32.to_le_bytes());
        let folder = self
            .previews
            .join(format!("card-{:016x}", crate::media::fnv1a(&bytes)));
        let index = folder.join("card.json");
        if let Some(frames) = std::fs::read(&index)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Vec<CardIndex>>(&bytes).ok())
        {
            let frames: Vec<CardFrame> = frames
                .into_iter()
                .map(|frame| frame.frame(&folder))
                .collect();
            if frames.iter().all(|frame| frame.base.is_file()) {
                return Ok(CaptionCard { still, frames });
            }
        }
        let titles: Vec<Title> = pages.iter().map(|page| card_title(package, page)).collect();
        let mut fonts = self.fonts.lock().unwrap_or_else(|e| e.into_inner());
        let fonts = fonts.get_or_insert_with(Fonts::new);
        // One size for every caption the line makes, the largest at which
        // each fits, so a word does not change size between them.
        let mut grow = f64::INFINITY;
        for (at, title) in titles.iter().enumerate() {
            let moment = Moment {
                word: 0,
                layer: Layer::Whole,
                tint: card_tint(title, at),
            };
            grow = grow.min(card_grow(fonts, &spoken_style(title, moment).0)?);
        }
        std::fs::create_dir_all(&folder).map_err(|error| error.to_string())?;
        let mut written = Vec::new();
        for (at, title) in titles.iter().enumerate() {
            let tint = card_tint(title, at);
            for word in 0..title.words.len() {
                let name = format!("{:02}", written.len());
                let layer = if moves { Layer::Without } else { Layer::Whole };
                let (mut style, _) = spoken_style(title, Moment { word, layer, tint });
                grown(&mut style, grow);
                let base =
                    concat_text::render_over(fonts, &style, PREVIEW.0, PREVIEW.1, PREVIEW_GROUND)
                        .map_err(|error| error.to_string())?;
                std::fs::write(folder.join(format!("{name}-base.png")), base)
                    .map_err(|error| error.to_string())?;
                let mut entry = CardIndex {
                    base: format!("{name}-base.png"),
                    word: None,
                    focus: None,
                };
                if moves {
                    let (mut alone, spoken) = spoken_style(
                        title,
                        Moment {
                            word,
                            layer: Layer::Alone,
                            tint,
                        },
                    );
                    grown(&mut alone, grow);
                    let painted = concat_text::render(fonts, &alone, PREVIEW.0, PREVIEW.1)
                        .map_err(|error| error.to_string())?;
                    let (wide, tall) = (
                        f64::from(painted.width.max(1)),
                        f64::from(painted.height.max(1)),
                    );
                    entry.focus = spoken
                        .and_then(|run| painted.runs.get(run).copied().flatten())
                        .map(|rect| {
                            [
                                f64::from(rect.x) / wide,
                                f64::from(rect.y) / tall,
                                f64::from(rect.width) / wide,
                                f64::from(rect.height) / tall,
                            ]
                        });
                    std::fs::write(folder.join(format!("{name}-word.png")), painted.png)
                        .map_err(|error| error.to_string())?;
                    entry.word = Some(format!("{name}-word.png"));
                }
                written.push(entry);
            }
        }
        let json = serde_json::to_vec(&written).map_err(|error| error.to_string())?;
        std::fs::write(&index, json).map_err(|error| error.to_string())?;
        Ok(CaptionCard {
            still,
            frames: written
                .into_iter()
                .map(|frame| frame.frame(&folder))
                .collect(),
        })
    }

    fn clips_with(
        &self,
        project: &Model,
        width: u32,
        height: u32,
        live: bool,
        paint: bool,
        cancel: Option<&AtomicBool>,
    ) -> Option<(Vec<TitleClip>, bool)> {
        let stopped = || cancel.is_some_and(|cancel| cancel.load(Ordering::Relaxed));
        if live {
            self.live.lock().unwrap_or_else(|e| e.into_inner()).begin();
        }
        let keys = self.keys_of(project, width, height);
        if paint {
            self.paint_ahead(project, width, height, live, &keys, &stopped);
        }
        if stopped() {
            return None;
        }
        let mut out = Vec::new();
        let mut complete = true;
        // A word drawn alone over its caption is a second picture on the
        // caption's lane at once, and a lane draws one picture at a time:
        // it goes on a lane of its own above every lane, in the order of
        // the lanes the words are on.
        let lanes = project
            .view
            .showing
            .map_or(0, |sequence| project.lanes.index().of(sequence).count());
        for (placed, key) in placed(project).into_iter().zip(keys) {
            let Placed {
                id,
                item: clip,
                index,
                visible,
                word,
            } = placed;
            let slot = (
                id,
                word.map_or(0, |word| 3 * word.index + word.layer as usize),
            );
            let Some((key, painting)) = key else {
                continue;
            };
            if stopped() {
                return None;
            }
            let key = if paint {
                key
            } else if live {
                let held = self.live.lock().unwrap_or_else(|e| e.into_inner());
                if held.has(key) {
                    key
                } else {
                    complete = false;
                    // Its new look not painted yet: the last one shown of
                    // this clip stands in until it is, so an edit to every
                    // caption at once leaves them showing, not gone.
                    let shown = self.shown.lock().unwrap_or_else(|e| e.into_inner());
                    match shown.get(&slot).copied().filter(|last| held.has(*last)) {
                        Some(last) => last,
                        None => continue,
                    }
                }
            } else if self.kept_painting(key, width, height).is_none() {
                complete = false;
                continue;
            } else {
                key
            };
            if live {
                self.shown
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(slot, key);
            }
            let painted = if live {
                self.painted_live(project, key, painting, width, height)
                    .map(|(path, art, held)| (path, art, Some(held)))
            } else {
                self.painted(project, key, painting, width, height)
                    .map(|(path, art)| (path, art, None))
            };
            let base = picture_base(clip, index);
            let (path, art, held) = match painted {
                Ok(art) => art,
                Err(error) => {
                    log::warn!("title {id}: {error}");
                    continue;
                }
            };
            let whole = ExportClip {
                path: path.to_string_lossy().into_owned(),
                hidden: !visible,
                muted: true,
                volume: 0.0,
                // A title's width and height keys go the way its
                // constant pull does, below: never onto the glyphs.
                animation: concat_export::flatten::keys(clip)
                    .into_iter()
                    .filter(|key| {
                        painting.text().is_none()
                            || !matches!(key.property.as_str(), "stretchX" | "stretchY")
                    })
                    .collect(),
                // What a media clip carries in the flattening and a
                // title or a shape would otherwise lose here, starting
                // from blank: the Animate moves, the mask and the
                // fades. Without them no In, Out or Loop played on any
                // title, caption or shape.
                motion: base.motion,
                masks: concat_export::flatten::masks(clip),
                fade_in: base.fade_in,
                fade_out: base.fade_out,
                flip_h: clip.picture.flip_h,
                flip_v: clip.picture.flip_v,
                blend: base.blend.clone(),
                effects: concat_export::flatten::links(clip, &clip.effects),
                // A keyed property's keys travel absolute, on a
                // neutral base, as a media clip's do: the clip's own
                // offset under keys put the title at the two added,
                // away from the gizmo and often off the frame (#512).
                scale: base.scale,
                offset_x: base.offset_x,
                offset_y: base.offset_y,
                rotation: base.rotation,
                // A title is never pulled along an axis: its box is
                // sized by the style, and its glyphs keep their shape.
                // 0.2.2's side grips wrote a stretch onto title clips
                // to make a long caption fit, and honouring it here
                // kept those captions squashed after the wrap arrived.
                // https://github.com/jub0t/Concat/issues/119
                // A shape is pulled: that is how a square becomes
                // the rectangle that was wanted.
                stretch_x: match painting.text() {
                    Some(_) => 1.0,
                    None => base.stretch_x,
                },
                stretch_y: match painting.text() {
                    Some(_) => 1.0,
                    None => base.stretch_y,
                },
                // The style's own opacity multiplies the clip's: a
                // half-transparent title fades to half, not to solid.
                opacity: match painting.text() {
                    Some(text) => (base.opacity * text.opacity).clamp(0.0, 1.0),
                    None => base.opacity.clamp(0.0, 1.0),
                },
                // The canvas, which is the frame's size unless the
                // title's ink runs past the frame - a box pulled wider,
                // a word too long for a line - when it is larger and
                // drawn at one to one, so the ink is shown rather than
                // cut where the frame ends.
                media_width: Some(art.canvas.0),
                media_height: Some(art.canvas.1),
                overscan: overscan_of(art.canvas, width, height),
                has_audio: Some(false),
                // A shape has no words to reveal one at a time, and titles
                // with fewer than two words reveal identically everywhere.
                reveal_map: painting.text().and_then(|_| art.reveal.clone()),
                ..ExportClip::blank(ClipKind::Image, base.start, base.duration, index)
            };
            let item_seconds = whole.duration;
            out.push(TitleClip {
                clip_id: id,
                // A word's painting plays its share of the title's time,
                // and a word alone the move it comes in with.
                clip: match word {
                    Some(word) => {
                        let mut share = cut_to(whole, word.from, word.to);
                        if word.layer == Layer::Alone
                            && let Some(motion) = painting
                                .text()
                                .and_then(|text| text.word_looks.as_ref())
                                .and_then(|looks| looks.motion.as_ref())
                        {
                            let keys = motion_keys(
                                motion,
                                &share,
                                (word.said - word.from) * item_seconds,
                                art.focus,
                                art.canvas,
                                (width, height),
                            );
                            share.animation.extend(keys);
                            share.track += lanes;
                        }
                        share
                    }
                    None => whole,
                },
                block: art.block,
                offset: art.offset,
                held,
            });
        }
        Some((out, complete))
    }

    /// One style at one size, painted in memory: the name the monitor is
    /// to hold the pixels under, the block, and the pixels.
    fn painted_live(
        &self,
        project: &Model,
        key: u64,
        painting: Painting<'_>,
        width: u32,
        height: u32,
    ) -> Result<(PathBuf, Art, Arc<SparseStill>), String> {
        if let Some(found) = self.live_painting(key) {
            return Ok(found);
        }
        let mut fonts = self.fonts.lock().unwrap_or_else(|e| e.into_inner());
        let fonts = self.fonts_for(project, &mut fonts);
        self.paint_live(fonts, key, painting, width, height)
    }

    /// The live painting kept under `key`, if there is one.
    fn live_painting(&self, key: u64) -> Option<(PathBuf, Art, Arc<SparseStill>)> {
        let path = PathBuf::from(format!("memory://titles/{key:016x}"));
        let (art, held) = self
            .live
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(key)?;
        Some((path, art, held))
    }

    /// Paints one style in memory with `fonts`, and keeps it under `key`.
    fn paint_live(
        &self,
        fonts: &Fonts,
        key: u64,
        painting: Painting<'_>,
        width: u32,
        height: u32,
    ) -> Result<(PathBuf, Art, Arc<SparseStill>), String> {
        let path = PathBuf::from(format!("memory://titles/{key:016x}"));
        let mut focus = None;
        let rendered = match painting {
            Painting::Title(style) => {
                concat_text::render_frame(fonts, &title_style(style), width, height)
                    .map_err(|error| error.to_string())?
            }
            Painting::Spoken(style, moment) => {
                let (style, spoken) = spoken_style(style, moment);
                let mut rendered = concat_text::render_frame(fonts, &style, width, height)
                    .map_err(|error| error.to_string())?;
                focus = spoken.and_then(|run| rendered.runs.get(run).copied().flatten());
                rendered.runs.clear();
                rendered
            }
            Painting::Shape(style) => {
                concat_text::render_shape_frame(&shape_style(style), width, height)
                    .map_err(|error| error.to_string())?
            }
        };
        let art = Art {
            block: (rendered.block_width, rendered.block_height),
            offset: (rendered.block_dx, rendered.block_dy),
            canvas: (rendered.width, rendered.height),
            reveal: reveal_of(&rendered.words, rendered.width, rendered.height),
            focus,
        };
        let held = Arc::new(
            sparse_of(rendered.width, rendered.height, &rendered.rgba)
                .ok_or_else(|| "the painter returned a frame of the wrong size".to_owned())?,
        );
        self.live.lock().unwrap_or_else(|e| e.into_inner()).keep(
            key,
            art.clone(),
            Arc::clone(&held),
        );
        Ok((path, art, held))
    }

    /// The PNG for one style at one frame size, painted if it is not on disk
    /// yet, and the block it holds.
    fn painted(
        &self,
        project: &Model,
        key: u64,
        painting: Painting<'_>,
        width: u32,
        height: u32,
    ) -> Result<(PathBuf, Art), String> {
        if let Some(found) = self.kept_painting(key, width, height) {
            return Ok(found);
        }
        let mut fonts = self.fonts.lock().unwrap_or_else(|e| e.into_inner());
        let fonts = self.fonts_for(project, &mut fonts);
        self.paint_kept(fonts, key, painting, width, height)
    }

    /// The PNG kept under `key` and the block it holds, if it is on disk.
    fn kept_painting(&self, key: u64, width: u32, height: u32) -> Option<(PathBuf, Art)> {
        let png = self.dir.join(format!("{key:016x}.png"));
        let side = self.dir.join(format!("{key:016x}.json"));
        if let Some(art) = self
            .memo
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&key)
            && png.is_file()
        {
            return Some((png, art));
        }
        // On disk from an earlier session: the sidecar says how big the
        // block was and where, and which words it held, which the PNG
        // alone cannot.
        if png.is_file()
            && let Some(art) = read_block(&side, width, height)
        {
            self.remember(key, art.clone());
            return Some((png, art));
        }
        None
    }

    /// Paints one style with `fonts` into a PNG kept under `key`.
    fn paint_kept(
        &self,
        fonts: &Fonts,
        key: u64,
        painting: Painting<'_>,
        width: u32,
        height: u32,
    ) -> Result<(PathBuf, Art), String> {
        let png = self.dir.join(format!("{key:016x}.png"));
        let side = self.dir.join(format!("{key:016x}.json"));
        let mut focus = None;
        let rendered = match painting {
            Painting::Title(style) => {
                concat_text::render(fonts, &title_style(style), width, height)
                    .map_err(|error| error.to_string())?
            }
            Painting::Spoken(style, moment) => {
                let (style, spoken) = spoken_style(style, moment);
                let rendered = concat_text::render(fonts, &style, width, height)
                    .map_err(|error| error.to_string())?;
                focus = spoken.and_then(|run| rendered.runs.get(run).copied().flatten());
                rendered
            }
            Painting::Shape(style) => concat_text::render_shape(&shape_style(style), width, height)
                .map_err(|error| error.to_string())?,
        };
        std::fs::create_dir_all(&self.dir).map_err(|error| error.to_string())?;
        std::fs::write(&png, &rendered.png).map_err(|error| error.to_string())?;
        let art = Art {
            block: (rendered.block_width, rendered.block_height),
            offset: (rendered.block_dx, rendered.block_dy),
            canvas: (rendered.width, rendered.height),
            reveal: reveal_of(&rendered.words, rendered.width, rendered.height),
            focus,
        };
        let words: Vec<String> = rendered
            .words
            .iter()
            .map(|w| format!("[{},{},{},{}]", w.x, w.y, w.width, w.height))
            .collect();
        let _ = std::fs::write(
            &side,
            format!(
                "{{\"w\":{},\"h\":{},\"x\":{},\"y\":{},\"cw\":{},\"ch\":{},\"words\":[{}],\"focus\":{}}}",
                art.block.0,
                art.block.1,
                art.offset.0,
                art.offset.1,
                art.canvas.0,
                art.canvas.1,
                words.join(","),
                art.focus.map_or("null".to_owned(), |w| format!(
                    "[{},{},{},{}]",
                    w.x, w.y, w.width, w.height
                )),
            ),
        );
        self.remember(key, art.clone());
        Ok((png, art))
    }

    /// Paints every title and shape on the active timeline that is not
    /// painted yet, on every core at once, so the pass over the timeline
    /// after finds each one kept. A transcribed interview is hundreds of
    /// captions, each painted on its own; one after another they were
    /// seconds of a window that did not answer.
    ///
    /// The faces are shared by every thread: they are loaded first, with
    /// the project's own, and only read while the titles paint. Each
    /// thread stops at its next title once `stopped` says so.
    fn paint_ahead(
        &self,
        project: &Model,
        width: u32,
        height: u32,
        live: bool,
        keys: &[Option<(u64, Painting<'_>)>],
        stopped: &(dyn Fn() -> bool + Sync),
    ) {
        let mut seen = HashSet::new();
        let todo: Vec<(u64, Painting<'_>)> = keys
            .iter()
            .flatten()
            .copied()
            .filter(|(key, _)| seen.insert(*key))
            .filter(|(key, _)| {
                if live {
                    self.live_painting(*key).is_none()
                } else {
                    // Painted this session is enough to leave it to the
                    // pass, which looks for its file anyway: one look on
                    // the disk a title, not two.
                    !self
                        .memo
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .contains_key(key)
                        && self.kept_painting(*key, width, height).is_none()
                }
            })
            .collect();
        // One alone paints on this thread, in the pass, as it always did.
        if todo.len() < 2 {
            return;
        }
        let threads = std::thread::available_parallelism()
            .map_or(1, std::num::NonZero::get)
            .min(todo.len());
        let mut held = self.fonts.lock().unwrap_or_else(|e| e.into_inner());
        let fonts: &Fonts = self.fonts_for(project, &mut held);
        let next = std::sync::atomic::AtomicUsize::new(0);
        std::thread::scope(|scope| {
            for _ in 0..threads {
                scope.spawn(|| {
                    loop {
                        if stopped() {
                            return;
                        }
                        let at = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        let Some(&(key, painting)) = todo.get(at) else {
                            return;
                        };
                        // A failure is said by the pass, which paints that
                        // one again and logs why.
                        let _ = if live {
                            self.paint_live(fonts, key, painting, width, height)
                                .map(|_| ())
                        } else {
                            self.paint_kept(fonts, key, painting, width, height)
                                .map(|_| ())
                        };
                    }
                });
            }
        });
    }

    /// The faces, loaded once, with the project's own files added - each
    /// loaded once for the process.
    fn fonts_for<'a>(&self, project: &Model, held: &'a mut Option<Fonts>) -> &'a Fonts {
        let fonts = held.get_or_insert_with(Fonts::new);
        let mut loaded = self.loaded_files.lock().unwrap_or_else(|e| e.into_inner());
        for font in &project.fonts {
            // One that is nowhere yet is looked for again next time: the
            // library may be fetching it.
            if let Some(file) = self.font_at(&font.path)
                && loaded.insert(file.to_string_lossy().into_owned())
            {
                fonts.add_file(&file);
            }
        }
        fonts
    }

    /// Where a project's font is on this computer: where the project says,
    /// or, for a project made on another one, the file of that name among
    /// the fonts Concat keeps. None when it is in neither.
    fn font_at(&self, path: &str) -> Option<PathBuf> {
        if path.is_empty() {
            return None;
        }
        let said = Path::new(path);
        if said.is_file() {
            return Some(said.to_owned());
        }
        // Either system's separators: the other computer may run the other.
        let name = path.rsplit(['/', '\\']).next()?;
        self.font_folders
            .iter()
            .map(|folder| folder.join(name))
            .find(|file| file.is_file())
    }

    /// Each clip's key and painting, in the timeline's order - `None` for a
    /// clip that is neither a title nor a shape - so a pass names each once.
    /// A clip with no style of its own is painted in `plain`.
    fn keys_of<'a>(
        &self,
        project: &'a Model,
        width: u32,
        height: u32,
    ) -> Vec<Option<(u64, Painting<'a>)>> {
        let mut faces = Vec::new();
        for font in &project.fonts {
            faces.extend_from_slice(font.family.as_bytes());
            faces.push(0);
            faces.extend_from_slice(font.path.as_bytes());
            faces.push(0);
            // A title painted before its font was here is painted again.
            if let Some(file) = self.font_at(&font.path)
                && file != Path::new(&font.path)
            {
                faces.extend_from_slice(file.to_string_lossy().as_bytes());
                faces.push(0);
            }
        }
        keys_of(project, &faces, width, height)
    }

    fn remember(&self, key: u64, art: Art) {
        self.memo
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key, art);
    }
}

/// Everything the pixels depend on, hashed. Placement and timing are left
/// out on purpose; see the module docs.
///
/// FNV-1a over the bytes, as the other caches on disk are keyed, because a
/// file's name has to mean the same thing after a toolchain upgrade and the
/// standard hasher makes no such promise.
/// See [`Titles::keys_of`]; `faces` says which fonts the project's are.
fn keys_of<'a>(
    project: &'a Model,
    faces: &[u8],
    width: u32,
    height: u32,
) -> Vec<Option<(u64, Painting<'a>)>> {
    placed(project)
        .into_iter()
        .map(|placed| {
            let painting = match (&placed.item.content, placed.word) {
                (Content::Title(title), Some(word)) => Painting::Spoken(
                    title,
                    Moment {
                        word: word.index,
                        layer: word.layer,
                        tint: word.tint,
                    },
                ),
                (Content::Title(title), None) => Painting::Title(title),
                (Content::Shape(shape), _) => Painting::Shape(shape),
                _ => return None,
            };
            Some((key_of(faces, painting, width, height), painting))
        })
        .collect()
}

/// An item of the sequence showing, where it is drawn: the whole of it, or
/// for a title drawn a word at a time, one word's share.
struct Placed<'a> {
    id: ItemId,
    item: &'a Item,
    /// Its lane's place in the stack, from the bottom.
    index: usize,
    /// Whether its lane's pictures are drawn.
    visible: bool,
    /// The word said in this share of the title, or none for the whole.
    word: Option<WordPart>,
}

/// One timed word's share of a title drawn a word at a time: which word,
/// from where to where in the item, as fractions of its length, when the
/// word itself starts, and what of the title is painted for it.
#[derive(Clone, Copy, Debug, PartialEq)]
struct WordPart {
    index: usize,
    from: f64,
    to: f64,
    /// When the word starts being said, as a fraction of the item.
    said: f64,
    layer: Layer,
    /// The spoken colour from its lane's variety.
    tint: Option<Color>,
}

/// The shares of `item`'s time a title with timed words and looks for
/// them is drawn in, one a word said: each from its word's start to the
/// next word's, the first from the item's start and the last to its end,
/// as the item shows its content from its `offset`. Words said outside
/// what the item shows have no share. Where the spoken word comes in with
/// a move, each share is two: the title without the word, and the word
/// alone over it. Empty for a title drawn whole.
fn word_parts(item: &Item, title: &Title, tint: Option<Color>) -> Vec<WordPart> {
    let Some(looks) = &title.word_looks else {
        return Vec::new();
    };
    if looks.is_plain() || title.words.is_empty() {
        return Vec::new();
    }
    let length = concat_doc::TickDur::from(item.len).display_seconds();
    if length <= 0.0 {
        return Vec::new();
    }
    let moves = looks
        .motion
        .as_ref()
        .is_some_and(|motion| !matches!(motion.kind, WordMotionKind::Unknown(_)));
    let layers: &[Layer] = if moves {
        &[Layer::Without, Layer::Alone]
    } else {
        &[Layer::Whole]
    };
    let shown_from = item.offset.display_seconds();
    let last = title.words.len() - 1;
    let at = |seconds: f64| ((seconds - shown_from) / length).clamp(0.0, 1.0);
    title
        .words
        .iter()
        .enumerate()
        .filter_map(|(index, word)| {
            let from = if index == 0 { 0.0 } else { at(word.start) };
            let to = match title.words.get(index + 1) {
                Some(next) if index < last => at(next.start),
                _ => 1.0,
            };
            (to - from > 1e-9).then_some((index, from, to, at(word.start)))
        })
        .flat_map(|(index, from, to, said)| {
            layers.iter().map(move |&layer| WordPart {
                index,
                from,
                to,
                said,
                layer,
                tint,
            })
        })
        .collect()
}

/// Every item of the sequence showing, lane by lane from the bottom and in
/// time order on each: the order the flattener lists them in. A title
/// drawn a word at a time is there once a word, in order.
fn placed(model: &Model) -> Vec<Placed<'_>> {
    let Some(sequence) = model.view.showing else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (index, (lane_id, _)) in model.lanes.index().of(sequence).enumerate() {
        let visible = model.lanes.get(lane_id).is_none_or(|lane| lane.visible);
        // The captions along the lane that take a variety's colours in
        // turn, counted, and the colour the one before took.
        let (mut varied, mut before) = (0usize, None);
        for (id, _, _) in model.items.index().on_lane(lane_id) {
            if let Some(item) = model.items.get(id) {
                let item = item.as_ref();
                let parts = match &item.content {
                    Content::Title(title) => {
                        let variety = title
                            .word_looks
                            .as_ref()
                            .and_then(|looks| looks.variety.as_ref())
                            .filter(|_| !title.words.is_empty());
                        let tint = variety.and_then(|variety| {
                            let pick = variety.pick(varied, before)?;
                            varied += 1;
                            before = Some(pick);
                            variety.colors.get(pick).copied()
                        });
                        word_parts(item, title, tint)
                    }
                    _ => Vec::new(),
                };
                if parts.is_empty() {
                    out.push(Placed {
                        id,
                        item,
                        index,
                        visible,
                        word: None,
                    });
                }
                out.extend(parts.into_iter().map(|part| Placed {
                    id,
                    item,
                    index,
                    visible,
                    word: Some(part),
                }));
            }
        }
    }
    out
}

/// What a title or a shape shares with any picture of a file: its time,
/// its placement on a neutral base where it is keyed, its fades, its
/// moves and its blend, as the flattener works them out.
fn picture_base(item: &Item, index: usize) -> ExportClip {
    let p = &item.picture;
    let base = |n: &concat_doc::model::Animated<f64>, neutral: f64| {
        if n.is_keyed() { neutral } else { n.value }
    };
    let blank = ExportClip::blank(
        ClipKind::Image,
        item.start.display_seconds(),
        concat_doc::TickDur::from(item.len).display_seconds(),
        index,
    );
    ExportClip {
        scale: base(&p.scale, 1.0),
        offset_x: base(&p.offset_x, 0.0),
        offset_y: base(&p.offset_y, 0.0),
        rotation: base(&p.rotation, 0.0),
        stretch_x: base(&p.stretch_x, 1.0),
        stretch_y: base(&p.stretch_y, 1.0),
        opacity: base(&p.opacity, 1.0),
        fade_in: item.sound.fade_in.display_seconds(),
        fade_out: item.sound.fade_out.display_seconds(),
        motion: concat_export::flatten::motion(&p.motion),
        blend: concat_export::flatten::blend_name(&p.blend).to_owned(),
        ..blank
    }
}

fn key_of(faces: &[u8], painting: Painting<'_>, width: u32, height: u32) -> u64 {
    let mut bytes = Vec::new();
    // The style as written out field by field, in a stable order, with no
    // need to keep a serialiser in step with the struct. A shape's is prefixed, so
    // it can never collide with a title's.
    match painting {
        // When each word is said is not painted, so a title's timed words
        // are left out of its key; its spoken word, and how it is
        // highlighted, are.
        Painting::Title(style) if style.words.is_empty() && style.word_looks.is_none() => {
            bytes.extend_from_slice(format!("{style:?}").as_bytes());
        }
        Painting::Title(style) => {
            let painted = Title {
                words: Vec::new(),
                word_looks: None,
                ..style.clone()
            };
            bytes.extend_from_slice(format!("{painted:?}").as_bytes());
        }
        // Every word's look at this moment is in the style painted, and
        // which run is the spoken word's.
        Painting::Spoken(style, moment) => {
            bytes.extend_from_slice(format!("spoken:{:?}", spoken_style(style, moment)).as_bytes());
        }
        Painting::Shape(style) => {
            bytes.extend_from_slice(b"shape:");
            bytes.extend_from_slice(format!("{style:?}").as_bytes());
        }
    }
    bytes.push(0);
    bytes.extend_from_slice(&width.to_le_bytes());
    bytes.extend_from_slice(&height.to_le_bytes());
    bytes.extend_from_slice(faces);
    // Bumped when the painter's output changes for the same input, so stale
    // files are not mistaken for current ones. 3: left- and right-aligned
    // blocks moved to their anchors. 4: the sidecar gained each word's box,
    // for a per-word reveal effect to read back. 5: a title's lines are as
    // tall as their biggest word, and each look is painted on its own.
    // 6: a canvas grows past the frame to hold ink that runs past it, and
    // the sidecar says how big it is. 7: shapes gained their own width and
    // height, corners, gradients, outline placement, dashes, line ends,
    // shadows and trim. 8: the style is the document's own, written out.
    // 9: a run can have a box behind it, and a title its spoken word.
    // 10: every word has a look by its time, a run an opacity, and the
    // sidecar the spoken word's box.
    bytes.extend_from_slice(&10u32.to_le_bytes());
    crate::media::fnv1a(&bytes)
}

/// A caption style's card: its size, the line of a style that gave none,
/// the line's size and the ground under it.
const PREVIEW: (u32, u32) = (320, 180);
/// The line on the card of a caption style that wrote none of its own.
pub const CARD_LINE: &str = "Make every\nword count";
const PREVIEW_SIZE: f64 = 0.05;
/// How much of the card's width and height the sample fills at most.
const PREVIEW_FILL: (f64, f64) = (0.8, 0.7);
const PREVIEW_GROUND: &str = "#1c1c1e";
/// The grounds a text preset's card is on: the dark one as above, and the
/// light one for a look that would not be seen there.
const CARD_GROUNDS: ([u8; 3], [u8; 3]) = ([0x1c, 0x1c, 0x1e], [0xe4, 0xe4, 0xe7]);

/// The middle of a painted title's block as a card, over its ground.
fn card_of(painted: &concat_text::RenderedFrame) -> Frame {
    let ground = if reads_dark(&painted.rgba) {
        CARD_GROUNDS.1
    } else {
        CARD_GROUNDS.0
    };
    let (wide, tall) = (painted.width as i32, painted.height as i32);
    let left = wide / 2 + painted.block_dx - PREVIEW.0 as i32 / 2;
    let top = tall / 2 + painted.block_dy - PREVIEW.1 as i32 / 2;
    let mut pixels = Vec::with_capacity((PREVIEW.0 * PREVIEW.1 * 4) as usize);
    for y in 0..PREVIEW.1 as i32 {
        for x in 0..PREVIEW.0 as i32 {
            let (x, y) = (left + x, top + y);
            let px = if (0..wide).contains(&x) && (0..tall).contains(&y) {
                let at = (y * wide + x) as usize * 4;
                [
                    painted.rgba[at],
                    painted.rgba[at + 1],
                    painted.rgba[at + 2],
                    painted.rgba[at + 3],
                ]
            } else {
                [0; 4]
            };
            let alpha = u32::from(px[3]);
            for (ink, under) in px.iter().zip(ground) {
                let over = u32::from(*ink) * alpha + u32::from(under) * (255 - alpha);
                pixels.push(((over + 127) / 255) as u8);
            }
            pixels.push(255);
        }
    }
    Frame::from_rgba(PREVIEW.0, PREVIEW.1, pixels)
        .unwrap_or_else(|| Frame::transparent(PREVIEW.0, PREVIEW.1))
}

/// Whether hardly any of a painting is bright enough to be seen on a dark
/// ground: black words with nothing round them. A colour is as bright as
/// its strongest channel: pure red and blue are seen on black, though
/// neither is light.
fn reads_dark(rgba: &[u8]) -> bool {
    let (mut ink, mut bright) = (0u64, 0u64);
    for px in rgba.chunks_exact(4) {
        let alpha = u64::from(px[3]);
        ink += alpha;
        if px[..3].iter().any(|&channel| channel > 110) {
            bright += alpha;
        }
    }
    bright * 5 < ink
}

/// How many painted titles the directory keeps. Each is a frame-sized PNG -
/// larger for a title whose ink runs past the frame - mostly transparent, so this is tens of megabytes at most; above it the
/// oldest go, and a title that is still in use paints again.
const TITLES_KEPT: usize = 400;

/// A `width` by `height` straight-alpha canvas as the part of it with ink:
/// the smallest box holding every pixel that is not wholly transparent,
/// and where it sits. A caption is a line of words on a frame-sized
/// canvas, so this is a twentieth of the frame or less. None for pixels
/// that are not that canvas.
fn sparse_of(width: u32, height: u32, rgba: &[u8]) -> Option<SparseStill> {
    let row = width as usize * 4;
    if rgba.len() != row * height as usize {
        return None;
    }
    let (mut left, mut top, mut right, mut bottom) = (width, height, 0u32, 0u32);
    for (y, line) in rgba.chunks_exact(row.max(4)).enumerate() {
        let mut inked = line
            .chunks_exact(4)
            .enumerate()
            .filter(|(_, px)| px[3] != 0);
        let Some((first, _)) = inked.next() else {
            continue;
        };
        let last = inked.next_back().map_or(first, |(x, _)| x);
        left = left.min(first as u32);
        right = right.max(last as u32 + 1);
        top = top.min(y as u32);
        bottom = y as u32 + 1;
    }
    if right <= left || bottom <= top {
        return Some(SparseStill {
            canvas: (width, height),
            at: (0, 0),
            block: Arc::new(Frame::transparent(1, 1)),
        });
    }
    let (bw, bh) = (right - left, bottom - top);
    let mut pixels = Vec::with_capacity(bw as usize * bh as usize * 4);
    for y in top..bottom {
        let from = y as usize * row + left as usize * 4;
        pixels.extend_from_slice(&rgba[from..from + bw as usize * 4]);
    }
    Some(SparseStill {
        canvas: (width, height),
        at: (left, top),
        block: Arc::new(Frame::from_rgba(bw, bh, pixels)?),
    })
}

/// Removes the oldest painted titles until `keep` remain. Sidecars go with
/// their PNGs. Best effort throughout: a file that will not go is left.
fn sweep(dir: &Path, keep: usize) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut pngs: Vec<(std::time::SystemTime, PathBuf)> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "png"))
        .filter_map(|path| {
            let modified = std::fs::metadata(&path).ok()?.modified().ok()?;
            Some((modified, path))
        })
        .collect();
    if pngs.len() <= keep {
        return;
    }
    pngs.sort();
    for (_, png) in pngs.iter().take(pngs.len() - keep) {
        let _ = std::fs::remove_file(png);
        let _ = std::fs::remove_file(png.with_extension("json"));
    }
}

fn read_block(side: &Path, width: u32, height: u32) -> Option<Art> {
    let text = std::fs::read_to_string(side).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    let offset = |name: &str| value.get(name).and_then(|v| v.as_i64()).unwrap_or(0) as i32;
    let rects: Vec<(i32, i32, u32, u32)> = value
        .get("words")
        .and_then(|v| v.as_array())
        .into_iter()
        .flatten()
        .filter_map(|word| {
            let word = word.as_array()?;
            Some((
                word.first()?.as_i64()? as i32,
                word.get(1)?.as_i64()? as i32,
                word.get(2)?.as_u64()? as u32,
                word.get(3)?.as_u64()? as u32,
            ))
        })
        .collect();
    // The canvas's size, which is the frame's unless it is said.
    let side_of = |name: &str, frame: u32| {
        value
            .get(name)
            .and_then(|v| v.as_u64())
            .map_or(frame, |v| v as u32)
    };
    let canvas = (side_of("cw", width), side_of("ch", height));
    Some(Art {
        block: (
            value.get("w")?.as_u64()? as u32,
            value.get("h")?.as_u64()? as u32,
        ),
        offset: (offset("x"), offset("y")),
        canvas,
        reveal: RevealMap::from_words(canvas.0, canvas.1, &rects).map(Arc::new),
        focus: value
            .get("focus")
            .and_then(|v| v.as_array())
            .and_then(|rect| {
                Some(WordRect {
                    x: rect.first()?.as_i64()? as i32,
                    y: rect.get(1)?.as_i64()? as i32,
                    width: rect.get(2)?.as_u64()? as u32,
                    height: rect.get(3)?.as_u64()? as u32,
                })
            }),
    })
}

/// How many times a `width` by `height` frame a painting's canvas is,
/// along the axis it grew the most: one for a canvas that is the frame.
fn overscan_of(canvas: (u32, u32), width: u32, height: u32) -> f64 {
    (f64::from(canvas.0) / f64::from(width.max(1)))
        .max(f64::from(canvas.1) / f64::from(height.max(1)))
        .max(1.0)
}

/// A title's per-word reveal map, baked from the boxes its layout left
/// behind - a byproduct `concat-text` already computed, not new work.
/// Returns `None` when fewer than two words are present, since every pixel
/// would otherwise be zero (matching [`RevealMap::identity`]).
fn reveal_of(words: &[WordRect], width: u32, height: u32) -> Option<Arc<RevealMap>> {
    let rects: Vec<(i32, i32, u32, u32)> = words
        .iter()
        .map(|w| (w.x, w.y, w.width, w.height))
        .collect();
    RevealMap::from_words(width, height, &rects).map(Arc::new)
}

/// A colour as the painter reads it: `#rrggbb`, or `#rrggbbaa` when not
/// opaque.
fn hex(color: Color) -> String {
    concat_export::rgba::to_hex([color.r, color.g, color.b, color.a])
}

/// The document's title, field for field, in the painter's terms.
fn title_style(style: &Title) -> TitleStyle {
    // The words in their case, and the runs moved onto the characters
    // their own became in it.
    let (content, runs) = style.display();
    TitleStyle {
        content,
        font_family: style.font_family.clone(),
        font_size: style.font_size,
        font_weight: style.font_weight,
        italic: style.italic,
        underline: style.underline,
        strikethrough: style.strikethrough,
        color: hex(style.color),
        align: match style.align {
            TextAlign::Left => Align::Left,
            TextAlign::Center | TextAlign::Unknown(_) => Align::Center,
            TextAlign::Right => Align::Right,
        },
        stroke_width: style.stroke_width,
        stroke_color: hex(style.stroke_color),
        shadow: style.shadow,
        background: style.plate.map(hex).unwrap_or_default(),
        background_radius: style.plate_radius,
        background_padding_x: style.plate_padding_x,
        background_padding_y: style.plate_padding_y,
        line_height: style.line_height,
        max_width: style.max_width,
        max_height: style.max_height,
        tracking: style.tracking,
        finish: style.finish.as_deref().map(crate::finish::painted),
        runs: runs
            .into_iter()
            .map(|run| TitleRun {
                start: run.start as usize,
                end: run.end as usize,
                color: run.color.map(hex),
                font_weight: run.font_weight,
                italic: run.italic,
                underline: run.underline,
                strikethrough: run.strikethrough,
                font_scale: run.font_scale,
                stroke_color: run.stroke_color.map(hex),
                plate: None,
                opacity: None,
            })
            .collect(),
    }
}

/// A title at `moment`, in the painter's terms: each timed word in its
/// look by where it stands against the word said (see
/// `concat_doc::model::WordLooks`), over whatever look of its own the word
/// had; with the lane's tint as the spoken word's colour. Painted without
/// the spoken word, that word keeps its room and is not drawn; painted
/// alone, it is drawn and the rest keep theirs - the title's plate too,
/// left clear - so the two lie one over the other exactly. With it, the
/// spoken word's run among the style's runs. A word past the title's, or
/// a title with no looks for its words, is the title as it is.
fn spoken_style(title: &Title, moment: Moment) -> (TitleStyle, Option<usize>) {
    let (Some(looks), Some(said)) = (&title.word_looks, title.words.get(moment.word)) else {
        return (title_style(title), None);
    };
    // Which line each character is on: the lines the text breaks itself.
    let breaks: Vec<u32> = title
        .content
        .chars()
        .enumerate()
        .filter(|(_, ch)| *ch == '\n')
        .map(|(at, _)| at as u32)
        .collect();
    let line_of = |at: u32| breaks.partition_point(|&brk| brk < at);
    let said_line = line_of(said.from);
    // Each word's run, and what the painter alone draws: its box and how
    // much of it shows.
    let mut words: Vec<Piece> = Vec::new();
    for (index, word) in title.words.iter().enumerate() {
        let time = match index.cmp(&moment.word) {
            std::cmp::Ordering::Less => WordTime::Said,
            std::cmp::Ordering::Equal => WordTime::Spoken,
            std::cmp::Ordering::Greater => WordTime::Upcoming,
        };
        let other_line = !breaks.is_empty() && line_of(word.from) != said_line;
        let mut look = looks.resolve(time, word.keyword, other_line);
        let spoken = time == WordTime::Spoken;
        if spoken && moment.tint.is_some() {
            look.color = moment.tint;
        }
        match moment.layer {
            Layer::Without if spoken => look.opacity = Some(0.0),
            Layer::Alone if !spoken => look.opacity = Some(0.0),
            _ => {}
        }
        if look.is_empty() && !(spoken && moment.layer == Layer::Alone) {
            continue;
        }
        let own = title
            .runs
            .iter()
            .find(|run| run.start < word.to && run.end > word.from)
            .cloned()
            .unwrap_or_default();
        let run = TextRun {
            start: word.from,
            end: word.to,
            color: look.color.or(own.color),
            font_weight: look.font_weight.or(own.font_weight),
            stroke_color: look.stroke_color.or(own.stroke_color),
            font_scale: look
                .scale
                .map(|scale| scale * own.font_scale.unwrap_or(1.0))
                .or(own.font_scale),
            ..own
        };
        words.push(Piece {
            run,
            plate: look.plate,
            opacity: look.opacity,
            spoken,
        });
    }
    // The title's runs, cut away from the words that have runs of their
    // own, then those words', all in order.
    let hidden = (moment.layer == Layer::Alone).then_some(0.0);
    let mut runs: Vec<Piece> = Vec::new();
    if hidden.is_some() {
        // Whatever no word covers is not drawn with the word alone either,
        // the words' looks laid over this one.
        runs.push(Piece {
            run: TextRun {
                start: 0,
                end: title.content.chars().count() as u32,
                ..TextRun::default()
            },
            plate: None,
            opacity: hidden,
            spoken: false,
        });
    }
    for run in &title.runs {
        let mut pieces = vec![run.clone()];
        for Piece { run: word, .. } in &words {
            pieces = pieces
                .into_iter()
                .flat_map(|piece| {
                    let mut kept = Vec::new();
                    if piece.end <= word.start || piece.start >= word.end {
                        kept.push(piece);
                        return kept;
                    }
                    if piece.start < word.start {
                        kept.push(TextRun {
                            end: word.start,
                            ..piece.clone()
                        });
                    }
                    if piece.end > word.end {
                        kept.push(TextRun {
                            start: word.end,
                            ..piece
                        });
                    }
                    kept
                })
                .collect();
        }
        // The rest of the title is not drawn with the word alone.
        runs.extend(pieces.into_iter().map(|run| Piece {
            run,
            plate: None,
            opacity: hidden,
            spoken: false,
        }));
    }
    runs.extend(words);
    // In order; the one over the whole title, first in, stays first, and
    // the rest are laid over it.
    runs.sort_by_key(|piece| piece.run.start);
    let spoken = runs.iter().position(|piece| piece.spoken);
    let mut style = title_style(&Title {
        runs: runs.iter().map(|piece| piece.run.clone()).collect(),
        words: Vec::new(),
        word_looks: None,
        ..title.clone()
    });
    // The box and the opacity are the painter's alone: the document's
    // runs have neither.
    for (painted, piece) in style.runs.iter_mut().zip(&runs) {
        painted.plate = piece.plate.map(hex);
        painted.opacity = piece.opacity;
    }
    if hidden.is_some() && !style.background.is_empty() {
        // The plate keeps its room, so the word lies where it does on it.
        style.background = "#00000000".to_owned();
        if let Some(cut) = style.finish.as_mut().and_then(|f| f.plate.as_mut()) {
            cut.edge = None;
        }
    }
    (style, spoken)
}

/// One run of a title painted at a moment, and what the painter alone
/// draws of it: its box and how much of it shows.
struct Piece {
    run: TextRun,
    plate: Option<Color>,
    opacity: Option<f64>,
    /// Whether it is the spoken word's.
    spoken: bool,
}

/// The keys that bring a spoken word in by `motion`, over `share` - one
/// word's share of a caption, painted as that word alone - whose word
/// starts `said` seconds into it. `focus` is the word's box on a canvas
/// `canvas` big, the frame `frame`: a word grows about its own centre, so
/// the share moves as it scales. A property the share is keyed on already
/// is left as it is; a word with no box does not grow.
fn motion_keys(
    motion: &WordMotion,
    share: &ExportClip,
    said: f64,
    focus: Option<WordRect>,
    canvas: (u32, u32),
    frame: (u32, u32),
) -> Vec<concat_export::ExportKey> {
    if share.duration <= 0.0 {
        return Vec::new();
    }
    let keyed = |property: &str| share.animation.iter().any(|key| key.property == property);
    let begin = (said / share.duration).clamp(0.0, 1.0);
    let end = (begin + motion.seconds.max(0.0) / share.duration).min(1.0);
    let at = |f: f64| begin + (end - begin) * f;
    const LINEAR: [f64; 4] = [0.0, 0.0, 1.0, 1.0];
    const EASE_OUT: [f64; 4] = [0.0, 0.0, 0.58, 1.0];
    const EASE_IN: [f64; 4] = [0.42, 0.0, 1.0, 1.0];
    const EASE: [f64; 4] = [0.42, 0.0, 0.58, 1.0];
    let key = |property: &str, f: f64, value: f64, ease: [f64; 4]| concat_export::ExportKey {
        property: property.to_owned(),
        at: at(f),
        value,
        ease,
    };
    let (frame_w, frame_h) = (f64::from(frame.0.max(1)), f64::from(frame.1.max(1)));
    // The word's centre from the canvas's, and its height, in frame
    // pixels as the share is scaled.
    let (dx, dy, tall) = focus.map_or((0.0, 0.0, 0.0), |rect| {
        (
            (f64::from(rect.x) + f64::from(rect.width) / 2.0 - f64::from(canvas.0) / 2.0)
                * share.scale,
            (f64::from(rect.y) + f64::from(rect.height) / 2.0 - f64::from(canvas.1) / 2.0)
                * share.scale,
            f64::from(rect.height) * share.scale,
        )
    });
    let mut keys = Vec::new();
    let fade_in = |keys: &mut Vec<concat_export::ExportKey>| {
        if !keyed("opacity") {
            keys.push(key("opacity", 0.0, 0.0, LINEAR));
            keys.push(key("opacity", 1.0, 1.0, EASE_OUT));
        }
    };
    match motion.kind {
        WordMotionKind::Pop => {
            if focus.is_some() && !keyed("scale") && !keyed("offsetX") && !keyed("offsetY") {
                for (f, grown, ease) in
                    [(0.0, 0.7, LINEAR), (0.6, 1.08, EASE_OUT), (1.0, 1.0, EASE)]
                {
                    keys.push(key("scale", f, grown, ease));
                    keys.push(key("offsetX", f, dx * (1.0 - grown) / frame_w, ease));
                    keys.push(key("offsetY", f, dy * (1.0 - grown) / frame_h, ease));
                }
            }
        }
        WordMotionKind::Bounce => {
            if !keyed("offsetY") {
                let lift = -0.45 * tall / frame_h;
                for (f, y, ease) in [
                    (0.0, lift, LINEAR),
                    (0.5, 0.0, EASE_IN),
                    (0.75, 0.3 * lift, EASE_OUT),
                    (1.0, 0.0, EASE_IN),
                ] {
                    keys.push(key("offsetY", f, y, ease));
                }
            }
        }
        WordMotionKind::Rise => {
            if !keyed("offsetY") {
                keys.push(key("offsetY", 0.0, 0.35 * tall / frame_h, LINEAR));
                keys.push(key("offsetY", 1.0, 0.0, EASE_OUT));
            }
            fade_in(&mut keys);
        }
        WordMotionKind::Fade => fade_in(&mut keys),
        WordMotionKind::Unknown(_) => {}
    }
    keys
}

/// `clip`, a title's whole time, cut to the share of it from `from` to
/// `to`, fractions of its length: its keys and its masks' keys replay the
/// part of their rides that falls in the share; the fade in and the
/// entrance play in the share that starts the title and the fade out and
/// the exit in the one that ends it, so the title comes and goes as it
/// would whole.
fn cut_to(clip: ExportClip, from: f64, to: f64) -> ExportClip {
    let length = clip.duration;
    let (first, last) = (from <= 0.0, to >= 1.0);
    ExportClip {
        start: clip.start + from * length,
        duration: (to - from) * length,
        animation: slice_keys(&clip.animation, from, to),
        masks: clip
            .masks
            .iter()
            .map(|mask| concat_core::animate::RidingMask {
                tracks: mask.tracks.slice(from, to),
                ..mask.clone()
            })
            .collect(),
        fade_in: if first { clip.fade_in } else { 0.0 },
        fade_out: if last { clip.fade_out } else { 0.0 },
        motion: clip.motion.map(|motion| concat_core::motion::Motion {
            enter: motion.enter.filter(|_| first),
            exit: motion.exit.filter(|_| last),
            cycle: motion.cycle,
        }),
        ..clip
    }
}

/// A clip's keys, property by property, as the part of their rides from
/// `from` to `to`; see `concat_core::animate::Track::slice`.
fn slice_keys(
    keys: &[concat_export::ExportKey],
    from: f64,
    to: f64,
) -> Vec<concat_export::ExportKey> {
    use concat_core::animate::{Ease, Key, Track};
    let mut properties: Vec<&str> = Vec::new();
    for key in keys {
        if !properties.contains(&key.property.as_str()) {
            properties.push(&key.property);
        }
    }
    let mut out = Vec::new();
    for property in properties {
        let track = Track::new(
            keys.iter()
                .filter(|key| key.property == property)
                .map(|key| {
                    let [x1, y1, x2, y2] = key.ease;
                    Key {
                        at: key.at,
                        value: key.value,
                        ease: Ease::new(x1, y1, x2, y2),
                    }
                })
                .collect(),
        );
        out.extend(
            track
                .slice(from, to)
                .keys()
                .iter()
                .map(|key| concat_export::ExportKey {
                    property: property.to_owned(),
                    at: key.at,
                    value: key.value,
                    ease: [key.ease.x1, key.ease.y1, key.ease.x2, key.ease.y2],
                }),
        );
    }
    out
}

/// The document's shape, in the painter's terms: the box resolved, a
/// line's ends and the figure's own counts filled in.
fn shape_style(style: &ShapeStyle) -> concat_text::ShapeStyle {
    let head = |head: LineHead| match head {
        LineHead::None | LineHead::Unknown(_) => concat_text::Head::None,
        LineHead::Arrow => concat_text::Head::Arrow,
        LineHead::Triangle => concat_text::Head::Triangle,
        LineHead::Circle => concat_text::Head::Circle,
        LineHead::Bar => concat_text::Head::Bar,
    };
    let (width, height) = style.figure_box();
    concat_text::ShapeStyle {
        figure: match style.kind {
            ShapeKind::Square | ShapeKind::Unknown(_) => Figure::Square,
            ShapeKind::Circle => Figure::Circle,
            ShapeKind::Triangle => Figure::Triangle,
            ShapeKind::Parallelogram => Figure::Parallelogram,
            ShapeKind::Trapezoid => Figure::Trapezoid,
            ShapeKind::Line | ShapeKind::Arrow => Figure::Line,
            ShapeKind::Polygon => Figure::Polygon(style.sides),
            ShapeKind::Star => Figure::Star(style.points, style.inner_radius as f32),
            ShapeKind::Heart => Figure::Heart,
        },
        width,
        height,
        corner_radius: style.corner_radius,
        fill: style.fill.map(hex).unwrap_or_default(),
        gradient: style
            .gradient
            .as_ref()
            .map(|gradient| concat_text::Gradient {
                radial: gradient.radial,
                color: hex(gradient.color),
                angle: gradient.angle,
            }),
        stroke: style.stroke.map(hex).unwrap_or_default(),
        stroke_width: style.stroke_width,
        align: match style.stroke_align {
            StrokeAlign::Center | StrokeAlign::Unknown(_) => concat_text::StrokeAlign::Center,
            StrokeAlign::Inside => concat_text::StrokeAlign::Inside,
            StrokeAlign::Outside => concat_text::StrokeAlign::Outside,
        },
        dash: match style.dash {
            StrokeDash::Solid | StrokeDash::Unknown(_) => concat_text::Dash::Solid,
            StrokeDash::Dashed => concat_text::Dash::Dashed,
            StrokeDash::Dotted => concat_text::Dash::Dotted,
        },
        start_head: head(style.start()),
        end_head: head(style.end()),
        shadow: style.shadow.as_ref().map(|shadow| concat_text::Shadow {
            color: hex(shadow.color),
            blur: shadow.blur,
            distance: shadow.distance,
            angle: shadow.angle,
        }),
        trim_start: style.trim_start,
        trim_end: style.trim_end,
    }
}

#[cfg(test)]
mod decoration_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_doc::{Doc, at, long};
    use concat_doc::commands::{Command, KeyProperty, RunStyle};
    use concat_doc::model::{Ease, TextCase};

    fn scratch(name: &str) -> AppDirs {
        let dir =
            std::env::temp_dir().join(format!("concat-titles-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        AppDirs {
            config: dir.join("config"),
            data: dir.join("data"),
        }
    }

    fn title(doc: &mut Doc, start: f64, seconds: f64, offset_y: Option<f64>) -> ItemId {
        doc.item(Command::AddTextClip {
            start: at(start),
            len: Some(long(seconds)),
            lane: None,
            above: true,
            offset_y,
            title: None,
        })
    }

    fn transform(doc: &mut Doc, item: ItemId, scale: Option<f64>, stretch: Option<(f64, f64)>) {
        doc.apply(Command::SetClipTransform {
            item,
            offset_x: None,
            offset_y: None,
            rotation: None,
            scale,
            stretch_x: stretch.map(|s| s.0),
            stretch_y: stretch.map(|s| s.1),
        });
    }

    /// A title clip carrying a stretch comes back unstretched: the words
    /// wrap, and a squashed glyph was never wanted.
    /// https://github.com/jub0t/Concat/issues/119
    #[test]
    fn a_title_is_never_stretched_whatever_its_clip_says() {
        let dirs = scratch("title");
        let mut doc = Doc::new();
        let id = title(&mut doc, 0.0, 3.0, None);
        transform(&mut doc, id, Some(1.03), Some((0.46, 2.2)));
        let out = Titles::new(&dirs).clips(doc.model(), 640, 360);
        assert_eq!((out[0].clip.stretch_x, out[0].clip.stretch_y), (1.0, 1.0));
        assert_eq!(out[0].clip.scale, 1.03, "the scale is honoured");

        // Nor by keys: a keyed width on a title is dropped with its
        // constant, and its other keys still play.
        for (property, value) in [(KeyProperty::StretchX, 3.0), (KeyProperty::Scale, 2.0)] {
            doc.apply(Command::SetClipKey {
                item: id,
                property,
                at: at(1.5),
                value,
                ease: Ease::LINEAR,
            });
        }
        let out = Titles::new(&dirs).clips(doc.model(), 640, 360);
        let names: Vec<&str> = out[0]
            .clip
            .animation
            .iter()
            .map(|key| key.property.as_str())
            .collect();
        assert_eq!(names, ["scale"]);
        let _ = std::fs::remove_dir_all(dirs.data.parent().expect("a scratch root"));
    }

    /// A project says where its font was on the computer it was made on.
    /// Here the file is found by its name, and a title painted before it
    /// had come is painted again; a font that is where the project says
    /// changes nothing.
    #[test]
    fn a_font_from_another_computer_is_found_by_its_name() {
        let dirs = scratch("moved-font");
        let mut doc = Doc::new();
        title(&mut doc, 0.0, 2.0, None);
        doc.apply(Command::AddFont {
            family: "Sample Face".to_owned(),
            path: r"D:\Someone\packs\fonts\Sample-Face.ttf".to_owned(),
        });
        let titles = Titles::new(&dirs);
        let key = |titles: &Titles| {
            titles.keys_of(doc.model(), 640, 360)[0]
                .as_ref()
                .expect("the title")
                .0
        };
        let path = &doc.model().fonts[0].path;
        let before = key(&titles);
        assert_eq!(titles.font_at(path), None);

        let fonts = crate::packs::fonts(&dirs);
        std::fs::create_dir_all(&fonts).expect("the fonts' folder");
        std::fs::write(fonts.join("Sample-Face.ttf"), b"a font").expect("a file");
        assert_eq!(titles.font_at(path), Some(fonts.join("Sample-Face.ttf")));
        assert_ne!(key(&titles), before);

        let own = fonts.join("Sample-Face.ttf");
        assert_eq!(titles.font_at(&own.to_string_lossy()), Some(own));
        assert_eq!(titles.font_at(""), None);
        let _ = std::fs::remove_dir_all(dirs.data.parent().expect("a scratch root"));
    }

    /// A keyed position plays from a neutral base, as a media clip's does,
    /// so the title is drawn where its keys put it (#512).
    #[test]
    fn a_keyed_title_plays_its_keys_from_a_neutral_base() {
        let dirs = scratch("keyed");
        let mut doc = Doc::new();
        let id = title(&mut doc, 0.0, 2.0, Some(0.3));
        for (property, when, value) in [
            (KeyProperty::OffsetY, 0.0, -0.1),
            (KeyProperty::OffsetY, 2.0, -0.1),
            (KeyProperty::Opacity, 0.0, 0.5),
        ] {
            doc.apply(Command::SetClipKey {
                item: id,
                property,
                at: at(when),
                value,
                ease: Ease::LINEAR,
            });
        }
        let out = Titles::new(&dirs).clips(doc.model(), 640, 360);
        let clip = &out[0].clip;
        assert_eq!(clip.offset_y, 0.0, "keys, not 0.3 plus keys");
        assert_eq!(clip.opacity, 1.0);
        assert_eq!(clip.scale, 1.0);
        assert!(!clip.animation.is_empty(), "the keys travel with it");
        let _ = std::fs::remove_dir_all(dirs.data.parent().expect("a scratch root"));
    }

    /// Some words styled are a different picture, with the runs on the
    /// characters the painter is given: in capitals "ß" is two of them.
    #[test]
    fn styled_words_are_a_new_picture_and_follow_the_case() {
        let dirs = scratch("styled");
        let mut doc = Doc::new();
        let id = doc.item(Command::AddTextClip {
            start: at(0.0),
            len: Some(long(3.0)),
            lane: None,
            above: false,
            offset_y: None,
            title: Some(Title {
                content: "straße rot".into(),
                ..Title::default()
            }),
        });
        let titles = Titles::new(&dirs);
        let plain = titles.clips(doc.model(), 640, 360)[0].clip.path.clone();
        doc.apply(Command::StyleTextRange {
            item: id,
            start: 7,
            end: 10,
            style: RunStyle {
                color: Some(Color::rgb(255, 0, 0)),
                ..RunStyle::default()
            },
        });
        let styled = titles.clips(doc.model(), 640, 360)[0].clip.path.clone();
        assert_ne!(styled, plain, "a different picture");
        let Content::Title(text) = &doc.model().items.get(id).expect("kept").content else {
            panic!("a title");
        };
        let mut text = text.clone();
        text.case = TextCase::Upper;
        let painted = title_style(&text);
        assert_eq!(painted.content, "STRASSE ROT");
        assert_eq!((painted.runs[0].start, painted.runs[0].end), (8, 11));
        assert_eq!(painted.runs[0].color.as_deref(), Some("#ff0000"));
        let _ = std::fs::remove_dir_all(dirs.data.parent().expect("a scratch root"));
    }

    fn timed(start: f64, from: u32, to: u32) -> concat_doc::model::TimedWord {
        concat_doc::model::TimedWord {
            start,
            end: start + 0.3,
            from,
            to,
            keyword: false,
        }
    }

    fn spoken_at(word: usize, layer: Layer) -> Moment {
        Moment {
            word,
            layer,
            tint: None,
        }
    }

    /// A caption with timed words and looks for them is a still a word,
    /// each up from its word's start to the next one's - the first from
    /// the caption's start, the last to its end - and each a different
    /// picture; without the looks, or without words, it is one.
    #[test]
    fn a_caption_with_word_looks_is_a_still_a_word_each_timed_to_its_word() {
        use concat_doc::model::{WordLook, WordLooks};
        let dirs = scratch("spoken");
        let mut doc = Doc::new();
        let spoken = Title {
            content: "one two three".into(),
            words: vec![timed(0.2, 0, 3), timed(0.8, 4, 7), timed(1.5, 8, 13)],
            word_looks: Some(Box::new(WordLooks {
                spoken: WordLook {
                    color: Some(Color::rgb(0xff, 0xd6, 0x0a)),
                    plate: Some(Color::rgb(0x20, 0x40, 0xa0)),
                    scale: Some(1.15),
                    ..WordLook::default()
                },
                ..WordLooks::default()
            })),
            ..Title::default()
        };
        let id = doc.item(Command::AddTextClip {
            start: at(2.0),
            len: Some(long(3.0)),
            lane: None,
            above: false,
            offset_y: None,
            title: Some(spoken.clone()),
        });
        let titles = Titles::new(&dirs);
        let out = titles.clips(doc.model(), 640, 360);
        assert_eq!(out.len(), 3, "a still a word");
        assert!(out.iter().all(|title| title.clip_id == id));
        let spans: Vec<(f64, f64)> = out
            .iter()
            .map(|title| (title.clip.start, title.clip.start + title.clip.duration))
            .collect();
        for (got, want) in spans.iter().zip([(2.0, 2.8), (2.8, 3.5), (3.5, 5.0)]) {
            assert!(
                (got.0 - want.0).abs() < 1e-6 && (got.1 - want.1).abs() < 1e-6,
                "{spans:?}"
            );
        }
        let paths: HashSet<&str> = out.iter().map(|title| title.clip.path.as_str()).collect();
        assert_eq!(paths.len(), 3, "each word's is its own picture");
        let live = titles.clips_live(doc.model(), 640, 360);
        assert_eq!(live.len(), 3, "the monitor's the same");

        // The spoken look goes on the spoken word alone, the box with it.
        let (painted, at_run) = spoken_style(&spoken, spoken_at(1, Layer::Whole));
        let run = &painted.runs[at_run.expect("the spoken word's run")];
        assert_eq!((run.start, run.end, run.font_scale), (4, 7, Some(1.15)));
        assert_eq!(run.plate.as_deref(), Some("#2040a0"));
        assert_eq!(painted.runs.len(), 1);

        // No looks, or no words: one still, as any title.
        for title in [
            Title {
                word_looks: None,
                ..spoken.clone()
            },
            Title {
                words: Vec::new(),
                ..spoken.clone()
            },
        ] {
            let mut doc = Doc::new();
            doc.item(Command::AddTextClip {
                start: at(2.0),
                len: Some(long(3.0)),
                lane: None,
                above: false,
                offset_y: None,
                title: Some(title),
            });
            let out = titles.clips(doc.model(), 640, 360);
            assert_eq!(out.len(), 1);
            assert!((out[0].clip.duration - 3.0).abs() < 1e-6);
        }
        let _ = std::fs::remove_dir_all(dirs.data.parent().expect("a scratch root"));
    }

    /// Words still to come, said, on the other line and keywords each take
    /// their look, the spoken one over a keyword's.
    #[test]
    fn each_word_takes_the_look_of_where_it_stands() {
        use concat_doc::model::{WordLook, WordLooks};
        let look = |opacity: f64| WordLook {
            opacity: Some(opacity),
            ..WordLook::default()
        };
        let red = Color::rgb(255, 0, 0);
        let mut words = vec![timed(0.0, 0, 3), timed(0.5, 4, 7), timed(1.0, 8, 13)];
        words[1].keyword = true;
        let title = Title {
            content: "one two\nthree".into(),
            words,
            word_looks: Some(Box::new(WordLooks {
                upcoming: look(0.4),
                said: look(0.9),
                other_line: look(0.2),
                keyword: WordLook {
                    color: Some(red),
                    ..WordLook::default()
                },
                spoken: WordLook {
                    color: Some(Color::WHITE),
                    ..WordLook::default()
                },
                ..WordLooks::default()
            })),
            ..Title::default()
        };
        let runs = |word: usize| -> Vec<(u32, Option<String>, Option<f64>)> {
            spoken_style(&title, spoken_at(word, Layer::Whole))
                .0
                .runs
                .into_iter()
                .map(|run| (run.start as u32, run.color, run.opacity))
                .collect()
        };
        let white = Some("#ffffff".to_owned());
        assert_eq!(
            runs(0),
            [
                (0, white.clone(), None),
                (4, Some("#ff0000".to_owned()), Some(0.4)),
                (8, None, Some(0.4)),
            ],
            "the other line's look, then the time's over it"
        );
        assert_eq!(
            runs(1),
            [
                (0, None, Some(0.9)),
                (4, white.clone(), None),
                (8, None, Some(0.4))
            ],
            "the spoken look wins over the keyword's"
        );
        assert_eq!(
            runs(2),
            [
                (0, None, Some(0.9)),
                (4, Some("#ff0000".to_owned()), Some(0.9)),
                (8, white, None),
            ]
        );
        // A tint from the lane's variety is the spoken word's colour.
        let tinted = Moment {
            tint: Some(Color::rgb(0, 0xff, 0)),
            ..spoken_at(1, Layer::Whole)
        };
        let (style, spoken) = spoken_style(&title, tinted);
        assert_eq!(
            style.runs[spoken.unwrap()].color.as_deref(),
            Some("#00ff00")
        );
    }

    /// A word that comes in with a move is painted alone over the caption
    /// without it, the two the same size and the word's room kept, and
    /// the word alone plays the move from its start, about its centre.
    #[test]
    fn a_word_with_a_move_is_a_still_of_its_own_with_keys() {
        use concat_doc::model::{WordLooks, WordMotion};
        let dirs = scratch("motion");
        let mut doc = Doc::new();
        let title = Title {
            content: "one two three".into(),
            words: vec![timed(0.2, 0, 3), timed(0.8, 4, 7), timed(1.5, 8, 13)],
            word_looks: Some(Box::new(WordLooks {
                motion: Some(WordMotion {
                    kind: WordMotionKind::Pop,
                    seconds: 0.2,
                }),
                ..WordLooks::default()
            })),
            ..Title::default()
        };
        doc.item(Command::AddTextClip {
            start: at(2.0),
            len: Some(long(3.0)),
            lane: None,
            above: false,
            offset_y: None,
            title: Some(title.clone()),
        });
        let titles = Titles::new(&dirs);
        let out = titles.clips(doc.model(), 640, 360);
        assert_eq!(out.len(), 6, "the caption without the word, and the word");
        let paths: HashSet<&str> = out.iter().map(|title| title.clip.path.as_str()).collect();
        assert_eq!(paths.len(), 6);
        for pair in out.chunks(2) {
            let (without, alone) = (&pair[0].clip, &pair[1].clip);
            assert_eq!(
                (without.start, without.duration),
                (alone.start, alone.duration)
            );
            assert_eq!(without.media_width, alone.media_width, "one over the other");
            assert!(without.animation.is_empty());
            let scale: Vec<&concat_export::ExportKey> = alone
                .animation
                .iter()
                .filter(|key| key.property == "scale")
                .collect();
            assert_eq!(scale.len(), 3, "{:?}", alone.animation);
            assert!((scale[0].value - 0.7).abs() < 1e-9 && scale[2].value == 1.0);
            assert!(scale[2].at <= 1.0 && scale[0].at < scale[2].at);
        }
        // The first word starts 0.2 s into its share; the last is right of
        // the centre, so it moves left as it grows.
        let first = &out[1].clip;
        let begin = first.animation[0].at * first.duration;
        assert!((begin - 0.2).abs() < 1e-6, "{begin}");
        let last = &out[5].clip;
        let x0 = last
            .animation
            .iter()
            .find(|key| key.property == "offsetX")
            .expect("an x key");
        assert!(x0.value > 0.0, "grown from small, the word stays put");
        // The word alone: the rest of the caption is not drawn but keeps
        // its room; without it, the reverse.
        let (alone, at_run) = spoken_style(&title, spoken_at(1, Layer::Alone));
        let at_run = at_run.unwrap();
        assert_eq!(alone.runs[at_run].opacity, None);
        assert!(
            alone
                .runs
                .iter()
                .enumerate()
                .all(|(i, run)| i == at_run || run.opacity == Some(0.0))
        );
        let (without, at_run) = spoken_style(&title, spoken_at(1, Layer::Without));
        assert_eq!(without.runs[at_run.unwrap()].opacity, Some(0.0));
        let _ = std::fs::remove_dir_all(dirs.data.parent().expect("a scratch root"));
    }

    /// The captions along a lane take a variety's colours in an order
    /// that is the same every time, two in a row never the same.
    #[test]
    fn a_lane_s_captions_take_the_variety_s_colours_in_turn() {
        use concat_doc::commands::Cue;
        let pop = crate::caption_styles::builtins()
            .iter()
            .find(|package| package.id == "concat.pop")
            .expect("pop");
        let cues: Vec<Cue> = (0..12)
            .map(|n| Cue {
                start: at(f64::from(n)),
                len: long(0.8),
                words: "go now".into(),
                times: vec![timed(0.0, 0, 2), timed(0.4, 3, 6)],
                heard: None,
            })
            .collect();
        let mut doc = Doc::new();
        let command =
            crate::captions::place_captions(cues, (0.35, 0.05), Some(&pop.title(0.05))).unwrap();
        doc.apply(command);
        let tints = |doc: &Doc| -> Vec<Color> {
            let mut seen = Vec::new();
            for placed in placed(doc.model()) {
                if let Some(tint) = placed.word.and_then(|word| word.tint)
                    && placed
                        .word
                        .is_some_and(|word| word.index == 0 && word.layer == Layer::Alone)
                {
                    seen.push(tint);
                }
            }
            seen
        };
        let once = tints(&doc);
        assert_eq!(once.len(), 12, "{once:?}");
        assert_eq!(once, tints(&doc), "the same every time");
        assert!(once.windows(2).all(|pair| pair[0] != pair[1]), "{once:?}");
        let colours: HashSet<(u8, u8, u8)> = once.iter().map(|c| (c.r, c.g, c.b)).collect();
        assert!(colours.len() > 2, "{colours:?}");
    }

    /// Every caption style has a card: its own line painted on a dark
    /// ground at the card's size, once, and a frame for each word said -
    /// the word apart from its caption for a style whose words move.
    #[test]
    fn a_caption_style_s_card_is_painted_once() {
        let dirs = scratch("previews");
        let titles = Titles::new(&dirs);
        let size = |path: &Path| {
            let decoder = png::Decoder::new(std::io::BufReader::new(
                std::fs::File::open(path).expect("on disk"),
            ));
            let reader = decoder.read_info().expect("a png");
            let info = reader.info();
            (info.width, info.height)
        };
        let mut paths = HashSet::new();
        for package in crate::caption_styles::builtins() {
            let line = package.sample("en").expect("a built-in says what it does");
            assert_ne!(line, CARD_LINE, "{}", package.id);
            for code in ["fr", "ja", "ur", "zh-Hans"] {
                assert_ne!(package.sample(code), Some(line), "{} in {code}", package.id);
            }
            let card = titles.caption_card(package, line).expect("a card");
            assert_eq!(size(&card.still), PREVIEW);
            assert_eq!(titles.caption_card(package, line).unwrap(), card, "kept");
            let words = line.split_whitespace().count();
            assert_eq!(card.frames.len(), words, "{}: a frame a word", package.id);
            let moves = package
                .look
                .word_looks
                .as_ref()
                .and_then(|looks| looks.motion.as_ref())
                .is_some();
            for frame in &card.frames {
                assert_eq!(size(&frame.base), PREVIEW);
                assert_eq!(frame.word.is_some(), moves, "{}", package.id);
                if let (Some(word), Some(focus)) = (&frame.word, frame.focus) {
                    assert_eq!(size(word), PREVIEW);
                    assert!(focus.iter().all(|f| (0.0..=1.0).contains(f)), "{focus:?}");
                    assert!(focus[2] > 0.0 && focus[3] > 0.0, "{focus:?}");
                }
            }
            // Written out to be looked at, where asked.
            if let Some(out) = std::env::var_os("CONCAT_FRAMES_OUT") {
                let out = PathBuf::from(out);
                std::fs::create_dir_all(&out).expect("the folder");
                std::fs::copy(&card.still, out.join(format!("card-{}.png", package.id)))
                    .expect("copied");
                for (at, frame) in card.frames.iter().enumerate() {
                    std::fs::copy(
                        &frame.base,
                        out.join(format!("card-{}-{at:02}.png", package.id)),
                    )
                    .expect("copied");
                    if let Some(word) = &frame.word {
                        std::fs::copy(
                            word,
                            out.join(format!("card-{}-{at:02}-word.png", package.id)),
                        )
                        .expect("copied");
                    }
                }
            }
            paths.insert(card.still);
        }
        assert_eq!(paths.len(), 7, "each its own");
        let _ = std::fs::remove_dir_all(dirs.data.parent().expect("a scratch root"));
    }

    /// A word's still replays the part of the title's keys and moves that
    /// falls in its time.
    #[test]
    fn a_word_s_share_replays_its_part_of_the_keys() {
        let key = |at: f64, value: f64| concat_export::ExportKey {
            property: "opacity".to_owned(),
            at,
            value,
            ease: [0.0, 0.0, 1.0, 1.0],
        };
        let part = slice_keys(&[key(0.0, 0.0), key(1.0, 1.0)], 0.5, 1.0);
        let values: Vec<(f64, f64)> = part.iter().map(|k| (k.at, k.value)).collect();
        assert_eq!(values, [(0.0, 0.5), (1.0, 1.0)]);
        let clip = ExportClip {
            fade_in: 0.3,
            fade_out: 0.3,
            ..ExportClip::blank(ClipKind::Image, 1.0, 4.0, 0)
        };
        let middle = cut_to(clip.clone(), 0.25, 0.5);
        assert_eq!((middle.start, middle.duration), (2.0, 1.0));
        assert_eq!((middle.fade_in, middle.fade_out), (0.0, 0.0));
        let first = cut_to(clip.clone(), 0.0, 0.25);
        assert_eq!((first.fade_in, first.fade_out), (0.3, 0.0));
        let last = cut_to(clip, 0.5, 1.0);
        assert_eq!((last.fade_in, last.fade_out), (0.0, 0.3));
    }

    /// The window's look paints nothing; once a painter has been through,
    /// every title is there.
    #[test]
    fn ready_paints_nothing_and_says_what_is_missing() {
        let dirs = scratch("ready");
        let mut doc = Doc::new();
        for start in [0.0, 2.0, 4.0] {
            title(&mut doc, start, 1.5, None);
        }
        let titles = Titles::new(&dirs);
        let (none, complete) = titles.ready(doc.model(), 640, 360);
        assert!(none.is_empty() && !complete);
        assert_eq!(titles.clips(doc.model(), 640, 360).len(), 3);
        let (all, complete) = titles.ready(doc.model(), 640, 360);
        assert_eq!(all.len(), 3);
        assert!(complete);
        let _ = std::fs::remove_dir_all(dirs.data.parent().expect("a scratch root"));
    }

    /// An export stopped while its titles paint gets nothing back.
    #[test]
    fn a_stopped_export_paints_no_titles() {
        let dirs = scratch("stopped");
        let mut doc = Doc::new();
        for start in [0.0, 2.0, 4.0] {
            title(&mut doc, start, 1.5, None);
        }
        let titles = Titles::new(&dirs);
        let stop = AtomicBool::new(true);
        assert!(titles.clips_unless(doc.model(), 1280, 720, &stop).is_none());
        assert!(titles.ready(doc.model(), 1280, 720).0.is_empty());
        stop.store(false, Ordering::Relaxed);
        let all = titles
            .clips_unless(doc.model(), 1280, 720, &stop)
            .expect("not stopped");
        assert_eq!(all.len(), 3);
        assert!(all.iter().all(|t| t.clip.media_width == Some(1280)));
        let _ = std::fs::remove_dir_all(dirs.data.parent().expect("a scratch root"));
    }

    #[test]
    fn a_title_rejoins_as_a_still() {
        let dirs = scratch("rejoins");
        let mut doc = Doc::new();
        let id = title(&mut doc, 2.0, 3.0, Some(0.3));
        let titles = Titles::new(&dirs);
        let out = titles.clips(doc.model(), 640, 360);
        assert_eq!(out.len(), 1);
        let title = &out[0];
        assert_eq!(title.clip_id, id);
        assert!(matches!(title.clip.kind, ClipKind::Image));
        assert!((title.clip.start - 2.0).abs() < 1e-9 && (title.clip.duration - 3.0).abs() < 1e-9);
        assert_eq!(title.clip.offset_y, 0.3);
        assert_eq!(title.clip.media_width, Some(640));
        assert!(title.block.0 > 0 && title.block.1 > 0);
        assert_eq!(title.offset, (0, 0));
        let reveal = title.clip.reveal_map.as_ref().expect("a title reveals");
        assert!(reveal.gray.contains(&0) && reveal.gray.contains(&255));
        let painted = Path::new(&title.clip.path);
        assert!(painted.is_file(), "the PNG is on disk");
        let again = titles.clips(doc.model(), 640, 360);
        assert_eq!(again[0].clip.path, title.clip.path, "painted once");
        let wide = titles.clips(doc.model(), 1280, 720);
        assert_ne!(wide[0].clip.path, title.clip.path);
        let _ = std::fs::remove_dir_all(dirs.data.parent().expect("a scratch root"));
    }

    #[test]
    fn live_paintings_go_least_recently_used_first() {
        let art = || Art {
            block: (1, 1),
            offset: (0, 0),
            canvas: (4, 4),
            reveal: None,
            focus: None,
        };
        let frame = || {
            Arc::new(SparseStill {
                canvas: (4, 4),
                at: (0, 0),
                block: Arc::new(Frame::transparent(4, 4)),
            })
        };
        let size = frame().bytes();
        let mut live = LivePaintings::new(2 * size, 3 * size);
        live.begin();
        live.keep(1, art(), frame());
        live.keep(2, art(), frame());
        live.begin();
        assert!(live.get(1).is_some());
        live.begin();
        live.keep(3, art(), frame());
        assert!(live.get(1).is_some(), "the recently used stays");
        assert!(live.get(2).is_none(), "the least recently used goes");
    }

    #[test]
    fn a_shape_rejoins_as_a_still_and_keeps_its_stretch() {
        let dirs = scratch("shape");
        let mut doc = Doc::new();
        let id = doc.item(Command::AddShapeClip {
            start: at(0.0),
            len: Some(long(3.0)),
            name: "Square".to_owned(),
            style: None,
            lane: None,
            above: true,
        });
        transform(&mut doc, id, None, Some((2.0, 0.5)));
        let out = Titles::new(&dirs).clips(doc.model(), 640, 360);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].clip_id, id);
        assert_eq!((out[0].clip.stretch_x, out[0].clip.stretch_y), (2.0, 0.5));
        assert_eq!(out[0].block, (126, 126), "35 % of 360, squared");
        assert!(out[0].clip.reveal_map.is_none());
        let _ = std::fs::remove_dir_all(dirs.data.parent().expect("a scratch root"));
    }

    #[test]
    fn live_paintings_account_reveal_bytes_and_memo_evicts_lru() {
        let reveal = Arc::new(RevealMap::from_rects(10, 10, &[(0, 0, 2, 2), (4, 0, 2, 2)]));
        let art = Art {
            block: (1, 1),
            offset: (0, 0),
            canvas: (10, 10),
            reveal: Some(Arc::clone(&reveal)),
            focus: None,
        };
        let frame = Arc::new(SparseStill {
            canvas: (10, 10),
            at: (0, 0),
            block: Arc::new(Frame::transparent(2, 2)),
        });
        let expected_bytes = frame.bytes() + reveal.bytes();
        let mut live = LivePaintings::new(expected_bytes * 2, expected_bytes * 3);
        live.begin();
        live.keep(1, art.clone(), Arc::clone(&frame));
        assert_eq!(live.bytes, expected_bytes);
        live.begin();
        live.keep(2, art.clone(), Arc::clone(&frame));
        live.trim();
        assert!(live.get(1).is_none(), "stale pass entry trimmed");
        assert!(live.get(2).is_some(), "current pass entry kept");
        live.clear();
        assert_eq!(live.bytes, 0);
        assert!(live.kept.is_empty());

        let mut memo = MemoCache::new(2, 250);
        memo.insert(1, art.clone());
        memo.insert(2, art.clone());
        assert!(memo.get(&1).is_some());
        memo.insert(3, art);
        assert!(memo.contains_key(&1), "recently used stays");
        assert!(!memo.contains_key(&2), "least recently used evicted");
        assert_eq!(memo.len(), 2);
        assert_eq!(memo.reveal_bytes(), 200);
        memo.clear();
        assert_eq!(memo.len(), 0);
        assert_eq!(memo.reveal_bytes(), 0);

        assert!(reveal_of(&[], 1920, 1080).is_none());
        assert!(
            reveal_of(
                &[WordRect {
                    x: 0,
                    y: 0,
                    width: 10,
                    height: 10,
                }],
                1920,
                1080,
            )
            .is_none()
        );
    }
}

/// A caption style's card as painted: the still that shows its look, and
/// the frames that play it, one per word said.
#[derive(Clone, Debug, PartialEq)]
pub struct CaptionCard {
    /// The look at a glance: the line as two lines, one word said.
    pub still: PathBuf,
    /// The line played, a frame per word said, in order.
    pub frames: Vec<CardFrame>,
}

/// One word said on a caption style's card.
#[derive(Clone, Debug, PartialEq)]
pub struct CardFrame {
    /// The caption as the word is said: all of it, or for a style whose
    /// words move, all of it but that word.
    pub base: PathBuf,
    /// For a style whose words move, the word alone on a clear card, to
    /// be moved over `base` as the style moves it.
    pub word: Option<PathBuf>,
    /// The word's box on the card, as fractions of it: x, y, width and
    /// height. What it moves about.
    pub focus: Option<[f64; 4]>,
}

/// A card's frame as its folder lists it.
#[derive(serde::Serialize, serde::Deserialize)]
struct CardIndex {
    base: String,
    word: Option<String>,
    focus: Option<[f64; 4]>,
}

impl CardIndex {
    fn frame(self, folder: &Path) -> CardFrame {
        CardFrame {
            base: folder.join(self.base),
            word: self.word.map(|word| folder.join(word)),
            focus: self.focus,
        }
    }
}

/// `line` as caption style `package` sets it on a card, the `at`th
/// each word timed half a second apart.
fn card_title(package: &crate::caption_styles::CaptionPackage, line: &str) -> Title {
    let content = line.to_owned();
    let words = concat_doc::model::word_spans(&content)
        .into_iter()
        .enumerate()
        .map(|(index, (_, from, to))| concat_doc::model::TimedWord {
            start: index as f64 * 0.5,
            end: index as f64 * 0.5 + 0.4,
            from,
            to,
            keyword: false,
        })
        .collect();
    Title {
        content,
        words,
        ..package.title(PREVIEW_SIZE)
    }
}

/// The spoken colour the `at`th caption takes from the style's variety,
/// one after another as a lane's captions take them.
fn card_tint(title: &Title, at: usize) -> Option<Color> {
    let colors = &title.word_looks.as_ref()?.variety.as_ref()?.colors;
    (!colors.is_empty()).then(|| colors[at % colors.len()])
}

/// `line`'s words cut into captions as `layout` cuts heard words: lines
/// of as many words as its characters and words per line hold, as many
/// lines to a caption as it holds, the lines joined by a line break. The
/// line's own break starts a line, as a pause does.
fn card_pages(line: &str, layout: crate::captions::Layout) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut count = 0u32;
    for (index, phrase) in line.split('\n').enumerate() {
        if index > 0 && !current.is_empty() {
            lines.push(std::mem::take(&mut current));
            count = 0;
        }
        for word in phrase.split_whitespace() {
            let longer = current.chars().count() + 1 + word.chars().count();
            let full = layout.words_per_line.is_some_and(|most| count >= most);
            if !current.is_empty() && (full || longer > layout.chars_per_line as usize) {
                lines.push(std::mem::take(&mut current));
                count = 0;
            }
            if !current.is_empty() {
                current.push(' ');
            }
            current.push_str(word);
            count += 1;
        }
    }
    if !current.is_empty() {
        lines.push(current);
    }
    lines
        .chunks(layout.lines.max(1) as usize)
        .map(|chunk| chunk.join("\n"))
        .collect()
}

/// How much `style`, measured small where it surely sits as it breaks
/// itself, grows to fill a card with a margin - most of its width and of
/// its height.
fn card_grow(fonts: &Fonts, style: &TitleStyle) -> Result<f64, String> {
    let measured = concat_text::render_frame(fonts, style, PREVIEW.0, PREVIEW.1)
        .map_err(|error| error.to_string())?;
    let (wide, tall) = (
        f64::from(measured.block_width.max(1)),
        f64::from(measured.block_height.max(1)),
    );
    Ok((PREVIEW_FILL.0 * f64::from(PREVIEW.0) / wide)
        .min(PREVIEW_FILL.1 * f64::from(PREVIEW.1) / tall))
}

/// `style` grown `by`, its air and outline with it.
fn grown(style: &mut TitleStyle, by: f64) {
    style.font_size *= by;
    style.tracking *= by;
    style.stroke_width *= by;
    style.background_padding_x *= by;
    style.background_padding_y *= by;
    style.background_radius *= by;
}
