// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah and Concat contributors

//! The reader pool and frame cache: random access to any frame of any file.
//!
//! A decoder on its own reads *forward*: open it, pull frames in order,
//! drop it. That is exactly right for export and exactly wrong for
//! interactive use, where scrubbing asks for arbitrary (media, time) pairs.
//! This module is the answer:
//!
//! - **Up to three readers per (file, level)**, kept warm between
//!   requests. A request goes to the reader it is just ahead of and rolls
//!   forward (cheap, exact); a request near none of them gets a reader of
//!   its own, or, with three open, seeks the coldest - frame-accurately,
//!   guided by the real timestamps the linked decoder reports. Two places
//!   in one file read in step - a transition between two cuts of the same
//!   shot - each keep a reader, rather than seeking one back and forth a
//!   GOP at a time.
//! - **A byte-budgeted LRU of source frames** in front of the readers,
//!   keyed by the file, the level it was decoded at and the frame index -
//!   and nothing else. A source frame is the picture as the file holds
//!   it, turned the right way up, brought into BT.709 and scaled to a
//!   level: the file's own size halved as many times as still covers what
//!   was asked for. The crop and the effect chain are not in the key. They
//!   are applied to the cached picture on the way out, and their results
//!   kept in a second, smaller cache, so turning an effect knob costs a
//!   filter per frame and not a decode per frame, and scrubbing back over
//!   ground already covered costs a hash lookup whatever the knobs say.
//!
//! Frames roll into the cache as decoding passes them, so rolling forward
//! to frame N caches N-1 frames of the path there.
//!
//! Export decodes every frame exactly once in order and does not come
//! here, with one exception: a clip that runs backwards or on a speed
//! curve cannot be followed by a paced decoder, and each of its frames is
//! sought through [`ReaderPool::frame_at`], which bakes the chain into the
//! decoder the way the paced decoders beside it do. The two paths of one
//! export then agree to the pixel.

use std::collections::HashMap;
use std::hash::Hash;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use concat_core::frame::Frame;
use concat_core::time::{FrameRate, Rational};

use crate::decode::{ColorRange, DecodeOptions, Decoder, FrameSource, SeekableSource};
use crate::error::Result;
use crate::probe;

/// How far ahead of a reader's position a request may be and still be worth
/// decoding forward to, rather than seeking. Two seconds of 30fps material is
/// sixty decodes - comparable to a seek, and exact.
const ROLL_FORWARD_FRAMES: i64 = 60;

/// The most threads a pool reader's codec decodes on; see `Reader::open`.
const READER_THREADS: u16 = 8;

/// The threads a pool reader's codec decodes on: one a core up to
/// [`READER_THREADS`]. Each of a frame-threaded decoder's threads holds
/// pictures of its own, so a reader on more threads than the machine has
/// cores holds memory and takes cores from the window and the mix with no
/// core to run on.
fn reader_threads() -> u16 {
    static THREADS: std::sync::OnceLock<u16> = std::sync::OnceLock::new();
    *THREADS.get_or_init(|| {
        let cores = std::thread::available_parallelism().map_or(4, std::num::NonZeroUsize::get);
        u16::try_from(cores)
            .unwrap_or(u16::MAX)
            .clamp(1, READER_THREADS)
    })
}

/// Warm readers one file at one level may hold: enough for the two sides of
/// a transition within a file and a scrub elsewhere in it, few enough that
/// a 4K file does not hold a decoder per playback worker.
const READERS_PER_KEY: usize = 3;

/// How long since a reader was last asked for before a coming cut may take
/// it: a clip that is playing asks its reader every frame, so one left
/// alone this long belongs to a clip that has ended.
const RETIRED: std::time::Duration = std::time::Duration::from_millis(250);

/// How long a reader stays kept for the cut it was prepared for. Longer
/// than any cut is prepared ahead, so only a playhead that went elsewhere
/// leaves one to run out.
const KEPT: std::time::Duration = std::time::Duration::from_secs(5);

/// What one frame request asks for; see [`ReaderPool::frame`].
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct FrameRequest {
    /// The media file.
    pub path: PathBuf,
    /// The instant, in the media's own clock.
    pub time: Rational,
    /// The size the whole picture would have at the scale asked for, crop
    /// or no crop: what picks the level the source is decoded at. A clip
    /// cropped to its middle half and fitted to 960 across needs the whole
    /// picture at 1920, and this is where a caller says so.
    pub cover: (u32, u32),
    /// The size the frame comes out at.
    pub size: (u32, u32),
    /// An image file: one frame, served for every time, which the caller
    /// knows from its own model and the pool must not guess from probing.
    pub still: bool,
    /// The chain run in the picture's own pixels before the fit: the crop.
    pub pre: Option<String>,
    /// The effect chain, run at the output size after the fit.
    pub chain: Option<String>,
    /// The levels the file is read as, over its own tag; `None` reads the
    /// tag. See [`DecodeOptions::color_range`].
    pub range: Option<ColorRange>,
    /// The caller draws the frame at whatever size it comes: with no `pre`
    /// and no `chain`, the source frame at its level is served as it is,
    /// rather than fitted to `size` first. The compositor fits a picture of
    /// any size into its place, so for it the fit here is a second scale
    /// and a second cache entry per size; the level is never smaller than
    /// `cover`, so nothing is lost. See [`FrameRequest::at_any_size`].
    pub any_size: bool,
    /// Served deep where the source is wide and nothing treats it here:
    /// its own signal at sixteen bits a channel, for a caller whose frames
    /// go straight to the GPU. Only with `any_size`, since a fit here is
    /// FFmpeg on eight bits. See [`DecodeOptions::deep`].
    pub deep: bool,
}

impl FrameRequest {
    /// A plain request: the frame of `path` at `time`, `width` by `height`,
    /// no crop, no chain, the original file.
    pub fn new(path: impl Into<PathBuf>, time: Rational, width: u32, height: u32) -> Self {
        Self {
            path: path.into(),
            time,
            cover: (width, height),
            size: (width, height),
            still: false,
            pre: None,
            chain: None,
            range: None,
            any_size: false,
            deep: false,
        }
    }

    /// Reads the file as `range`, whatever it says. See
    /// [`FrameRequest::range`].
    pub fn in_range(mut self, range: Option<ColorRange>) -> Self {
        self.range = range;
        self
    }

    /// Marks the file an image. See [`FrameRequest::still`].
    pub fn as_still(mut self, still: bool) -> Self {
        self.still = still;
        self
    }

    /// Sets the size the whole picture has at this scale. See
    /// [`FrameRequest::cover`].
    pub fn covering(mut self, width: u32, height: u32) -> Self {
        self.cover = (width, height);
        self
    }

    /// Applies `pre` before the fit; empty for none.
    pub fn prefiltered(mut self, pre: Option<&str>) -> Self {
        self.pre = pre
            .filter(|chain| !chain.trim().is_empty())
            .map(str::to_owned);
        self
    }

    /// Applies `chain` after the fit; empty for none.
    pub fn filtered(mut self, chain: Option<&str>) -> Self {
        self.chain = chain
            .filter(|chain| !chain.trim().is_empty())
            .map(str::to_owned);
        self
    }

    /// Served at the source's level when nothing treats the picture; see
    /// [`FrameRequest::any_size`].
    pub fn at_any_size(mut self, any_size: bool) -> Self {
        self.any_size = any_size;
        self
    }

    /// Served deep where it can be; see [`FrameRequest::deep`].
    pub fn deep_when_untreated(mut self, deep: bool) -> Self {
        self.deep = deep;
        self
    }
}

/// What [`ReaderPool::frame_nearest`] found: a picture, and whether it is
/// the frame asked for or the nearest one at hand.
#[derive(Clone, Debug)]
pub struct Nearest {
    /// The picture, treated as asked.
    pub frame: Arc<Frame>,
    /// It is the frame at the instant asked for.
    pub exact: bool,
}

/// A source frame's identity: the file, the level it was decoded at, the
/// frame. The stream is implicit - a file's best video stream is the one
/// every reader opens.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
struct SourceKey {
    path: PathBuf,
    width: u32,
    height: u32,
    index: i64,
    /// The range the file was read as: the same frame read as full and
    /// as video range is two different pictures.
    range: Option<ColorRange>,
    /// Read deep: a wide source in its own signal, sixteen bits a channel
    /// (see [`DecodeOptions::deep`]) - a different picture from the
    /// tone-mapped eight bits.
    deep: bool,
}

/// A treated frame's identity: the source frame and what was done to it.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
struct TreatedKey {
    source: SourceKey,
    width: u32,
    height: u32,
    pre: Option<String>,
    chain: Option<String>,
    /// Made by a decoder with the chain in its graph rather than from a
    /// cached source frame - export's way, see [`ReaderPool::frame_at`].
    /// The crop then ran in the file's own pixels and not the level's, so
    /// the pictures can differ by a rounding and must not share a key.
    baked: bool,
}

/// A byte-budgeted LRU of decoded frames.
///
/// Plain and measurable on purpose: a `HashMap` plus a logical clock, evicting
/// the least-recently-touched frame until the budget holds. At preview sizes a
/// frame is ~2-4 MB, so the default budget holds a few hundred frames - many
/// seconds of scrub history.
pub struct FrameCache<K> {
    budget: usize,
    held: usize,
    tick: u64,
    frames: HashMap<K, (Arc<Frame>, u64)>,
}

impl<K: Hash + Eq + Clone> FrameCache<K> {
    /// An empty cache holding at most `budget` bytes of frames.
    pub fn new(budget: usize) -> Self {
        Self {
            budget,
            held: 0,
            tick: 0,
            frames: HashMap::new(),
        }
    }

    fn get(&mut self, key: &K) -> Option<Arc<Frame>> {
        self.tick += 1;
        let tick = self.tick;
        self.frames.get_mut(key).map(|(frame, touched)| {
            *touched = tick;
            Arc::clone(frame)
        })
    }

    /// Whether `key` is held, without counting as a use of it.
    fn holds(&self, key: &K) -> bool {
        self.frames.contains_key(key)
    }

    fn insert(&mut self, key: K, frame: Arc<Frame>) {
        let bytes = frame.pixels().len();
        // A frame larger than the whole budget would evict everything and
        // still not fit; hold it once without caching it.
        if bytes > self.budget {
            return;
        }
        self.tick += 1;
        if let Some((previous, _)) = self.frames.insert(key, (frame, self.tick)) {
            self.held -= previous.pixels().len();
        }
        self.held += bytes;
        self.shrink_to(self.budget);
    }

    /// Lets the least recently used frames go until at most `keep` bytes
    /// are held.
    fn shrink_to(&mut self, keep: usize) {
        while self.held > keep {
            let Some(oldest) = self
                .frames
                .iter()
                .min_by_key(|(_, (_, touched))| *touched)
                .map(|(key, _)| key.clone())
            else {
                break;
            };
            if let Some((evicted, _)) = self.frames.remove(&oldest) {
                self.held -= evicted.pixels().len();
            }
        }
    }

    /// Drops every frame `doomed` says to.
    fn drop_where(&mut self, doomed: impl Fn(&K) -> bool) {
        let gone: Vec<K> = self
            .frames
            .keys()
            .filter(|key| doomed(key))
            .cloned()
            .collect();
        for key in gone {
            if let Some((frame, _)) = self.frames.remove(&key) {
                self.held -= frame.pixels().len();
            }
        }
    }

    /// Bytes of frames held.
    pub fn held(&self) -> usize {
        self.held
    }

    /// Frames currently held.
    pub fn len(&self) -> usize {
        self.frames.len()
    }

    /// True when nothing is cached.
    pub fn is_empty(&self) -> bool {
        self.frames.is_empty()
    }
}

/// How a reader should satisfy a request for `target`, given where it is.
///
/// Pure, so the seek-versus-roll policy is testable without a decoder: the
/// bug this class of code grows is "scrubbing backwards is mysteriously slow",
/// and that is a policy bug, not a decoder bug.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Access {
    /// Decode forward this many frames from the current position.
    Roll(i64),
    /// Jump: the target is behind, or too far ahead to roll to.
    Seek,
}

fn plan_access(current_next: Option<i64>, target: i64) -> Access {
    match current_next {
        Some(next) if target >= next && target - next <= ROLL_FORWARD_FRAMES => {
            Access::Roll(target - next)
        }
        _ => Access::Seek,
    }
}

/// How far a warm reader aimed at `aim` is from serving `target`, or `None`
/// when it would have to seek. Just ahead is a roll. A few frames behind
/// counts too: the prefetch workers decode neighbouring frames at once, so
/// frame k often claims after k+1 has already moved the reader's aim, and
/// treating k as a seek opened a second and a third reader for plain
/// playback of one file.
fn claim_cost(aim: i64, target: i64) -> Option<i64> {
    match plan_access(Some(aim), target) {
        Access::Roll(frames) => Some(frames),
        Access::Seek if target < aim && aim - target <= i64::from(crate::prefetch::AHEAD) => {
            Some(aim - target)
        }
        Access::Seek => None,
    }
}

/// An even size no smaller than two on a side: what the scaler and the
/// codecs are happiest with.
fn even(width: u32, height: u32) -> (u32, u32) {
    ((width & !1).max(2), (height & !1).max(2))
}

/// The level a source of `source` is decoded at to cover `cover`: the
/// source halved as many times as still covers it on both sides. A source
/// no bigger than the cover is decoded at its own size; nothing is ever
/// decoded larger than the file.
fn level_for(source: (u32, u32), cover: (u32, u32)) -> (u32, u32) {
    let (mut width, mut height) = even(source.0, source.1);
    loop {
        let (half_w, half_h) = even(width / 2, height / 2);
        if half_w < cover.0 || half_h < cover.1 || (half_w, half_h) == (width, height) {
            break;
        }
        (width, height) = (half_w, half_h);
    }
    (width, height)
}

/// One warm reader: a decoder plus where its *next* frame will land.
struct Reader {
    decoder: Decoder,
    /// The frame index `next_frame` will produce, in the media's own rate,
    /// or `i64::MIN` right after a seek, when only the timestamps know.
    next_index: i64,
    /// The last frame handed out since the last seek, and its index.
    last: Option<(i64, Arc<Frame>)>,
    /// A frame decoded past a target that had no frame of its own, and its
    /// index: handed out next, before anything more is decoded.
    ahead: Option<(i64, Arc<Frame>)>,
}

impl Reader {
    fn open(
        path: &Path,
        width: u32,
        height: u32,
        chain: Option<&str>,
        pre: Option<&str>,
        range: Option<ColorRange>,
        deep: bool,
        rate: FrameRate,
        still: bool,
        index: i64,
        keyframes: bool,
    ) -> Result<Self> {
        // Unpaced, so every source frame comes out with its own timestamp
        // and the index is read from that; a seek lands on the keyframe at
        // or before the target and the pull rolls forward from there.
        // One thread a core, eight at most, not one a core on every
        // machine: each of a frame-threaded decoder's threads holds its own
        // pictures in flight, and on twelve cores a 4K reader held 330 MB
        // of them - memory the allocator then kept after the reader closed.
        // A reader here walks a few frames to the one the monitor wants, and
        // past eight threads the walk was no faster (scrub_feel).
        let mut options = DecodeOptions::default()
            .starting_at(rate.time_of_frame(index))
            .scaled_to(width, height)
            .in_range(range)
            .deep(deep)
            .threaded(reader_threads());
        if keyframes {
            options = options.nearest_keyframes();
        }
        if still {
            // One frame, served for every time, and never sought: a seek
            // on a single-image JPEG leaves FFmpeg's image demuxer with
            // nothing left to read, so the picture would never come back.
            // Repeating keeps the frame coming after the end instead.
            options = options.repeating();
        }
        if let Some(chain) = chain {
            options = options.filtered(chain);
        }
        if let Some(pre) = pre {
            options = options.prefiltered(pre);
        }
        let decoder = Decoder::open(path, &options)?;
        Ok(Self {
            decoder,
            next_index: i64::MIN,
            last: None,
            ahead: None,
        })
    }

    /// The next frame and its index, and whether it was decoded just now
    /// rather than kept from a pull that went past it.
    fn next_frame(&mut self, rate: FrameRate) -> Result<Option<(i64, Arc<Frame>, bool)>> {
        if let Some((index, frame)) = self.ahead.take() {
            self.next_index = index + 1;
            return Ok(Some((index, frame, false)));
        }
        let Some(frame) = self.decoder.next_frame()? else {
            return Ok(None);
        };
        // The decoder says where the frame really sits; a half-frame nudge
        // keeps exact boundary timestamps from rounding down a frame.
        let index = self
            .decoder
            .position()
            .map(|position| rate.frame_at(position + rate.frame_duration() / Rational::from_int(2)))
            .unwrap_or(self.next_index.max(0));
        self.next_index = index + 1;
        Ok(Some((index, Arc::new(frame), true)))
    }

    fn seek(&mut self, rate: FrameRate, index: i64) -> Result<()> {
        self.seek_at(rate.time_of_frame(index))
    }

    fn seek_at(&mut self, at: Rational) -> Result<()> {
        self.decoder.seek(at)?;
        self.next_index = i64::MIN;
        self.last = None;
        self.ahead = None;
        Ok(())
    }

    /// The frame on screen at `target` when no frame has that index: the
    /// last one handed out, when it is before the target and the frame
    /// kept after it is past the target. A variable-rate stream has no
    /// frame for the length of a still stretch, and every index inside it
    /// is served from here without decoding anything.
    fn held_at(&self, target: i64) -> Option<Arc<Frame>> {
        match (&self.last, &self.ahead) {
            (Some((before, frame)), Some((after, _))) if *before <= target && target < *after => {
                Some(Arc::clone(frame))
            }
            _ => None,
        }
    }
}

/// The media facts the pool needs per file, probed once.
struct MediaFacts {
    rate: FrameRate,
    /// A still image: one frame, served for every requested time.
    still: bool,
    /// Whole frames the container claims to hold, when it states a duration.
    /// Requests past this clamp to the last frame *before* any seek happens -
    /// a seek past the end produces zero frames, not an error and not a
    /// picture.
    frames: Option<i64>,
    /// The picture's displayed size, for a file with one: what the levels
    /// are halvings of.
    size: Option<(u32, u32)>,
    /// Where the keyframes are, as the probe found them; see
    /// [`crate::VideoStream::keyframes`]. Empty for a still and for a
    /// container with no index.
    keyframes: Arc<[Rational]>,
}

impl MediaFacts {
    /// The frame on screen at `time`: index zero for a still, and never
    /// past the last frame the container claims. A clip can outlive its
    /// media - an end-trim past the file's length - and the honest picture
    /// for any time past the end is the last frame.
    fn index_at(&self, time: Rational) -> i64 {
        if self.still {
            return 0;
        }
        let mut target = self.rate.frame_at(time).max(0);
        if let Some(frames) = self.frames {
            target = target.min((frames - 1).max(0));
        }
        target
    }
}

/// One reader's identity: the file, the decode size, the baked chains.
/// A reader's identity: the file, the level, the crop and the chain, the
/// range, deep, and whether it reads keyframes only - a scrub's, which
/// never shares a decoder with the readers that walk to an exact frame.
type ReaderKey = (
    PathBuf,
    u32,
    u32,
    Option<String>,
    Option<String>,
    Option<ColorRange>,
    bool,
    bool,
);

/// One warm reader as the pool sees it, without taking the reader's lock.
struct Warm {
    key: ReaderKey,
    reader: Arc<Mutex<Reader>>,
    /// The frame this reader was last handed out for: where it is, or will
    /// be once the caller holding it is done. Requests are routed by this
    /// rather than by the reader's own position, which a decode in flight
    /// holds behind its lock - playback workers asking for neighbouring
    /// frames then queue on the one reader already headed there, as they
    /// always did, instead of each opening another.
    aim: i64,
    /// When it was last asked for; see [`ReaderPool::close_idle`].
    touched: std::time::Instant,
    /// It stands at the first frame of a cut not reached yet, and is not
    /// taken for anywhere else meanwhile; see [`ReaderPool::prepare`].
    kept: bool,
}

impl Warm {
    /// Whether it is still kept for a coming cut.
    fn is_kept(&self) -> bool {
        self.kept && self.touched.elapsed() < KEPT
    }

    /// Whether a coming cut may take it: kept for no other, and nobody
    /// playing from it.
    fn is_free(&self) -> bool {
        !self.is_kept() && self.touched.elapsed() >= RETIRED
    }
}

/// The warm readers and their recency, behind one short lock. A reader is
/// found here and then used outside this lock, under its own, so a decode
/// on one file never waits on a decode on another.
struct Readers {
    /// Every warm reader, least recently asked for first.
    warm: Vec<Warm>,
    /// Readers kept warm before the least-recently-used is dropped.
    max: usize,
}

impl Readers {
    /// The fewest frames a warm reader of `key` would roll forward to reach
    /// `target`, or `None` when every one of them would have to seek.
    fn roll(&self, key: &ReaderKey, target: i64) -> Option<i64> {
        self.warm
            .iter()
            .filter(|warm| &warm.key == key)
            .filter_map(|warm| match plan_access(Some(warm.aim), target) {
                Access::Roll(frames) => Some(frames),
                Access::Seek => None,
            })
            .min()
    }

    /// The reader of `key` that `target` is just ahead of - the shortest
    /// roll - or a few frames behind, or, when none is and the key already
    /// holds [`READERS_PER_KEY`], its coldest, which will seek. Made the
    /// most recent and aimed at `target`. `None` means open another.
    fn claim(&mut self, key: &ReaderKey, target: i64) -> Option<Arc<Mutex<Reader>>> {
        let mine = || {
            self.warm
                .iter()
                .enumerate()
                .filter(|(_, warm)| &warm.key == key)
        };
        // A clip playing through the place a coming cut leads to stays on
        // its own reader; the one kept there is for the cut. Past a few
        // frames, the one kept is what the cut is here for.
        let near = mine()
            .filter_map(|(at, warm)| {
                let cost = claim_cost(warm.aim, target)?;
                let rank = match warm.is_kept() {
                    false if cost <= i64::from(crate::prefetch::AHEAD) => 0,
                    true => 1,
                    false => 2,
                };
                Some((rank, cost, at))
            })
            .min()
            .map(|(.., at)| at);
        // At the cap the coldest seeks, as the one reader always did: a
        // seek is an open without the open. One kept for a coming cut goes
        // last, or the cut would find its reader gone.
        let at = near.or_else(|| {
            (mine().count() >= READERS_PER_KEY)
                .then(|| {
                    mine()
                        .find(|(_, warm)| !warm.is_kept())
                        .or_else(|| mine().next())
                })?
                .map(|(at, _)| at)
        })?;
        let mut warm = self.warm.remove(at);
        // A reader claimed from just behind keeps the furthest aim it was
        // given, so the frame racing past it still rolls there.
        warm.aim = if near.is_some() {
            warm.aim.max(target)
        } else {
            target
        };
        warm.touched = std::time::Instant::now();
        warm.kept = false;
        let reader = Arc::clone(&warm.reader);
        self.warm.push(warm);
        Some(reader)
    }

    /// A free reader of `key` for a cut to `target` that is still to come,
    /// kept for it from here on. Never one that is playing, however near:
    /// it will have gone past by the cut, and a roll would hold its lock
    /// while the frames being shown wait. Nor one kept for another cut to
    /// the same frame, which that cut plays on from.
    fn claim_ahead(&mut self, key: &ReaderKey, target: i64) -> Ahead {
        let mine = |warm: &&Warm| &warm.key == key;
        if self.warm.iter().filter(mine).count() < READERS_PER_KEY {
            return if self.warm.len() < self.max || self.warm.iter().any(Warm::is_free) {
                Ahead::Open
            } else {
                Ahead::Later
            };
        }
        let Some(at) = self
            .warm
            .iter()
            .position(|warm| &warm.key == key && warm.is_free())
        else {
            return Ahead::Later;
        };
        let mut warm = self.warm.remove(at);
        warm.aim = target;
        warm.touched = std::time::Instant::now();
        warm.kept = true;
        let reader = Arc::clone(&warm.reader);
        self.warm.push(warm);
        Ahead::Reader(reader)
    }

    /// Makes room for one more reader: the coldest go, those kept for a
    /// coming cut after the rest.
    fn make_room(&mut self) {
        while self.warm.len() >= self.max {
            let at = self
                .warm
                .iter()
                .position(|warm| !warm.is_kept())
                .unwrap_or(0);
            self.warm.remove(at);
        }
    }
}

/// What [`Readers::claim_ahead`] found for a coming cut.
enum Ahead {
    /// This one.
    Reader(Arc<Mutex<Reader>>),
    /// None, and there is room to open one.
    Open,
    /// None, and every reader is in use or kept: ask again later.
    Later,
}

/// What the pool has done so far: the numbers a scrub benchmark asserts.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct CacheStats {
    /// Frames that came out of a decoder.
    pub decoded: u64,
    /// Requests answered from a cached source frame without decoding,
    /// treated on the way out or not.
    pub source_hits: u64,
    /// Requests answered from a cached treated frame: no decode, no filter.
    pub treated_hits: u64,
    /// Source frames put through a crop, a chain or a fit on the way out.
    pub treated: u64,
}

impl CacheStats {
    /// What happened between `earlier` and this snapshot.
    pub fn since(self, earlier: CacheStats) -> CacheStats {
        CacheStats {
            decoded: self.decoded - earlier.decoded,
            source_hits: self.source_hits - earlier.source_hits,
            treated_hits: self.treated_hits - earlier.treated_hits,
            treated: self.treated - earlier.treated,
        }
    }
}

#[derive(Default)]
struct Counters {
    /// Frames asked for, cached or not: what tells a sweep the pool has
    /// been idle since it last looked; see [`ReaderPool::asked`].
    asked: AtomicU64,
    decoded: AtomicU64,
    source_hits: AtomicU64,
    treated_hits: AtomicU64,
    treated: AtomicU64,
}

/// Random access to frames across many files, cache in front, warm readers
/// behind.
///
/// Shared, not serialised: every method takes `&self`, and the locks inside
/// are held for as little as each step needs. The caches are short locks;
/// each reader is its own, so the playback stream decoding ahead on one
/// file and the monitor pulling a cached frame of another never queue
/// behind each other. Two callers wanting the *same* reader take turns,
/// which is what a single decoder demands anyway.
pub struct ReaderPool {
    /// Source frames: the file at a level, untreated.
    sources: Mutex<FrameCache<SourceKey>>,
    /// Source frames after their crop, fit and chain, at the output size.
    treated: Mutex<FrameCache<TreatedKey>>,
    readers: Mutex<Readers>,
    facts: Mutex<HashMap<PathBuf, Arc<MediaFacts>>>,
    /// Stills that exist nowhere but here: a title painted while its words
    /// are being pulled about, handed in as pixels under a name no file
    /// has, and served from these at whatever size and through whatever
    /// chain a plan asks - see [`ReaderPool::hold_still`]. The newest
    /// [`STILLS_HELD`] stay.
    memory: Mutex<HeldStills>,
    /// Titles held as the part of their canvas that has ink; see
    /// [`ReaderPool::hold_sparse`]. Kept by bytes, newest last.
    sparse: Mutex<HeldSparse>,
    /// What a decoded frame of each file has cost a reader walking to an
    /// exact frame, in seconds, seek included: a running average, which
    /// [`ReaderPool::frame_nearest`] weighs a walk by.
    pace: Mutex<HashMap<PathBuf, f64>>,
    counters: Counters,
    /// How many readers each way of decoding opened; see
    /// [`ReaderPool::readers_opened`].
    ways: Mutex<std::collections::BTreeMap<String, u64>>,
}

/// How long a scrub may wait for the exact frame before it is shown the
/// nearest one at hand instead: about three of a pointer's reports. A walk
/// expected to take longer gives way; see [`ReaderPool::frame_nearest`].
const SCRUB_BUDGET: f64 = 0.05;

/// The stills held in memory, and the order they came in.
type HeldStills = (
    HashMap<PathBuf, Arc<Frame>>,
    std::collections::VecDeque<PathBuf>,
);

/// A picture that is mostly nothing: a `canvas`-sized transparent frame
/// with `block` at `at` and no ink anywhere else. A title or a caption is
/// one - its words over a frame-sized canvas - and held this way it costs
/// its words' pixels, not the frame's, while every reader of it still sees
/// the whole canvas: the fit, the masks and the effects measure against
/// that, as they did when the canvas was painted whole.
#[derive(Debug)]
pub struct SparseStill {
    /// The picture's whole size.
    pub canvas: (u32, u32),
    /// Where `block`'s top-left corner sits on the canvas.
    pub at: (u32, u32),
    /// The part with ink.
    pub block: Arc<Frame>,
}

impl SparseStill {
    /// The canvas at `width` by `height`: the block scaled by the factors
    /// that take the canvas there, set where that scale puts it, on
    /// transparency. Only the block is scaled, so a caption at a quarter
    /// of its size costs its words, not the frame.
    pub fn at_size(&self, width: u32, height: u32) -> Result<Frame> {
        let (width, height) = (width.max(1), height.max(1));
        let mut out = Frame::transparent(width, height);
        if self.block.width() == 0 || self.block.height() == 0 {
            return Ok(out);
        }
        let sx = f64::from(width) / f64::from(self.canvas.0.max(1));
        let sy = f64::from(height) / f64::from(self.canvas.1.max(1));
        let left = (f64::from(self.at.0) * sx).floor();
        let top = (f64::from(self.at.1) * sy).floor();
        let right = (f64::from(self.at.0 + self.block.width()) * sx).ceil();
        let bottom = (f64::from(self.at.1 + self.block.height()) * sy).ceil();
        let size = (
            ((right - left) as u32).max(1),
            ((bottom - top) as u32).max(1),
        );
        if size == (self.block.width(), self.block.height()) {
            out.blit(&self.block, left as u32, top as u32);
        } else {
            let scaled = crate::treat::treat_to(&self.block, size.0, size.1, "")?;
            out.blit(&scaled, left as u32, top as u32);
        }
        Ok(out)
    }

    /// Bytes of pixels held.
    pub fn bytes(&self) -> usize {
        self.block.pixels().len()
    }
}

/// The sparse stills held, the order they came in, and their bytes.
type HeldSparse = (
    HashMap<PathBuf, Arc<SparseStill>>,
    std::collections::VecDeque<PathBuf>,
    usize,
);

/// What the sparse stills may hold, in bytes of pixels: a caption's words
/// at 1080p are a few hundred kilobytes, so a thousand and more of them.
const SPARSE_BYTES: usize = 384 * 1024 * 1024;

/// How many in-memory stills the pool keeps. Each is a frame, mostly
/// transparent, at the monitor's size; a drag makes a few dozen a second
/// and shows one.
const STILLS_HELD: usize = 24;

impl ReaderPool {
    /// A pool with `cache_bytes` of frame cache and up to `max_readers` warm
    /// decoders. A quarter of the budget goes to treated frames, which are
    /// output-sized and few - the frames under and just ahead of the
    /// playhead - and the rest to source frames, which are the scrub
    /// history.
    pub fn new(cache_bytes: usize, max_readers: usize) -> Self {
        let treated = cache_bytes / 4;
        Self {
            sources: Mutex::new(FrameCache::new(cache_bytes - treated)),
            treated: Mutex::new(FrameCache::new(treated)),
            readers: Mutex::new(Readers {
                warm: Vec::new(),
                max: max_readers.max(1),
            }),
            facts: Mutex::new(HashMap::new()),
            memory: Mutex::new((HashMap::new(), std::collections::VecDeque::new())),
            sparse: Mutex::new((HashMap::new(), std::collections::VecDeque::new(), 0)),
            pace: Mutex::new(HashMap::new()),
            counters: Counters::default(),
            ways: Mutex::new(std::collections::BTreeMap::new()),
        }
    }

    /// 512 MB of frames, eight warm readers - enough for a busy timeline.
    pub fn with_defaults() -> Self {
        Self::new(512 * 1024 * 1024, 8)
    }

    /// The frame cache a machine with `total_memory` bytes of RAM gets: a
    /// sixteenth of it, between 256 MB and 1 GB - 512 MB on an 8 GB
    /// machine, a gigabyte from 16 GB up. A fixed 512 MB was a sixteenth of
    /// a small laptop's memory and a thirtieth of an editing workstation's.
    /// Unknown memory gets the 512 MB the pool always had.
    pub fn frame_budget(total_memory: Option<u64>) -> usize {
        const MB: u64 = 1024 * 1024;
        let bytes = match total_memory {
            Some(total) => (total / 16).clamp(256 * MB, 1024 * MB),
            None => 512 * MB,
        };
        usize::try_from(bytes).unwrap_or(usize::MAX)
    }

    /// A pool sized for a machine with `total_memory` bytes of RAM; see
    /// [`ReaderPool::frame_budget`]. Eight warm readers at most, and those
    /// not asked for in a while are closed by [`ReaderPool::close_idle`].
    pub fn sized_for(total_memory: Option<u64>) -> Self {
        Self::new(Self::frame_budget(total_memory), 8)
    }

    /// How many frames have been asked of the pool so far: unchanged
    /// between two looks, nothing was asked for in between.
    pub fn asked(&self) -> u64 {
        self.counters.asked.load(Ordering::Relaxed)
    }

    /// Lets the frame caches go down to `keep` bytes between them, the
    /// least recently used first: what a pool nobody is asking frames of
    /// holds on to. The frames near where the monitor last was are the
    /// last to go, so a scrub that starts again there is still free.
    /// Also trims held sparse and in-memory stills and drops evicted
    /// synthetic entries from `facts`.
    pub fn trim(&self, keep: usize) {
        if let Ok(mut cache) = self.sources.lock() {
            cache.shrink_to(keep / 4 * 3);
        }
        if let Ok(mut cache) = self.treated.lock() {
            cache.shrink_to(keep / 4);
        }
        let sparse_keep = (keep / 4).min(SPARSE_BYTES);
        let memory_keep = keep / 4;
        let mut evicted = Vec::new();
        if let Ok(mut held) = self.sparse.lock() {
            let (stills, order, bytes) = &mut *held;
            if sparse_keep == 0 {
                evicted.extend(stills.keys().cloned());
                stills.clear();
                order.clear();
                *bytes = 0;
            } else {
                while *bytes > sparse_keep {
                    let Some(oldest) = order.pop_front() else {
                        break;
                    };
                    if let Some(gone) = stills.remove(&oldest) {
                        *bytes -= gone.bytes();
                        evicted.push(oldest);
                    }
                }
            }
        }
        if let Ok(mut held) = self.memory.lock() {
            let (stills, order) = &mut *held;
            if memory_keep == 0 {
                evicted.extend(stills.keys().cloned());
                stills.clear();
                order.clear();
            } else {
                let mut total: usize = stills.values().map(|f| f.pixels().len()).sum();
                while total > memory_keep {
                    let Some(oldest) = order.pop_front() else {
                        break;
                    };
                    if let Some(gone) = stills.remove(&oldest) {
                        total = total.saturating_sub(gone.pixels().len());
                        evicted.push(oldest);
                    }
                }
            }
        }
        if !evicted.is_empty()
            && let Ok(mut facts) = self.facts.lock()
        {
            for path in evicted {
                facts.remove(&path);
            }
        }
    }

    /// Closes the warm readers nobody has asked for in `idle`, and that no
    /// decode is using now: a decoder holds its own buffers - a 4K one, a
    /// hardware one, a good deal - and eight kept open for files the
    /// playhead left long ago is memory spent on nothing. A reader closed
    /// here is opened again on the next frame wanted from it, at the cost
    /// of one seek. Returns how many went.
    ///
    /// The readers are closed after the pool's lock is let go: closing a
    /// phone's hardware decoder waits on the codec's own thread, a good
    /// part of a second on a slow one, and every frame asked of the pool
    /// meanwhile would have waited with it.
    pub fn close_idle(&self, idle: std::time::Duration) -> usize {
        let closing: Vec<Warm> = {
            let Ok(mut readers) = self.readers.lock() else {
                return 0;
            };
            let now = std::time::Instant::now();
            let (keep, closing): (Vec<Warm>, Vec<Warm>) = std::mem::take(&mut readers.warm)
                .into_iter()
                .partition(|warm| {
                    Arc::strong_count(&warm.reader) > 1 || now.duration_since(warm.touched) < idle
                });
            readers.warm = keep;
            closing
        };
        closing.len()
    }

    /// Makes `frame` the still at `path`, a name no file has, until
    /// [`STILLS_HELD`] newer ones have come. Frames already cut from an
    /// earlier still of that name are let go, so the name never shows
    /// stale pixels.
    pub fn hold_still(&self, path: &Path, frame: Arc<Frame>) {
        let mut evicted = Vec::new();
        if let Ok(mut held) = self.memory.lock() {
            let (stills, order) = &mut *held;
            if stills.insert(path.to_path_buf(), frame).is_none() {
                order.push_back(path.to_path_buf());
            }
            while order.len() > STILLS_HELD {
                if let Some(oldest) = order.pop_front()
                    && stills.remove(&oldest).is_some()
                {
                    evicted.push(oldest);
                }
            }
        }
        self.forget(path);
        if let Ok(mut facts) = self.facts.lock() {
            for gone in evicted {
                facts.remove(&gone);
            }
            facts.insert(
                path.to_path_buf(),
                Arc::new(MediaFacts {
                    rate: FrameRate::THIRTY,
                    still: true,
                    frames: None,
                    size: None,
                    keyframes: Arc::from([]),
                }),
            );
        }
    }

    /// Holds `still` under `path`: a name no file has, and one that means
    /// these pixels for good - a painting's content key. A name held
    /// already is left as it is, with the frames cut from it: a timeline of
    /// captions is handed in again on every step of a drag, and when each
    /// hand-in dropped its cuts the monitor cut every caption again. The
    /// oldest go once the held stills pass [`SPARSE_BYTES`].
    pub fn hold_sparse(&self, path: &Path, still: Arc<SparseStill>) {
        let mut evicted = Vec::new();
        {
            let Ok(mut held) = self.sparse.lock() else {
                return;
            };
            let (stills, order, bytes) = &mut *held;
            if stills.contains_key(path) {
                return;
            }
            *bytes += still.bytes();
            stills.insert(path.to_path_buf(), still);
            order.push_back(path.to_path_buf());
            while *bytes > SPARSE_BYTES && order.len() > 1 {
                if let Some(oldest) = order.pop_front()
                    && let Some(gone) = stills.remove(&oldest)
                {
                    *bytes -= gone.bytes();
                    evicted.push(oldest);
                }
            }
        }
        if let Ok(mut facts) = self.facts.lock() {
            for gone in evicted {
                facts.remove(&gone);
            }
            facts.entry(path.to_path_buf()).or_insert_with(|| {
                Arc::new(MediaFacts {
                    rate: FrameRate::THIRTY,
                    still: true,
                    frames: None,
                    size: None,
                    keyframes: Arc::from([]),
                })
            });
        }
    }

    /// Whether a sparse still is held under `path`.
    pub fn holds_sparse(&self, path: &Path) -> bool {
        self.sparse
            .lock()
            .is_ok_and(|held| held.0.contains_key(path))
    }

    /// The still held under `path`, if one is, at `width` by `height`
    /// through `chain` (empty for none), which runs on the picture's own
    /// pixels before the scale. A sparse one with no chain is set on its
    /// canvas at that size directly; with one, on its whole canvas first,
    /// so a crop in the chain cuts what it always cut.
    fn held_at(&self, path: &Path, width: u32, height: u32, chain: &str) -> Option<Result<Frame>> {
        let sparse = self.sparse.lock().ok()?.0.get(path).cloned();
        if let Some(sparse) = sparse {
            if chain.trim().is_empty() {
                return Some(sparse.at_size(width, height));
            }
            return Some(
                sparse
                    .at_size(sparse.canvas.0, sparse.canvas.1)
                    .and_then(|whole| crate::treat::treat_to(&whole, width, height, chain)),
            );
        }
        let source = self.memory.lock().ok()?.0.get(path).cloned()?;
        Some(crate::treat::treat_to(&source, width, height, chain))
    }

    /// Drops every cached frame cut from `path` and its probed facts: for
    /// a file that changed on disk.
    pub fn forget(&self, path: &Path) {
        if let Ok(mut sources) = self.sources.lock() {
            sources.drop_where(|key| key.path == path);
        }
        if let Ok(mut treated) = self.treated.lock() {
            treated.drop_where(|key| key.source.path == path);
        }
        if let Ok(mut facts) = self.facts.lock() {
            facts.remove(path);
        }
    }

    /// Bytes of decoded frames currently cached, source and treated.
    pub fn cached_bytes(&self) -> usize {
        let sources = self.sources.lock().map(|cache| cache.held()).unwrap_or(0);
        let treated = self.treated.lock().map(|cache| cache.held()).unwrap_or(0);
        sources + treated
    }

    /// Each way the pool's readers decoded - which decoder, and on which
    /// device or in software, as each opened - and how many opened so.
    pub fn readers_opened(&self) -> Vec<(String, u64)> {
        self.ways
            .lock()
            .map(|ways| {
                ways.iter()
                    .map(|(way, count)| (way.clone(), *count))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// What the pool has done so far.
    pub fn stats(&self) -> CacheStats {
        CacheStats {
            decoded: self.counters.decoded.load(Ordering::Relaxed),
            source_hits: self.counters.source_hits.load(Ordering::Relaxed),
            treated_hits: self.counters.treated_hits.load(Ordering::Relaxed),
            treated: self.counters.treated.load(Ordering::Relaxed),
        }
    }

    fn count(counter: &AtomicU64) {
        counter.fetch_add(1, Ordering::Relaxed);
    }

    fn cached_source(&self, key: &SourceKey) -> Option<Arc<Frame>> {
        self.sources.lock().ok()?.get(key)
    }

    fn remember_source(&self, key: SourceKey, frame: Arc<Frame>) {
        if let Ok(mut cache) = self.sources.lock() {
            cache.insert(key, frame);
        }
    }

    fn cached_treated(&self, key: &TreatedKey) -> Option<Arc<Frame>> {
        self.treated.lock().ok()?.get(key)
    }

    fn remember_treated(&self, key: TreatedKey, frame: Arc<Frame>) {
        if let Ok(mut cache) = self.treated.lock() {
            cache.insert(key, frame);
        }
    }

    /// The source frame a request needs and where it sits: the file it
    /// reads, its facts, and the key of the frame at the level that covers
    /// the request.
    fn locate(&self, request: &FrameRequest) -> Result<(Arc<MediaFacts>, SourceKey)> {
        Self::count(&self.counters.asked);
        let facts = self.facts_for(&request.path, request.still)?;
        let index = facts.index_at(request.time);
        // A still is cut to the size asked for: one decode, kept, and the
        // levels of a photograph are not worth a photograph's worth of
        // memory each. The size asked for, not the cover: the cover is the
        // frame the picture is placed in, and the decoder's scale is a
        // stretch, so a photograph cut to the cover came out the frame's
        // shape and was drawn across the whole of it (#229). The caller
        // knows the picture's shape from its model and asks for the fitted
        // size; a video's levels keep the source's shape on their own.
        let (width, height) = match facts.size {
            Some(size) if !facts.still => level_for(size, request.cover),
            _ if facts.still => even(request.size.0, request.size.1),
            _ => even(request.cover.0, request.cover.1),
        };
        // Deep only where the frame is served as it is: a fit or a chain
        // here is FFmpeg, which takes eight bits.
        let deep =
            request.deep && request.any_size && request.pre.is_none() && request.chain.is_none();
        Ok((
            facts,
            SourceKey {
                path: request.path.clone(),
                width,
                height,
                index,
                range: request.range,
                deep,
            },
        ))
    }

    /// The source frame a request needs: the file at the level that covers
    /// it, untreated. What a compositor that applies the crop, the chain
    /// and the placement itself asks for.
    pub fn source(&self, request: &FrameRequest) -> Result<Arc<Frame>> {
        let (facts, key) = self.locate(request)?;
        self.source_frame(&facts, &key)
    }

    /// The frame a request describes: the source frame at its level,
    /// cropped, fitted to the size asked for, and run through the chain.
    /// Cached twice over - the source frame under its own key, the treated
    /// picture under the source's key plus what was done to it - so an
    /// effect edit costs a filter and a scrub over covered ground costs a
    /// lookup. The same `Arc` comes back for the same request while it is
    /// cached, so a compositor that remembers what it uploaded by the
    /// frame's identity uploads it once.
    pub fn frame(&self, request: &FrameRequest) -> Result<Arc<Frame>> {
        let (facts, source_key) = self.locate(request)?;
        let (width, height) = request.size;
        let plain = request.pre.is_none()
            && request.chain.is_none()
            && (request.any_size || (source_key.width, source_key.height) == (width, height));
        if plain {
            return self.source_frame(&facts, &source_key);
        }
        let key = TreatedKey {
            source: source_key,
            width,
            height,
            pre: request.pre.clone(),
            chain: request.chain.clone(),
            baked: false,
        };
        if let Some(frame) = self.cached_treated(&key) {
            Self::count(&self.counters.treated_hits);
            return Ok(frame);
        }
        let source = self.source_frame(&facts, &key.source)?;
        let treated = Arc::new(crate::treat::fit(
            &source,
            request.pre.as_deref(),
            width,
            height,
            request.chain.as_deref(),
        )?);
        Self::count(&self.counters.treated);
        self.remember_treated(key, Arc::clone(&treated));
        Ok(treated)
    }

    /// [`ReaderPool::frame`] for a scrub: the frame asked for when it can
    /// be had at once, and otherwise the nearest picture that can - and
    /// whether it is the one asked for.
    ///
    /// The frame at an instant is decoded from the keyframe before it,
    /// through every frame between: up to a whole group of pictures, a
    /// second of 4K60 phone footage and four or more of a camera's or a
    /// stock clip's, at full size. A scrub that waited for that showed a
    /// few pictures a second on an M5 and fewer on anything slower, and
    /// dragging backwards paid it on every step (#472). Nearest instead:
    ///
    /// - the frame itself, when it is cached;
    /// - a cached frame closer to it than either keyframe around it is;
    /// - else the nearer of those two keyframes, decoded on its own by a
    ///   reader that reads keyframes only - one decode, wherever the scrub
    ///   goes and whichever way.
    ///
    /// Inexact answers are cached under their own frames only, never under
    /// the instant asked for, so the exact frame asked for once the
    /// pointer rests is decoded as ever. A still, and a file whose every
    /// frame is a keyframe, are always exact.
    pub fn frame_nearest(&self, request: &FrameRequest) -> Result<Nearest> {
        let (facts, key) = self.locate(request)?;
        if facts.still || self.sources.lock().is_ok_and(|cache| cache.holds(&key)) {
            return self.serve(request, &facts, key, true);
        }
        let rate = facts.rate;
        let target = key.index;
        // The keyframes on either side, as frame indices on the reader's
        // grid; a container with no index knows of none.
        let index_of =
            |at: Rational| rate.frame_at(at + rate.frame_duration() / Rational::from_int(2));
        let after = facts
            .keyframes
            .partition_point(|at| index_of(*at) <= target);
        let before = after
            .checked_sub(1)
            .map(|at| (at, index_of(facts.keyframes[at])));
        let next = facts.keyframes.get(after).map(|at| (after, index_of(*at)));
        // On a keyframe: the frame itself is one decode away.
        if before.is_some_and(|(_, index)| index == target) {
            return self.serve(request, &facts, key, true);
        }
        // The exact frame after all, where the walk to it is short enough:
        // a warm reader's roll, or a seek and the walk from the keyframe -
        // on light footage, or on a slow drag, that is a few frames, and
        // the picture under the pointer is the one to show.
        let walk = {
            let exact = (
                key.path.clone(),
                key.width,
                key.height,
                None,
                None,
                key.range,
                key.deep,
                false,
            );
            let roll = self
                .readers
                .lock()
                .ok()
                .and_then(|readers| readers.roll(&exact, target));
            let seek = before.map(|(_, at)| target - at + 1);
            roll.into_iter().chain(seek).min()
        };
        let per = self
            .pace
            .lock()
            .ok()
            .and_then(|pace| pace.get(&key.path).copied());
        if let (Some(walk), Some(per)) = (walk, per)
            && walk as f64 * per <= SCRUB_BUDGET
        {
            return self.serve(request, &facts, key, true);
        }
        // How far a cached frame may be and still beat decoding a keyframe;
        // without an index, about a second.
        let reach = [
            before.map(|(_, at)| target - at),
            next.map(|(_, at)| at - target),
        ]
        .into_iter()
        .flatten()
        .min()
        .unwrap_or_else(|| rate.fps().ceil().max(1));
        if let Ok(cache) = self.sources.lock() {
            let mut near = key.clone();
            for step in 1..reach {
                for index in [target - step, target + step] {
                    near.index = index;
                    if index >= 0 && cache.holds(&near) {
                        drop(cache);
                        return self.serve(request, &facts, near, false);
                    }
                }
            }
        }
        // The nearer keyframe, sought by a time between it and the next
        // one: the index may stamp a keyframe at its decode time, a frame
        // or two before its picture's, and a seek to exactly that would
        // land short and go back a whole group to check.
        let keyframe = match (before, next) {
            (Some(before), Some(next)) if next.1 - target < target - before.1 => Some(next),
            (Some(before), _) => Some(before),
            (None, next) => next,
        };
        let seek = match keyframe {
            Some((at, _)) => {
                let from = facts.keyframes[at];
                let to = facts
                    .keyframes
                    .get(at + 1)
                    .copied()
                    .unwrap_or(from + Rational::from_int(1));
                from + (to - from) / Rational::from_int(2)
            }
            None => rate.time_of_frame(target),
        };
        let (index, frame) = self.keyframe(&facts, &key, seek)?;
        let mut found = key;
        found.index = index;
        self.remember_source(found.clone(), Arc::clone(&frame));
        self.serve(request, &facts, found, index == target)
    }

    /// The keyframe at or before `seek`, decoded by itself on a reader that
    /// reads nothing else, and its index.
    fn keyframe(
        &self,
        facts: &MediaFacts,
        key: &SourceKey,
        seek: Rational,
    ) -> Result<(i64, Arc<Frame>)> {
        let path = key.path.as_path();
        let aim = facts.rate.frame_at(seek);
        let shared = self.reader(
            path, key.width, key.height, None, None, key.range, key.deep, facts, aim, true,
        )?;
        let mut reader = shared.lock().map_err(|_| crate::error::Error::NoFrame {
            path: path.to_path_buf(),
        })?;
        reader.seek_at(seek)?;
        let (index, frame, fresh) =
            reader
                .next_frame(facts.rate)?
                .ok_or_else(|| crate::error::Error::NoFrame {
                    path: path.to_path_buf(),
                })?;
        if fresh {
            Self::count(&self.counters.decoded);
        }
        Ok((index, frame))
    }

    /// The source frame `key` names, treated as `request` asks, cached as
    /// [`ReaderPool::frame`] caches it.
    fn serve(
        &self,
        request: &FrameRequest,
        facts: &MediaFacts,
        key: SourceKey,
        exact: bool,
    ) -> Result<Nearest> {
        let (width, height) = request.size;
        let plain = request.pre.is_none()
            && request.chain.is_none()
            && (request.any_size || (key.width, key.height) == (width, height));
        let frame = if plain {
            self.source_frame(facts, &key)?
        } else {
            let treated_key = TreatedKey {
                source: key,
                width,
                height,
                pre: request.pre.clone(),
                chain: request.chain.clone(),
                baked: false,
            };
            match self.cached_treated(&treated_key) {
                Some(frame) => {
                    Self::count(&self.counters.treated_hits);
                    frame
                }
                None => {
                    let source = self.source_frame(facts, &treated_key.source)?;
                    let treated = Arc::new(crate::treat::fit(
                        &source,
                        request.pre.as_deref(),
                        width,
                        height,
                        request.chain.as_deref(),
                    )?);
                    Self::count(&self.counters.treated);
                    self.remember_treated(treated_key, Arc::clone(&treated));
                    treated
                }
            }
        };
        Ok(Nearest { frame, exact })
    }

    /// The frame of `path` on screen at `time` (in the media's own clock),
    /// scaled to `width` x `height`, with `pre` and `chain` baked into the
    /// decoder's own graph: the crop in the file's pixels, the fit, the
    /// chain at the output size.
    ///
    /// Export's way of reading a frame, and the pixels a paced decoder with
    /// the same options makes. The monitor asks through
    /// [`ReaderPool::frame`] instead, whose cache the chain does not
    /// invalidate. Without a crop or a chain the two are the same request.
    /// `deep` reads a wide source in its own signal where there is no crop
    /// and no chain; see [`DecodeOptions::deep`].
    #[allow(clippy::too_many_arguments)]
    pub fn frame_at(
        &self,
        path: &Path,
        time: Rational,
        width: u32,
        height: u32,
        still: bool,
        chain: Option<&str>,
        pre: Option<&str>,
        range: Option<ColorRange>,
        deep: bool,
    ) -> Result<Arc<Frame>> {
        Self::count(&self.counters.asked);
        let chain = chain.filter(|chain| !chain.trim().is_empty());
        let pre = pre.filter(|pre| !pre.trim().is_empty());
        let facts = self.facts_for(path, still)?;
        let index = facts.index_at(time);
        let source_key = SourceKey {
            path: path.to_path_buf(),
            width,
            height,
            index,
            range,
            deep: deep && chain.is_none() && pre.is_none(),
        };
        if chain.is_none() && pre.is_none() {
            return self.source_frame(&facts, &source_key);
        }
        let key = TreatedKey {
            source: source_key,
            width,
            height,
            pre: pre.map(str::to_owned),
            chain: chain.map(str::to_owned),
            baked: true,
        };
        if let Some(frame) = self.cached_treated(&key) {
            Self::count(&self.counters.treated_hits);
            return Ok(frame);
        }
        // A still held in memory has no file to open: it is cut to the size
        // and through the chain asked for, here, and kept like any frame.
        let spec: String = [pre, chain]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(",");
        if let Some(made) = self.held_at(path, width, height, &spec) {
            let frame = Arc::new(made?);
            Self::count(&self.counters.treated);
            self.remember_treated(key, Arc::clone(&frame));
            return Ok(frame);
        }
        let shared = self.reader(
            path, width, height, chain, pre, range, false, &facts, index, false,
        )?;
        let mut reader = shared.lock().map_err(|_| crate::error::Error::NoFrame {
            path: path.to_path_buf(),
        })?;
        // Another caller may have moved this reader while this one waited
        // for it; the answer may even be cached by now.
        if let Some(frame) = self.cached_treated(&key) {
            Self::count(&self.counters.treated_hits);
            return Ok(frame);
        }
        let remember = |at: i64, frame: Arc<Frame>| {
            let mut key = key.clone();
            key.source.index = at;
            self.remember_treated(key, frame);
        };
        self.pull(&mut reader, &facts, index, &remember)?
            .ok_or_else(|| crate::error::Error::NoFrame {
                path: path.to_path_buf(),
            })
    }

    /// The source frame `key` names, from the cache or a reader.
    fn source_frame(&self, facts: &MediaFacts, key: &SourceKey) -> Result<Arc<Frame>> {
        if let Some(frame) = self.cached_source(key) {
            Self::count(&self.counters.source_hits);
            return Ok(frame);
        }
        let path = key.path.as_path();
        // A still held in memory has no file to open: it is cut to the
        // level asked for, here, and kept like any frame.
        if let Some(made) = self.held_at(path, key.width, key.height, "") {
            let frame = Arc::new(made?);
            self.remember_source(key.clone(), Arc::clone(&frame));
            return Ok(frame);
        }
        let shared = self.reader(
            path, key.width, key.height, None, None, key.range, key.deep, facts, key.index, false,
        )?;
        self.read_source(&shared, facts, key, false)
    }

    /// Gets a reader to the first frame of a cut the playhead has not
    /// reached: opened or sought, walked there from the keyframe before it,
    /// and kept there for the cut. The walk is up to a whole group of
    /// pictures - eight seconds of 4K in some stock footage - and a cut
    /// that began it a few frames early froze the monitor for the rest of
    /// it, whether it led into another file or elsewhere in the one
    /// playing.
    ///
    /// The first frame being cached is no reason not to: three layers of 4K
    /// go through the whole cache in about a second, so by the cut it is
    /// gone. The reader holds its picture itself. Only a stretch cached
    /// whole - the `lasts` seconds of the file the clip shows - in a cache
    /// with room to spare needs no reader, as on a short timeline played
    /// round and round.
    ///
    /// False when no reader could be spared: every one is playing or kept
    /// for a nearer cut, and the caller asks again a frame later.
    pub fn prepare(&self, request: &FrameRequest, lasts: Rational) -> Result<bool> {
        let (facts, key) = self.locate(request)?;
        let last = facts.index_at(request.time + lasts);
        let covered = || {
            self.sources.lock().is_ok_and(|cache| {
                let mut at = key.clone();
                cache.held() <= cache.budget / 2
                    && (key.index..=last).all(|index| {
                        at.index = index;
                        cache.holds(&at)
                    })
            })
        };
        if facts.still || covered() {
            return Ok(true);
        }
        let reader_key: ReaderKey = (
            key.path.clone(),
            key.width,
            key.height,
            None,
            None,
            key.range,
            key.deep,
            false,
        );
        let poisoned = || crate::error::Error::NoFrame {
            path: key.path.clone(),
        };
        let claimed = self
            .readers
            .lock()
            .map_err(|_| poisoned())?
            .claim_ahead(&reader_key, key.index);
        let shared = match claimed {
            Ahead::Reader(reader) => reader,
            Ahead::Later => return Ok(false),
            Ahead::Open => {
                let reader = Reader::open(
                    &key.path,
                    key.width,
                    key.height,
                    None,
                    None,
                    key.range,
                    key.deep,
                    facts.rate,
                    facts.still,
                    key.index,
                    false,
                )?;
                self.note_way(&reader);
                let opened = Arc::new(Mutex::new(reader));
                let mut readers = self.readers.lock().map_err(|_| poisoned())?;
                readers.make_room();
                readers.warm.push(Warm {
                    key: reader_key,
                    reader: Arc::clone(&opened),
                    aim: key.index,
                    touched: std::time::Instant::now(),
                    kept: true,
                });
                opened
            }
        };
        self.read_source(&shared, &facts, &key, true)?;
        Ok(true)
    }

    /// Counts how `reader` decodes; see [`ReaderPool::readers_opened`].
    fn note_way(&self, reader: &Reader) {
        if let Ok(mut ways) = self.ways.lock() {
            let decoder = &reader.decoder;
            let way = match decoder.hardware() {
                Some(device) => format!("{} on {}", decoder.codec_name(), device.label()),
                None => format!("{} in software", decoder.codec_name()),
            };
            *ways.entry(way).or_default() += 1;
        }
    }

    /// The source frame `key` names, read by the reader claimed for it.
    /// With `stand` the reader is brought to the frame even when it is
    /// cached: the caller wants it there, for the frames after.
    fn read_source(
        &self,
        shared: &Mutex<Reader>,
        facts: &MediaFacts,
        key: &SourceKey,
        stand: bool,
    ) -> Result<Arc<Frame>> {
        let path = key.path.as_path();
        let mut reader = shared.lock().map_err(|_| crate::error::Error::NoFrame {
            path: path.to_path_buf(),
        })?;
        // Another caller may have moved this reader while this one waited
        // for it; the answer may even be cached by now.
        if !stand && let Some(frame) = self.cached_source(key) {
            Self::count(&self.counters.source_hits);
            return Ok(frame);
        }
        let passed = std::cell::Cell::new(0_u32);
        let remember = |at: i64, frame: Arc<Frame>| {
            passed.set(passed.get() + 1);
            let mut key = key.clone();
            key.index = at;
            self.remember_source(key, frame);
        };
        // A frame the reader stands on was decoded before now, and says
        // nothing of what a walk costs.
        let stood = reader.last.as_ref().is_some_and(|(at, _)| *at == key.index);
        let begun = std::time::Instant::now();
        let found = self.pull(&mut reader, facts, key.index, &remember)?;
        if !stood
            && passed.get() > 0
            && let Ok(mut pace) = self.pace.lock()
        {
            let per = begun.elapsed().as_secs_f64() / f64::from(passed.get());
            pace.entry(path.to_path_buf())
                .and_modify(|average| *average += (per - *average) * 0.3)
                .or_insert(per);
        }
        found.ok_or_else(|| crate::error::Error::NoFrame {
            path: path.to_path_buf(),
        })
    }

    /// Brings `reader` to `target` and returns the frame there, handing
    /// every frame decoded on the way to `remember` under its own index -
    /// the next scrub over this span is then free. `None` only when the
    /// file has no decodable picture at all.
    fn pull(
        &self,
        reader: &mut Reader,
        facts: &MediaFacts,
        target: i64,
        remember: &dyn Fn(i64, Arc<Frame>),
    ) -> Result<Option<Arc<Frame>>> {
        let rate = facts.rate;
        // Where a reader kept for a cut stands: on the frame, decoded some
        // time ago and out of the cache again by now, maybe.
        if let Some((at, frame)) = &reader.last
            && *at == target
            && !facts.still
        {
            let frame = Arc::clone(frame);
            remember(target, Arc::clone(&frame));
            return Ok(Some(frame));
        }

        let next = (reader.next_index != i64::MIN).then_some(reader.next_index);
        if !facts.still && plan_access(next, target) == Access::Seek {
            reader.seek(rate, target)?;
        }

        if let Some(frame) = reader.held_at(target) {
            remember(target, Arc::clone(&frame));
            reader.next_index = target + 1;
            return Ok(Some(frame));
        }

        // Roll forward to the target, caching everything passed on the way.
        // Stops at end of stream too: a clip trimmed past its media's end,
        // where the last real frame is the honest answer. A frame past the
        // target, when the one before it fell short, means no frame has the
        // target's index - a still stretch in a variable-rate recording -
        // and the one before is on screen there: it is the answer, and the
        // one past is kept for the reader to hand out next. Answering with
        // the frame past showed a recording's next movement up to the
        // length of the pause early (#457).
        let mut latest: Option<Arc<Frame>> = None;
        let mut reached = i64::MIN;
        while let Some((index, frame, fresh)) = reader.next_frame(rate)? {
            if fresh {
                Self::count(&self.counters.decoded);
                remember(index, Arc::clone(&frame));
            }
            if index > target
                && let Some((before, held)) = reader.last.clone()
                && before < target
            {
                reader.ahead = Some((index, frame));
                reader.next_index = target + 1;
                remember(target, Arc::clone(&held));
                return Ok(Some(held));
            }
            reader.last = Some((index, Arc::clone(&frame)));
            latest = Some(frame);
            reached = index;
            if index >= target {
                break;
            }
        }
        // The stream ended short of the target: the last frame is the
        // answer, and it is remembered under the index asked for, so a
        // container that claims a frame more than it holds does not cost a
        // seek and a walk every time the end is asked for.
        if reached < target
            && let Some(frame) = &latest
        {
            remember(target, Arc::clone(frame));
        }

        // Nothing at all means the seek itself landed past the end of the
        // picture stream - a container whose video ends before its audio, or
        // a stated duration that lied past the clamp. The last real frame is
        // still the honest answer; it just has to be found by seeking
        // backwards until something decodes. Each retry doubles the step,
        // and the last one starts from zero, so a file with any decodable
        // picture at all cannot fail here.
        if latest.is_none() && !facts.still {
            for step in [30i64, 240, i64::MAX] {
                let from = target.saturating_sub(step).max(0);
                reader.seek(rate, from)?;
                while let Some((index, frame, _)) = reader.next_frame(rate)? {
                    Self::count(&self.counters.decoded);
                    remember(index, Arc::clone(&frame));
                    reader.last = Some((index, Arc::clone(&frame)));
                    latest = Some(frame);
                    if index >= target {
                        break;
                    }
                }
                if latest.is_some() || from == 0 {
                    break;
                }
            }
            if let Some(frame) = &latest {
                // Remember the answer under the index that was asked for, so
                // dwelling on a time past the end costs one lookup, not a
                // respawn-and-decode per request.
                remember(target, Arc::clone(frame));
            }
        }
        Ok(latest)
    }

    fn facts_for(&self, path: &Path, still: bool) -> Result<Arc<MediaFacts>> {
        if let Some(facts) = self
            .facts
            .lock()
            .ok()
            .and_then(|facts| facts.get(path).cloned())
        {
            return Ok(facts);
        }
        // Probed outside the lock: a probe opens the file, and the other
        // callers should not wait on that.
        let facts = {
            if still {
                MediaFacts {
                    rate: FrameRate::THIRTY,
                    still: true,
                    frames: None,
                    size: None,
                    keyframes: Arc::from([]),
                }
            } else {
                let info = probe::probe(path)?;
                // Indexed at the cadence, not the average: a variable-rate
                // recording's frames at its average shared slots while it
                // moved - a 60 fps screen capture that averaged 23 played
                // at 23 - and fell between slots elsewhere.
                let rate = info
                    .video
                    .as_ref()
                    .map(|video| video.cadence)
                    .unwrap_or(FrameRate::THIRTY);
                let size = info
                    .video
                    .as_ref()
                    .map(|video| (video.width, video.height))
                    .filter(|(width, height)| *width > 0 && *height > 0);
                // Ceil rather than floor: undercounting by one would clamp
                // legitimate requests for the true last frame.
                let frames = info
                    .duration
                    .map(|duration| (duration * rate.fps()).ceil())
                    .filter(|count| *count > 0);
                MediaFacts {
                    rate,
                    still: false,
                    frames,
                    size,
                    keyframes: info
                        .video
                        .as_ref()
                        .map_or_else(|| Arc::from([]), |video| Arc::clone(&video.keyframes)),
                }
            }
        };
        let facts = Arc::new(facts);
        if let Ok(mut known) = self.facts.lock() {
            known
                .entry(path.to_path_buf())
                .or_insert_with(|| Arc::clone(&facts));
        }
        Ok(facts)
    }

    /// The warm reader for this identity best placed for `target` - see
    /// [`Readers::claim`] - opened at `target` when there is none, evicting
    /// the coldest reader when the pool is full. Positioning an existing
    /// reader is the caller's job, under the reader's own lock.
    fn reader(
        &self,
        path: &Path,
        width: u32,
        height: u32,
        chain: Option<&str>,
        pre: Option<&str>,
        range: Option<ColorRange>,
        deep: bool,
        facts: &MediaFacts,
        target: i64,
        keyframes: bool,
    ) -> Result<Arc<Mutex<Reader>>> {
        let key = (
            path.to_path_buf(),
            width,
            height,
            chain.map(str::to_owned),
            pre.map(str::to_owned),
            range,
            deep,
            keyframes,
        );
        {
            let mut readers = self
                .readers
                .lock()
                .map_err(|_| crate::error::Error::NoFrame {
                    path: path.to_path_buf(),
                })?;
            if let Some(reader) = readers.claim(&key, target) {
                return Ok(reader);
            }
        }

        // Opened outside the lock: opening a file and seeking it is the slow
        // part, and nobody else needs to wait for it. A decode in flight on
        // an evicted reader finishes on its own handle.
        let reader = Reader::open(
            path,
            width,
            height,
            chain,
            pre,
            range,
            deep,
            facts.rate,
            facts.still,
            target,
            keyframes,
        )?;
        self.note_way(&reader);
        let opened = Arc::new(Mutex::new(reader));
        let mut readers = self
            .readers
            .lock()
            .map_err(|_| crate::error::Error::NoFrame {
                path: path.to_path_buf(),
            })?;
        if let Some(reader) = readers.claim(&key, target) {
            // Someone else opened a reader for this ground meanwhile, or
            // filled the key; theirs wins.
            return Ok(reader);
        }
        readers.make_room();
        readers.warm.push(Warm {
            key,
            reader: Arc::clone(&opened),
            aim: target,
            touched: std::time::Instant::now(),
            kept: false,
        });
        Ok(opened)
    }

    /// Drops every warm reader, cached frame, held still, pace estimate,
    /// and reader-way counter - for when the media set changes wholesale,
    /// like closing a project.
    pub fn clear(&self) {
        if let Ok(mut readers) = self.readers.lock() {
            readers.warm.clear();
        }
        if let Ok(mut held) = self.memory.lock() {
            held.0.clear();
            held.1.clear();
        }
        if let Ok(mut held) = self.sparse.lock() {
            held.0.clear();
            held.1.clear();
            held.2 = 0;
        }
        if let Ok(mut pace) = self.pace.lock() {
            pace.clear();
        }
        if let Ok(mut ways) = self.ways.lock() {
            ways.clear();
        }
        if let Ok(mut facts) = self.facts.lock() {
            facts.clear();
        }
        if let Ok(mut cache) = self.sources.lock() {
            let budget = cache.budget;
            *cache = FrameCache::new(budget);
        }
        if let Ok(mut cache) = self.treated.lock() {
            let budget = cache.budget;
            *cache = FrameCache::new(budget);
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::encode::{EncodeOptions, Encoder, FrameSink};

    #[test]
    fn the_access_policy_rolls_forward_and_seeks_backward() {
        assert_eq!(
            plan_access(Some(10), 10),
            Access::Roll(0),
            "the very next frame"
        );
        assert_eq!(
            plan_access(Some(10), 30),
            Access::Roll(20),
            "a short hop ahead"
        );
        assert_eq!(plan_access(Some(10), 9), Access::Seek, "behind means seek");
        assert_eq!(
            plan_access(Some(10), 10 + ROLL_FORWARD_FRAMES + 1),
            Access::Seek,
            "too far ahead means seek"
        );
        assert_eq!(
            plan_access(None, 5),
            Access::Seek,
            "unknown position means seek"
        );
    }

    /// A reader is claimed for a frame just ahead of it, or one the
    /// prefetch race has already carried it a few frames past; anything
    /// further behind is a seek, which another reader may serve better.
    #[test]
    fn a_reader_serves_a_frame_just_behind_it_as_well_as_one_ahead() {
        assert_eq!(claim_cost(10, 12), Some(2), "just ahead rolls");
        assert_eq!(
            claim_cost(10, 9),
            Some(1),
            "one behind: its neighbour won the race"
        );
        let ahead = i64::from(crate::prefetch::AHEAD);
        assert_eq!(claim_cost(10 + ahead, 10), Some(ahead));
        assert_eq!(claim_cost(11 + ahead, 10), None, "further behind seeks");
        assert_eq!(claim_cost(10, 10 + ROLL_FORWARD_FRAMES + 1), None);
    }

    /// Playing through a variable-rate recording's still stretch shows the
    /// picture held there at every instant of it, and only then the next
    /// movement - read once, not decoded again for every frame of the
    /// pause. The fixture is white to 0.3 s at 30 fps, with no frame until
    /// black starts at 2 s; its average rate is under 8, and indexed by it
    /// the white frames shared slots and the black came half a pause early
    /// (#457).
    #[test]
    fn playback_through_a_still_screen_holds_the_picture_until_it_moves() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/fixtures/vfr-still-screen.mp4");
        let pool = ReaderPool::new(64 << 20, 4);
        let mut decoded_in_pause = 0;
        for index in 0..69 {
            let time = Rational::new(index, 30);
            let before = pool.stats();
            let frame = pool
                .frame(&FrameRequest::new(path, time, 32, 32))
                .unwrap_or_else(|error| panic!("{}: {error}", time.as_f64()));
            if (10..59).contains(&index) {
                decoded_in_pause += pool.stats().since(before).decoded;
            }
            let white = frame.pixels()[0] > 200;
            assert_eq!(white, index < 60, "at {:.3} s", time.as_f64());
        }
        assert!(
            decoded_in_pause <= 1,
            "{decoded_in_pause} frames decoded while the screen held still"
        );
    }

    /// The level is the source halved while it still covers the request,
    /// never smaller than the request and never larger than the source.
    #[test]
    fn a_level_is_the_source_halved_while_it_still_covers() {
        assert_eq!(level_for((1920, 1080), (960, 540)), (960, 540));
        assert_eq!(level_for((3840, 2160), (960, 540)), (960, 540));
        assert_eq!(level_for((1920, 1080), (1280, 720)), (1920, 1080));
        assert_eq!(level_for((1920, 1080), (1000, 500)), (1920, 1080));
        assert_eq!(
            level_for((640, 360), (1280, 720)),
            (640, 360),
            "never upscaled"
        );
        assert_eq!(level_for((1080, 1920), (270, 480)), (270, 480));
        assert_eq!(level_for((7, 5), (2, 2)), (2, 2), "even, and at least two");
    }

    #[test]
    fn the_cache_evicts_least_recently_used_within_budget() {
        // Frames are 16 bytes each (2x2); budget holds exactly two.
        let mut cache = FrameCache::new(32);
        let key = |index: i64| SourceKey {
            path: PathBuf::from("a.mp4"),
            width: 2,
            height: 2,
            index,
            range: None,
            deep: false,
        };
        cache.insert(key(0), Arc::new(Frame::black(2, 2)));
        cache.insert(key(1), Arc::new(Frame::black(2, 2)));
        assert_eq!(cache.len(), 2);

        // Touch 0 so 1 is the coldest, then overflow.
        assert!(cache.get(&key(0)).is_some());
        cache.insert(key(2), Arc::new(Frame::black(2, 2)));

        assert_eq!(cache.len(), 2);
        assert!(cache.get(&key(0)).is_some(), "recently touched survives");
        assert!(cache.get(&key(1)).is_none(), "coldest was evicted");
        assert!(cache.get(&key(2)).is_some());
        assert_eq!(cache.held(), 32);
    }

    /// A still held in memory is served under its name at the size asked
    /// for, and a newer still under the same name replaces it, frames cut
    /// from the old one included.
    #[test]
    fn a_held_still_is_served_at_any_size_and_replaced_whole() {
        let pool = ReaderPool::new(64 * 1024 * 1024, 2);
        let path = Path::new("memory://titles/test");
        let mut first = Frame::black(64, 32);
        first.fill([255, 0, 0, 255]);
        pool.hold_still(path, Arc::new(first));
        let same = pool
            .frame_at(path, Rational::ZERO, 64, 32, true, None, None, None, false)
            .expect("its own size");
        assert_eq!((same.width(), same.height()), (64, 32));
        assert_eq!(&same.pixels()[..4], &[255, 0, 0, 255]);
        let half = pool
            .frame(&FrameRequest::new(path, Rational::ZERO, 32, 16).as_still(true))
            .expect("half size");
        assert_eq!((half.width(), half.height()), (32, 16));
        assert_eq!(half.pixels()[0], 255, "still red when scaled");
        let mut second = Frame::black(64, 32);
        second.fill([0, 0, 255, 255]);
        pool.hold_still(path, Arc::new(second));
        let again = pool
            .frame(&FrameRequest::new(path, Rational::ZERO, 32, 16).as_still(true))
            .expect("half size again");
        assert_eq!(
            again.pixels()[2],
            255,
            "the old cut is gone with the old still"
        );
    }

    /// A sparse still reads as its whole canvas, the block where it sits,
    /// at any size; and a name held again is the same pixels, so its cut
    /// frames stay rather than being made again.
    #[test]
    fn a_sparse_still_is_its_canvas_at_any_size_and_held_once() {
        let pool = ReaderPool::new(64 * 1024 * 1024, 2);
        let path = Path::new("memory://titles/sparse");
        let mut block = Frame::black(16, 8);
        block.fill([255, 255, 255, 255]);
        let still = Arc::new(SparseStill {
            canvas: (64, 32),
            at: (32, 16),
            block: Arc::new(block),
        });
        pool.hold_sparse(path, Arc::clone(&still));
        assert!(pool.holds_sparse(path));
        let whole = pool
            .frame(&FrameRequest::new(path, Rational::ZERO, 64, 32).as_still(true))
            .expect("its own size");
        assert_eq!((whole.width(), whole.height()), (64, 32));
        assert_eq!(
            whole.pixel(0, 0),
            Some([0, 0, 0, 0]),
            "nothing off the block"
        );
        assert_eq!(
            whole.pixel(40, 20),
            Some([255, 255, 255, 255]),
            "the block in place"
        );
        let half = pool
            .frame(&FrameRequest::new(path, Rational::ZERO, 32, 16).as_still(true))
            .expect("half size");
        assert_eq!(
            half.pixel(20, 10).map(|p| p[3]),
            Some(255),
            "the block, halved"
        );
        assert_eq!(half.pixel(4, 4).map(|p| p[3]), Some(0));
        pool.hold_sparse(path, still);
        let again = pool
            .frame(&FrameRequest::new(path, Rational::ZERO, 32, 16).as_still(true))
            .expect("half size again");
        assert!(Arc::ptr_eq(&half, &again), "the cut frame was kept");
    }

    #[test]
    fn an_oversized_frame_is_served_but_never_cached() {
        let mut cache = FrameCache::new(8);
        cache.insert(
            SourceKey {
                path: PathBuf::from("a"),
                width: 2,
                height: 2,
                index: 0,
                range: None,
                deep: false,
            },
            Arc::new(Frame::black(2, 2)),
        );
        assert!(cache.is_empty(), "16 bytes cannot fit an 8 byte budget");
    }

    /// A short video whose frames are identifiable by colour: the red
    /// channel encodes the frame index (x2 to survive compression
    /// rounding).
    pub(crate) fn counting_video(name: &str, size: u32, frames: u32) -> PathBuf {
        let path =
            std::env::temp_dir().join(format!("concat-pool-{name}-{}.mp4", std::process::id()));
        let mut encoder = Encoder::create(
            &path,
            size,
            size,
            FrameRate::THIRTY,
            &EncodeOptions::default(),
        )
        .expect("the linked FFmpeg encodes h264");
        for index in 0..frames {
            let mut frame = Frame::black(size, size);
            frame.fill([(index * 2).min(255) as u8, 40, 40, 255]);
            encoder.write_frame(&frame).expect("writes");
        }
        encoder.finish().expect("finishes");
        path
    }

    /// End to end against the linked FFmpeg: encode a tiny video whose frames
    /// are identifiable by colour, then read arbitrary frames back out of
    /// order.
    #[test]
    fn random_access_returns_the_right_frames() {
        let path = counting_video("random", 64, 90);

        let pool = ReaderPool::new(64 * 1024 * 1024, 4);
        let rate = FrameRate::THIRTY;
        let red_at = |pool: &ReaderPool, index: i64| -> i64 {
            let frame = pool
                .frame_at(
                    &path,
                    rate.time_of_frame(index),
                    64,
                    64,
                    false,
                    None,
                    None,
                    None,
                    false,
                )
                .expect("frame decodes");
            i64::from(frame.pixel(32, 32).expect("in bounds")[0])
        };

        // Forward, backward, far jump, and revisit - the scrub shapes.
        let near = |got: i64, index: i64| (got - index * 2).abs() <= 8;
        let at_10 = red_at(&pool, 10);
        assert!(near(at_10, 10), "frame 10 read {at_10}");
        let at_50 = red_at(&pool, 50);
        assert!(near(at_50, 50), "frame 50 read {at_50}");
        let back_at_20 = red_at(&pool, 20);
        assert!(near(back_at_20, 20), "backward to 20 read {back_at_20}");
        let again_at_50 = red_at(&pool, 50);
        assert_eq!(
            again_at_50, at_50,
            "revisit must come from cache, identical"
        );
        assert!(
            pool.cached_bytes() > 0,
            "rolling forward populated the cache"
        );

        // Far past the end - a clip that outlives its media. The last real
        // frame is the answer, not an error: a seek there decodes nothing,
        // and nothing must not become a zero-byte frame or a black monitor.
        let past_end = red_at(&pool, 300);
        assert!(
            near(past_end, 89),
            "past the end read {past_end}, wanted the last frame"
        );

        let _ = std::fs::remove_file(&path);
    }

    /// The scrub benchmark. One pass over the footage decodes it; a second
    /// pass with an effect on costs no decode, only a filter; a third pass
    /// with the crop changed costs no decode either; and the fourth pass,
    /// back to the first pass's knobs, costs nothing at all. Timings are
    /// printed for a person; the counts are what is asserted.
    /// A request at any size with nothing to treat is served the source
    /// frame at its level, fitted by no one here: no treated frame is made
    /// and every size asked for is the same cached frame. With a chain it
    /// is fitted and treated as before, `any_size` notwithstanding.
    /// The frame cache is a sixteenth of the machine's memory, held
    /// between 256 MB and 1 GB, and the old 512 MB when memory is unknown.
    #[test]
    fn the_frame_cache_is_sized_to_the_machine() {
        const GB: u64 = 1024 * 1024 * 1024;
        let mb = |bytes: usize| bytes / (1024 * 1024);
        assert_eq!(mb(ReaderPool::frame_budget(Some(2 * GB))), 256);
        assert_eq!(mb(ReaderPool::frame_budget(Some(8 * GB))), 512);
        assert_eq!(mb(ReaderPool::frame_budget(Some(16 * GB))), 1024);
        assert_eq!(mb(ReaderPool::frame_budget(Some(128 * GB))), 1024);
        assert_eq!(mb(ReaderPool::frame_budget(None)), 512);
    }

    /// A reader nobody has asked for in a while is closed; one asked for
    /// since is kept, and the next frame from a closed one opens it again.
    #[test]
    fn idle_readers_are_closed_and_reopened_on_demand() {
        let path = counting_video("idle-readers", 32, 10);
        let pool = ReaderPool::new(64 * 1024 * 1024, 4);
        let at =
            |frame: i64| FrameRequest::new(&path, FrameRate::THIRTY.time_of_frame(frame), 32, 32);
        pool.frame(&at(1)).expect("decodes");
        let warm = |pool: &ReaderPool| pool.readers.lock().expect("lock").warm.len();
        assert_eq!(warm(&pool), 1);
        assert_eq!(
            pool.close_idle(std::time::Duration::from_secs(60)),
            0,
            "fresh"
        );
        assert_eq!(warm(&pool), 1);
        assert_eq!(pool.close_idle(std::time::Duration::ZERO), 1, "idle");
        assert_eq!(warm(&pool), 0);
        pool.frame(&at(7)).expect("decodes again");
        assert_eq!(warm(&pool), 1);
        let _ = std::fs::remove_file(&path);
    }

    /// A transition between two cuts of one file reads two places in step.
    /// Each gets a reader of its own, and once both are warm every frame
    /// costs one decode - not a seek and a walk from the keyframe, back and
    /// forth, as one shared reader made it.
    #[test]
    fn two_places_in_one_file_read_in_step_each_keep_a_reader() {
        // Both places in the first half of the file; see
        // `a_scrub_over_covered_ground_never_decodes_again`.
        let path = counting_video("in-step", 64, 300);
        let pool = ReaderPool::new(64 * 1024 * 1024, 8);
        let rate = FrameRate::THIRTY;
        let read = |index: i64| {
            pool.frame_at(
                &path,
                rate.time_of_frame(index),
                64,
                64,
                false,
                None,
                None,
                None,
                false,
            )
            .expect("decodes");
        };
        let (out, into) = (10, 100);
        read(out);
        read(into);
        let warm = || pool.readers.lock().expect("lock").warm.len();
        assert_eq!(warm(), 2, "one reader for each side");
        let before = pool.stats();
        for step in 1..=20 {
            read(out + step);
            read(into + step);
        }
        assert_eq!(warm(), 2);
        assert_eq!(
            pool.stats().since(before).decoded,
            40,
            "one decode per frame, no seeks"
        );
        let _ = std::fs::remove_file(&path);
    }

    /// A cut that was prepared for plays on from its first frame at one
    /// decode a frame, though the cache let that frame go meanwhile, and
    /// though the clip before it played through the same place.
    #[test]
    fn a_prepared_cut_is_played_from_without_a_walk() {
        let path = counting_video("prepared", 64, 300);
        let pool = ReaderPool::new(64 * 1024 * 1024, 8);
        let rate = FrameRate::THIRTY;
        let request = |index: i64| FrameRequest::new(&path, rate.time_of_frame(index), 64, 64);
        let red = |index: i64| i32::from(pool.frame(&request(index)).expect("decodes").pixels()[0]);
        red(60);
        let prepared = pool.prepare(&request(70), Rational::from_int(1));
        assert!(prepared.expect("decodes"), "a reader was to be had");
        assert_eq!(pool.readers.lock().expect("lock").warm.len(), 2);
        for index in 61..=100 {
            red(index);
        }
        pool.trim(0);
        let before = pool.stats();
        for index in 70..75 {
            let shown = red(index);
            assert!(
                (shown - index as i32 * 2).abs() <= 6,
                "frame {index} shows {shown}"
            );
        }
        assert_eq!(
            pool.stats().since(before).decoded,
            4,
            "the first was the reader's own, the rest a decode each"
        );
        assert_eq!(pool.readers.lock().expect("lock").warm.len(), 2);
        let _ = std::fs::remove_file(&path);
    }

    /// Preparing a cut takes no reader that is playing or kept for another
    /// cut: with none to spare it says so, and the caller asks again.
    #[test]
    fn a_coming_cut_waits_for_a_reader_nobody_is_using() {
        let path = counting_video("spared", 64, 300);
        let pool = ReaderPool::new(64 * 1024 * 1024, 8);
        let rate = FrameRate::THIRTY;
        let request = |index: i64| FrameRequest::new(&path, rate.time_of_frame(index), 64, 64);
        let prepare = |index: i64| {
            pool.prepare(&request(index), Rational::from_int(1))
                .expect("decodes")
        };
        assert!(prepare(100));
        assert!(prepare(200), "each cut has a reader of its own");
        pool.frame(&request(10)).expect("decodes");
        assert!(!prepare(280), "one plays and two are kept");
        std::thread::sleep(RETIRED + std::time::Duration::from_millis(50));
        assert!(prepare(280), "the one that played is free");
        let aims: Vec<i64> = {
            let readers = pool.readers.lock().expect("lock");
            readers.warm.iter().map(|warm| warm.aim).collect()
        };
        assert_eq!(
            aims,
            [100, 200, 280],
            "the kept ones stayed where they were"
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn an_untreated_frame_at_any_size_is_the_source_itself() {
        let path = counting_video("any-size", 64, 30);
        let pool = ReaderPool::new(64 * 1024 * 1024, 2);
        let time = FrameRate::THIRTY.time_of_frame(5);
        let before = pool.stats();
        let small = pool
            .frame(&FrameRequest::new(&path, time, 20, 20).at_any_size(true))
            .expect("decodes");
        let larger = pool
            .frame(&FrameRequest::new(&path, time, 30, 30).at_any_size(true))
            .expect("decodes");
        assert!(Arc::ptr_eq(&small, &larger), "one cached source frame");
        assert!(
            small.width() >= 30 && small.height() >= 30,
            "the level covers"
        );
        assert_eq!(pool.stats().since(before).treated, 0);

        let treated = pool
            .frame(
                &FrameRequest::new(&path, time, 20, 20)
                    .at_any_size(true)
                    .filtered(Some("negate")),
            )
            .expect("treats");
        assert_eq!((treated.width(), treated.height()), (20, 20));
        assert_eq!(pool.stats().since(before).treated, 1);
    }

    #[test]
    fn a_scrub_over_covered_ground_never_decodes_again() {
        // The first half of the file only: the mp4 muxer leaves the last
        // frame's duration unwritten, so the probed rate of a short
        // synthetic file runs a hair fast and the second half's indices
        // land one frame late. Real footage is thousands of frames, where
        // the hair is nothing; a benchmark wants exact counts.
        let frames: u32 = 50;
        let path = counting_video("scrub", 64, 120);
        let pool = ReaderPool::new(64 * 1024 * 1024, 4);
        let rate = FrameRate::THIRTY;
        // Forward and back again, at half size: what a monitor asks.
        let route: Vec<i64> = (0..i64::from(frames))
            .chain((0..i64::from(frames)).rev())
            .collect();

        let pass = |label: &str, pre: Option<&str>, chain: Option<&str>| -> (CacheStats, i64) {
            let before = pool.stats();
            let started = std::time::Instant::now();
            let mut sample = 0;
            for &index in &route {
                let request = FrameRequest::new(&path, rate.time_of_frame(index), 32, 32)
                    .prefiltered(pre)
                    .filtered(chain);
                let frame = pool.frame(&request).expect("frame decodes");
                assert_eq!((frame.width(), frame.height()), (32, 32));
                if index == 20 {
                    sample = i64::from(frame.pixel(16, 16).expect("in bounds")[0]);
                }
            }
            let stats = pool.stats().since(before);
            println!(
                "{label}: {} requests in {:?}; {stats:?}",
                route.len(),
                started.elapsed(),
            );
            (stats, sample)
        };

        let (first, plain) = pass("plain", None, None);
        assert!(
            first.decoded >= u64::from(frames),
            "the first pass decodes the footage: {first:?}"
        );
        assert!((plain - 40).abs() <= 8, "frame 20 read red {plain}");
        assert_eq!(
            first.source_hits,
            u64::from(frames),
            "the way back is source hits: {first:?}"
        );

        // An effect knob turned: every frame is a source hit and a filter,
        // and the pixels are the effect's.
        let (effected, negated) = pass("negate", None, Some("negate"));
        assert_eq!(
            effected.decoded, 0,
            "an effect must not decode: {effected:?}"
        );
        assert_eq!(effected.source_hits, u64::from(frames), "{effected:?}");
        assert_eq!(effected.treated, u64::from(frames), "{effected:?}");
        assert_eq!(
            effected.treated_hits,
            u64::from(frames),
            "the way back is treated hits: {effected:?}"
        );
        assert!(negated > 180, "negated red is high, read {negated}");

        // The crop changed: the same, through the crop.
        let (cropped, _) = pass(
            "crop",
            Some("crop=w=floor(iw*0.5/2)*2:h=floor(ih*0.5/2)*2:x=0:y=0"),
            Some("negate"),
        );
        assert_eq!(cropped.decoded, 0, "a crop must not decode: {cropped:?}");
        assert_eq!(cropped.source_hits, u64::from(frames), "{cropped:?}");

        // Back to plain: the level is the size asked for, so every request
        // is the source frame itself - and the very same frames.
        let (again, plain_again) = pass("plain again", None, None);
        assert_eq!(again.decoded, 0, "{again:?}");
        assert_eq!(again.treated, 0, "{again:?}");
        assert_eq!(again.source_hits, route.len() as u64, "{again:?}");
        assert_eq!(plain_again, plain);

        let _ = std::fs::remove_file(&path);
    }

    /// A container that claims one frame more than it holds: the request
    /// for that frame gets the last real one, and asking again costs a
    /// lookup, not another seek and walk from the keyframe.
    #[test]
    fn a_request_past_the_last_frame_is_remembered_under_its_index() {
        let path = counting_video("past-end", 32, 30);
        let pool = ReaderPool::new(64 * 1024 * 1024, 1);
        let rate = FrameRate::THIRTY;
        // Straight to the end and past it, twice over.
        let past = FrameRequest::new(&path, rate.time_of_frame(200), 32, 32);
        let first = pool.frame(&past).expect("the last frame stands in");
        let before = pool.stats();
        let again = pool.frame(&past).expect("still");
        assert!(Arc::ptr_eq(&first, &again), "the same remembered frame");
        assert_eq!(pool.stats().since(before).decoded, 0, "no second walk");
        let _ = std::fs::remove_file(&path);
    }

    /// A JPEG still through a pool that cannot cache: every request has to
    /// decode afresh from the same warm reader. FFmpeg's image demuxer
    /// reads a single JPEG once and never again after a seek, so this
    /// fails the moment a still is sought - which is every request, unless
    /// stills are read repeating and never sought.
    #[test]
    fn a_jpeg_still_is_served_again_and_again_without_a_seek() {
        let path = std::env::temp_dir().join("concat-pool-still.jpg");
        let mut frame = Frame::black(64, 64);
        frame.fill([200, 30, 30, 255]);
        let bytes = crate::encode::jpeg(&frame, 2).expect("the linked FFmpeg encodes jpeg");
        std::fs::write(&path, bytes).expect("writes the still");

        let pool = ReaderPool::new(1, 4);
        for attempt in 0..3 {
            let got = pool
                .frame(
                    &FrameRequest::new(&path, FrameRate::THIRTY.time_of_frame(attempt), 64, 64)
                        .as_still(true),
                )
                .unwrap_or_else(|error| panic!("request {attempt} decodes: {error}"));
            let red = got.pixel(32, 32).expect("in bounds")[0];
            assert!(
                red > 150,
                "request {attempt} read red {red}, wanted the still"
            );
        }

        let _ = std::fs::remove_file(&path);
    }

    /// A scrub far from any frame decoded is shown the nearest keyframe, at
    /// once and said to be inexact; the frame itself, asked for exactly
    /// once the scrub rests, is the true one and not the keyframe cached
    /// under its instant; and once it is cached a scrub gets it. Where the
    /// keyframes fall is the encoder's to choose - a VideoToolbox clip has
    /// one every twelve frames, an OpenH264 one every sixty - so the test
    /// reads them from the index and scrubs between two of them, nearer
    /// the first.
    #[test]
    fn a_scrub_is_shown_the_nearest_keyframe_and_never_caches_it_as_the_frame() {
        let path = counting_video("nearest", 64, 120);
        let pool = ReaderPool::new(64 * 1024 * 1024, 8);
        let facts = pool.facts_for(&path, false).expect("probes");
        let keys: Vec<i64> = facts
            .keyframes
            .iter()
            .map(|at| (at.as_f64() * 30.0).round() as i64)
            .collect();
        let Some((before, after)) = keys
            .windows(2)
            .map(|pair| (pair[0], pair[1]))
            .find(|(before, after)| after - before >= 8)
        else {
            panic!("the index names two keyframes apart: {keys:?}");
        };
        let target = before + ((after - before) / 4).max(2);
        let at = |index: i64| {
            FrameRequest::new(&path, FrameRate::THIRTY.time_of_frame(index), 64, 64)
                .at_any_size(true)
        };
        // Frame n is filled with red 2n.
        let frame_of = |frame: &Frame| i64::from(frame.pixel(32, 32).expect("inside")[0]) / 2;

        let first = pool.frame_nearest(&at(target)).expect("decodes");
        assert!(!first.exact, "a walk never timed gives way");
        assert!(
            (before - 1..=before + 1).contains(&frame_of(&first.frame)),
            "keyframe {before} for frame {target}, of {keys:?}: {}",
            frame_of(&first.frame)
        );

        // Media Foundation's H.264, Windows' encoder, lets this fixture's
        // slow fade lag by up to two frames - its frame 15 decodes red 26,
        // with FFmpeg's own decoder too - so the frame is allowed to read
        // a little early, as long as it is past the keyframe.
        let exact = pool.frame(&at(target)).expect("decodes");
        let read = frame_of(&exact);
        assert!(
            (target - 3..=target + 1).contains(&read) && read > before + 1,
            "the frame itself, {target}, not keyframe {before}: {read}"
        );

        let again = pool.frame_nearest(&at(target)).expect("cached");
        assert!(again.exact);
        assert!(Arc::ptr_eq(&again.frame, &exact));
        assert!(
            pool.frame_nearest(&at(after)).expect("decodes").exact,
            "a keyframe is exact"
        );
        let _ = std::fs::remove_file(&path);
    }

    /// How a scrub feels on real footage: a pointer dragged across ten
    /// seconds of it in two, the monitor asking for the frame under it,
    /// waiting, and asking again, as `MonitorPane::request` does - so the
    /// frames shown a second and how long each was waited for. Forward,
    /// backward, and jumps about the file, each on a cold pool. Ignored:
    /// it needs footage. `CONCAT_SCRUB_FOOTAGE=clip.mov cargo test -p
    /// concat-media --release --lib -- --ignored --nocapture scrub_feel`;
    /// `CONCAT_SCRUB_SIZE` is the monitor's frame, 960x540 by default -
    /// Half of a 1080p timeline - and `CONCAT_SCRUB_SOFTWARE` decodes on
    /// the CPU alone.
    #[test]
    #[ignore = "a measurement, not a check"]
    fn scrub_feel() {
        let Some(path) = std::env::var_os("CONCAT_SCRUB_FOOTAGE").map(PathBuf::from) else {
            return;
        };
        let (width, height) = std::env::var("CONCAT_SCRUB_SIZE")
            .ok()
            .and_then(|size| {
                let (width, height) = size.split_once('x')?;
                Some((width.parse().ok()?, height.parse().ok()?))
            })
            .unwrap_or((960, 540));
        let length = crate::probe(&path)
            .expect("footage")
            .duration
            .map_or(10.0, |duration| duration.as_f64())
            .min(10.0);
        // On the platform's decoder, as the window has it, unless
        // `CONCAT_SCRUB_SOFTWARE` says the CPU's.
        crate::set_hardware_decode(std::env::var_os("CONCAT_SCRUB_SOFTWARE").is_none());
        let drag = std::time::Duration::from_secs(2);
        let rate = crate::probe(&path)
            .expect("footage")
            .video
            .map_or(FrameRate::THIRTY, |video| video.cadence);
        let report = |name: &str, nearest: bool, under: &dyn Fn(f64) -> f64| {
            let pool = ReaderPool::with_defaults();
            // The paused monitor's exact frame where the drag starts, as
            // the window has shown before any drag.
            let start = Rational::new((under(0.0) * length * 1000.0).round() as i64, 1000);
            pool.frame(
                &FrameRequest::new(&path, start, width, height)
                    .covering(width, height)
                    .at_any_size(true),
            )
            .expect("decodes");
            let begun = std::time::Instant::now();
            let mut waits = Vec::new();
            let mut off = Vec::new();
            // The pointer reports sixty times a second, and the monitor
            // asks again only once the playhead has moved.
            let tick = std::time::Duration::from_micros(16_667);
            let mut last = None;
            while begun.elapsed() < drag {
                let ticks = begun.elapsed().as_micros() / tick.as_micros();
                if last == Some(ticks) {
                    std::thread::sleep(std::time::Duration::from_micros(500));
                    continue;
                }
                last = Some(ticks);
                let along = (ticks * tick.as_micros()) as f64 / drag.as_micros() as f64;
                let time = Rational::new((under(along) * length * 1000.0).round() as i64, 1000);
                let request = FrameRequest::new(&path, time, width, height)
                    .covering(width, height)
                    .at_any_size(true);
                let asked = std::time::Instant::now();
                if nearest {
                    let found = pool.frame_nearest(&request).expect("decodes");
                    // How far the picture shown is from the pointer, in
                    // frames: its own index against the one asked for.
                    let wanted = rate.frame_at(time);
                    let shown = pool
                        .sources
                        .lock()
                        .ok()
                        .and_then(|cache| {
                            (wanted - 600..=wanted + 600).find(|index| {
                                cache.frames.iter().any(|(key, (frame, _))| {
                                    key.index == *index && Arc::ptr_eq(frame, &found.frame)
                                })
                            })
                        })
                        .unwrap_or(wanted);
                    off.push((shown - wanted).abs());
                } else {
                    pool.frame(&request).expect("decodes");
                    off.push(0);
                }
                waits.push(asked.elapsed().as_secs_f64() * 1000.0);
            }
            let shown = waits.len();
            let mut sorted = waits.clone();
            sorted.sort_by(f64::total_cmp);
            let at = |q: f64| sorted[((sorted.len() - 1) as f64 * q).round() as usize];
            off.sort_unstable();
            eprintln!(
                "{name:>9} {}: {:.1} frames a second; waited {:.0} ms median, {:.0} ms at 90%, \
                 {:.0} ms at worst; shown {} frames off median, {} at worst",
                if nearest { "nearest" } else { "exact  " },
                shown as f64 / drag.as_secs_f64(),
                at(0.5),
                at(0.9),
                at(1.0),
                off[off.len() / 2],
                off[off.len() - 1],
            );
        };
        for nearest in [false, true] {
            report("forward", nearest, &|along| along);
            report("backward", nearest, &|along| 1.0 - along);
            // A hand that goes back and forth over a stretch, as one looking
            // for a moment does.
            report("searching", nearest, &|along| {
                0.5 + 0.35 * (along * std::f64::consts::TAU * 2.0).sin()
            });
        }
    }

    #[test]
    fn trim_and_clear_evict_synthetic_stills_and_facts() {
        let pool = ReaderPool::with_defaults();
        for i in 0..32usize {
            let path = PathBuf::from(format!("memory://titles/{i:016x}"));
            let still = Arc::new(SparseStill {
                canvas: (16, 16),
                at: (0, 0),
                block: Arc::new(Frame::black(8, 8)),
            });
            pool.hold_sparse(&path, still);
        }
        for i in 0..(STILLS_HELD + 4) {
            let path = PathBuf::from(format!("memory://still/{i:04}"));
            pool.hold_still(&path, Arc::new(Frame::black(8, 8)));
        }
        // Evicted still facts must not leak.
        assert_eq!(
            pool.memory.lock().unwrap().0.len(),
            STILLS_HELD,
            "memory capped at STILLS_HELD"
        );
        assert!(
            !pool
                .facts
                .lock()
                .unwrap()
                .contains_key(Path::new("memory://still/0000")),
            "evicted synthetic still removed from facts"
        );

        pool.trim(0);
        assert!(pool.memory.lock().unwrap().0.is_empty());
        assert!(pool.sparse.lock().unwrap().0.is_empty());
        assert_eq!(pool.sparse.lock().unwrap().2, 0);
        assert!(pool.facts.lock().unwrap().is_empty());

        pool.pace
            .lock()
            .unwrap()
            .insert(PathBuf::from("/fake/clip.mp4"), 0.02);
        pool.ways.lock().unwrap().insert("software".to_owned(), 3);
        pool.clear();
        assert!(pool.pace.lock().unwrap().is_empty());
        assert!(pool.ways.lock().unwrap().is_empty());
    }
}
