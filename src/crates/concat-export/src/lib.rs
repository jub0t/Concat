// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah and Concat contributors

//! Rendering a timeline to a file.
//!
//! This is the seam where a flattened clip list becomes the engine's
//! `concat_core::Timeline`, and from there the engine decides everything -
//! what is on screen (`concat-render`), what the sound means
//! (`concat_media::audio`), and how bytes move (`concat-media`). Transition
//! semantics resolve here too: by the time the picture and sound paths read
//! the clip list, transitions have already become overlaps, opacity ramps and
//! fade filters.
//!
//! It lives in the engine so the CLI, the host and the window render one
//! way, and so the doctrine holds: the host adds a destination and reports
//! progress, nothing more.
//!
//! Picture is composited frame by frame - on the GPU when the `gpu` feature
//! is on and the machine has one, with the CPU compositor as the
//! always-correct fallback. Sound is planned by the engine as one FFmpeg
//! filtergraph and mixed in a single pass.

mod ahead;
pub mod chains;
pub mod flatten;
#[cfg(test)]
mod handle_tests;
pub mod parts;
mod resolve;
pub mod rgba;
#[cfg(test)]
mod speed_curve_tests;
#[cfg(test)]
mod test_doc;

use resolve::{
    BuiltTimeline, TransitionSpan, Treatment, animation_of, build_timeline, quantise, quantise_at,
};

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use concat_core::Halt;
use concat_core::SpeedCurve;
use concat_core::animate::RidingMask;
use concat_core::animate::{Animation, Ease as AnimEase, Key as AnimKey, Track as AnimTrack};
use concat_core::frame::{Frame, Signal};
use concat_core::shader::{RevealMap, ShaderPass};
use concat_core::time::{FrameRate, Rational};
use concat_core::timeline::{Clip, ClipId, MediaRef, Timeline, Track, TrackKind, Transform};
use concat_doc::model::{Cutout, VoiceKind};
use concat_effects::AppliedFilter;
use concat_effects::Catalogue;
use concat_media::audio::{self, AudioClip};
use concat_media::{DecodeOptions, EncodeOptions, Encoder, FrameSink, RateMode, VideoCodec};
use concat_render::{
    Compositor, CpuCompositor, Drawn, FramePlan, PlannedLayer, PlannedTreatment, Transition,
    WgpuCompositor, plan_frame,
};
use concat_vision::{Mapping, MaskStore};
use serde::Deserialize;

/// What a timeline's picture is output in: standard range, or one of the
/// two HDR transfers.
#[derive(Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
#[serde(rename_all = "lowercase")]
pub enum ColorSpace {
    /// Standard dynamic range, BT.709.
    #[default]
    Sdr,
    /// Hybrid log-gamma, BT.2100.
    Hlg,
    /// Perceptual quantiser, SMPTE ST 2084.
    Pq,
}

impl ColorSpace {
    /// The output space of a document's colour space; one this build
    /// cannot read is SDR.
    pub fn of(space: &concat_doc::model::ColorSpace) -> ColorSpace {
        match space {
            concat_doc::model::ColorSpace::Hlg => ColorSpace::Hlg,
            concat_doc::model::ColorSpace::Pq => ColorSpace::Pq,
            concat_doc::model::ColorSpace::Sdr | concat_doc::model::ColorSpace::Unknown(_) => {
                ColorSpace::Sdr
            }
        }
    }
}

/// What a flattened clip is. Typed, so a kind check the compiler has not
/// seen cannot exist - the document says "video"/"audio"/"image".
#[derive(Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ClipKind {
    /// Footage: pictures over time, possibly with its own sound.
    Video,
    /// Sound only. Contributes to the mix and never to the picture.
    Audio,
    /// A still: a one-frame stream, decoded looping.
    Image,
    /// A treatment with no pixels of its own: its chain runs over everything
    /// composited beneath its track for its span, blended back by its
    /// opacity, ramped by its fades. See `composite_treated`.
    Layer,
    /// A treatment of the sound: its `filter_chain` runs over the mix of
    /// every audible clip for its span, its opacity how much of the treated
    /// sound replaces the untreated, ramped by its fades. No picture, and
    /// no sound of its own; see [`audio_buses`].
    #[serde(rename = "soundLayer")]
    SoundLayer,
    /// A transition: no pixels of its own, its package in `transition`, run
    /// over everything beneath its track for its span - across a cut under
    /// it, from the outgoing picture to the incoming one, and over a single
    /// shot where there is none. See `resolve_transitions`.
    Transition,
}

impl ClipKind {
    /// True for the kinds that put pixels on screen.
    fn is_visual(self) -> bool {
        matches!(self, ClipKind::Video | ClipKind::Image)
    }
}

/// A clip's sound split by voice isolation: the voice, and everything
/// else, each a file at a gain of its own. The two files add up to the
/// recording.
#[derive(Deserialize, Clone, PartialEq, Debug)]
#[serde(rename_all = "camelCase")]
pub struct VoiceStems {
    /// The voice's file.
    pub voice: String,
    /// Everything else's file.
    pub rest: String,
    /// The voice's gain over the clip's own volume.
    pub voice_gain: f64,
    /// Everything else's.
    pub rest_gain: f64,
}

/// Where voice isolation keeps stream `stream` (the first when `None`) of
/// `media_path` split, under `project`: a folder named by a hash of the
/// path, as the masks' and the stabilizer's are, holding `voice.wav` and
/// `rest.wav`. The engine's version is in the name, so a better model
/// makes its parts afresh rather than reading the old ones.
pub fn voice_stems_dir(
    project: &Path,
    media_path: &str,
    stream: Option<u32>,
    kind: &VoiceKind,
) -> PathBuf {
    // FNV-1a, as concat-vision names its folders.
    let hash = media_path
        .bytes()
        .fold(0xcbf2_9ce4_8422_2325u64, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
        });
    let stream = stream.map_or_else(|| "a".to_owned(), |index| index.to_string());
    project.join("cache").join("voice").join(format!(
        "{hash:016x}-{stream}-{}",
        match kind {
            VoiceKind::Vocals | VoiceKind::Unknown(_) => "spleeter2",
            VoiceKind::Speech => "dfn3",
        }
    ))
}

/// One clip, as the frontend's flattener describes it.
#[derive(Deserialize, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ExportClip {
    /// The media file this clip shows or plays.
    pub path: String,
    /// Which of the file's audio streams the clip plays, by stream index;
    /// absent is the first in file order. See the document's
    /// `Clip::audio_stream`.
    #[serde(default)]
    pub audio_stream: Option<u32>,
    /// The levels the file is read as, over its own tag; absent reads the
    /// tag. See the document's `MediaItem::color_range`.
    #[serde(skip)]
    pub color_range: Option<concat_media::ColorRange>,
    /// Whether the clip is footage, sound or a still.
    pub kind: ClipKind,
    /// Seconds into the timeline where the clip begins.
    pub start: f64,
    /// Seconds of timeline the clip covers.
    pub duration: f64,
    /// Seconds into the source where playback begins.
    pub source_start: f64,
    /// Index into the track stack, zero being bottom-most.
    pub track: usize,
    /// The track's picture is switched off.
    pub hidden: bool,
    /// The track's sound is switched off.
    pub muted: bool,
    /// Linear gain, 1 being unity.
    #[serde(default = "unity")]
    pub volume: f64,
    /// Audio fade up from the clip's start, in seconds.
    #[serde(default)]
    pub fade_in: f64,
    /// Audio fade out into the clip's end, in seconds.
    #[serde(default)]
    pub fade_out: f64,
    /// FFmpeg filter chain from the Filters tab, or empty.
    #[serde(default)]
    pub filter_chain: String,
    /// Playback rate. 1 is normal.
    #[serde(default = "unity")]
    pub speed: f64,
    /// False lets pitch rise with the rate, like tape.
    #[serde(default = "yes")]
    pub preserve_pitch: bool,
    /// Speed over the clip as `(at, speed)` points, `at` a fraction of the
    /// clip's length; empty for the constant `speed`. See `SpeedCurve`.
    #[serde(default)]
    pub speed_curve: Vec<(f64, f64)>,
    /// The curve's slope at each of `speed_curve`'s points, in speed per
    /// unit of `at`, when it bends smoothly through them; empty for
    /// straight lines.
    #[serde(default)]
    pub speed_tangents: Vec<f64>,
    /// Keys over the clip's placement and opacity, resolved by the UI from
    /// Empty for none.
    #[serde(default)]
    pub animation: Vec<ExportKey>,
    /// Mirrored left to right.
    #[serde(default)]
    pub flip_h: bool,
    /// Mirrored top to bottom.
    #[serde(default)]
    pub flip_v: bool,
    /// The blend mode's name; empty or "normal" is source-over.
    #[serde(default)]
    pub blend: String,
    /// Fractions cut off the source's left, top, right and bottom before it
    /// is fitted; absent for none.
    #[serde(default)]
    pub crop: Option<[f64; 4]>,
    /// The clip's applied effects, as the document holds them: each one's
    /// shader runs on the GPU. A link no package answers to draws nothing.
    #[serde(skip)]
    pub effects: Vec<AppliedFilter>,
    /// The fades to a colour and the wipes transition resolution gives the
    /// clip, which the frame plan draws; see [`TransitionShape`].
    #[serde(skip)]
    pub transition_shapes: Vec<TransitionShape>,
    /// Multiplier over the fitted size. 1 fills the frame, preserving aspect.
    #[serde(default = "unity")]
    pub scale: f64,
    /// Offset of the picture's centre from frame centre, frame-width fraction.
    #[serde(default)]
    pub offset_x: f64,
    /// Offset as a frame-height fraction.
    #[serde(default)]
    pub offset_y: f64,
    /// Clockwise rotation in degrees.
    #[serde(default)]
    pub rotation: f64,
    /// Multipliers on the fitted width and height beyond `scale`, for a
    /// picture pulled along one axis; 1 keeps the aspect.
    #[serde(default = "unity")]
    pub stretch_x: f64,
    /// The height's half of `stretch_x`'s pair.
    #[serde(default = "unity")]
    pub stretch_y: f64,
    /// Blend strength over the layers beneath, 1 being solid. Defaulted for
    /// requests from a UI that predates it.
    #[serde(default = "unity")]
    pub opacity: f64,
    /// On a [`ClipKind::Transition`], which transition and its knobs. On a
    /// picture, the transition on the cut into it the old way, which
    /// `resolve_transitions` makes a transition clip of its own.
    #[serde(default)]
    pub transition: Option<TransitionSpec>,
    /// Drawn in the stack where this lane is, rather than its own: a stand-in
    /// for a clip a transition extends past its cut. Set by transition
    /// resolution, never by the UI.
    #[serde(skip)]
    pub stack_at: Option<usize>,
    /// The transitions this clip is a side of, by span, and which: the
    /// incoming picture (`true`) or the outgoing one. Set by transition
    /// resolution, never by the UI; see `transition_stages`.
    #[serde(skip)]
    pub roles: Vec<(usize, bool)>,
    /// Video opacity ramp up from the clip's start, in seconds. Set by
    /// transition resolution below, never by the UI directly.
    #[serde(default)]
    pub video_fade_in: f64,
    /// One frame - the one at `source_start` - held for the clip's length.
    /// Set by transition resolution where a side of a cut has no footage
    /// to run on into, never by the UI; see `running_on`.
    #[serde(skip)]
    pub hold: bool,
    /// The source's pixel width, when the UI knows it. What makes an
    /// aspect-correct decode possible - absent, the frame is filled edge to
    /// edge the way it always was.
    #[serde(default)]
    pub media_width: Option<u32>,
    /// The source's pixel height; see `media_width`.
    #[serde(default)]
    pub media_height: Option<u32>,
    /// How long the source file runs, in seconds of its own time, when the
    /// document knows it. Absent is unknown, and a transition then holds
    /// the clip's last frame rather than read past its out-point.
    #[serde(default)]
    pub media_duration: Option<f64>,
    /// How many times the frame the source is, for a picture drawn for
    /// the frame at one pixel to one rather than fitted into it: a title
    /// whose canvas grew past the frame to hold its ink. One for every
    /// other clip. See `concat_core::timeline::Clip::overscan`.
    #[serde(default = "unity")]
    pub overscan: f64,
    /// Whether the file carries an audio stream, when the UI knows (the
    /// document records it at import). Absent falls back to probing, so an
    /// older caller still exports correctly - just slower to start.
    #[serde(default)]
    pub has_audio: Option<bool>,
    /// The background taken away by a mask, as the document holds it.
    /// Rendered only with `mask_dir`: a cutout whose masks are nowhere yet
    /// leaves the picture whole.
    #[serde(skip)]
    pub cutout: Option<Cutout>,
    /// The shapes that keep part of the picture, top first, as the
    /// document holds them, each with its own keys.
    #[serde(skip)]
    pub masks: Vec<RidingMask>,
    /// The clip's entrance, exit and loop; see the document's
    /// `Clip::motion`.
    #[serde(skip)]
    pub motion: Option<concat_core::motion::Motion>,
    /// A moment of the clip this one stands in for, held: `(seconds into
    /// it, its length)`. Set on a transition's stand-ins, never read from
    /// a request; see `concat_core::timeline::Clip::frozen`.
    #[serde(skip)]
    pub frozen: Option<(f64, f64)>,
    /// Draw the cutout tinted over the whole picture instead of cutting
    /// it: the view while the clip's brushes are in use. Preview only.
    #[serde(default)]
    pub highlighted: bool,
    /// Where this clip's media has its masks - see `concat_vision::mask_dir`
    /// - or empty when the flattener had no project folder to name it by.
    #[serde(default)]
    pub mask_dir: String,
    /// The camera's shake taken out, as the document holds it. Rendered
    /// only with `motion_dir`: a clip whose movement is not measured yet
    /// shows as shot.
    #[serde(skip)]
    pub stabilize: Option<concat_vision::stabilize::Settings>,
    /// Where this clip's media has its measured movement - see
    /// `concat_vision::stabilize::motion_dir` - or empty when the
    /// flattener had no project folder to name it by.
    #[serde(default)]
    pub motion_dir: String,
    /// The clip's sound as its voice and everything else, each at a level
    /// of its own (the document's `Clip::voice`), when both parts have
    /// been worked out; absent, the clip plays its file as recorded. Set
    /// by the flattener, which knows where the parts are kept.
    #[serde(default)]
    pub voice: Option<VoiceStems>,
    /// A title's per-word reveal order, baked at rasterize time and set by
    /// the host - never by the wire format, like `transition_chain`. Every
    /// shader pass over this clip carries it, so a reveal effect can read
    /// it back through `reveal_order()`.
    #[serde(skip)]
    pub reveal_map: Option<Arc<RevealMap>>,
    /// What fills the frame behind the picture where it does not reach, as
    /// the flattener resolved it - the clip's own background or its
    /// timeline's, for a picture on the lowest picture lane; absent for
    /// black and for every other clip. See `Timeline::background_of`.
    #[serde(default)]
    pub backdrop: Option<ExportBackdrop>,
}

/// A clip's background, resolved for drawing: the document's
/// `Background` with its colour read and its still found in the bin.
#[derive(Deserialize, Clone, PartialEq, Debug)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ExportBackdrop {
    /// The clip's own picture, enlarged to cover the frame and blurred.
    Blur {
        /// How soft, `0..=1`: a Gaussian of a twelfth of the frame's
        /// shorter side at one.
        amount: f64,
    },
    /// One opaque colour.
    Colour {
        /// Its channels.
        rgb: [u8; 3],
    },
    /// A still, enlarged to cover the frame.
    Image {
        /// The file.
        path: String,
        /// Its pixel width, where the bin knows it: what it is decoded at.
        width: Option<u32>,
        /// Its pixel height.
        height: Option<u32>,
    },
}

impl ExportBackdrop {
    /// The blur's spread, in pixels of a `width` by `height` frame, at
    /// `amount`: a twelfth of the shorter side at the most, so the same
    /// amount is the same softness at every size the frame is drawn at -
    /// the monitor's quarter and the export's whole alike.
    pub fn sigma(amount: f64, width: u32, height: u32) -> f32 {
        (amount.clamp(0.0, 1.0) * f64::from(width.min(height)) / 12.0) as f32
    }
}

impl ExportClip {
    /// The engine's time map for the clip's speed curve, or None when it
    /// plays at the constant `speed`.
    pub fn engine_curve(&self) -> Option<SpeedCurve> {
        let slopes = (!self.speed_tangents.is_empty()).then_some(self.speed_tangents.as_slice());
        SpeedCurve::with_tangents(&self.speed_curve, slopes)
    }

    /// A clip with nothing set but what places it: no file, unity gain,
    /// scale and speed, no fades, chains, keys or masks. Every literal in
    /// the workspace starts here and sets the few fields it means to, so a
    /// field added to this type is added in one place.
    pub fn blank(kind: ClipKind, start: f64, duration: f64, track: usize) -> ExportClip {
        ExportClip {
            path: String::new(),
            audio_stream: None,
            color_range: None,
            kind,
            start,
            duration,
            source_start: 0.0,
            track,
            hidden: false,
            muted: false,
            volume: 1.0,
            fade_in: 0.0,
            fade_out: 0.0,
            filter_chain: String::new(),
            speed: 1.0,
            preserve_pitch: true,
            speed_curve: Vec::new(),
            speed_tangents: Vec::new(),
            animation: Vec::new(),
            flip_h: false,
            flip_v: false,
            blend: String::new(),
            crop: None,
            effects: Vec::new(),
            transition_shapes: Vec::new(),
            scale: 1.0,
            offset_x: 0.0,
            offset_y: 0.0,
            rotation: 0.0,
            stretch_x: 1.0,
            stretch_y: 1.0,
            opacity: 1.0,
            transition: None,
            stack_at: None,
            roles: Vec::new(),
            video_fade_in: 0.0,
            hold: false,
            media_width: None,
            media_height: None,
            media_duration: None,
            overscan: 1.0,
            has_audio: None,
            cutout: None,
            motion: None,
            frozen: None,
            masks: Vec::new(),
            mask_dir: String::new(),
            stabilize: None,
            motion_dir: String::new(),
            voice: None,
            highlighted: false,
            reveal_map: None,
            backdrop: None,
        }
    }
}

/// One animation key, as the flattener hands it over.
#[derive(Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ExportKey {
    /// "scale", "offsetX", "offsetY", "rotation", "stretchX", "stretchY",
    /// "opacity" or "volume".
    /// A mask's keys are the mask's, in `ExportClip::masks`.
    pub property: String,
    /// Where in the clip, `0..=1`.
    pub at: f64,
    /// The value there. Relative to the clip's own for a key that came
    /// from an animation preset, and absolute for one the user set - which
    /// is the same thing, because `flatten::export_base` hands the engine a
    /// neutral constant for every property the user has keyed.
    pub value: f64,
    /// The timing function into this key, as a CSS cubic-bezier's two
    /// control points: `[x1, y1, x2, y2]`. Absent is a straight line.
    #[serde(default = "linear_ease")]
    pub ease: [f64; 4],
}

/// A straight line, for a spec that names no easing.
fn linear_ease() -> [f64; 4] {
    [0.0, 0.0, 1.0, 1.0]
}

/// A transition on the cut into a clip.
#[derive(Deserialize, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TransitionSpec {
    /// "cross-fade", "fade-black", "fade-white", "push", "zoom", "wipe-left"
    /// or "wipe-right". Anything else renders as a cut.
    pub kind: String,
    /// Seconds the transition covers.
    pub duration: f64,
    /// A packaged transition's knobs as set on the cut; the package's
    /// defaults for any left out.
    #[serde(default)]
    pub params: BTreeMap<String, f64>,
}

fn yes() -> bool {
    true
}

fn unity() -> f64 {
    1.0
}

/// Everything a full export needs: the destination, the output format, and
/// the flattened clip list.
#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportRequest {
    /// The file to write. Siblings named `.{stem}.concat-*` are used as
    /// scratch during the render and removed afterwards.
    pub output: String,
    /// Output frame width in pixels.
    pub width: u32,
    /// Output frame height in pixels.
    pub height: u32,
    /// Frame rate numerator - an exact fraction, so 29.97 stays 30000/1001.
    pub rate_num: i64,
    /// Frame rate denominator; see `rate_num`.
    pub rate_den: i64,
    /// Constant rate factor. Lower is better quality and a bigger file.
    pub crf: u8,
    /// The x264 speed/size preset name, e.g. "medium".
    pub preset: String,
    /// What to encode to, by name: "h264", "hevc", "av1", or "prores-4444"
    /// or "vp9-alpha" to keep the frame's alpha, whose `output` must then
    /// be a .mov or a .webm (see [`VideoCodec::container`]). H.264 when a
    /// request does not say.
    #[serde(default, deserialize_with = "codec_by_name")]
    pub codec: VideoCodec,
    /// Ten bits a channel rather than eight.
    #[serde(default)]
    pub ten_bit: bool,
    /// VBR (the CRF carries the quality) or CBR (the bitrate is the
    /// target). VBR when a request does not say.
    #[serde(default, deserialize_with = "rate_mode_by_name")]
    pub rate_mode: RateMode,
    /// Target bitrate in kbps, used when `rate_mode` is CBR. Zero means
    /// "not set" and the encoder falls back to VBR.
    #[serde(default)]
    pub bitrate_kbps: u32,
    /// The levels the file is written in and tagged with, by name:
    /// "limited" (16-235, what every player expects) or "full" (0-255).
    /// Limited when a request does not say.
    /// https://github.com/jub0t/Concat/issues/103
    #[serde(default, deserialize_with = "range_by_name")]
    pub color_range: concat_media::ColorRange,
    /// What the timeline is output in. SDR when a request does not say.
    #[serde(default)]
    pub color_space: ColorSpace,
    /// An HDR timeline written as HDR - HEVC or AV1 in ten bits, BT.2020
    /// with its HLG or PQ - rather than tone-mapped to SDR as the monitor
    /// shows it. Nothing for an SDR timeline. False when a request does not
    /// say.
    #[serde(default)]
    pub hdr: bool,
    /// What shows where no picture covers the frame, straight
    /// `[r, g, b, a]`; opaque black when a request does not say. See
    /// `VideoSettings::canvas`.
    #[serde(default = "opaque_black", deserialize_with = "crate::rgba::array")]
    pub canvas: [u8; 4],
    /// The flattened clip list to render.
    pub clips: Vec<ExportClip>,
    /// Where, in seconds, the clips' zero sits on the timeline they were
    /// cut from: a stretch rendered on its own, moved to start at zero,
    /// keeps that timeline's frame grid and the clock its effects and
    /// transitions animate by, so the file matches the same stretch of a
    /// whole export frame for frame. Zero for a whole timeline.
    #[serde(default)]
    pub effect_time_offset: f64,
    /// What lets this export be taken up again where it stopped, when
    /// whoever flattened it can say what the edit is; see [`parts`].
    /// None: an export that stops starts over.
    #[serde(skip)]
    pub resume: Option<parts::Resume>,
}

/// The engine's word for a document's colour range: the two enums are one
/// idea kept in two crates, since the document knows nothing of FFmpeg
/// and the engine nothing of documents. `None` for a range this build
/// cannot read, which reads the file's own tag.
pub fn engine_range(range: &concat_doc::model::ColorRange) -> Option<concat_media::ColorRange> {
    match range {
        concat_doc::model::ColorRange::Limited => Some(concat_media::ColorRange::Limited),
        concat_doc::model::ColorRange::Full => Some(concat_media::ColorRange::Full),
        concat_doc::model::ColorRange::Unknown(_) => None,
    }
}

/// A colour range named the way [`concat_media::ColorRange::name`] names
/// it, refusing a name the engine does not know rather than quietly
/// writing video range.
fn range_by_name<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<concat_media::ColorRange, D::Error> {
    let name = String::deserialize(deserializer)?;
    concat_media::ColorRange::parse(&name).ok_or_else(|| {
        serde::de::Error::custom(format!("unknown colour range {name:?}: limited or full"))
    })
}

/// A codec named the way [`VideoCodec::name`] names it, refusing a name
/// the engine has no encoder for rather than quietly falling back.
fn codec_by_name<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<VideoCodec, D::Error> {
    let name = String::deserialize(deserializer)?;
    VideoCodec::parse(&name).ok_or_else(|| {
        serde::de::Error::custom(format!(
            "unknown codec {name:?}: h264, hevc, av1, prores-4444 or vp9-alpha"
        ))
    })
}

/// A rate mode named the way [`RateMode::name`] names it, refusing a name
/// the engine does not know rather than quietly falling back to VBR.
fn rate_mode_by_name<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<RateMode, D::Error> {
    let name = String::deserialize(deserializer)?;
    RateMode::ALL
        .iter()
        .find(|mode| mode.name() == name)
        .copied()
        .ok_or_else(|| serde::de::Error::custom(format!("unknown rate mode {name:?}: vbr or cbr")))
}

/// What the export loop calls to report and to ask "should I stop?".
pub struct Reporter<'a> {
    /// Called with (frame, total, stage).
    pub progress: &'a mut dyn FnMut(i64, i64, &'static str),
    /// Checked between frames and stages; true aborts cleanly.
    pub cancel: &'a AtomicBool,
}

impl Reporter<'_> {
    fn emit(&mut self, frame: i64, total: i64, stage: &'static str) {
        (self.progress)(frame, total, stage);
    }

    fn cancelled(&self) -> Result<(), Halt> {
        if self.cancel.load(Ordering::Relaxed) {
            Err(Halt::Cancelled)
        } else {
            Ok(())
        }
    }
}

/// What a fade to a colour or a wipe does to one clip, in the timeline's
/// frames counted from the clip's own start: kept with the clip, and turned
/// into the frame plan's [`Transition`] at each instant ([`transitions_at`]),
/// so the monitor and the export draw it alike.
///
/// The counts reproduce the FFmpeg filters these replaced, frame for frame:
/// `fade` weighs the picture `(n - start) / frames` into a fade and the
/// colour the rest, and the wipe's edge stands at `(n + 1) / frames`.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum TransitionShape {
    /// The clip's last `frames` pulled towards `colour`, from `start`.
    FadeOut {
        /// The colour faded to, `0..=1` a channel.
        colour: [f32; 3],
        /// The first frame of the fade.
        start: i64,
        /// Its length.
        frames: i64,
    },
    /// The clip's first `frames` coming out of `colour`.
    FadeIn {
        /// The colour faded from.
        colour: [f32; 3],
        /// The fade's length.
        frames: i64,
    },
    /// The clip's first `frames` uncovered behind a moving edge.
    Wipe {
        /// The shown part grows from the right edge rather than the left.
        from_right: bool,
        /// The wipe's length.
        frames: i64,
    },
}

/// The frame plan's transitions for a clip at `frame`, counted in the
/// timeline's frames from the clip's start.
pub(crate) fn transitions_at(shapes: &[TransitionShape], frame: i64) -> Vec<Transition> {
    shapes
        .iter()
        .filter_map(|shape| match *shape {
            TransitionShape::FadeOut {
                colour,
                start,
                frames,
            } if frame >= start => Some(Transition::FadeTo {
                colour,
                amount: ((frame - start) as f32 / frames as f32).min(1.0),
            }),
            TransitionShape::FadeIn { colour, frames } if frame < frames => {
                Some(Transition::FadeTo {
                    colour,
                    amount: 1.0 - frame.max(0) as f32 / frames as f32,
                })
            }
            TransitionShape::Wipe { from_right, frames } if frame < frames => {
                Some(Transition::Wipe {
                    uncovered: ((frame.max(0) + 1) as f32 / frames as f32).min(1.0),
                    from_right,
                })
            }
            _ => None,
        })
        .collect()
}

/// Turns the transitions on a clip list into what the compositor draws:
/// one [`TransitionSpan`] each, over the stack beneath its lane.
///
/// A transition is a clip of its own, [`ClipKind::Transition`], on a lane
/// like a layer's, for as long as it runs: it acts on everything beneath
/// that lane. With a cut under it - two pictures meeting on a lane below,
/// within its span - it carries the outgoing picture into the incoming one.
/// With none, it is a hit on the one shot: the package's shader is given
/// the same picture twice, and a flash, a zoom punch or a glitch plays over
/// it. Nothing needs two clips.
///
/// Across a cut both pictures are needed for the whole span, so each side
/// is extended into it by a stand-in clip on a lane of its own, drawn in
/// the place of the clip it stands in for: the outgoing clip running on
/// past the cut into footage the edit left out, the incoming one starting
/// early from footage before its in-point. A side with no footage to give
/// holds its frame instead - the last of the outgoing clip, the first of
/// the incoming one - as every editor does over a cut with no handle. The
/// stand-ins are silent and drawn only inside the span, in their side's
/// picture: see `transition_stages`.
///
/// A transition still set on a cut the old way, on the clip coming in, is
/// made a transition clip centred on that cut on a lane of its own just
/// above, so a document written that way plays the same through this one
/// path until the editor stops writing it.
///
/// The spans land on the frame grid as the clips do: `origin` is where the
/// clips' zero sits on the timeline they were cut from, zero for a whole
/// one, and each end is rounded on that timeline's grid (see
/// `quantise_at`), so a stretch rendered alone starts and ends its
/// transitions on the frames a whole export does.
fn resolve_transitions(
    clips: &mut Vec<ExportClip>,
    rate: FrameRate,
    origin: f64,
) -> Vec<TransitionSpan> {
    let frame = 1.0 / rate.fps().as_f64();
    on_their_own_lanes(clips, frame);

    let mut spans: Vec<TransitionSpan> = Vec::new();
    let mut next_lane = clips.iter().map(|clip| clip.track).max().unwrap_or(0) + 1;
    let transitions: Vec<usize> = (0..clips.len())
        .filter(|&at| clips[at].kind == ClipKind::Transition && !clips[at].hidden)
        .collect();
    for at in transitions {
        let transition = &clips[at];
        let Some(spec) = transition.transition.clone() else {
            continue;
        };
        if transition.duration < frame / 2.0 {
            continue;
        }
        let (start, end, lane) = (
            transition.start,
            transition.start + transition.duration,
            transition.track,
        );
        let span = spans.len();
        if let Some((outgoing, incoming)) = cut_under(clips, start, end, lane, frame) {
            let cut = clips[incoming].start;
            let outgoing_lane = clips[outgoing].track;
            clips[outgoing].roles.push((span, false));
            clips[incoming].roles.push((span, true));
            if end - cut > frame / 2.0 {
                let mut after = running_on(&clips[outgoing], cut, end - cut, frame);
                stand_in(&mut after, outgoing_lane, next_lane, span, false);
                next_lane += 1;
                clips.push(after);
            }
            if cut - start > frame / 2.0 {
                let mut before = coming_early(&clips[incoming], start, cut - start, frame);
                stand_in(&mut before, outgoing_lane, next_lane, span, true);
                next_lane += 1;
                clips.push(before);
            }
        }
        let first = quantise_at(start, rate, origin);
        spans.push(TransitionSpan {
            start: first,
            // Its end rounded as a clip's is, so it ends on the frame the
            // clips it runs over do.
            end: quantise_at(end, rate, origin),
            track: lane,
            id: spec.kind,
            params: spec.params,
            from: std::collections::HashSet::new(),
            to: std::collections::HashSet::new(),
        });
    }
    spans
}

/// Makes each transition still set on a cut the old way - on the clip
/// coming in, `ExportClip::transition` on a picture - a transition clip of
/// its own, centred on the cut and no longer than either side, on a lane
/// just above the cut's. The lanes are doubled first when there are any,
/// so every lane has a free one above it and the stacking against every
/// other lane is kept. A transition on a clip with nothing ending where it
/// starts - the cut edited apart - is let go, as the timeline lets it go.
fn on_their_own_lanes(clips: &mut Vec<ExportClip>, frame: f64) {
    let cuts: Vec<(usize, usize)> = clips
        .iter()
        .enumerate()
        .filter(|(_, clip)| {
            clip.kind != ClipKind::Transition && clip.transition.is_some() && !clip.hidden
        })
        .filter_map(|(incoming, clip)| {
            let outgoing = clips.iter().position(|other| {
                !other.hidden
                    && other.kind.is_visual()
                    && other.track == clip.track
                    && (other.start + other.duration - clip.start).abs() < frame / 2.0
            })?;
            (clip.kind.is_visual() && outgoing != incoming).then_some((outgoing, incoming))
        })
        .collect();
    for clip in clips.iter_mut() {
        if clip.kind != ClipKind::Transition && cuts.is_empty() {
            clip.transition = None;
        }
    }
    if cuts.is_empty() {
        return;
    }
    for clip in clips.iter_mut() {
        clip.track *= 2;
    }
    for (outgoing, incoming) in cuts {
        let Some(spec) = clips[incoming].transition.take() else {
            continue;
        };
        let length = spec
            .duration
            .min(clips[outgoing].duration)
            .min(clips[incoming].duration);
        if length < frame {
            continue;
        }
        let cut = clips[incoming].start;
        let lane = clips[incoming].track + 1;
        clips.push(ExportClip {
            transition: Some(spec),
            ..ExportClip::blank(ClipKind::Transition, cut - length / 2.0, length, lane)
        });
    }
    for clip in clips.iter_mut() {
        if clip.kind != ClipKind::Transition {
            clip.transition = None;
        }
    }
}

/// The cut a transition over `[start, end)` on `lane` carries across, as
/// the outgoing and incoming clips: two pictures meeting on a lane beneath
/// it within its span, give or take half a frame. The one nearest the
/// span's middle where there are several, and of two equally near, the
/// higher lane's - the one on top of the picture.
fn cut_under(
    clips: &[ExportClip],
    start: f64,
    end: f64,
    lane: usize,
    frame: f64,
) -> Option<(usize, usize)> {
    let middle = (start + end) / 2.0;
    let pictures = || {
        clips
            .iter()
            .enumerate()
            .filter(|(_, clip)| clip.kind.is_visual() && !clip.hidden && clip.track < lane)
    };
    pictures()
        .filter_map(|(incoming, clip)| {
            let cut = clip.start;
            if cut < start - frame / 2.0 || cut > end + frame / 2.0 {
                return None;
            }
            let (outgoing, _) = pictures().find(|(at, other)| {
                *at != incoming
                    && other.track == clip.track
                    && (other.start + other.duration - cut).abs() < frame / 2.0
            })?;
            Some((outgoing, incoming))
        })
        .min_by(|&(_, one), &(_, other)| {
            let off = |at: usize| (clips[at].start - middle).abs();
            off(one)
                .total_cmp(&off(other))
                .then(clips[other].track.cmp(&clips[one].track))
        })
}

/// The outgoing clip carried on past the cut for `length` seconds from
/// `cut`: its own footage after its out-point where the file has that
/// much, its last frame held where it has not.
fn running_on(clip: &ExportClip, cut: f64, length: f64, frame: f64) -> ExportClip {
    if tail_handle(clip, frame) + frame / 2.0 < length {
        return last_frame_held(clip, cut, length, frame);
    }
    let mut after = last_frame_held(clip, cut, length, frame);
    after.hold = false;
    after.speed = clip.speed;
    if clip.kind != ClipKind::Image {
        after.source_start = clip.source_start + clip.duration * clip.speed;
    }
    after
}

/// Timeline seconds of footage `clip`'s file has before its in-point, at
/// the clip's speed: as many as there are for a still, none on a speed
/// curve, whose clock says nothing of time outside the clip.
fn head_handle(clip: &ExportClip) -> f64 {
    if clip.kind == ClipKind::Image {
        return f64::INFINITY;
    }
    if !clip.speed_curve.is_empty() {
        return 0.0;
    }
    clip.source_start / handle_speed(clip)
}

/// Timeline seconds of footage `clip`'s file has after its out-point, at
/// the clip's speed, a `frame` short of the length the file declares: a
/// container that rounds its length up would otherwise be read past its
/// last picture. Nothing when the length is unknown or the clip is on a
/// speed curve; as many as there are for a still.
fn tail_handle(clip: &ExportClip, frame: f64) -> f64 {
    if clip.kind == ClipKind::Image {
        return f64::INFINITY;
    }
    let Some(length) = clip.media_duration.filter(|_| clip.speed_curve.is_empty()) else {
        return 0.0;
    };
    ((length - clip.source_start) / handle_speed(clip) - clip.duration - frame).max(0.0)
}

/// The clip's speed as the handles divide by it: never zero or below, so a
/// speed the document never holds cannot divide by nothing.
fn handle_speed(clip: &ExportClip) -> f64 {
    clip.speed.max(f64::EPSILON)
}

/// The incoming clip started early, `length` seconds before its cut at
/// `start`: its own footage before its in-point where the file has that
/// much, its first frame held where it has not.
fn coming_early(clip: &ExportClip, start: f64, length: f64, frame: f64) -> ExportClip {
    let mut before = held_at(clip, start, length, true);
    if head_handle(clip) + frame / 2.0 >= length {
        before.speed = clip.speed;
        if clip.kind != ClipKind::Image {
            before.source_start = (clip.source_start - length * clip.speed).max(0.0);
        }
    } else {
        before.hold = true;
    }
    before
}

/// Makes `clip` a silent stand-in on lane `lane` for the clip on
/// `stacked_at`, in transition `span`'s outgoing picture or, with
/// `incoming`, its incoming one.
fn stand_in(clip: &mut ExportClip, stacked_at: usize, lane: usize, span: usize, incoming: bool) {
    clip.track = lane;
    clip.stack_at = Some(stacked_at);
    clip.roles = vec![(span, incoming)];
}

/// A copy of `clip`'s last frame held from `start` for `length` seconds:
/// silent, unkeyed and unfaded, placed where its keys leave it at its tail.
fn last_frame_held(clip: &ExportClip, start: f64, length: f64, frame: f64) -> ExportClip {
    let mut hold = held_at(clip, start, length, false);
    hold.hold = true;
    if clip.kind != ClipKind::Image {
        let (played, rate) = match clip.engine_curve() {
            Some(curve) => (clip.duration * curve.consumed(1.0), curve.speed_at(1.0)),
            None => (clip.duration * clip.speed, clip.speed),
        };
        hold.source_start = clip.source_start + (played - frame * rate).max(0.0);
    }
    hold
}

/// `clip` placed at `start` for `length` seconds with no sound, no fades,
/// no transitions and no speed of its own, and held at its head (`head`)
/// or its tail: its keys, its moves and its masks' and effects' keyed
/// numbers all read that one moment of it for the copy's whole span.
fn held_at(clip: &ExportClip, start: f64, length: f64, head: bool) -> ExportClip {
    let mut held = clip.clone();
    held.start = start;
    held.duration = length;
    held.speed = 1.0;
    held.speed_curve.clear();
    held.speed_tangents.clear();
    held.muted = true;
    held.has_audio = Some(false);
    held.volume = 0.0;
    held.fade_in = 0.0;
    held.fade_out = 0.0;
    held.transition = None;
    held.video_fade_in = 0.0;
    held.transition_shapes.clear();
    held.roles.clear();
    // A copy of a copy holds what the first one held.
    held.frozen = clip.frozen.or(Some((
        if head { 0.0 } else { clip.duration },
        clip.duration,
    )));
    held
}

/// Renders `request` and returns the path written, drawing on a device of
/// its own; [`render_on`] draws on one the caller lends.
pub fn render(request: &ExportRequest, reporter: Reporter<'_>) -> Result<String, Halt> {
    render_on(request, None, reporter)
}

/// Every distinct path the export is about to read that is not a file on
/// disk, in the order the clips name it. Empty paths and directories count as
/// missing; non-file clips and unread hidden or muted clips are skipped.
fn missing_source_files<'a>(visible: &[&'a ExportClip], sound: &[&'a ExportClip]) -> Vec<&'a str> {
    let mut missing = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut check = |path: &'a str| {
        if seen.insert(path) && !Path::new(path).is_file() {
            missing.push(path);
        }
    };
    for clip in visible {
        if clip.kind.is_visual() {
            check(&clip.path);
        }
    }
    for clip in sound {
        if clip.has_audio == Some(false) {
            continue;
        }
        if let Some(stems) = &clip.voice {
            if stems.voice_gain > 0.0 {
                check(&stems.voice);
            }
            if stems.rest_gain > 0.0 {
                check(&stems.rest);
            }
        } else {
            check(&clip.path);
        }
    }
    missing
}

/// Formats the missing-source refusal message for one or several paths.
fn missing_sources_error(missing: &[&str]) -> String {
    fn display(path: &str) -> &str {
        if path.is_empty() {
            "(empty path)"
        } else {
            path
        }
    }
    if let [only] = missing {
        format!(
            "cannot export because a source file is missing: {}",
            display(only)
        )
    } else {
        let list: Vec<&str> = missing.iter().copied().map(display).collect();
        format!(
            "cannot export because {} source files are missing: {}",
            list.len(),
            list.join(", ")
        )
    }
}

/// Renders `request` and returns the path written, drawing on `compositor`
/// where the caller has one to lend - the window's, a sibling of the
/// monitor's on the device the window draws with - and on a device of its
/// own otherwise (see [`WgpuCompositor::new`]).
///
/// The window's device has drawn the monitor since the project opened:
/// whatever the machine and its drivers make of the compositor, they have
/// made of it already, frame after frame. A device opened for the export
/// alone is a second road through the drivers, on a thread of its own, and
/// on Windows laptops with NVIDIA chips it was a road that ended in the
/// driver at the first frame, taking the app with it and leaving nothing
/// in the log (issue #202).
///
/// An export stopped through the reporter's flag ends with
/// [`Halt::Cancelled`], which is how a caller knows it from one that
/// failed: the flag may be set a moment after a failure, and a failure's
/// words may say anything.
pub fn render_on(
    request: &ExportRequest,
    compositor: Option<WgpuCompositor>,
    mut reporter: Reporter<'_>,
) -> Result<String, Halt> {
    // A clear canvas bound for a format that keeps no alpha is laid over
    // black first, as the frame is drawn, rather than having its alpha
    // dropped by the encoder after: dropped, a soft edge or a glow keeps
    // its full colour and comes out as a solid halo (#456).
    let flattened;
    let request = if request.canvas[3] < 255 && !request.codec.keeps_alpha() {
        flattened = ExportRequest {
            canvas: over_black(request.canvas),
            ..request.clone()
        };
        &flattened
    } else {
        request
    };
    // The offset is a place on the timeline the clips were cut from, so it
    // is held to the bounds the document holds every time to. One past
    // them, or not a number at all, would put the frame grid and every
    // shader's clock where no timeline reaches: it is refused before
    // anything is drawn rather than drawn wrong.
    let limit = (concat_doc::model::TICK_LIMIT / concat_doc::TICKS_PER_SECOND) as f64;
    let offset = request.effect_time_offset;
    if !offset.is_finite() || offset.abs() > limit {
        return Err("the effect timeline offset is not a valid time".into());
    }
    if request.clips.is_empty() {
        return Err("there is nothing on the timeline to export".into());
    }

    let rate = FrameRate::checked(request.rate_num, request.rate_den).ok_or_else(|| {
        format!(
            "{}/{} is not a frame rate a video can have",
            request.rate_num, request.rate_den
        )
    })?;
    // A frame past what one texture can hold would panic the GPU device at
    // its first allocation, on this thread; the document and the API hold
    // their callers to the same ceiling, and the command line reaches here
    // with nothing in between.
    let side = 1..=concat_core::frame::MAX_SIDE;
    if !side.contains(&request.width) || !side.contains(&request.height) {
        return Err(format!(
            "{}×{} is not a frame size a video can have; the most is {} a side",
            request.width,
            request.height,
            concat_core::frame::MAX_SIDE
        )
        .into());
    }
    let output = PathBuf::from(&request.output);
    // An alpha codec's file is only what it says in its own container: a
    // ProRes picture in a file named .mp4 opens nowhere, and a WebM's
    // alpha means nothing to a reader that takes the name for an MP4. The
    // three ordinary codecs keep writing an MP4 under whatever name they
    // are given, as they always have.
    if request.codec.keeps_alpha() {
        let wanted = request.codec.container();
        let named = output
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case(wanted));
        if !named {
            return Err(format!(
                "{} is written to a .{wanted} file, and {} is not one",
                request.codec.label(),
                output.display()
            )
            .into());
        }
    }

    // Transitions become overlaps, ramps and fade filters before anything
    // else reads the clip list, so the picture and sound paths below never
    // know transitions exist.
    let mut resolved = request.clips.clone();
    let transitions = resolve_transitions(&mut resolved, rate, request.effect_time_offset);

    // Stills composite exactly like footage; they only differ in how they are
    // decoded, which is handled where the decoder is opened.
    let visible: Vec<&ExportClip> = resolved
        .iter()
        .filter(|clip| (clip.kind.is_visual() || clip.kind == ClipKind::Layer) && !clip.hidden)
        .collect();
    let audible: Vec<&ExportClip> = resolved
        .iter()
        .filter(|clip| clip.kind == ClipKind::Audio && !clip.muted)
        .collect();

    // A video clip carries its own sound, so an unmuted video track
    // contributes to the mix as well as to the picture.
    let mut sound: Vec<&ExportClip> = audible;
    sound.extend(
        resolved
            .iter()
            .filter(|clip| clip.kind == ClipKind::Video && !clip.muted),
    );

    let (timeline_end, total_frames) = timeline_extent(&resolved, rate, request.effect_time_offset);
    if total_frames <= 0 {
        return Err("the timeline is empty".into());
    }

    // Refuse up front if any file the export will read is missing, before
    // probing audio streams (which would silently drop a missing clip with
    // unknown `has_audio`), making output folders, or rendering a frame (#720).
    let missing = missing_source_files(&visible, &sound);
    if !missing.is_empty() {
        return Err(missing_sources_error(&missing).into());
    }

    // An unmuted clip can still have no audio stream - a screen recording, a
    // silent render. FFmpeg refuses a filtergraph that names `[N:a]` on such
    // an input rather than treating it as silence, so membership in the mix
    // needs the file's truth. The document learnt it at import and the UI
    // sends it along; a request that omits it falls back to probing, once
    // per unique path.
    let mut probed: HashMap<&str, bool> = HashMap::new();
    sound.retain(|clip| {
        clip.has_audio.unwrap_or_else(|| {
            *probed.entry(clip.path.as_str()).or_insert_with(|| {
                concat_media::probe(&clip.path).is_ok_and(|info| info.audio.is_some())
            })
        })
    });

    // Render into siblings of the output so the move at the end stays on one
    // filesystem, then clean up whatever we made.
    let stem = output
        .file_stem()
        .map_or_else(|| "concat".into(), |s| s.to_string_lossy());
    let directory = output.parent().unwrap_or(Path::new("."));
    // The folder the file goes in is made when it is not there. A phone's
    // Movies folder under the app's own files does not exist until the
    // first export, and every phone's first export stopped at "no such
    // file or directory" before a frame was drawn (#280, #147).
    if let Err(error) = std::fs::create_dir_all(directory) {
        return Err(format!(
            "could not create the folder {}: {error}",
            directory.display()
        )
        .into());
    }
    // Each in the container the codec is written in, which the muxers pick
    // by the extension: a ProRes picture goes in a QuickTime file, and a
    // WebM's sound is Opus, the one a WebM takes besides Vorbis. A .mov
    // takes the AAC an MP4 does.
    let container = request.codec.container();
    let sound_container = if container == "webm" { "webm" } else { "m4a" };
    let silent = directory.join(format!(".{stem}.concat-video.{container}"));
    // Written in parts when whoever flattened the edit can say what it
    // is, so an export that stops is taken up where it stopped.
    let plan = request.resume.as_ref().map(|resume| parts::Plan {
        folder: parts::folder_for(&output),
        container,
        ranges: parts::ranges(total_frames, rate, resume.part_frames),
        identity: format!(
            "{}\n{}x{} {}/{} {:?} {} {total_frames}\n{}",
            resume.key,
            request.width,
            request.height,
            request.rate_num,
            request.rate_den,
            request.canvas,
            request.effect_time_offset,
            env!("CARGO_PKG_VERSION"),
        ),
        stop_after: resume.stop_after,
    });
    let mixed = directory.join(format!(".{stem}.concat-audio.{sound_container}"));
    let muxed = directory.join(format!(".{stem}.concat-muxed.{container}"));

    // The export's one line, written when it ends however it ends: done,
    // cancelled or failed, with where its time went (see `Spent`). It is
    // the line a report of a slow or failed export is answered from.
    let mut op = concat_log::op!("export");
    let mut spent = Spent {
        total: total_frames,
        size: (request.width, request.height),
        fps: rate.fps().as_f64(),
        ..Spent::default()
    };

    // The output path is touched once, by the rename at the end, whichever
    // way the file was made. The mux used to write it directly, and a mux
    // that failed - the disk full, a read error - left a truncated file
    // where the previous export had been (audit 2026-10-09, finding 4).
    let result = (|| -> Result<(), Halt> {
        // The sound is mixed on a thread of its own while the picture is
        // drawn: it needs nothing of the picture, and mixed after it, every
        // export took its whole mix on top - on a phone, a third of the
        // export. Cancel is asked at every frame of the mix, so a long
        // timeline's stops within the frame it is on; a picture that fails
        // stops the mix the same way.
        let mix: Vec<AudioClip> = sound.iter().flat_map(|clip| audio_pieces(clip)).collect();
        let buses = audio_buses(&resolved);
        let cancel = reporter.cancel;
        let picture_failed = AtomicBool::new(false);
        let (picture, sound_mixed) = std::thread::scope(|scope| {
            let mixing = (!sound.is_empty()).then(|| {
                let (mix, buses, mixed, picture_failed) = (&mix, &buses, &mixed, &picture_failed);
                std::thread::Builder::new()
                    .name("export mix".to_owned())
                    .spawn_scoped(scope, move || {
                        let began = std::time::Instant::now();
                        audio::mix_to_file_until(mix, buses, timeline_end.as_f64(), mixed, &|| {
                            cancel.load(Ordering::Relaxed) || picture_failed.load(Ordering::Relaxed)
                        })
                        .map(|()| began.elapsed())
                    })
            });
            op.step("render");
            let picture = render_picture(
                request,
                compositor,
                rate,
                total_frames,
                &visible,
                transitions,
                &silent,
                plan.as_ref(),
                &mut reporter,
                &mut spent,
            );
            if picture.is_err() {
                picture_failed.store(true, Ordering::Relaxed);
            }
            let sound_mixed = mixing.map(|spawned| {
                let thread = spawned.map_err(|error| {
                    Halt::Failed(format!("could not start the sound's mix: {error}"))
                })?;
                if picture.is_ok() && !thread.is_finished() {
                    // What is left of the mix once the picture is done.
                    reporter.emit(0, total_frames, "mixing audio");
                    op.step("mix audio");
                }
                match thread.join() {
                    Ok(mixed) => mixed.map_err(Halt::from),
                    Err(_) => Err(Halt::Failed("the sound's mix panicked".to_owned())),
                }
            });
            (picture, sound_mixed)
        });
        picture?;

        let finished = match sound_mixed {
            None => &silent,
            Some(took) => {
                op.note(format_args!(
                    "sound mixed alongside the picture in {}",
                    concat_log::span(took?)
                ));
                reporter.cancelled()?;
                reporter.emit(total_frames, total_frames, "muxing");
                op.step("mux");
                audio::mux(&silent, &mixed, &muxed).map_err(|error| error.to_string())?;
                &muxed
            }
        };
        op.end_step();
        std::fs::rename(finished, &output)
            .map_err(|error| format!("could not write {}: {error}", output.display()))?;
        Ok(())
    })();
    spent.note(&mut op);
    match &result {
        Ok(()) => {
            let fps = spent.drawn() as f64 / op.elapsed().as_secs_f64().max(1e-9);
            op.done(format_args!(
                "{} frames at {fps:.1} fps{}",
                spent.drawn(),
                if spent.on_cpu {
                    ", drawn on the CPU"
                } else {
                    ""
                }
            ));
        }
        Err(Halt::Cancelled) => op.cancelled(),
        Err(Halt::Failed(error)) => op.failed(error),
    }

    let _ = std::fs::remove_file(&silent);
    let _ = std::fs::remove_file(&mixed);
    let _ = std::fs::remove_file(&muxed);
    // The parts are kept only for an export that failed, which the next
    // export of the same edit takes up; one that finished or was stopped
    // on purpose leaves nothing behind.
    if let Some(plan) = &plan {
        match &result {
            Err(Halt::Failed(_)) if plan.folder.is_dir() => log::info!(
                "export: the parts written are kept in {}; exporting again takes up from there",
                plan.folder.display()
            ),
            _ => {
                let _ = std::fs::remove_dir_all(&plan.folder);
            }
        }
    }

    result.map(|()| output.to_string_lossy().into_owned())
}

/// The timeline's end and how many frames it runs for, on the frame grid the
/// engine quantises every clip onto: the last clip's end, rounded to that
/// grid as `build_timeline` rounds it, so the frames drawn are the
/// timeline's own - not one past its last clip, nor one short of it. The
/// mix takes the same end, so the muxer joins two tracks of one length.
fn timeline_extent(clips: &[ExportClip], rate: FrameRate, origin: f64) -> (Rational, i64) {
    let end = clips
        .iter()
        .map(|clip| resolve::clip_end(clip, rate, origin))
        .max()
        .unwrap_or(Rational::ZERO);
    (end, rate.frames_in(end))
}

/// The clip's gain track, or an empty one when its gain is the single number
/// in `ExportClip::volume`.
fn volume_track(clip: &ExportClip) -> AnimTrack {
    animation_of(&clip.animation)
        .map(|animation| animation.volume)
        .unwrap_or_default()
}

/// A gain track re-expressed against a piece covering `[x0, x1]` of the clip.
///
/// A piece has its own clock starting at zero, so a key three-quarters of
/// the way through the clip is nowhere near three-quarters of the way
/// through the piece that holds it. The ends are pinned to what the whole
/// track is worth there, which is what carries a ramp that started in an
/// earlier piece into this one.
fn track_slice(track: &AnimTrack, x0: f64, x1: f64) -> AnimTrack {
    if track.is_empty() {
        return AnimTrack::default();
    }
    let span = x1 - x0;
    if span <= 0.0 {
        return AnimTrack::new(vec![AnimKey {
            at: 0.0,
            value: track.value_at(x0, 1.0),
            ease: AnimEase::LINEAR,
        }]);
    }
    let mut keys = vec![AnimKey {
        at: 0.0,
        value: track.value_at(x0, 1.0),
        ease: AnimEase::LINEAR,
    }];
    keys.extend(
        track
            .keys()
            .iter()
            .filter(|key| key.at > x0 && key.at < x1)
            .map(|key| AnimKey {
                at: (key.at - x0) / span,
                value: key.value,
                ease: key.ease,
            }),
    );
    // The ease of whichever segment this end falls inside, so a ramp that
    // crosses the boundary keeps its shape rather than going linear at it.
    let closing = track
        .keys()
        .iter()
        .find(|key| key.at >= x1)
        .map_or(AnimEase::LINEAR, |key| key.ease);
    keys.push(AnimKey {
        at: 1.0,
        value: track.value_at(x1, 1.0),
        ease: closing,
    });
    AnimTrack::new(keys)
}

/// The sound layers among `clips`, as the mixer runs them over the sum:
/// those on a lane that is not muted with a chain that does something, in
/// the order of their lanes from the bottom up and then of their starts,
/// so two that overlap are heard as the lanes stack them. Playback and
/// the export both read them from here.
pub fn audio_buses(clips: &[ExportClip]) -> Vec<audio::AudioBus> {
    let mut layers: Vec<&ExportClip> = clips
        .iter()
        .filter(|clip| clip.kind == ClipKind::SoundLayer && !clip.muted)
        .collect();
    layers.sort_by(|a, b| a.track.cmp(&b.track).then(a.start.total_cmp(&b.start)));
    layers
        .into_iter()
        .map(|clip| audio::AudioBus {
            start: clip.start,
            duration: clip.duration,
            filter_chain: clip.filter_chain.clone(),
            strength: clip.opacity.clamp(0.0, 1.0),
            fade_in: clip.fade_in,
            fade_out: clip.fade_out,
        })
        .filter(audio::AudioBus::audible)
        .collect()
}

/// The engine's view of one audible clip - or several, when its speed
/// changes over it. Sound can only change tempo in steps, so a curve is cut
/// into pieces of constant rate, each at the mean of its stretch of the
/// curve and starting where the curve says the source had got to.
pub fn audio_pieces(clip: &ExportClip) -> Vec<AudioClip> {
    let Some(stems) = &clip.voice else {
        return audio_pieces_of(clip, &clip.path, clip.audio_stream, 1.0);
    };
    // Each part on its own, from the same place in it as the clip is in
    // its file: the parts are the whole file's, split. A part turned all
    // the way down is not read at all.
    [
        (&stems.voice, stems.voice_gain),
        (&stems.rest, stems.rest_gain),
    ]
    .into_iter()
    .filter(|(_, gain)| *gain > 0.0)
    .flat_map(|(path, gain)| audio_pieces_of(clip, path, None, gain))
    .collect()
}

/// [`audio_pieces`] read from `path`'s stream `stream`, `gain` times as
/// loud as the clip is.
fn audio_pieces_of(
    clip: &ExportClip,
    path: &str,
    stream: Option<u32>,
    gain: f64,
) -> Vec<AudioClip> {
    let chain = clip.filter_chain.clone();
    let track = volume_track(clip);
    let Some(curve) = clip.engine_curve().filter(|_| clip.kind != ClipKind::Image) else {
        return vec![AudioClip {
            path: PathBuf::from(path),
            stream: stream.map(|index| index as usize),
            start: clip.start,
            duration: clip.duration,
            source_start: clip.source_start,
            speed: audio::clamp_speed(clip.speed),
            tempo: Vec::new(),
            preserve_pitch: clip.preserve_pitch,
            volume: clip.volume * gain,
            volume_curve: track,
            fade_in: clip.fade_in,
            fade_out: clip.fade_out,
            filter_chain: chain,
        }];
    };
    // Steps a tenth of a second long, or eight at least: fine enough that
    // a tempo step is not heard, coarse enough that the graph stays small.
    let count = ((clip.duration / 0.1).ceil() as usize).clamp(8, 400);
    // Pitch held: one clip, its rate stepped inside one tempo filter that
    // runs from end to end (see `AudioClip::tempo`). Pieces each with a
    // filter of their own start it afresh at every seam, and a ramp was
    // heard as a stutter ten times a second.
    if clip.preserve_pitch {
        let mut tempo: Vec<(f64, f64)> = Vec::new();
        for (x0, _, _, mean) in curve.pieces(count) {
            let speed = audio::clamp_speed(mean);
            // A step that changes nothing is no step: a flat stretch is
            // one rate, and a curve flat throughout needs no filter at all.
            if tempo
                .last()
                .is_none_or(|&(_, held)| (held - speed).abs() > 1e-6)
            {
                tempo.push((x0 * clip.duration, speed));
            }
        }
        let speed = audio::clamp_speed(curve.mean());
        let constant = tempo.len() <= 1;
        return vec![AudioClip {
            path: PathBuf::from(path),
            stream: stream.map(|index| index as usize),
            start: clip.start,
            duration: clip.duration,
            source_start: clip.source_start,
            speed: if constant {
                tempo.first().map_or(speed, |&(_, held)| held)
            } else {
                speed
            },
            tempo: if constant { Vec::new() } else { tempo },
            preserve_pitch: true,
            volume: clip.volume * gain,
            volume_curve: track,
            fade_in: clip.fade_in,
            fade_out: clip.fade_out,
            filter_chain: chain,
        }];
    }
    // Pitch let go - the tape effect - is a resample, which has no state
    // to start afresh: that stays in pieces of a constant rate.
    curve
        .pieces(count)
        .into_iter()
        .map(|(x0, x1, consumed, mean)| {
            let piece_duration = (x1 - x0) * clip.duration;
            let forward = consumed * clip.duration;
            let source_start = clip.source_start + forward;
            let piece_start = clip.start + x0 * clip.duration;
            let piece_end = piece_start + piece_duration;
            // The clip's fades, as they fall on this piece.
            let fade_in = (clip.fade_in - x0 * clip.duration).clamp(0.0, piece_duration);
            let fade_out_from = clip.start + clip.duration - clip.fade_out;
            let fade_out = (piece_end - fade_out_from.max(piece_start)).clamp(0.0, piece_duration);
            AudioClip {
                path: PathBuf::from(path),
                stream: stream.map(|index| index as usize),
                start: piece_start,
                duration: piece_duration,
                source_start,
                speed: audio::clamp_speed(mean),
                tempo: Vec::new(),
                preserve_pitch: clip.preserve_pitch,
                volume: clip.volume * gain,
                volume_curve: track_slice(&track, x0, x1),
                fade_in: if clip.fade_in > 0.0 { fade_in } else { 0.0 },
                fade_out: if clip.fade_out > 0.0 { fade_out } else { 0.0 },
                filter_chain: chain.clone(),
            }
        })
        .collect()
}

/// The plan's layer for one clip at one instant, filled in: the picture
/// decoded, its effects resolved, on its track, and its crop and flips
/// where the plan draws them (`geometry`; see `resolve::planned_geometry`),
/// and its stabilization's correction at the frame it shows.
/// A clip without planned geometry has them baked in by the decoder's
/// chain, as the transition fades still are, and the cutout has already
/// cut the picture either way.
fn filled(
    layer: &PlannedLayer,
    frame: std::sync::Arc<Frame>,
    track: usize,
    effects: Vec<ShaderPass>,
    geometry: Option<&resolve::PlannedGeometry>,
    transitions: Vec<Transition>,
    stabilized: Option<&resolve::StabilizeJob>,
) -> PlannedLayer {
    let mut filled = PlannedLayer {
        source: Some(frame),
        track,
        effects,
        transitions,
        ..layer.clone()
    };
    if let Some(job) = stabilized {
        filled.warp = job.warp_at(layer.source_time);
    }
    if let Some(geometry) = geometry {
        filled.crop = geometry.crop;
        filled.flip_h = geometry.flip_h;
        filled.flip_v = geometry.flip_v;
    }
    filled
}

/// The plan's transitions for `layer` at `time`, from its clip's shapes.
fn shapes_at(
    shapes: &std::collections::HashMap<concat_core::timeline::ClipId, Vec<TransitionShape>>,
    layer: &PlannedLayer,
    time: Rational,
    rate: FrameRate,
) -> Vec<Transition> {
    match shapes.get(&layer.clip) {
        Some(shapes) => {
            let frame = ((time - layer.clip_start).as_f64() * rate.fps().as_f64()).round() as i64;
            transitions_at(shapes, frame)
        }
        None => Vec::new(),
    }
}

/// `layers` with every picture's background beneath it, in a `width` by
/// `height` frame: the one place the export and the monitor both put
/// backgrounds in, so the two cannot draw them two ways. A picture that
/// already hides the whole frame gets none - `opaque` says whose pixels
/// have no holes to see one through - and a still that cannot be read is
/// no background rather than a failed frame.
fn with_backdrops(
    layers: Vec<PlannedLayer>,
    backdrops: &HashMap<ClipId, ExportBackdrop>,
    opaque: impl Fn(ClipId) -> bool,
    pool: &concat_media::ReaderPool,
    (width, height): (u32, u32),
) -> Vec<PlannedLayer> {
    if backdrops.is_empty() {
        return layers;
    }
    let mut out = Vec::with_capacity(layers.len() + 1);
    for layer in layers {
        let drawn = backdrops
            .get(&layer.clip)
            .filter(|_| !layer.covers(width, height, opaque(layer.clip)))
            .and_then(|backdrop| backdrop_of(backdrop, pool, (width, height)))
            .and_then(|backdrop| layer.backdrop(&backdrop, width, height, blur_pass));
        out.extend(drawn);
        out.push(layer);
    }
    out
}

/// A clip's background as the frame plan draws it, at a `width` by
/// `height` frame: the blur's spread in that frame's pixels, a still read
/// through the pool at a size that covers it.
fn backdrop_of(
    backdrop: &ExportBackdrop,
    pool: &concat_media::ReaderPool,
    (width, height): (u32, u32),
) -> Option<concat_render::Backdrop> {
    match backdrop {
        ExportBackdrop::Blur { amount } => Some(concat_render::Backdrop::Blur {
            sigma: ExportBackdrop::sigma(*amount, width, height),
        }),
        ExportBackdrop::Colour { rgb } => Some(concat_render::Backdrop::Colour(*rgb)),
        ExportBackdrop::Image {
            path,
            width: still_width,
            height: still_height,
        } => {
            // Read at the size that covers the frame, its own shape kept;
            // the frame's when the bin never learnt the still's.
            let size = match (still_width, still_height) {
                (Some(w), Some(h)) if *w > 0 && *h > 0 => {
                    let cover =
                        (f64::from(width) / f64::from(*w)).max(f64::from(height) / f64::from(*h));
                    (
                        ((f64::from(*w) * cover).round() as u32).max(2),
                        ((f64::from(*h) * cover).round() as u32).max(2),
                    )
                }
                _ => (width, height),
            };
            let request = concat_media::FrameRequest::new(path, Rational::ZERO, size.0, size.1)
                .as_still(true)
                .at_any_size(true);
            match pool.frame(&request) {
                Ok(still) => Some(concat_render::Backdrop::Image(still)),
                Err(error) => {
                    log::debug!("background image {path}: {error}");
                    None
                }
            }
        }
    }
}

/// The Gaussian blur's pass at `radius` pixels: the package every blurred
/// background is drawn with, so it blurs exactly as the effect does.
fn blur_pass(radius: f32) -> Option<ShaderPass> {
    Catalogue::builtin().get("concat.gaussian-blur")?.pass(
        &BTreeMap::from([("radius".to_owned(), f64::from(radius))]),
        None,
    )
}

/// A stack already drawn, as a layer over the whole frame on the lowest
/// track: texel for pixel, since it is the frame's own size.
fn ground_layer(ground: Frame) -> PlannedLayer {
    PlannedLayer::picture(concat_render::detached_clip(), std::sync::Arc::new(ground))
}

/// The compositor an export draws with when its caller lends none: a
/// device of its own on the machine's GPU, or on its software adapter where
/// it has none (see [`WgpuCompositor::new`]). The one error is a machine
/// with neither, which is said in words a person can act on.
fn best_compositor() -> Result<WgpuCompositor, String> {
    headless_sibling()
        .or_else(WgpuCompositor::new)
        .ok_or_else(|| NO_RENDERER.to_owned())
}

/// A sibling of the previews' device (see [`headless`]): the one device
/// the process draws with when the window lends none, which an export
/// shares rather than opening a second (see `concat_render::Ladder::sibling`).
/// None where the previews draw on the CPU.
fn headless_sibling() -> Option<WgpuCompositor> {
    headless_ladder()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .sibling()
}

/// The ladder [`headless`] draws on, made the first time it is asked for.
/// The adapter the shared headless compositor draws on, as its back end
/// and its name, once it has drawn a frame; None before, and where there
/// is none to draw on.
pub fn headless_adapter() -> Option<(String, String)> {
    let info = headless_sibling()?.adapter_info();
    Some((format!("{:?}", info.backend), info.name))
}

fn headless_ladder() -> &'static std::sync::Mutex<concat_render::Ladder> {
    static HEADLESS: std::sync::OnceLock<std::sync::Mutex<concat_render::Ladder>> =
        std::sync::OnceLock::new();
    HEADLESS.get_or_init(Default::default)
}

/// What an export or a preview says on a machine that offers no GPU and no
/// software renderer either: on Linux, where the software renderer is a
/// package away, which package.
#[cfg(target_os = "linux")]
const NO_RENDERER: &str = "no GPU or software renderer is available to draw with - install \
     Mesa's Vulkan drivers (lavapipe)";

/// On a phone there is nothing to install: the one GPU it has would not
/// open, and the log says which and why (#312).
#[cfg(target_os = "android")]
const NO_RENDERER: &str = "this device's GPU could not be used to draw with";

/// Elsewhere the platform's own software renderer is always there, so
/// this is a machine whose GPU and fallback both refused.
#[cfg(not(any(target_os = "linux", target_os = "android")))]
const NO_RENDERER: &str = "no GPU or software renderer is available to draw with";

/// How many times an export's device may die under it before the export
/// stops asking for another. The first death is answered on the GPU
/// again: on the device the export was lent, where it was lent one, and
/// otherwise a fresh device, which a reset adapter opens again. The next
/// goes to the software adapter, which draws the same picture however
/// slowly; after the third the CPU draws the rest (see [`recovered`]).
const DEVICE_LOSSES: u32 = 3;

/// What an export draws with, `losses` deaths of its device in, after the
/// latest; see [`DEVICE_LOSSES`]. A GPU compositor draws as the dead one
/// did - delivering HDR or not - and the log says what it is drawing on.
///
/// A device can die under an export: Windows resets an adapter whose
/// command takes too long, and a card shared with the window, the hardware
/// decoder and the encoder can run out of memory. Both ended the export
/// with "the GPU device was lost" on 8 GB NVIDIA cards (#223); the frames
/// already encoded are kept and the next is drawn on the new device. A
/// device that stops answering for [`concat_render::gpu::DEVICE_WAIT`], or
/// reports an error under a frame, counts as lost too (#297).
///
/// `dead` is the compositor whose device died; `lent`, whether it was the
/// window's device, lent to the export. The first death then goes on in a
/// sibling of it: the same device, with pools and caches of its own, so
/// whatever the dead one held is let go. "Lost" is mostly that - a frame
/// out of memory or refused - and the device itself lives on. A device
/// opened afresh instead is the second road through the driver that
/// [`render_on`] exists to avoid: on a laptop with two GPUs it is the
/// discrete one while the window draws on the other, and the driver ended
/// the app there (#202; audit 2026-10-20, H7). Where the device itself has
/// died, the sibling's first frame fails too, and the second death goes to
/// the software adapter as before.
///
/// Every other road lets go of `dead` before it asks for anything, and
/// asks the previews' device ([`headless_sibling`]) first, which lets go
/// of a dead device of its own the same way. Direct3D 12 keeps one device
/// per adapter in a process, so while anything still holds the dead one, a
/// device asked for on that adapter is the dead one again: on Windows'
/// software renderer the export and the previews each held theirs, and
/// after the first loss nothing on that adapter would open (#824).
///
/// Once no device opens, or the deaths reach [`DEVICE_LOSSES`], the CPU
/// draws the rest, as the previews' last rung does: slower, and the
/// export ends only where a frame has something in it the CPU cannot
/// draw (see [`Device::surviving`]). A plain cut on a machine whose only
/// adapter keeps failing was otherwise an export that could not finish.
fn recovered(losses: u32, delivery: Delivery, dead: WgpuCompositor, lent: bool) -> Drawer {
    if losses >= DEVICE_LOSSES {
        drop(dead);
        return on_the_cpu(losses);
    }
    let fresh = if no_device_opens() {
        drop(dead);
        None
    } else if losses == 1 && lent {
        Some(dead.sibling())
    } else {
        drop(dead);
        match (losses, lent) {
            // Lent the window's device, which still holds it: the software
            // adapter, another adapter than the window's GPU.
            (_, true) => WgpuCompositor::software(),
            (_, false) => headless_sibling().or_else(WgpuCompositor::software),
        }
    };
    let Some(mut compositor) = fresh else {
        return on_the_cpu(losses);
    };
    delivery.ask(&mut compositor);
    let adapter = compositor.adapter_info();
    log::warn!(
        "export: the GPU device was lost; going on with {} ({:?}, {:?})",
        adapter.name,
        adapter.device_type,
        adapter.backend
    );
    Drawer::Gpu(Box::new(compositor))
}

/// Whether the CPU draws `plan` in place of `gpu`: where `gpu` is a
/// software adapter (WARP, lavapipe) and the CPU draws the frame whole -
/// no effect, treatment, deep picture or HDR, which it would leave out
/// ([`CpuCompositor::leaves_out`]). Both then draw on the processor, and
/// ours draws a plain frame several times faster than WARP compiles and
/// runs the device's shaders: a 1080p clip at 17 fps against 3.4 on CI's
/// runner (#824). `CONCAT_WARP_DRAWS=all` keeps every frame on the
/// adapter, for CI's runs that look for the shader WARP dies of.
fn cpu_draws_instead(gpu: Option<&WgpuCompositor>, plan: &FramePlan) -> bool {
    static ALL_ON_WARP: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let all_on_warp =
        *ALL_ON_WARP.get_or_init(|| std::env::var("CONCAT_WARP_DRAWS").is_ok_and(|v| v == "all"));
    !all_on_warp
        && gpu.is_some_and(WgpuCompositor::on_software_adapter)
        && !CpuCompositor::leaves_out(plan)
}

/// The CPU, for the rest of an export whose device was lost `losses`
/// times; said in the log, where CI looks for it.
fn on_the_cpu(losses: u32) -> Drawer {
    log::warn!(
        "export: the GPU device was lost {losses} time{}; going on drawing on the CPU",
        if losses == 1 { "" } else { "s" }
    );
    Drawer::Cpu(concat_render::CpuRung::default())
}

#[cfg(test)]
thread_local! {
    /// Set by a test on its own thread: no device opens after a loss, as
    /// on a machine whose one adapter hands back the dead device.
    static NO_DEVICE_OPENS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Whether a test has said no device opens on this thread; never outside
/// the tests.
fn no_device_opens() -> bool {
    #[cfg(test)]
    {
        NO_DEVICE_OPENS.get()
    }
    #[cfg(not(test))]
    {
        false
    }
}

/// The compositor for the frames drawn without a window's device: the
/// API's and the command line's previews, and the monitor's where the
/// window draws on the CPU. Made once and kept, since making a device is
/// far slower than drawing one small frame on it; a device lost under it
/// is let go and replaced, down to the CPU (see [`concat_render::Ladder`]).
/// `strict` is the API's: a frame the CPU drew with something left out is
/// an error saying so, not a picture that is not the frame.
fn headless<T>(strict: bool, draw: impl FnMut(&mut dyn Compositor) -> T) -> Result<T, String> {
    let mut ladder = headless_ladder()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let drawn = drawn_on(&mut ladder, strict, draw);
    PREVIEWS_ON_CPU.store(ladder.on_cpu(), std::sync::atomic::Ordering::Relaxed);
    drawn
}

/// Set while [`headless`] draws on the CPU; see [`previews_on_cpu`].
static PREVIEWS_ON_CPU: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether previews drawn without the window's device are drawn on the
/// CPU: slower, and without effects. The monitor says so once.
pub fn previews_on_cpu() -> bool {
    PREVIEWS_ON_CPU.load(std::sync::atomic::Ordering::Relaxed)
}

/// [`headless`] on `ladder`.
fn drawn_on<T>(
    ladder: &mut concat_render::Ladder,
    strict: bool,
    draw: impl FnMut(&mut dyn Compositor) -> T,
) -> Result<T, String> {
    let (made, left_out) = ladder.draw(draw);
    if strict && left_out {
        return Err(
            "this frame has effects or HDR that cannot be drawn now: the graphics \
             device was lost, and previews are drawn on the CPU without them until Concat \
             restarts"
                .to_owned(),
        );
    }
    Ok(made)
}

/// Composites every frame of the timeline into a soundless video file.
fn render_picture(
    request: &ExportRequest,
    compositor: Option<WgpuCompositor>,
    rate: FrameRate,
    total_frames: i64,
    visible: &[&ExportClip],
    transitions: Vec<TransitionSpan>,
    destination: &Path,
    plan: Option<&parts::Plan>,
    reporter: &mut Reporter<'_>,
    spent: &mut Spent,
) -> Result<(), Halt> {
    // Whether the window lent its device: a death under the export is then
    // answered on that device again before anything else (see `recovered`).
    let lent = compositor.is_some();
    let gpu = match compositor {
        Some(lent) => Some(lent),
        None => match best_compositor() {
            Ok(gpu) => Some(gpu),
            // Asked to draw in software where there is no software
            // adapter - a Mac - there is no device at all, and the CPU
            // draws the file, as the previews' last rung does (#994).
            Err(_) if concat_render::gpu::software_asked() => None,
            Err(error) => return Err(error.into()),
        },
    };
    let drawer = match gpu {
        Some(gpu) => {
            // Which chip and API the file is drawn on: the first thing a
            // report of an export gone wrong needs to say, and until now
            // could not (#202).
            let adapter = gpu.adapter_info();
            log::info!(
                "export: drawing on {} ({:?}, {:?})",
                adapter.name,
                adapter.device_type,
                adapter.backend
            );
            spent.adapter = format!(
                "{} ({:?}, {:?})",
                adapter.name, adapter.device_type, adapter.backend
            );
            // The request was held to the document's ceiling; a phone's
            // GPU can hold less, and a frame past it is said here rather
            // than failed on.
            let most = gpu.max_side();
            if request.width > most || request.height > most {
                return Err(format!(
                    "{}×{} is more than {} can draw; the most it takes is {most} a side",
                    request.width, request.height, adapter.name
                )
                .into());
            }
            Drawer::Gpu(Box::new(gpu))
        }
        None => {
            log::info!("export: drawing on the CPU, with no GPU, as drawing in software asks");
            spent.adapter = "the CPU, as drawing in software asks".to_owned();
            Drawer::Cpu(concat_render::CpuRung::default())
        }
    };
    let mut compositor = Held(Some(drawer));
    let BuiltTimeline {
        timeline,
        stills,
        decode_sizes,
        tracks,
        treatments,
        transitions,
        geometry,
        shapes,
        ranges,
        chains,
        reveal_maps,
        cutouts,
        stabilized,
        highlight: _,
        backdrops,
    } = build_timeline(request, rate, visible, transitions);

    let mut options = EncodeOptions {
        crf: request.crf,
        preset: request.preset.clone(),
        codec: request.codec,
        rate_mode: request.rate_mode,
        bitrate_kbps: request.bitrate_kbps,
        ten_bit: request.ten_bit,
        color_range: request.color_range,
        hardware: true,
        threads: 0,
        software_only: false,
    };
    // An HDR file comes out of the compositor as its signal, sixteen bits a
    // channel; anything else, SDR - an HDR timeline's tone-mapped.
    let signal = output_of(request.color_space);
    // The alpha codecs are written SDR alone (see `Encoder::create_hdr`):
    // an HDR timeline is tone-mapped into one, as it is on a phone that
    // cannot write ten bits, rather than the export failing.
    let hdr = request.hdr && signal != Signal::Sdr && !request.codec.keeps_alpha();
    // An SDR file at ten bits is fed sixteen: eight would leave its lower
    // two bits empty, and the gradients a ten-bit file is asked for to
    // keep smooth would band as an eight-bit one does. The alpha codecs'
    // depth is their own, and MPEG-4 has only eight.
    let deep_sdr = !hdr
        && request.ten_bit
        && !request.codec.keeps_alpha()
        && request.codec != VideoCodec::Mpeg4;
    let delivery = Delivery { hdr, deep_sdr };
    delivery.ask(compositor.compositor());
    // The frames are planned on the render's own clock, from zero; the
    // shaders see the timeline's, so an effect that moves with time moves
    // as it does in a whole export.
    let effect_offset = quantise(request.effect_time_offset, rate);

    // A clip whose speed changes, or runs backwards, cannot be followed by a
    // paced decoder: each of its frames is sought by its own source time,
    // through a pool that keeps the reader rolling where it can.
    let sought = concat_media::ReaderPool::with_defaults();

    // Each pass renders the whole cut from its first frame. There is a
    // second only when the first one's hardware encoder stopped taking
    // frames part way through (#491): what it took is in a file it will
    // never finish, so the file is started again on the CPU's encoder -
    // slower, but it takes every frame - and the progress says so.
    'pass: loop {
        let stage = if options.software_only {
            RENDERING_IN_SOFTWARE
        } else {
            "rendering"
        };
        let (size, settings) = ((request.width, request.height), options.clone());
        let open: parts::Open = Arc::new(move |path: &Path| {
            if hdr {
                Encoder::create_hdr(path, size.0, size.1, rate, &settings, signal)
            } else {
                Encoder::create(path, size.0, size.1, rate, &settings)
            }
        });
        // Whole, or in parts taken up where a stopped export left them;
        // what it encodes with is part of what the parts are for, so a
        // pass begun again on the CPU's encoder starts the parts afresh.
        let mut writer = parts::Split::start(
            destination,
            total_frames,
            rate,
            plan,
            &format!("{options:?} hdr {hdr} {signal:?}"),
            parts::warm_up(rate, !cutouts.is_empty()),
            open,
        )
        .map_err(|error| failed_encoding(&error, &options))?;
        let first = writer.first();
        spent.first = first;
        if writer.taken_up() {
            reporter.emit(first, total_frames, stage);
        }
        // The encoder's own YUV out of the device where it takes one: the
        // frame is converted where it was drawn, and comes back at a byte
        // and a half a pixel rather than four.
        let planar = writer.takes;
        compositor.compositor().planar(planar);
        // Each pass is said afresh: a second one starts the file over.
        spent.pass(&writer.encoder);

        // When progress was last said; see `progress_due`.
        let mut said = std::time::Instant::now();

        // One decoder per run of a clip, opened at the run's in-point and
        // dropped the moment it leaves the playhead. Every decoder is opened
        // at `output rate / clip speed`, so pulling exactly one frame per
        // output frame keeps each of them in step with the plan's source
        // times without any seeking - including retimed clips. Each reads on
        // a thread of its own, ahead of the drawing, and is opened a moment
        // before its run begins; see `ahead`.
        let mut feeds = ahead::Feeds::new(read_lead(rate), spent.decoding.clone()).from(first);
        let paced = |layer: &PlannedLayer| {
            // Aspect-correct: decode at the source's fitted size and let
            // the compositor place it, rather than stretching to the frame
            // and losing the picture's shape.
            let (decode_width, decode_height) = decode_sizes
                .get(&layer.clip)
                .copied()
                .unwrap_or((request.width, request.height));

            // A retimed clip advances the source by `speed / fps` seconds
            // per output frame, so the decoder must emit frames exactly that
            // far apart: a rate of `fps / speed`. (At 2x, 300 output frames
            // cover 20s of source - the decoder emits 15 frames per source
            // second, not 60.)
            let decode_rate = if layer.speed == Rational::ONE {
                rate
            } else {
                FrameRate::new(rate.fps() / layer.speed)
            };

            // Deep - an HDR clip in its own signal, converted on the GPU -
            // unless a cutout has to cut it in eight bits; the decoder keeps
            // eight bits for a chain itself.
            let deep = !cutouts.contains_key(&layer.clip);
            let mut options = DecodeOptions::default()
                .starting_at(layer.source_time)
                .scaled_to(decode_width, decode_height)
                .at_rate(decode_rate)
                .in_range(ranges.get(&layer.clip).copied())
                .deep(deep);

            // A still is a one-frame stream. Without looping it would
            // contribute a single frame and then disappear.
            if stills.contains(&layer.clip) {
                options = options.repeating().starting_at(Rational::ZERO);
            }
            let bytes = decode_width as usize * decode_height as usize * if deep { 8 } else { 4 };
            (options, bytes)
        };

        // Where the pass's time went, said at the export's end: reading the
        // footage, drawing the frame, and handing it to the encoder.
        let begun = std::time::Instant::now();

        // The frames on their way back from the device, oldest first, each
        // with its index and the plan it was drawn from; see `Device`. A
        // pass begun again starts with none: what the last one left on the
        // device is for a file nobody will finish.
        let mut in_flight: std::collections::VecDeque<(i64, FramePlan)> =
            std::collections::VecDeque::new();
        while compositor.compositor().collect().is_some() {}

        for index in first..total_frames {
            reporter.cancelled()?;

            let reading = std::time::Instant::now();
            let time = rate.time_of_frame(index);
            let plan = plan_frame(&timeline, time);
            feeds.look_ahead(
                index,
                total_frames,
                |ahead| plan_frame(&timeline, rate.time_of_frame(ahead)),
                paced,
            )?;

            let mut layers: Vec<PlannedLayer> = Vec::with_capacity(plan.layers.len());
            for layer in &plan.layers {
                if !layer.paced {
                    let (decode_width, decode_height) = decode_sizes
                        .get(&layer.clip)
                        .copied()
                        .unwrap_or((request.width, request.height));
                    // A frame that cannot be read ends the export with the
                    // reason, as it does on the paced path below. A time past
                    // the media's end is not that: the pool answers it with the
                    // last frame. This path used to drop a failed frame on the
                    // floor, so a reversed or retimed clip whose file had gone
                    // bad exported as a missing layer and nobody was told.
                    let seeking = std::time::Instant::now();
                    let frame = sought
                        .frame_at(
                            &layer.media,
                            layer.source_time,
                            decode_width,
                            decode_height,
                            stills.contains(&layer.clip),
                            None,
                            None,
                            ranges.get(&layer.clip).copied(),
                            // Deep where the frame goes to the GPU as it is: a
                            // cutout cuts eight bits.
                            !cutouts.contains_key(&layer.clip),
                        )
                        .map_err(|error| error.to_string())?;
                    spent.seeking += seeking.elapsed();
                    spent.sought += 1;
                    let frame = cutouts
                        .get(&layer.clip)
                        .and_then(|job| job.cut(&frame, layer.source_time))
                        .map_or(frame, std::sync::Arc::new);
                    layers.push(filled(
                        layer,
                        frame,
                        tracks.get(&layer.clip).copied().unwrap_or(0),
                        passes_at(&chains, &reveal_maps, &timeline, layer.clip, time),
                        geometry.get(&layer.clip),
                        shapes_at(&shapes, layer, time, rate),
                        stabilized.get(&layer.clip),
                    ));
                    continue;
                }
                // A run whose file has run out goes on with its last picture
                // (see `Feed::next`). One that begins past the last picture -
                // a split's tail inside a sound's overhang - has none of its
                // own, and reads it as the seeking path does: the pool answers
                // a time past the media's end with its last frame (#790).
                let waiting = std::time::Instant::now();
                let mut next = feeds.next(index, layer, paced)?;
                spent.footage += waiting.elapsed();
                if next.is_none() {
                    let (decode_width, decode_height) = decode_sizes
                        .get(&layer.clip)
                        .copied()
                        .unwrap_or((request.width, request.height));
                    let seeking = std::time::Instant::now();
                    next = sought
                        .frame_at(
                            &layer.media,
                            layer.source_time,
                            decode_width,
                            decode_height,
                            stills.contains(&layer.clip),
                            None,
                            None,
                            ranges.get(&layer.clip).copied(),
                            !cutouts.contains_key(&layer.clip),
                        )
                        .map(Some)
                        .map_err(|error| error.to_string())?;
                    spent.seeking += seeking.elapsed();
                    spent.sought += 1;
                }
                if let Some(frame) = next {
                    // The cutout, on the decoded picture before it is placed:
                    // the same frame both compositors then draw.
                    let frame = match cutouts
                        .get(&layer.clip)
                        .and_then(|job| job.cut(&frame, layer.source_time))
                    {
                        Some(cut) => std::sync::Arc::new(cut),
                        None => frame,
                    };
                    layers.push(filled(
                        layer,
                        frame,
                        tracks.get(&layer.clip).copied().unwrap_or(0),
                        passes_at(&chains, &reveal_maps, &timeline, layer.clip, time),
                        geometry.get(&layer.clip),
                        shapes_at(&shapes, layer, time, rate),
                        stabilized.get(&layer.clip),
                    ));
                }
            }

            let seeking = std::time::Instant::now();
            let frame_plan = FramePlan {
                time,
                width: request.width,
                height: request.height,
                canvas: plan.canvas,
                layers: with_backdrops(
                    layers,
                    &backdrops,
                    |clip| !stills.contains(&clip) && !cutouts.contains_key(&clip),
                    &sought,
                    (request.width, request.height),
                ),
                treatments: Vec::new(),
                output: output_of(request.color_space),
            };
            let drawing = std::time::Instant::now();
            spent.seeking += drawing - seeking;
            spent.reading += drawing - reading;
            let mut device = Device {
                compositor: &mut compositor,
                offset: effect_offset,
                losses: &mut spent.losses,
                on_cpu: &mut spent.on_cpu,
                delivery,
                lent,
                total_frames,
                planar,
            };
            // A frame one draw makes goes to the device and is collected a
            // frame or two later, so the device draws while the next frame's
            // footage is read; one a transition spans is several draws, and
            // waits for those ahead of it to come back first.
            let mut drawn = Vec::new();
            let mut unsent = Some(frame_plan);
            if !transitions.iter().any(|span| span.covers(time))
                && let Some(mut plan) = unsent.take()
            {
                plan.treatments = live_treatments(&treatments, time);
                if cpu_draws_instead(device.compositor.gpu(), &plan) {
                    // The frames ahead of it first, so they are written in
                    // order; a run of such frames has none in flight.
                    while !in_flight.is_empty() {
                        drawn.extend(device.collect(&mut in_flight)?);
                    }
                    drawn.push(Drawn::Rgba(CpuCompositor.render(&plan)));
                    spent.cpu_frames += 1;
                } else {
                    if in_flight.len() >= IN_FLIGHT {
                        drawn.extend(device.collect(&mut in_flight)?);
                    }
                    if device.clock().submit(&plan) {
                        in_flight.push_back((index, plan));
                    } else {
                        unsent = Some(plan);
                    }
                }
            }
            if let Some(frame_plan) = unsent {
                while !in_flight.is_empty() {
                    drawn.extend(device.collect(&mut in_flight)?);
                }
                // The plan is kept for a second drawing: a frame drawn on a
                // device that died under it is black, and is drawn again on
                // the device that takes over. Both drawings borrow it - the
                // layers' pictures were never copied, and their passes are
                // not either.
                drawn.push(Drawn::Rgba(device.surviving(index, time, |clock| {
                    composite_treated(clock, &frame_plan, &treatments, &transitions)
                })?));
            }
            let queueing = std::time::Instant::now();
            spent.drawing += queueing - drawing;
            let taken = drawn.into_iter().all(|frame| writer.write(frame));
            spent.waiting += queueing.elapsed();
            if !taken {
                // The stopped encoder is closed before the file is opened
                // again, so the chip has its session back.
                let (written, error) = match writer.finish() {
                    Err(stopped) => stopped,
                    Ok(_) => unreachable!("an encoder that refused a frame finished"),
                };
                again_in_software(&error, &mut options, written, total_frames)?;
                reporter.emit(0, total_frames, RENDERING_IN_SOFTWARE);
                continue 'pass;
            }
            if let Some(why) = writer.halt() {
                return Err(Halt::Failed(why));
            }

            // Retire decoders whose run has finished, so a long timeline does
            // not hold a decoder open for every clip it has ever passed.
            feeds.retire(index, &plan);
            spent.frames = index + 1;
            spent.picture = begun.elapsed();
            spent.encoding = writer.encoding();
            if index % PROGRESS_FRAMES == 0 {
                spent.sought_decoded = sought.stats().decoded;
                spent.sought_ways = sought.readers_opened();
            }

            if progress_due(index, said.elapsed()) {
                reporter.emit(index, total_frames, stage);
                said = std::time::Instant::now();
            }
        }

        // The last frames, still on their way back.
        let mut device = Device {
            compositor: &mut compositor,
            offset: effect_offset,
            losses: &mut spent.losses,
            on_cpu: &mut spent.on_cpu,
            delivery,
            lent,
            total_frames,
            planar,
        };
        let mut taken = true;
        while taken && !in_flight.is_empty() {
            let drawn = device.collect(&mut in_flight)?;
            taken = drawn.into_iter().all(|frame| writer.write(frame));
        }
        if !taken {
            let (written, error) = match writer.finish() {
                Err(stopped) => stopped,
                Ok(_) => unreachable!("an encoder that refused a frame finished"),
            };
            again_in_software(&error, &mut options, written, total_frames)?;
            reporter.emit(0, total_frames, RENDERING_IN_SOFTWARE);
            continue 'pass;
        }

        let finishing = std::time::Instant::now();
        let finished = writer.finish();
        spent.waiting += finishing.elapsed();
        match finished {
            Ok(encoding) => {
                spent.encoding = encoding;
                spent.picture = begun.elapsed();
                spent.sought_decoded = sought.stats().decoded;
                spent.sought_ways = sought.readers_opened();
                return Ok(());
            }
            Err((written, error)) => {
                again_in_software(&error, &mut options, written, total_frames)?;
                reporter.emit(0, total_frames, RENDERING_IN_SOFTWARE);
            }
        }
    }
}

/// How many frames before a paced clip's run its decoder is opened: half
/// a second, so the file is open and sought by the cut.
///
/// None on a phone. Its chip has [`concat_media::hardware::MEDIACODEC_READERS`]
/// decoders to give, and a run opened ahead holds one across the cut
/// beside the run it follows: two tracks cutting together would want four,
/// and the fourth clip would decode in software from start to end. Its
/// runs still read on their own threads, opened at the cut.
fn read_lead(rate: FrameRate) -> i64 {
    if cfg!(target_os = "android") {
        0
    } else {
        rate.frame_at(Rational::new(1, 2)).max(1)
    }
}

/// Frames a drawn picture may wait for the encoder: enough that a frame
/// slow to draw or to encode does not hold up the other side, few enough
/// that the queue is a few hundred megabytes at most - a 4K frame in
/// sixteen bits a channel is 66 MB.
const ENCODER_QUEUE: usize = 2;

/// What the encoder's thread is handed.
enum Job {
    Frame(Frame),
    /// A picture already in the encoder's own YUV; see
    /// [`Encoder::yuv_layout`].
    Yuv(concat_core::frame::Yuv420),
    /// Every frame has been handed over: the file is finished.
    Finish,
}

/// The encoder on a thread of its own, taking frames through a short
/// queue: the next frame is read and drawn while this one is converted
/// and encoded, where they used to wait on each other. The two halves
/// took a similar share of an export (at 4K on an M5, 3.2 s drawing and
/// 2.7 s encoding for ten seconds of footage), so overlapping them is
/// most of a second pass's time back.
///
/// Dropped without [`Writer::finish`] - a cancel, a frame that could not
/// be read - the encoder is closed without finishing its file, and only
/// once its thread has let go of it, so a hardware encoder's session is
/// free again before anything opens another.
struct Writer {
    jobs: Option<std::sync::mpsc::SyncSender<Job>>,
    thread: Option<EncoderThread>,
    /// The YUV the encoder takes as it is, which the compositor is asked
    /// to hand over in its place; see [`Encoder::yuv_layout`].
    takes: Option<concat_core::frame::YuvLayout>,
    /// Which encoder it is, and where it runs: `av1_nvenc (hardware)`.
    encoder: String,
    /// The time its thread has spent encoding so far, in nanoseconds:
    /// read as the export goes, so a cancelled or failed one says it too.
    busy: Arc<std::sync::atomic::AtomicU64>,
}

/// The encoder's thread: the time it spent encoding, or how many frames it
/// had written when it stopped and why.
type EncoderThread =
    std::thread::JoinHandle<Result<std::time::Duration, (i64, concat_media::Error)>>;

impl Writer {
    /// Opens the encoder `open` makes on a thread of its own - FFmpeg's
    /// contexts are not to be moved between threads, and a phone's
    /// encoder is best talked to from the thread that opened it - and
    /// says which it is.
    fn start(
        path: &Path,
        open: impl FnOnce() -> Result<Encoder, concat_media::Error> + Send + 'static,
    ) -> Result<Writer, concat_media::Error> {
        let (jobs, taken) = std::sync::mpsc::sync_channel::<Job>(ENCODER_QUEUE);
        let (opened, open_result) = std::sync::mpsc::channel();
        let busy_so_far = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let counting = Arc::clone(&busy_so_far);
        let thread = std::thread::Builder::new()
            .name("concat-export-encoder".into())
            .spawn(move || {
                let mut encoder = match open() {
                    Ok(encoder) => {
                        let which = format!(
                            "{} ({})",
                            encoder.encoder_name(),
                            if encoder.on_hardware() {
                                "hardware"
                            } else {
                                "software"
                            }
                        );
                        log::info!("export: encoding with {which}");
                        let _ = opened.send(Ok((encoder.yuv_layout(), which)));
                        encoder
                    }
                    Err(error) => {
                        let _ = opened.send(Err(error));
                        return Ok(std::time::Duration::ZERO);
                    }
                };
                let mut busy = std::time::Duration::ZERO;
                let mut written = 0;
                for job in taken {
                    let begun = std::time::Instant::now();
                    match job {
                        Job::Frame(frame) => {
                            encoder
                                .write_frame(&frame)
                                .map_err(|error| (written, error))?;
                            written += 1;
                        }
                        Job::Yuv(picture) => {
                            encoder
                                .write_yuv(&picture)
                                .map_err(|error| (written, error))?;
                            written += 1;
                        }
                        Job::Finish => {
                            encoder.finish().map_err(|error| (written, error))?;
                            return Ok(busy + begun.elapsed());
                        }
                    }
                    let took = begun.elapsed();
                    busy += took;
                    counting.fetch_add(
                        u64::try_from(took.as_nanos()).unwrap_or(u64::MAX),
                        Ordering::Relaxed,
                    );
                }
                // Let go without a finish: the file is abandoned.
                Ok(busy)
            })
            .expect("a thread for the encoder");
        let mut writer = Writer {
            jobs: Some(jobs),
            thread: Some(thread),
            takes: None,
            encoder: String::new(),
            busy: busy_so_far,
        };
        match open_result.recv() {
            Ok(Ok((takes, encoder))) => {
                writer.takes = takes;
                writer.encoder = encoder;
                Ok(writer)
            }
            Ok(Err(error)) => Err(error),
            // A panic inside FFmpeg's open: an error the window can say,
            // where this used to be a second panic on the export's thread.
            Err(_) => Err(concat_media::Error::Ffi {
                operation: "open the encoder",
                path: path.to_path_buf(),
                detail: "the encoder's thread ended before it said whether it opened".into(),
            }),
        }
    }

    /// The time the encoder has spent so far.
    fn encoding(&self) -> std::time::Duration {
        std::time::Duration::from_nanos(self.busy.load(Ordering::Relaxed))
    }

    /// Hands `frame` to the encoder, waiting while the queue is full.
    /// False when the encoder has stopped; [`Writer::finish`] says why.
    fn write(&mut self, drawn: Drawn) -> bool {
        let job = match drawn {
            Drawn::Rgba(frame) => Job::Frame(frame),
            Drawn::Yuv(picture) => Job::Yuv(picture),
        };
        self.jobs
            .as_ref()
            .is_some_and(|jobs| jobs.send(job).is_ok())
    }

    /// Finishes the file once every frame handed over is encoded: the time
    /// the encoder spent, or how many frames it wrote before it stopped and
    /// why.
    fn finish(mut self) -> Result<std::time::Duration, (i64, concat_media::Error)> {
        if let Some(jobs) = self.jobs.take() {
            // A send that fails found the encoder stopped already; its
            // thread says why.
            let _ = jobs.send(Job::Finish);
        }
        let thread = self.thread.take().expect("finished once");
        thread
            .join()
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        self.jobs = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Where an export's time went, said once at its end however it ends -
/// done, cancelled or failed - on the export's one line (see `render_on`):
/// what drew it and what encoded it, how far the picture got and how fast,
/// and the picture's time frame by frame, stage by stage, with how each
/// kind of footage was decoded and what that cost. A report of a slow
/// export on a machine nobody here has is answered from this line.
#[derive(Default)]
struct Spent {
    /// The output's size and frames a second.
    size: (u32, u32),
    fps: f64,
    /// The frames the picture has, the one after the last drawn, and the
    /// first this run drew: an export taken up from its parts starts past
    /// the frames an earlier run wrote (see [`Spent::drawn`]).
    total: i64,
    frames: i64,
    first: i64,
    /// The adapter the picture was drawn on, as the drivers name it.
    adapter: String,
    /// How many times the device died under the export; see `recovered`.
    losses: u32,
    /// The CPU drew the rest after the device was lost; see `recovered`.
    on_cpu: bool,
    /// Frames the CPU drew in a software adapter's place, being faster
    /// at them; see [`cpu_draws_instead`].
    cpu_frames: i64,
    /// The encoder, and which pass this is: a second goes again on the
    /// CPU's encoder after the hardware one stopped (#491).
    encoder: String,
    passes: u32,
    /// The picture pass's wall time, so far.
    picture: std::time::Duration,
    /// On the drawing thread: everything before the draw - planning,
    /// waiting on the footage, seeking - and, within it, the waiting on
    /// the footage read ahead, and the footage sought frame by frame
    /// (retimed and held clips, stills, backgrounds).
    reading: std::time::Duration,
    footage: std::time::Duration,
    seeking: std::time::Duration,
    /// The frames sought, and what the pool's readers decoded for them
    /// and how: filled in at the pass's end from the pool.
    sought: u64,
    sought_decoded: u64,
    sought_ways: Vec<(String, u64)>,
    drawing: std::time::Duration,
    /// On the encoder's own thread, alongside the reading and drawing;
    /// known once the file is finished.
    encoding: std::time::Duration,
    /// The reading and drawing held up by an encoder behind them.
    waiting: std::time::Duration,
    /// What the footage's decoders did, on their own threads.
    decoding: ahead::Decoding,
}

impl Spent {
    /// The frames this run drew. Counting from frame 0 credited a run taken
    /// up from its parts with the frames an earlier run wrote, and said it
    /// drew faster than it did.
    fn drawn(&self) -> i64 {
        (self.frames - self.first).max(0)
    }

    /// A pass begins, on `encoder`: what the last one spent is for a file
    /// nobody will finish.
    fn pass(&mut self, encoder: &str) {
        *self = Spent {
            size: self.size,
            fps: self.fps,
            total: self.total,
            adapter: std::mem::take(&mut self.adapter),
            losses: self.losses,
            on_cpu: self.on_cpu,
            encoder: encoder.to_owned(),
            passes: self.passes + 1,
            ..Spent::default()
        };
    }

    /// Everything above, as notes on the export's line.
    fn note(&self, op: &mut concat_log::Op) {
        use concat_log::span;
        let (width, height) = self.size;
        let fps = self.fps;
        op.note(format_args!(
            "{width}x{height} at {} fps",
            if fps.fract() == 0.0 {
                format!("{fps:.0}")
            } else {
                format!("{fps:.2}")
            }
        ));
        if !self.encoder.is_empty() {
            op.note(format_args!("encoded with {}", self.encoder));
        }
        if self.passes > 1 {
            op.note("started again on the software encoder");
        }
        if !self.adapter.is_empty() {
            if self.on_cpu {
                op.note(format_args!(
                    "drawn on {} until its device was lost, then on the CPU",
                    self.adapter
                ));
            } else {
                op.note(format_args!("drawn on {}", self.adapter));
            }
        }
        if self.cpu_frames > 0 {
            op.note(format_args!(
                "{} of {} frames drawn on the CPU, faster than that adapter",
                self.cpu_frames,
                self.drawn()
            ));
        }
        if self.losses > 0 {
            op.note(format_args!(
                "the device was lost {} time{}",
                self.losses,
                if self.losses == 1 { "" } else { "s" }
            ));
        }
        if self.first > 0 {
            op.note(format_args!(
                "taken up at frame {} of {}: the frames before it were written by an earlier run",
                self.first, self.total
            ));
        }
        let drawn = self.drawn() as f64 / self.picture.as_secs_f64().max(1e-9);
        op.note(format_args!(
            "picture {} of {} frames at {drawn:.1} fps: planning {}, waiting for footage {}, \
             seeking footage {} for {} frames, drawing {}, waiting for the encoder {}, encoding {} \
             alongside",
            self.drawn(),
            self.total,
            span(self.reading.saturating_sub(self.footage + self.seeking)),
            span(self.footage),
            span(self.seeking),
            self.sought,
            span(self.drawing),
            span(self.waiting),
            span(self.encoding),
        ));
        let decoded = self.decoding.said();
        if !decoded.is_empty() {
            op.note(format_args!("decoding alongside: {}", decoded.join("; ")));
        }
        if !self.sought_ways.is_empty() {
            let ways: Vec<String> = self
                .sought_ways
                .iter()
                .map(|(way, readers)| {
                    format!(
                        "{way} ({readers} reader{})",
                        if *readers == 1 { "" } else { "s" }
                    )
                })
                .collect();
            op.note(format_args!(
                "sought footage decoded {} frames: {}",
                self.sought_decoded,
                ways.join("; ")
            ));
        }
    }
}

/// The stage an export reports while it renders again on the CPU's
/// encoder, its hardware one having stopped taking frames part way
/// through: from the first frame, once, the count back at nothing.
pub const RENDERING_IN_SOFTWARE: &str = "rendering in software";

/// Whether an export goes again after its encoder failed with `error`,
/// `frame` frames of `total` in, having opened it with `options`: once,
/// and only when it was the platform's hardware encoder that stopped
/// taking frames (#491) - a phone's chip that took the export's settings
/// and then went quiet. `options` is then set to the CPU's encoder alone,
/// and the export starts again from its first frame. Anything else ends
/// the export with its reason.
fn again_in_software(
    error: &concat_media::Error,
    options: &mut EncodeOptions,
    frame: i64,
    total: i64,
) -> Result<(), String> {
    if options.software_only || !error.stalled_on_hardware() {
        return Err(failed_encoding(error, options));
    }
    log::warn!(
        "export: {error}, {frame} frames of {total} in; starting again on the software encoder"
    );
    options.software_only = true;
    Ok(())
}

/// What an export says when its encoder failed with `error`: the reason,
/// and on the CPU's encoder, that this was the second try.
fn failed_encoding(error: &concat_media::Error, options: &EncodeOptions) -> String {
    if options.software_only {
        format!(
            "the hardware encoder stopped taking frames part way through, and the slower \
             software encoder the export went on with failed too: {error}"
        )
    } else {
        error.to_string()
    }
}

/// How many frames apart an export says how far it has got, at most.
const PROGRESS_FRAMES: i64 = 15;

/// And how long it goes without saying, at most, frame time allowing: a
/// frame that takes seconds - a heavy stack, a software adapter, a card
/// near its memory - shows as a bar that moves slowly rather than one that
/// sat still for fifteen of them and looked hung (#297).
const PROGRESS_INTERVAL: std::time::Duration = std::time::Duration::from_secs(1);

/// Whether the frame at `index` is one to report, `since` the last report.
fn progress_due(index: i64, since: std::time::Duration) -> bool {
    index % PROGRESS_FRAMES == 0 || since >= PROGRESS_INTERVAL
}

/// The shader passes for one clip at one instant: every keyed knob at its
/// value there, the rest at their settings, laid out as the uniforms the
/// shaders read. `reveal_maps` carries a title's baked per-word order
/// alongside its chain - unlike an effect's knobs, it is fixed for the
/// clip's whole life, so it is looked up rather than resolved.
fn passes_at(
    chains: &HashMap<ClipId, Vec<AppliedFilter>>,
    reveal_maps: &HashMap<ClipId, Arc<RevealMap>>,
    timeline: &Timeline,
    clip: ClipId,
    time: Rational,
) -> Vec<ShaderPass> {
    let Some(effects) = chains.get(&clip) else {
        return Vec::new();
    };
    let at = timeline
        .clip(clip)
        .map_or(0.0, |engine_clip| engine_clip.fraction_at(time));
    Catalogue::builtin().shader_passes_at(effects, at, reveal_maps.get(&clip).cloned())
}

/// A compositor whose shaders tell time by the timeline a render was cut
/// from rather than by the render's own clock, which starts at zero: a
/// pulse, a flicker or a drift keeps the phase it has at that place on the
/// timeline. Only what is drawn is moved; which frame is read, where a
/// key is and how far a transition has got are settled before a plan
/// reaches here.
struct EffectClock<'a> {
    /// What draws.
    inner: &'a mut dyn Compositor,
    /// Where the render's zero sits on that timeline, on its frame grid.
    offset: Rational,
}

impl EffectClock<'_> {
    /// `plan` as the shaders are to see it: its instant moved on by the
    /// offset, and with it where each clip and each treatment starts, so
    /// the time into a clip a one-shot look sizes itself by is the same as
    /// in a whole export. Borrowed as it is at no offset, as every whole
    /// export is: the copy is a whole plan's worth of layers and passes.
    fn moved<'p>(&self, plan: &'p FramePlan) -> std::borrow::Cow<'p, FramePlan> {
        if self.offset.is_zero() {
            return std::borrow::Cow::Borrowed(plan);
        }
        let mut moved = plan.clone();
        moved.time += self.offset;
        for layer in &mut moved.layers {
            layer.clip_start += self.offset;
        }
        let seconds = self.offset.as_f64();
        for treatment in &mut moved.treatments {
            treatment.start += seconds;
        }
        std::borrow::Cow::Owned(moved)
    }
}

impl Compositor for EffectClock<'_> {
    fn render(&mut self, plan: &FramePlan) -> Frame {
        let plan = self.moved(plan);
        self.inner.render(&plan)
    }

    fn submit(&mut self, plan: &FramePlan) -> bool {
        let plan = self.moved(plan);
        self.inner.submit(&plan)
    }

    fn collect(&mut self) -> Option<Drawn> {
        self.inner.collect()
    }

    fn planar(&mut self, layout: Option<concat_core::frame::YuvLayout>) {
        self.inner.planar(layout);
    }

    /// The pass's progress was settled on the render's own clock; only the
    /// time its shader animates by is moved.
    fn combine(
        &mut self,
        width: u32,
        height: u32,
        time: f32,
        from: &Frame,
        to: &Frame,
        pass: &concat_core::shader::TransitionPass,
    ) -> Option<Frame> {
        let time = (f64::from(time) + self.offset.as_f64()) as f32;
        self.inner.combine(width, height, time, from, to, pass)
    }

    fn deliver_hdr(&mut self, on: bool) {
        self.inner.deliver_hdr(on);
    }

    fn deliver_deep_sdr(&mut self, on: bool) {
        self.inner.deliver_deep_sdr(on);
    }

    fn lost(&self) -> bool {
        self.inner.lost()
    }
}

/// Draws `plan` with every treatment live at its instant applied to the
/// stack beneath its track: each goes into the plan, and the compositor
/// applies it where it draws. The plan is borrowed: a frame carries its
/// treatments in a copy of its own only when one is live, which most frames
/// have none of - the export and the monitor both draw every frame through
/// here, and the copy is a whole plan's worth of layers and passes.
fn composite_treated(
    compositor: &mut dyn Compositor,
    plan: &FramePlan,
    treatments: &[Treatment],
    transitions: &[TransitionSpan],
) -> Frame {
    let time = plan.time;
    let planned = live_treatments(treatments, time);
    // A packaged transition live at this instant combines the outgoing stack
    // with the incoming picture through its shader, and an adjustment layer
    // live over the same frame grades it where it sits: one above the
    // incoming lane grades the combined picture, one below grades the
    // stacks being combined. Leaving the pairing to the dissolve turned
    // every transition under a filter layer into a plain fade.
    if let Some(span) = transitions.iter().find(|span| span.covers(time)) {
        return combine_transition(compositor, plan, span, &planned)
            .unwrap_or_else(|| dissolve_transition(compositor, plan, span, &planned));
    }
    compositor.render(&with_treatments(plan, planned))
}

/// The treatments live at `time`, in track order, as a plan carries them.
fn live_treatments(treatments: &[Treatment], time: Rational) -> Vec<PlannedTreatment> {
    let mut live: Vec<&Treatment> = treatments
        .iter()
        .filter(|treatment| treatment.covers(time))
        .collect();
    live.sort_by_key(|treatment| treatment.track);
    live.iter()
        .map(|treatment| PlannedTreatment {
            track: treatment.track,
            effects: treatment.passes_at(time),
            strength: treatment.strength_at(time),
            start: treatment.start.as_f64(),
        })
        .collect()
}

/// `plan` carrying `planned`: borrowed as it is when neither has any.
fn with_treatments(
    plan: &FramePlan,
    planned: Vec<PlannedTreatment>,
) -> std::borrow::Cow<'_, FramePlan> {
    if planned.is_empty() && plan.treatments.is_empty() {
        return std::borrow::Cow::Borrowed(plan);
    }
    let mut plan = plan.clone();
    plan.treatments = planned;
    std::borrow::Cow::Owned(plan)
}

/// How many frames an export keeps on their way back from the device: the
/// one being drawn and the one being read back while the next frame's
/// footage is decoded.
const IN_FLIGHT: usize = 2;

/// What an export draws with: the GPU, or the CPU once no device lasts
/// under it (see [`recovered`]).
enum Drawer {
    /// Boxed: a compositor is a large thing to move about, and a box is
    /// made once a device.
    Gpu(Box<WgpuCompositor>),
    Cpu(concat_render::CpuRung),
}

/// The export's compositor, empty only while [`Device::surviving`] swaps a
/// dead one for the next: the dead one is let go before the next is asked
/// for (see [`recovered`]).
struct Held(Option<Drawer>);

impl Held {
    /// What draws, as any compositor.
    fn compositor(&mut self) -> &mut dyn Compositor {
        match self.0.as_mut().expect("the export's compositor is held") {
            Drawer::Gpu(gpu) => &mut **gpu,
            Drawer::Cpu(cpu) => cpu,
        }
    }

    /// The GPU compositor, while the export draws on one.
    fn gpu(&self) -> Option<&WgpuCompositor> {
        match self.0.as_ref() {
            Some(Drawer::Gpu(gpu)) => Some(&**gpu),
            _ => None,
        }
    }

    /// Whether the GPU's device has been lost under the export; never on
    /// the CPU, which has none to lose.
    fn lost(&self) -> bool {
        self.gpu().is_some_and(WgpuCompositor::lost)
    }

    /// Whether the CPU left anything out of what it drew since this was
    /// last asked; never on the GPU.
    fn left_out(&mut self) -> bool {
        match self.0.as_mut() {
            Some(Drawer::Cpu(cpu)) => cpu.left_out(),
            _ => false,
        }
    }
}

/// What the export's frames come back as, asked of every compositor that
/// draws them, the first and any that takes over from a lost one: for an
/// HDR file, or sixteen bits a channel for a ten-bit SDR one, or neither.
#[derive(Clone, Copy, Debug)]
struct Delivery {
    hdr: bool,
    deep_sdr: bool,
}

impl Delivery {
    fn ask(self, compositor: &mut dyn Compositor) {
        compositor.deliver_hdr(self.hdr);
        compositor.deliver_deep_sdr(self.deep_sdr);
    }
}

/// The export's device and what it takes to keep one: the compositor, the
/// shader clock's offset, and what a device lost under the export needs to
/// find the next (see `recovered`).
struct Device<'a> {
    compositor: &'a mut Held,
    offset: Rational,
    losses: &'a mut u32,
    /// Set once the CPU draws in the GPU's place; see [`recovered`].
    on_cpu: &'a mut bool,
    delivery: Delivery,
    lent: bool,
    total_frames: i64,
    /// What the compositor hands back where it can; see
    /// [`Compositor::planar`]. The device that takes over is asked too.
    planar: Option<concat_core::frame::YuvLayout>,
}

impl Device<'_> {
    /// The compositor on the shader clock.
    fn clock(&mut self) -> EffectClock<'_> {
        EffectClock {
            inner: self.compositor.compositor(),
            offset: self.offset,
        }
    }

    /// Draws with `draw` until a device survives it: a frame drawn on a
    /// device that died under it is black, and is drawn again on the one
    /// that takes over. A frame the CPU drew with something left out of it
    /// ends the export: never a picture that is not the frame.
    fn surviving(
        &mut self,
        index: i64,
        time: Rational,
        mut draw: impl FnMut(&mut dyn Compositor) -> Frame,
    ) -> Result<Frame, String> {
        let mut frame = draw(&mut self.clock());
        while let Some(gpu) = self.compositor.gpu().filter(|gpu| gpu.lost()) {
            *self.losses += 1;
            let adapter = gpu.adapter_info();
            log::error!(
                "export: the GPU device on {} was lost drawing frame {index} of {} \
                 ({:.3}s into the cut); the frame is drawn again on the next device",
                adapter.name,
                self.total_frames,
                time.as_f64(),
            );
            let Some(Drawer::Gpu(dead)) = self.compositor.0.take() else {
                unreachable!("a lost device is a GPU's");
            };
            let next = recovered(*self.losses, self.delivery, *dead, self.lent);
            *self.on_cpu |= matches!(next, Drawer::Cpu(_));
            self.compositor.0 = Some(next);
            self.compositor.compositor().planar(self.planar);
            frame = draw(&mut self.clock());
        }
        if self.compositor.left_out() {
            if *self.losses == 0 {
                return Err(format!(
                    "Concat draws in software, with no GPU, and the frame at {:.3}s has effects \
                     or HDR that only the GPU draws; the export stops rather than write it \
                     without them. Hardware acceleration in Settings > General exports it",
                    time.as_f64()
                ));
            }
            return Err(format!(
                "the GPU device was lost {} time{} part way through the export, and the frame \
                 at {:.3}s has effects or HDR that only the GPU draws; the export stops rather \
                 than write it without them",
                *self.losses,
                if *self.losses == 1 { "" } else { "s" },
                time.as_f64()
            ));
        }
        Ok(frame)
    }

    /// The oldest frame on its way back, in order. A device lost under it
    /// takes every frame still in flight with it: each is drawn again, in
    /// order, on the device that takes over.
    fn collect(
        &mut self,
        in_flight: &mut std::collections::VecDeque<(i64, FramePlan)>,
    ) -> Result<Vec<Drawn>, String> {
        let Some(oldest) = in_flight.pop_front() else {
            return Ok(Vec::new());
        };
        let frame = self.compositor.compositor().collect();
        if let Some(frame) = frame
            && !self.compositor.lost()
        {
            return Ok(vec![frame]);
        }
        let mut frames = Vec::with_capacity(in_flight.len() + 1);
        for (index, plan) in std::iter::once(oldest).chain(in_flight.drain(..)) {
            let frame = self.surviving(index, plan.time, |clock| clock.render(&plan))?;
            frames.push(Drawn::Rgba(frame));
        }
        Ok(frames)
    }
}

/// The two pictures a transition combines: the stack beneath its lane as it
/// is before the cut, the outgoing side's clips in it and the incoming
/// side's left out, and as it is after, the other way round. Each side's
/// stand-in is stacked where the clip it extends is (`stack_at`), so the
/// layers are put back in lane order. With no cut under it, the two are the
/// same picture.
fn transition_stages(plan: &FramePlan, span: &TransitionSpan) -> (FramePlan, FramePlan) {
    let stage = |leave_out: &std::collections::HashSet<concat_core::timeline::ClipId>| {
        let mut layers: Vec<PlannedLayer> = plan
            .layers
            .iter()
            .filter(|layer| layer.track < span.track && !leave_out.contains(&layer.clip))
            .cloned()
            .collect();
        layers.sort_by_key(|layer| layer.track);
        FramePlan {
            time: plan.time,
            width: plan.width,
            height: plan.height,
            canvas: plan.canvas,
            layers,
            treatments: Vec::new(),
            output: plan.output,
        }
    };
    (stage(&span.to), stage(&span.from))
}

/// The transition's frame where its shader cannot run - no GPU, or a
/// package this build does not know: the two pictures dissolved into each
/// other over the span, and whatever is above its lane drawn over that, as
/// `combine_transition` would.
fn dissolve_transition(
    compositor: &mut dyn Compositor,
    plan: &FramePlan,
    span: &TransitionSpan,
    treatments: &[PlannedTreatment],
) -> Frame {
    let (below, over): (Vec<PlannedTreatment>, Vec<PlannedTreatment>) = treatments
        .iter()
        .cloned()
        .partition(|treatment| treatment.track < span.track);
    let (mut from_plan, mut to_plan) = transition_stages(plan, span);
    from_plan.treatments = below.clone();
    to_plan.treatments = below;
    let from = compositor.render(&from_plan);
    let to = compositor.render(&to_plan);
    let mixed = mix(&from, &to, span.progress(plan.time) as f32);
    over_the_lane(compositor, plan, span, mixed, over)
}

/// `amount` of the way from `from` to `to`, pixel by pixel; `from` where
/// the two differ in size or depth, which a compositor never makes.
fn mix(from: &Frame, to: &Frame, amount: f32) -> Frame {
    use concat_core::frame::Depth;
    if from.width() != to.width() || from.height() != to.height() || from.depth() != to.depth() {
        return from.clone();
    }
    let mut out = from.clone();
    let amount = amount.clamp(0.0, 1.0);
    match from.depth() {
        Depth::Eight => {
            for (pixel, other) in out.pixels_mut().iter_mut().zip(to.pixels()) {
                let (a, b) = (f32::from(*pixel), f32::from(*other));
                *pixel = (a + (b - a) * amount).round() as u8;
            }
        }
        Depth::Sixteen => {
            for (pixel, other) in out
                .pixels_mut()
                .chunks_exact_mut(2)
                .zip(to.pixels().chunks_exact(2))
            {
                let a = f32::from(u16::from_le_bytes([pixel[0], pixel[1]]));
                let b = f32::from(u16::from_le_bytes([other[0], other[1]]));
                pixel.copy_from_slice(&((a + (b - a) * amount).round() as u16).to_le_bytes());
            }
        }
    }
    out
}

/// `combined` with everything above the transition's lane drawn over it,
/// and the treatments above it grading the lot.
fn over_the_lane(
    compositor: &mut dyn Compositor,
    plan: &FramePlan,
    span: &TransitionSpan,
    combined: Frame,
    over: Vec<PlannedTreatment>,
) -> Frame {
    let above: Vec<PlannedLayer> = plan
        .layers
        .iter()
        .filter(|layer| layer.track > span.track)
        .cloned()
        .collect();
    if above.is_empty() && over.is_empty() {
        return combined;
    }
    let mut layers = vec![ground_layer(combined)];
    layers.extend(above);
    compositor.render(&FramePlan {
        time: plan.time,
        width: plan.width,
        height: plan.height,
        canvas: plan.canvas,
        layers,
        treatments: over,
        output: plan.output,
    })
}

/// The frame when a transition is live: its two pictures (see
/// `transition_stages`) combined through the package's shader, and what is
/// above its lane over that. `None` when the compositor cannot run the
/// shader or the package is unknown, and the caller dissolves instead.
fn combine_transition(
    compositor: &mut dyn Compositor,
    plan: &FramePlan,
    span: &TransitionSpan,
    treatments: &[PlannedTreatment],
) -> Option<Frame> {
    let pass =
        Catalogue::builtin().transition_pass(&span.id, &span.params, span.progress(plan.time))?;
    // Nothing is ever on the transition's own lane while it runs: the lane
    // is its, so each treatment is either side of it.
    let (below, over): (Vec<PlannedTreatment>, Vec<PlannedTreatment>) = treatments
        .iter()
        .cloned()
        .partition(|treatment| treatment.track < span.track);
    let (mut from_plan, mut to_plan) = transition_stages(plan, span);
    from_plan.treatments = below.clone();
    to_plan.treatments = below;
    let from = compositor.render(&from_plan);
    let to = compositor.render(&to_plan);
    let combined = compositor.combine(
        plan.width,
        plan.height,
        plan.time.as_f64() as f32,
        &from,
        &to,
        &pass,
    )?;
    // Anything above the transition's lane draws over the combined
    // picture, and a layer above it grades the lot.
    Some(over_the_lane(compositor, plan, span, combined, over))
}

/// One paused-monitor frame: the same clip list the exporter takes, one
/// timestamp, a preview resolution.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviewFrameRequest {
    /// The timeline instant to composite, in seconds.
    pub time: f64,
    /// Preview frame width in pixels.
    pub width: u32,
    /// Preview frame height in pixels.
    pub height: u32,
    /// Frame rate numerator - an exact fraction, so 29.97 stays 30000/1001.
    pub rate_num: i64,
    /// Frame rate denominator; see `rate_num`.
    pub rate_den: i64,
    /// The flattened clip list, exactly as an export would take it.
    pub clips: Vec<ExportClip>,
    /// What the timeline is output in; SDR when a request does not say.
    #[serde(default)]
    pub color_space: ColorSpace,
    /// What shows where no picture covers the frame; opaque black when a
    /// request does not say.
    #[serde(default = "opaque_black", deserialize_with = "crate::rgba::array")]
    pub canvas: [u8; 4],
}

/// A straight `[r, g, b, a]` canvas laid over opaque black: what a frame
/// with no alpha to keep shows where nothing covers it.
fn over_black([r, g, b, a]: [u8; 4]) -> [u8; 4] {
    let weigh = |level: u8| ((u16::from(level) * u16::from(a) + 127) / 255) as u8;
    [weigh(r), weigh(g), weigh(b), 255]
}

/// The canvas of a request that does not name one: what every frame had
/// before there was a choice. Not `[u8; 4]`'s default, which is clear.
fn opaque_black() -> [u8; 4] {
    crate::rgba::OPAQUE_BLACK
}

/// The signal a timeline of `space` is drawn for (`FramePlan::output`).
pub fn output_of(space: ColorSpace) -> Signal {
    match space {
        ColorSpace::Sdr => Signal::Sdr,
        ColorSpace::Hlg => Signal::Hlg,
        ColorSpace::Pq => Signal::Pq,
    }
}

/// Composites the true frame at one instant, for the paused monitor.
///
/// The identical plan/composite the exporter runs, fed from the reader pool
/// so scrubbing revisits are cache hits. Fade-to-colour transitions are NOT
/// baked here - their filter frame numbers assume decode-from-clip-start,
/// which pooled seeks break - so the UI keeps drawing its veil, whose shape
/// already matches the exporter's. Returns raw RGBA, exactly
/// `width * height * 4` bytes.
pub fn preview_frame(
    pool: &concat_media::ReaderPool,
    request: &PreviewFrameRequest,
) -> Result<Vec<u8>, String> {
    let sources = preview_sources(pool, request)?;
    // The window composites on its own device through `preview_sources`;
    // this is the API's and the command line's frame, on the shared
    // headless compositor.
    headless(true, |compositor| {
        sources.composite(compositor).into_pixels()
    })
}

/// The paused monitor's frame, described but not yet drawn: the plan
/// with every picture decoded and placed, so a caller with a GPU can draw
/// it where it is shown.
pub struct PreviewSources {
    plan: FramePlan,
    treatments: Vec<Treatment>,
    transitions: Vec<TransitionSpan>,
    exact: bool,
}

impl PreviewSources {
    /// Whether every picture in the frame is the one at its instant, and
    /// not the nearest one at hand a scrub was shown instead; see
    /// [`preview_sources_of`].
    pub fn exact(&self) -> bool {
        self.exact
    }

    /// The frame's description, with every treatment that is shaders
    /// alone already in it; a compositor draws this and nothing else. A
    /// treatment that needs FFmpeg is not in it: see
    /// [`PreviewSources::needs_cpu`].
    pub fn plan(&self) -> &FramePlan {
        &self.plan
    }

    /// Whether the frame cannot be drawn from [`PreviewSources::plan`]
    /// alone, and can only be drawn whole through
    /// [`PreviewSources::composite`]: a live transition is a two-input
    /// combine a plain `FramePlan` has no way to describe.
    pub fn needs_cpu(&self) -> bool {
        self.transitions
            .iter()
            .any(|span| span.covers(self.plan.time))
    }

    /// The instant, in seconds.
    pub fn seconds(&self) -> f32 {
        self.plan.seconds()
    }

    /// The frame, treatments and transitions included, drawn with `compositor`.
    pub fn composite(&self, compositor: &mut dyn Compositor) -> Frame {
        composite_treated(compositor, &self.plan, &self.treatments, &self.transitions)
    }

    /// The frame as raw RGBA, drawn on the shared headless compositor: the
    /// monitor's picture where the window has no device of its own. With
    /// `strict`, a frame drawn with something left out is an error; see
    /// [`headless`].
    pub fn pixels(&self, strict: bool) -> Result<Vec<u8>, String> {
        headless(strict, |compositor| {
            self.composite(compositor).into_pixels()
        })
    }

    /// The frame drawn whole on the GPU and kept there, when what stops
    /// [`PreviewSources::plan`] drawing it alone is a packaged transition
    /// and nothing else: no live treatment, no layer above the incoming
    /// lane. `None` otherwise, or when the shader cannot run; the caller
    /// then takes [`PreviewSources::composite`]. The same pictures and the
    /// same shader as that path, without its three round trips through
    /// memory a frame.
    pub fn transition_texture(
        &self,
        gpu: &mut concat_render::WgpuCompositor,
    ) -> Option<concat_render::wgpu::Texture> {
        let time = self.plan.time;
        if self
            .treatments
            .iter()
            .any(|treatment| treatment.covers(time))
        {
            return None;
        }
        let span = self.transitions.iter().find(|span| span.covers(time))?;
        if self
            .plan
            .layers
            .iter()
            .any(|layer| layer.track > span.track)
        {
            return None;
        }
        let pass =
            Catalogue::builtin().transition_pass(&span.id, &span.params, span.progress(time))?;
        let (from, to) = transition_stages(&self.plan, span);
        gpu.render_transition_texture(&from, &to, &pass)
    }
}

/// Decodes the pictures the paused monitor's frame is made of, through the
/// reader pool so scrubbing revisits are cache hits. See [`preview_frame`]
/// for the rules on what counts as a failure.
pub fn preview_sources(
    pool: &concat_media::ReaderPool,
    request: &PreviewFrameRequest,
) -> Result<PreviewSources, String> {
    preview_sources_of(pool, &preview_timeline(request), request.time, false)
}

/// The pool's request for one planned layer: the source frame at the
/// level that covers the output, so the cached picture is the file's and
/// no knob invalidates it.
fn frame_request(
    plan: &PreviewPlan,
    layer: &concat_render::PlannedLayer,
    (width, height): (u32, u32),
    still: bool,
) -> concat_media::FrameRequest {
    concat_media::FrameRequest::new(&layer.media, layer.source_time, width, height)
        .covering(plan.width.max(width), plan.height.max(height))
        .as_still(still)
        .in_range(plan.built.ranges.get(&layer.clip).copied())
        // The compositor fits the picture into its place, so an untreated
        // frame is drawn at the level it was decoded at - deep, for an HDR
        // clip, unless a cutout has to cut it in eight bits.
        .at_any_size(true)
        .deep_when_untreated(!plan.built.cutouts.contains_key(&layer.clip))
}

/// [`preview_sources`] for one instant of a plan already built. With
/// `nearest` - a
/// scrub - a picture that would take long to reach is shown by the nearest
/// one at hand instead (see `ReaderPool::frame_nearest`), and the sources
/// say whether that happened; the caller asks again without it once the
/// scrub rests.
pub fn preview_sources_of(
    pool: &concat_media::ReaderPool,
    plan: &PreviewPlan,
    seconds: f64,
    nearest: bool,
) -> Result<PreviewSources, String> {
    let rate = plan.rate;
    let BuiltTimeline {
        timeline,
        stills,
        decode_sizes,
        tracks,
        treatments,
        transitions,
        geometry,
        shapes,
        ranges: _,
        chains,
        reveal_maps,
        cutouts,
        stabilized,
        highlight,
        backdrops,
    } = &plan.built;
    let highlight = *highlight;
    let time = quantise(seconds, rate);
    let plan_at = plan_frame(timeline, time);

    let mut layers: Vec<PlannedLayer> = Vec::with_capacity(plan_at.layers.len());
    let mut failures: Vec<String> = Vec::new();
    let mut exact = true;
    for layer in &plan_at.layers {
        let (decode_width, decode_height) = decode_sizes
            .get(&layer.clip)
            .copied()
            .unwrap_or((plan.width, plan.height));
        let request = frame_request(
            plan,
            layer,
            (decode_width, decode_height),
            stills.contains(&layer.clip),
        );
        let found = if nearest {
            pool.frame_nearest(&request).map(|found| {
                exact &= found.exact;
                found.frame
            })
        } else {
            pool.frame(&request)
        };
        // A source that fails to decode contributes nothing rather than
        // blanking the monitor - same grace the exporter extends.
        match found {
            Ok(frame) => {
                let highlighted = highlight == Some(layer.clip);
                let frame = match cutouts.get(&layer.clip).and_then(|job| {
                    if highlighted {
                        job.highlight(&frame, layer.source_time)
                    } else {
                        job.cut(&frame, layer.source_time)
                    }
                }) {
                    Some(drawn) => std::sync::Arc::new(drawn),
                    None => frame,
                };
                layers.push(filled(
                    layer,
                    frame,
                    tracks.get(&layer.clip).copied().unwrap_or(0),
                    passes_at(chains, reveal_maps, timeline, layer.clip, time),
                    geometry.get(&layer.clip),
                    shapes_at(shapes, layer, time, rate),
                    stabilized.get(&layer.clip),
                ))
            }
            Err(error) => failures.push(format!("{}: {error}", layer.media.display())),
        }
    }

    // Planned layers with nothing decoded is a failed preview, not a black
    // frame: compositing zero sources yields opaque black, and the caller
    // would draw that "truth" over its own perfectly good approximation. An
    // *empty plan* still composites - a gap in the timeline really is black.
    if layers.is_empty() && !plan_at.layers.is_empty() {
        return Err(format!(
            "no layer decoded for the paused preview: {}",
            failures.join(" / ")
        ));
    }

    let mut frame_plan = FramePlan {
        time,
        width: plan.width,
        height: plan.height,
        canvas: plan_at.canvas,
        layers: with_backdrops(
            layers,
            backdrops,
            |clip| !stills.contains(&clip) && !cutouts.contains_key(&clip),
            pool,
            (plan.width, plan.height),
        ),
        treatments: Vec::new(),
        output: plan.output,
    };
    // Every live treatment goes into the plan now, so a caller drawing the
    // plan itself has them.
    frame_plan.treatments = treatments
        .iter()
        .filter(|treatment| treatment.covers(time))
        .map(|treatment| PlannedTreatment {
            track: treatment.track,
            effects: treatment.passes_at(time),
            strength: treatment.strength_at(time),
            start: treatment.start.as_f64(),
        })
        .collect();
    frame_plan
        .treatments
        .sort_by_key(|treatment| treatment.track);
    Ok(PreviewSources {
        plan: frame_plan,
        treatments: treatments.clone(),
        transitions: transitions.clone(),
        exact,
    })
}

/// The preview's timeline, built the exporter's way and kept: everything
/// about a clip list that does not depend on the instant, so a caller
/// showing many instants of one document builds it once. See
/// [`preview_plan`].
pub struct PreviewPlan {
    built: BuiltTimeline,
    rate: FrameRate,
    width: u32,
    height: u32,
    /// What the timeline is output in.
    output: Signal,
}

/// Builds the plan for `clips` at one output size and rate. The costly
/// half of a preview - transitions resolved, the engine timeline, every
/// chain and pass, every cutout's masks found on disk - and the half that
/// only changes when the document does.
pub fn preview_plan(
    clips: &[ExportClip],
    width: u32,
    height: u32,
    rate_num: i64,
    rate_den: i64,
    color_space: ColorSpace,
    canvas: [u8; 4],
) -> PreviewPlan {
    // A preview has no error to give, and a picture at the wrong pace beats
    // none; the document opens with a sane rate (VideoSettings::or) anyway.
    let rate = FrameRate::checked(rate_num, rate_den).unwrap_or(FrameRate::THIRTY);
    let mut resolved = clips.to_vec();
    // A preview is of a whole timeline, its clips' zero at the timeline's.
    let transitions = resolve_transitions(&mut resolved, rate, 0.0);
    let visible: Vec<&ExportClip> = resolved
        .iter()
        .filter(|clip| (clip.kind.is_visual() || clip.kind == ClipKind::Layer) && !clip.hidden)
        .collect();

    // build_timeline reads only the output format off the request; the shim
    // keeps one conversion path rather than a preview-flavoured copy of it.
    let shim = ExportRequest {
        output: String::new(),
        width,
        height,
        rate_num,
        rate_den,
        crf: 18,
        preset: String::new(),
        codec: VideoCodec::H264,
        ten_bit: false,
        rate_mode: RateMode::Vbr,
        bitrate_kbps: 0,
        color_range: concat_media::ColorRange::Limited,
        color_space,
        hdr: false,
        canvas,
        clips: Vec::new(),
        effect_time_offset: 0.0,
        resume: None,
    };
    PreviewPlan {
        built: build_timeline(&shim, rate, &visible, transitions),
        rate,
        width,
        height,
        output: output_of(color_space),
    }
}

/// The plan a request describes; see [`preview_plan`].
fn preview_timeline(request: &PreviewFrameRequest) -> PreviewPlan {
    preview_plan(
        &request.clips,
        request.width,
        request.height,
        request.rate_num,
        request.rate_den,
        request.color_space,
        request.canvas,
    )
}

/// Warms the reader pool for the frames about to be presented.
///
/// The playback stream's decode-ahead half: while the UI presents the frame
/// at `request.time`, this decodes the next `frames` frame instants into the
/// pool's cache so the next pulls are hits, not decode waits. Requests stay
/// monotonic and one frame apart, which is exactly what keeps the pool's
/// readers rolling forward instead of respawning FFmpeg to seek.
///
/// Compositing is skipped - the pull composites - and so are failures: a
/// source that will not decode fails the pull too, and that is the path
/// with an error channel.
pub fn preview_prefetch(
    pool: &concat_media::ReaderPool,
    request: &PreviewFrameRequest,
    frames: u32,
) {
    preview_prefetch_of(pool, &preview_timeline(request), request.time, frames);
}

/// [`preview_prefetch`] from a plan already built: every frame of the
/// next `frames` instants pulled through the pool, here and now.
pub fn preview_prefetch_of(
    pool: &concat_media::ReaderPool,
    plan: &PreviewPlan,
    seconds: f64,
    frames: u32,
) {
    for moment in preview_moments(plan, seconds, frames) {
        for request in &moment.frames {
            let _ = pool.frame(request);
        }
    }
}

/// A clip the playhead is coming to, and its first picture.
#[derive(Clone, Debug)]
pub struct Coming {
    /// When its first picture shows, in timeline seconds.
    pub time: Rational,
    /// Which track it is on, bottom-most first.
    pub track: usize,
    /// That picture.
    pub request: concat_media::FrameRequest,
    /// How much of the file it shows from there, in the file's seconds.
    pub lasts: Rational,
}

/// The footage that starts within `within` seconds after `seconds`, soonest
/// first: what a reader has to be sought to before the playhead is there. A
/// still costs nothing to reach and is left out, and so is a clip whose
/// picture runs on from the one before it - a clip cut in two and not
/// moved - which the reader playing reaches by itself.
pub fn preview_cuts(plan: &PreviewPlan, seconds: f64, within: f64) -> Vec<Coming> {
    let rate = plan.rate;
    let frame = rate.frame_duration();
    let BuiltTimeline {
        timeline,
        stills,
        decode_sizes,
        ..
    } = &plan.built;
    let mut coming: Vec<Coming> = timeline
        .tracks()
        .filter(|(_, track)| track.enabled)
        .flat_map(|(_, track)| track.clips().iter().copied())
        .filter(|id| !stills.contains(id))
        .filter_map(|id| {
            let clip = timeline.clip(id)?;
            let start = clip.start;
            let starts = start.as_f64();
            if starts <= seconds || starts > seconds + within {
                return None;
            }
            // The first output frame the clip is on.
            let mut shown = quantise(starts, rate);
            if shown < start {
                shown += frame;
            }
            let at = plan_frame(timeline, shown);
            let layer = at.layers.iter().find(|layer| layer.clip == id)?;
            let step = frame * layer.speed * Rational::from_int(2);
            let runs_on = plan_frame(timeline, shown - frame)
                .layers
                .iter()
                .any(|before| {
                    let moved = layer.source_time - before.source_time;
                    before.media == layer.media && moved >= Rational::ZERO && moved <= step
                });
            if runs_on {
                return None;
            }
            let size = decode_sizes
                .get(&id)
                .copied()
                .unwrap_or((plan.width, plan.height));
            Some(Coming {
                time: shown,
                track: layer.track,
                request: frame_request(plan, layer, size, false),
                lasts: clip.duration * layer.speed,
            })
        })
        .collect();
    coming.sort_by_key(|next| (next.time, next.track));
    coming
}

/// The instants after `seconds` and the frames each is made of, as a
/// prefetcher takes them: the next `frames` output instants of `plan`,
/// nearest first, with every visible layer's request at each. Nothing is
/// decoded here; see `concat_media::Prefetcher::advance`.
pub fn preview_moments(plan: &PreviewPlan, seconds: f64, frames: u32) -> Vec<concat_media::Moment> {
    let rate = plan.rate;
    let BuiltTimeline {
        timeline,
        stills,
        decode_sizes,
        ..
    } = &plan.built;
    let fps = rate.fps().as_f64();
    (1..=frames)
        .map(|ahead| {
            let time = seconds + f64::from(ahead) / fps;
            let plan_at = plan_frame(timeline, quantise(time, rate));
            concat_media::Moment {
                time,
                frames: plan_at
                    .layers
                    .iter()
                    .map(|layer| {
                        let size = decode_sizes
                            .get(&layer.clip)
                            .copied()
                            .unwrap_or((plan.width, plan.height));
                        frame_request(plan, layer, size, stills.contains(&layer.clip))
                    })
                    .collect(),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    /// The cuts a playhead is coming to are the clips whose picture has to
    /// be sought: elsewhere in the file playing as much as in another, and
    /// not where a clip cut in two runs on, a still, or one out of reach.
    #[test]
    fn the_coming_cuts_are_the_ones_a_reader_must_be_sought_for() {
        use crate::{ClipKind, ExportClip};
        let clip = |kind, path: &str, start: f64, from: f64, track| ExportClip {
            path: path.into(),
            source_start: from,
            media_width: Some(64),
            media_height: Some(36),
            media_duration: Some(60.0),
            has_audio: Some(false),
            ..ExportClip::blank(kind, start, 1.0, track)
        };
        let clips = [
            clip(ClipKind::Video, "/nowhere/a.mp4", 0.0, 10.0, 0),
            clip(ClipKind::Video, "/nowhere/a.mp4", 1.0, 11.0, 0),
            clip(ClipKind::Video, "/nowhere/a.mp4", 2.0, 40.0, 0),
            clip(ClipKind::Video, "/nowhere/b.mp4", 2.0, 5.0, 1),
            clip(ClipKind::Image, "/nowhere/c.png", 2.5, 0.0, 2),
            clip(ClipKind::Video, "/nowhere/b.mp4", 3.0, 20.0, 1),
        ];
        let plan = crate::preview_plan(&clips, 64, 36, 30, 1, Default::default(), [0, 0, 0, 255]);
        let coming: Vec<(f64, f64)> = crate::preview_cuts(&plan, 0.5, 2.0)
            .iter()
            .map(|next| (next.time.as_f64(), next.request.time.as_f64()))
            .collect();
        assert_eq!(coming, [(2.0, 40.0), (2.0, 5.0)]);
        assert_eq!(crate::preview_cuts(&plan, 2.0, 2.0).len(), 1);
    }

    /// An Animate pick reaches the frame: a clip from the document with a
    /// Slide Left in and a Fade out is off to the side at its start, at
    /// rest in the middle and faded at its end, on the path the monitor
    /// and the export both plan through.
    #[test]
    fn an_animate_pick_moves_the_planned_picture() {
        use crate::test_doc::{Doc, at, long, video};
        use concat_doc::commands::{Command, ItemPatch};
        use concat_doc::model::{Motion, Move};
        let mut doc = Doc::new();
        let media = doc.media(video("/nowhere/clip.mp4", 4.0, (64, 36), false));
        let item = doc.item(Command::AddClip {
            media,
            lane: doc.main_lane(),
            start: at(0.0),
            ripple: false,
        });
        doc.apply(Command::UpdateClip {
            item,
            patch: ItemPatch {
                motion: Some(Motion {
                    enter: Some(Move {
                        name: "slide-left".into(),
                        len: long(1.0),
                    }),
                    exit: Some(Move {
                        name: "fade".into(),
                        len: long(1.0),
                    }),
                    repeat: None,
                }),
                ..ItemPatch::default()
            },
        });
        let clips = doc.flat();
        assert!(
            clips[0].motion.is_some(),
            "the motion reaches the flattened clip"
        );
        let plan = preview_plan(&clips, 64, 36, 30, 1, ColorSpace::default(), [0, 0, 0, 255]);
        let at = |seconds: f64| {
            let time = Rational::approximate(seconds).expect("a time");
            concat_render::plan::plan_frame(&plan.built.timeline, time).layers[0].clone()
        };
        let (start, middle, end) = (at(0.1), at(2.0), at(3.9));
        eprintln!(
            "x {} / {} / {}, opacity {} / {} / {}",
            start.transform.offset_x,
            middle.transform.offset_x,
            end.transform.offset_x,
            start.opacity,
            middle.opacity,
            end.opacity
        );
        assert!(
            (start.transform.offset_x - middle.transform.offset_x).abs() > 0.1,
            "Slide Left has the picture off to the side at the start"
        );
        assert!(
            end.opacity < 0.5,
            "Fade out has the picture faded at the end"
        );
        assert!((middle.opacity - 1.0).abs() < 1e-3, "at rest in the middle");
    }

    /// A treatment on track 1 runs over what track 0 drew and not over what
    /// track 2 draws on top of it, and its strength blends the result back.
    #[test]
    fn a_treatment_covers_the_stack_beneath_its_track_only() {
        fn solid(width: u32, height: u32, rgba: [u8; 4]) -> Frame {
            let mut frame = Frame::black(width, height);
            for pixel in frame.pixels_mut().chunks_exact_mut(4) {
                pixel.copy_from_slice(&rgba);
            }
            frame
        }
        // Red fills the frame on track 0; a small blue square sits on
        // track 2 at the top-left.
        let red = solid(8, 8, [255, 0, 0, 255]);
        let blue = solid(2, 2, [0, 0, 255, 255]);
        let stack = |time: Rational| {
            let ground = ground_layer(red.clone());
            let mut top = PlannedLayer::picture(
                concat_render::detached_clip(),
                std::sync::Arc::new(blue.clone()),
            );
            top.track = 2;
            // Centred at (4, 4) by the fit; three pixels up and left puts
            // it in the corner.
            top.transform = Transform {
                offset_x: -3.0 / 8.0,
                offset_y: -3.0 / 8.0,
                ..Transform::default()
            };
            FramePlan {
                time,
                width: 8,
                height: 8,
                canvas: [0, 0, 0, 255],
                layers: vec![ground, top],
                treatments: Vec::new(),
                output: concat_core::frame::Signal::Sdr,
            }
        };
        let mono = Treatment {
            start: Rational::ZERO,
            end: Rational::from_int(10),
            track: 1,
            effects: vec![AppliedFilter::new("concat.mono")],
            strength: 1.0,
            ramp_in: 0.0,
            ramp_out: 0.0,
        };
        let Some(mut compositor) = WgpuCompositor::new() else {
            return; // no renderer here
        };
        let out = composite_treated(
            &mut compositor,
            &stack(Rational::from_int(1)),
            std::slice::from_ref(&mono),
            &[],
        );
        // Red through Mono is grey where nothing sits on top...
        let grey = at_of(&out, 7, 7);
        assert!(
            grey[0].abs_diff(grey[1]) <= 3 && grey[1].abs_diff(grey[2]) <= 3 && grey[0] < 200,
            "{grey:?}"
        );
        // ...and the blue square above the treatment is untouched.
        assert_eq!(at_of(&out, 0, 0), [0, 0, 255]);

        // At half strength the ground is between red and that grey.
        let half = Treatment {
            strength: 0.5,
            ..mono.clone()
        };
        let out = composite_treated(&mut compositor, &stack(Rational::from_int(1)), &[half], &[]);
        let pixel = at_of(&out, 7, 7);
        assert!(
            pixel[0] > pixel[1] + 60 && pixel[1] > grey[1] / 4 && pixel[0] < 255,
            "{pixel:?}"
        );

        // Outside its span the treatment does nothing.
        let out = composite_treated(
            &mut compositor,
            &stack(Rational::from_int(20)),
            &[mono],
            &[],
        );
        assert_eq!(at_of(&out, 7, 7), [255, 0, 0]);
        fn at_of(frame: &Frame, x: usize, y: usize) -> [u8; 3] {
            let p = &frame.pixels()[(y * 8 + x) * 4..(y * 8 + x) * 4 + 3];
            [p[0], p[1], p[2]]
        }
    }

    /// A filter layer over a cut with a packaged transition grades the
    /// transition, not a dissolve in its place: Push under a Mono layer is
    /// Push in grey. Before, any live adjustment layer sent the frame down
    /// the dissolve fallback, and every transition under a filter looked
    /// like the default fade. Skips without a GPU.
    #[test]
    fn a_filter_layer_over_a_transition_grades_the_transition() {
        let solid = |rgba: [u8; 4]| {
            let mut frame = Frame::black(16, 8);
            for pixel in frame.pixels_mut().chunks_exact_mut(4) {
                pixel.copy_from_slice(&rgba);
            }
            frame
        };
        let time = Rational::from_int(1);
        // Two clips of one timeline, so their ids differ: the transition's
        // sides are told apart by id.
        let (red_id, white_id) = {
            use concat_core::timeline::{Clip, MediaRef, Timeline, Track, TrackKind};
            let mut timeline = Timeline::new(16, 8, FrameRate::THIRTY);
            let track = timeline.add_track(Track::new("sides", TrackKind::Video));
            let mut add = |name: &str, at: i64| {
                timeline
                    .add_clip(
                        track,
                        Clip::new(MediaRef::new(name), Rational::from_int(at), Rational::ONE),
                    )
                    .expect("added")
            };
            (add("red", 0), add("white", 1))
        };
        // Red going out on lane 0 and white coming in on lane 2, as a
        // transition clip on lane 3 over their cut leaves them: the
        // outgoing side is red's, the incoming side white's. White stays
        // white through Mono and red does not, so the graded push keeps two
        // sides where a graded dissolve would have one.
        let plan = || {
            let mut outgoing =
                PlannedLayer::picture(red_id, std::sync::Arc::new(solid([255, 0, 0, 255])));
            outgoing.track = 0;
            let mut incoming =
                PlannedLayer::picture(white_id, std::sync::Arc::new(solid([255, 255, 255, 255])));
            incoming.track = 2;
            FramePlan {
                time,
                width: 16,
                height: 8,
                canvas: [0, 0, 0, 255],
                layers: vec![outgoing, incoming],
                treatments: Vec::new(),
                output: concat_core::frame::Signal::Sdr,
            }
        };
        let span = TransitionSpan {
            start: Rational::ZERO,
            end: Rational::from_int(2),
            track: 3,
            id: "concat.push".to_owned(),
            params: BTreeMap::new(),
            from: [red_id].into_iter().collect(),
            to: [white_id].into_iter().collect(),
        };
        let mono = Treatment {
            start: Rational::ZERO,
            end: Rational::from_int(10),
            track: 3,
            effects: vec![AppliedFilter::new("concat.mono")],
            strength: 1.0,
            ramp_in: 0.0,
            ramp_out: 0.0,
        };
        let Some(mut gpu) = WgpuCompositor::new() else {
            return; // no renderer here
        };
        let pushed = composite_treated(&mut gpu, &plan(), &[], std::slice::from_ref(&span));
        let graded = composite_treated(
            &mut gpu,
            &plan(),
            std::slice::from_ref(&mono),
            std::slice::from_ref(&span),
        );
        let at = |frame: &Frame, x: usize| {
            let p = &frame.pixels()[(4 * 16 + x) * 4..(4 * 16 + x) * 4 + 3];
            [p[0], p[1], p[2]]
        };
        // Halfway through a push the two sides are the two pictures, not
        // one mix of them; graded, each side is its own grey.
        let (left, right) = (at(&pushed, 1), at(&pushed, 14));
        assert_ne!(left, right, "the push drew: {left:?} {right:?}");
        let (left, right) = (at(&graded, 1), at(&graded, 14));
        for pixel in [left, right] {
            assert!(
                pixel[0].abs_diff(pixel[1]) <= 3 && pixel[1].abs_diff(pixel[2]) <= 3,
                "graded grey: {pixel:?}"
            );
        }
        assert!(
            left[0].abs_diff(right[0]) > 20,
            "still a push under the grade, not a dissolve: {left:?} {right:?}"
        );
    }

    use super::*;
    use concat_media::{Decoder, FrameSource};

    fn clip(kind: &str, track: usize, start: f64, duration: f64, source_start: f64) -> ExportClip {
        let kind_of = match kind {
            "audio" => ClipKind::Audio,
            "image" => ClipKind::Image,
            _ => ClipKind::Video,
        };
        ExportClip {
            path: format!("{kind}.mp4"),
            source_start,
            ..ExportClip::blank(kind_of, start, duration, track)
        }
    }

    /// A still - a picture, a title - is read once and held, not paced: its
    /// layer shows the same source instant all along, so the export takes
    /// the one frame from the pool every time and the compositor finds it
    /// already on the device. Paced, a title was decoded, converted and
    /// uploaded again at every frame it was on (#754).
    #[test]
    fn a_still_is_held_rather_than_paced() {
        let clips = vec![
            clip("video", 0, 0.0, 2.0, 0.0),
            clip("image", 1, 0.0, 2.0, 0.0),
        ];
        let plan = preview_plan(&clips, 64, 36, 30, 1, ColorSpace::default(), [0, 0, 0, 255]);
        for seconds in [0.1, 1.0, 1.9] {
            let time = Rational::approximate(seconds).expect("a time");
            let frame = concat_render::plan::plan_frame(&plan.built.timeline, time);
            let footage = frame.layers.iter().find(|layer| layer.track == 0);
            let still = frame.layers.iter().find(|layer| layer.track == 1);
            assert!(
                footage.expect("the footage is on").paced,
                "footage is paced"
            );
            let still = still.expect("the still is on");
            assert!(!still.paced, "a still is held at {seconds}");
            assert_eq!(still.source_time, Rational::ZERO, "at its one picture");
        }
    }

    /// A transition clip of `kind`, `duration` long from `start`, on `lane`.
    fn transition_clip(kind: &str, start: f64, duration: f64, lane: usize) -> ExportClip {
        ExportClip {
            transition: spec(kind, duration),
            ..ExportClip::blank(ClipKind::Transition, start, duration, lane)
        }
    }

    /// A transition clip over a cut (#621) takes the clip going out and the
    /// clip coming in as its sides, and carries each into its span by a
    /// silent stand-in drawn where that clip is: the outgoing one on past
    /// its out-point, the incoming one early from before its in-point, from
    /// their own footage where the files have it.
    #[test]
    fn a_transition_clip_over_a_cut_takes_both_sides_into_its_span() {
        let mut clips = vec![
            clip("video", 0, 0.0, 2.0, 0.0),
            clip("video", 0, 2.0, 2.0, 5.0),
            transition_clip("concat.push", 1.5, 1.0, 1),
        ];
        for footage in &mut clips[..2] {
            footage.media_duration = Some(10.0);
        }
        let spans = resolve_transitions(&mut clips, FrameRate::THIRTY, 0.0);
        assert_eq!(spans.len(), 1);
        let span = &spans[0];
        assert!((span.start.as_f64() - 1.5).abs() < 1e-6, "{:?}", span.start);
        assert!((span.end.as_f64() - 2.5).abs() < 1e-6, "{:?}", span.end);
        assert_eq!((span.track, span.id.as_str()), (1, "concat.push"));
        assert_eq!(clips[0].roles, vec![(0, false)], "the outgoing side");
        assert_eq!(clips[1].roles, vec![(0, true)], "the incoming side");

        let stand_in = |incoming: bool| {
            clips
                .iter()
                .find(|clip| clip.stack_at.is_some() && clip.roles == vec![(0, incoming)])
                .unwrap_or_else(|| panic!("a stand-in for the {incoming} side"))
        };
        let after = stand_in(false);
        assert_eq!(after.stack_at, Some(0), "drawn where the outgoing clip is");
        assert!((after.start - 2.0).abs() < 1e-6 && (after.duration - 0.5).abs() < 1e-6);
        assert!(!after.hold, "the file has footage past the out-point");
        assert!(
            (after.source_start - 2.0).abs() < 1e-6,
            "{}",
            after.source_start
        );
        assert!(after.muted, "a stand-in is silent");
        let before = stand_in(true);
        assert_eq!(before.stack_at, Some(0));
        assert!((before.start - 1.5).abs() < 1e-6 && (before.duration - 0.5).abs() < 1e-6);
        assert!(!before.hold, "the file has footage before the in-point");
        assert!(
            (before.source_start - 4.5).abs() < 1e-6,
            "{}",
            before.source_start
        );
        assert!(before.muted);
    }

    /// A transition's stand-ins hold the clips they extend at the cut: the
    /// outgoing side as its last instant has it, the incoming as its first.
    /// Read at their own time, a stand-in replayed its clip's entrance or
    /// exit and keys squeezed into the transition, then the clip played
    /// them again from the cut (audit 2026-11-15, E3).
    #[test]
    fn a_transitions_stand_ins_hold_their_clips_moves_and_keys_at_the_cut() {
        use concat_core::motion::{Motion as ClipMotion, Move, Moving};
        let moving = |kind: &str| {
            Some(Moving {
                kind: Move::parse(kind).expect("a move"),
                seconds: 0.5,
            })
        };
        let mut clips = vec![
            clip("video", 0, 0.0, 2.0, 0.0),
            clip("video", 0, 2.0, 2.0, 5.0),
            transition_clip("concat.dissolve", 1.5, 1.0, 1),
        ];
        for footage in &mut clips[..2] {
            footage.media_duration = Some(10.0);
        }
        clips[0].motion = Some(ClipMotion {
            exit: moving("slide-right"),
            ..Default::default()
        });
        clips[0].animation = vec![
            ExportKey {
                property: "scale".into(),
                at: 0.0,
                value: 1.0,
                ease: linear_ease(),
            },
            ExportKey {
                property: "scale".into(),
                at: 1.0,
                value: 2.0,
                ease: linear_ease(),
            },
        ];
        clips[1].motion = Some(ClipMotion {
            enter: moving("slide-left"),
            ..Default::default()
        });
        let plan = preview_plan(&clips, 64, 36, 30, 1, ColorSpace::default(), [0, 0, 0, 255]);
        let timeline = &plan.built.timeline;
        let engine: Vec<&concat_core::timeline::Clip> = timeline
            .tracks()
            .flat_map(|(_, track)| track.clips().iter())
            .filter_map(|id| timeline.clip(*id))
            .collect();
        let at = |seconds: f64| Rational::approximate(seconds).expect("a time");
        let own = |start: f64| {
            engine
                .iter()
                .find(|clip| clip.frozen.is_none() && (clip.start.as_f64() - start).abs() < 1e-6)
                .unwrap_or_else(|| panic!("the clip at {start}"))
        };
        let (outgoing, incoming) = (own(0.0), own(2.0));
        let stand_ins: Vec<_> = engine.iter().filter(|clip| clip.frozen.is_some()).collect();
        assert_eq!(stand_ins.len(), 2, "one stand-in a side");
        for stand_in in stand_ins {
            let tail = stand_in.start >= outgoing.start + outgoing.duration;
            // Both at the cut itself: the outgoing clip's exit has ended
            // there, and the incoming one's entrance begins.
            let (clip, cut) = (if tail { outgoing } else { incoming }, at(2.0));
            let (early, late) = (
                stand_in.start,
                stand_in.start + stand_in.duration - at(1.0 / 30.0),
            );
            for moment in [early, late] {
                assert_eq!(
                    stand_in.pose_at(moment),
                    clip.pose_at(cut),
                    "tail {tail}: pose"
                );
                let (held, real) = (stand_in.transform_at(moment), clip.transform_at(cut));
                assert!(
                    (held.scale - real.scale).abs() < 0.05,
                    "tail {tail}: scale {held:?} {real:?}"
                );
            }
        }
    }

    /// A clip with nothing past its out-point holds its last frame into the
    /// span instead.
    #[test]
    fn a_side_with_no_footage_to_give_holds_its_frame() {
        let mut clips = vec![
            clip("video", 0, 0.0, 2.0, 0.0),
            clip("video", 0, 2.0, 2.0, 0.0),
            transition_clip("concat.push", 1.5, 1.0, 1),
        ];
        clips[0].media_duration = Some(2.0);
        clips[1].media_duration = Some(10.0);
        resolve_transitions(&mut clips, FrameRate::THIRTY, 0.0);
        let after = clips
            .iter()
            .find(|clip| clip.stack_at.is_some() && clip.roles == vec![(0, false)])
            .expect("the outgoing stand-in");
        assert!(after.hold, "the outgoing file ends at the cut");
        let before = clips
            .iter()
            .find(|clip| clip.stack_at.is_some() && clip.roles == vec![(0, true)])
            .expect("the incoming stand-in");
        assert!(
            before.hold,
            "the incoming clip starts at its file's first frame"
        );
    }

    /// With no cut under it, a transition clip plays its package over the
    /// one shot: a span, and no sides or stand-ins.
    #[test]
    fn a_transition_clip_over_a_single_shot_has_no_sides() {
        let mut clips = vec![
            clip("video", 0, 0.0, 4.0, 0.0),
            transition_clip("concat.zoom-transition", 1.0, 1.0, 1),
        ];
        let spans = resolve_transitions(&mut clips, FrameRate::THIRTY, 0.0);
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0].track, 1);
        assert!(clips[0].roles.is_empty());
        assert_eq!(clips.len(), 2, "no stand-ins");
    }

    /// A transition clip that is hidden, has no package, or is shorter than
    /// half a frame makes no span; the clips beneath play as a plain cut.
    #[test]
    fn a_hidden_empty_or_vanishing_transition_clip_is_a_plain_cut() {
        let footage = || {
            vec![
                clip("video", 0, 0.0, 2.0, 0.0),
                clip("video", 0, 2.0, 2.0, 0.0),
            ]
        };
        let mut hidden = transition_clip("concat.push", 1.5, 1.0, 1);
        hidden.hidden = true;
        let mut empty = transition_clip("concat.push", 1.5, 1.0, 1);
        empty.transition = None;
        let tiny = transition_clip("concat.push", 2.0, 0.001, 1);
        for one in [hidden, empty, tiny] {
            let mut clips = footage();
            clips.push(one);
            assert!(resolve_transitions(&mut clips, FrameRate::THIRTY, 0.0).is_empty());
            assert!(clips.iter().all(|clip| clip.roles.is_empty()));
        }
    }

    /// A transition placed in the document as a clip reaches the exporter
    /// as one, its package, knobs and length intact, on its own lane.
    #[test]
    fn a_documents_transition_clip_is_flattened_with_its_package() {
        use crate::test_doc::{Doc, at, long, video};
        use concat_doc::commands::Command;
        let mut doc = Doc::new();
        let media = doc.media(video("/a.mp4", 10.0, (64, 36), false));
        doc.apply(Command::AddClip {
            media,
            lane: doc.main_lane(),
            start: at(0.0),
            ripple: false,
        });
        let id = doc.item(Command::AddTransitionClip {
            start: at(3.0),
            len: Some(long(0.8)),
            package: "concat.push".into(),
            name: "Push".into(),
            lane: None,
        });
        let showing = doc.0.view.showing.expect("a timeline");
        let lane_of = doc.0.items.get(id).expect("exists").lane;
        let lane = doc
            .0
            .lanes
            .index()
            .of(showing)
            .position(|(lane, _)| lane == lane_of)
            .expect("its lane");
        let flat = doc.flat();
        let transition = flat
            .iter()
            .find(|clip| clip.kind == ClipKind::Transition)
            .expect("flattened");
        assert_eq!(transition.track, lane);
        assert!((transition.start - 3.0).abs() < 1e-9 && (transition.duration - 0.8).abs() < 1e-9);
        let spec = transition.transition.as_ref().expect("its package");
        assert_eq!(spec.kind, "concat.push");
        assert!((spec.duration - 0.8).abs() < 1e-9);
        assert!(!transition.hidden && transition.muted);
    }

    fn spec(kind: &str, duration: f64) -> Option<TransitionSpec> {
        Some(TransitionSpec {
            kind: kind.to_owned(),
            duration,
            params: BTreeMap::new(),
        })
    }

    /// The monitor draws a wipe and a fade to black as the export does:
    /// halfway through a wipe one picture on one side and the other on the
    /// other - which side is the package's - and black at the fade's cut.
    /// It used to show a dissolve for the wipe and nothing at all for the
    /// fade, whose filters counted decoded frames the monitor's pooled
    /// seeks never had. The old names reach the packages as aliases.
    #[test]
    fn the_monitor_draws_wipes_and_fades_as_the_export_does() {
        use concat_core::frame::Frame;
        use concat_media::{EncodeOptions, Encoder, FrameSink};

        let (width, height) = (64_u32, 36_u32);
        let solid = |name: &str, colour: [u8; 3]| -> Option<String> {
            let path = std::env::temp_dir()
                .join(format!("concat-preview-{name}-{}.mp4", std::process::id()));
            let mut encoder = Encoder::create(
                &path,
                width,
                height,
                FrameRate::THIRTY,
                &EncodeOptions {
                    crf: 12,
                    ..EncodeOptions::default()
                },
            )
            .ok()?;
            let mut frame = Frame::black(width, height);
            frame.fill([colour[0], colour[1], colour[2], 255]);
            for _ in 0..90 {
                encoder.write_frame(&frame).expect("writes");
            }
            encoder.finish().expect("finishes");
            Some(path.to_string_lossy().into_owned())
        };
        let (Some(red), Some(blue)) = (solid("red", [220, 30, 30]), solid("blue", [30, 30, 220]))
        else {
            return; // no ffmpeg here
        };
        let pool = concat_media::ReaderPool::new(16 * 1024 * 1024, 2);
        let look = |kind: &str, time: f64, x: f64| -> [u8; 3] {
            let mut first = clip("video", 0, 0.0, 2.0, 0.0);
            first.path = red.clone();
            let mut second = clip("video", 0, 2.0, 1.0, 1.0);
            second.path = blue.clone();
            second.transition = spec(kind, 1.0);
            for one in [&mut first, &mut second] {
                one.media_width = Some(width);
                one.media_height = Some(height);
            }
            let request = PreviewFrameRequest {
                canvas: [0, 0, 0, 255],
                time,
                width,
                height,
                rate_num: 30,
                rate_den: 1,
                clips: vec![first, second],
                color_space: crate::ColorSpace::Sdr,
            };
            let bytes = preview_frame(&pool, &request).expect("previews");
            let (px, py) = ((f64::from(width) * x) as u32, height / 2);
            let i = ((py * width + px) * 4) as usize;
            [bytes[i], bytes[i + 1], bytes[i + 2]]
        };
        let near = |got: [u8; 3], want: [u8; 3]| {
            got.iter()
                .zip(want)
                .all(|(got, want)| (i16::from(*got) - i16::from(want)).abs() <= 40)
        };
        let (red_px, blue_px) = ([220, 30, 30], [30, 30, 220]);
        for kind in ["wipe-left", "wipe-right"] {
            let (left, right) = (look(kind, 2.0, 0.1), look(kind, 2.0, 0.9));
            let one_or_other = |got: [u8; 3]| near(got, red_px) || near(got, blue_px);
            assert!(
                one_or_other(left) && one_or_other(right),
                "{kind} halfway: each side is one picture, not a mix: {left:?} {right:?}"
            );
            assert!(
                near(left, red_px) != near(right, red_px),
                "{kind} halfway: the two sides are the two pictures: {left:?} {right:?}"
            );
        }
        let got = look("fade-black", 2.0, 0.5);
        assert!(
            near(got, [0, 0, 0]),
            "fade-black at its cut: the monitor shows {got:?}, not black"
        );
        let _ = std::fs::remove_file(&red);
        let _ = std::fs::remove_file(&blue);
    }

    /// The chain as it was met in an edit: three clips with a transition at
    /// each cut and a logo on the track above. The third clip shared the
    /// logo's lane, so the monitor and the export drew one or the other for
    /// the whole clip, whichever was placed last, and the clip was black
    /// under the logo. Both draw now, whatever order the clips come in.
    /// Skips without FFmpeg or a GPU.
    #[test]
    fn a_logo_over_a_chain_of_transitions_and_the_clips_beneath_it_all_draw() {
        use concat_core::frame::Frame;
        use concat_media::{EncodeOptions, Encoder, FrameSink};

        let (width, height) = (64_u32, 64_u32);
        let solid = |name: &str, colour: [u8; 3]| -> Option<String> {
            let path = std::env::temp_dir()
                .join(format!("concat-chain-{name}-{}.mp4", std::process::id()));
            let mut encoder = Encoder::create(
                &path,
                width,
                height,
                FrameRate::THIRTY,
                &EncodeOptions {
                    crf: 12,
                    ..EncodeOptions::default()
                },
            )
            .ok()?;
            let mut frame = Frame::black(width, height);
            frame.fill([colour[0], colour[1], colour[2], 255]);
            for _ in 0..90 {
                encoder.write_frame(&frame).expect("writes");
            }
            encoder.finish().expect("finishes");
            Some(path.to_string_lossy().into_owned())
        };
        let colours = [
            ("red", [220, 30, 30]),
            ("green", [30, 200, 30]),
            ("blue", [30, 30, 220]),
            ("white", [235, 235, 235]),
        ];
        let paths: Vec<String> = colours
            .iter()
            .filter_map(|(name, colour)| solid(name, *colour))
            .collect();
        let cleanup = || {
            for path in &paths {
                let _ = std::fs::remove_file(path);
            }
        };
        if paths.len() < colours.len() || WgpuCompositor::new().is_none() {
            cleanup();
            return; // no ffmpeg or no renderer here
        }

        let footage = |n: usize, track: usize, start: f64, source_start: f64| {
            let mut one = clip("video", track, start, 2.0, source_start);
            one.path = paths[n].clone();
            one.media_width = Some(width);
            one.media_height = Some(height);
            one.media_duration = Some(3.0);
            one
        };
        let mut chain = vec![
            footage(0, 0, 0.0, 0.5),
            footage(1, 0, 2.0, 0.5),
            footage(2, 0, 4.0, 0.5),
        ];
        chain[1].transition = spec("concat.dissolve", 0.5);
        chain[2].transition = spec("concat.whip-pan", 0.5);
        // A logo a quarter of the frame across, in the bottom right corner,
        // over all three clips.
        let mut logo = footage(3, 1, 0.0, 0.0);
        logo.duration = 6.0;
        logo.scale = 0.25;
        logo.offset_x = 0.375;
        logo.offset_y = 0.375;

        let pool = concat_media::ReaderPool::new(16 * 1024 * 1024, 2);
        let pixel = |clips: &[ExportClip], time: f64, x: u32, y: u32| -> [u8; 3] {
            let request = PreviewFrameRequest {
                canvas: [0, 0, 0, 255],
                time,
                width,
                height,
                rate_num: 30,
                rate_den: 1,
                clips: clips.to_vec(),
                color_space: crate::ColorSpace::Sdr,
            };
            let bytes = preview_frame(&pool, &request).expect("previews");
            let i = ((y * width + x) * 4) as usize;
            [bytes[i], bytes[i + 1], bytes[i + 2]]
        };
        let near = |got: [u8; 3], want: [u8; 3]| {
            got.iter()
                .zip(want)
                .all(|(got, want)| (i16::from(*got) - i16::from(want)).abs() <= 40)
        };
        // On one shared lane, the logo placed after the chain hid the third
        // clip and the logo placed before it was hidden by the third clip.
        for logo_first in [false, true] {
            let mut clips = chain.clone();
            if logo_first {
                clips.insert(0, logo.clone());
            } else {
                clips.push(logo.clone());
            }
            for (time, want) in [
                (1.0, [220, 30, 30]),
                (3.0, [30, 200, 30]),
                (5.0, [30, 30, 220]),
            ] {
                let centre = pixel(&clips, time, width / 2, height / 2);
                assert!(
                    near(centre, want),
                    "logo first: {logo_first}; at {time}s the clip shows {centre:?}, not {want:?}"
                );
                let corner = pixel(&clips, time, width - 8, height - 8);
                assert!(
                    near(corner, [235, 235, 235]),
                    "logo first: {logo_first}; at {time}s the logo shows {corner:?}"
                );
            }
        }
        cleanup();
    }

    /// The monitor draws a crop and a flip as the export does: the crop in
    /// the source's own terms, then the mirror, the kept part fitted and
    /// centred with bars around it. The monitor reads an untreated frame
    /// at its decoded level and leaves the fit, crop and flip to the frame
    /// plan, so this is what holds the two paths to one picture.
    #[test]
    fn the_monitor_crops_and_flips_as_the_export_does() {
        use concat_core::frame::Frame;
        use concat_media::{EncodeOptions, Encoder, FrameSink};

        let (width, height) = (128_u32, 72_u32);
        let path = std::env::temp_dir().join(format!(
            "concat-preview-geometry-{}.mp4",
            std::process::id()
        ));
        let Ok(mut encoder) = Encoder::create(
            &path,
            width,
            height,
            FrameRate::THIRTY,
            &EncodeOptions {
                crf: 12,
                ..EncodeOptions::default()
            },
        ) else {
            return; // no ffmpeg here
        };
        // Top left red, top right green, bottom left blue, bottom right
        // yellow.
        let colours = [[220, 30, 30], [30, 200, 30], [30, 30, 220], [230, 220, 30]];
        let mut frame = Frame::black(width, height);
        for y in 0..height {
            for x in 0..width {
                let [r, g, b] =
                    colours[usize::from(y >= height / 2) * 2 + usize::from(x >= width / 2)];
                let at = ((y * width + x) * 4) as usize;
                frame.pixels_mut()[at..at + 4].copy_from_slice(&[r, g, b, 255]);
            }
        }
        for _ in 0..30 {
            encoder.write_frame(&frame).expect("writes");
        }
        encoder.finish().expect("finishes");

        let mut request_clip = clip("video", 0, 0.0, 1.0, 0.0);
        request_clip.path = path.to_string_lossy().into_owned();
        request_clip.media_width = Some(width);
        request_clip.media_height = Some(height);
        request_clip.crop = Some([0.0, 0.5, 0.0, 0.0]);
        request_clip.flip_h = true;
        let request = PreviewFrameRequest {
            canvas: [0, 0, 0, 255],
            time: 0.5,
            width,
            height,
            rate_num: 30,
            rate_den: 1,
            clips: vec![request_clip],
            color_space: crate::ColorSpace::Sdr,
        };
        let pool = concat_media::ReaderPool::new(16 * 1024 * 1024, 2);
        let bytes = preview_frame(&pool, &request).expect("previews");
        let _ = std::fs::remove_file(&path);
        let at = |x: f64, y: f64| {
            let (px, py) = (
                (f64::from(width) * x) as u32,
                (f64::from(height) * y) as u32,
            );
            let i = ((py * width + px) * 4) as usize;
            [bytes[i], bytes[i + 1], bytes[i + 2]]
        };
        let near = |got: [u8; 3], want: [u8; 3]| {
            got.iter()
                .zip(want)
                .all(|(got, want)| (i16::from(*got) - i16::from(want)).abs() <= 40)
        };
        // The bottom half kept, mirrored: yellow on the left, blue on the
        // right, black bars above and below.
        for ((x, y), want) in [
            ((0.25, 0.5), colours[3]),
            ((0.75, 0.5), colours[2]),
            ((0.5, 0.05), [0, 0, 0]),
            ((0.5, 0.95), [0, 0, 0]),
        ] {
            let got = at(x, y);
            assert!(
                near(got, want),
                "at ({x}, {y}) the monitor shows {got:?}, not {want:?}"
            );
        }
    }

    /// End to end against a real FFmpeg: the paused monitor's frame must show
    /// the footage, not an empty composite. Skips silently without FFmpeg.
    #[test]
    fn preview_frame_shows_the_footage_not_black() {
        use concat_core::frame::Frame;
        use concat_media::{EncodeOptions, Encoder, FrameSink};

        let path = std::env::temp_dir().join("concat-preview-test.mp4");
        let Ok(mut encoder) =
            Encoder::create(&path, 64, 64, FrameRate::THIRTY, &EncodeOptions::default())
        else {
            return; // no ffmpeg here
        };
        for _ in 0..30 {
            let mut frame = Frame::black(64, 64);
            frame.fill([200, 30, 30, 255]);
            encoder.write_frame(&frame).expect("writes");
        }
        encoder.finish().expect("finishes");

        let mut request_clip = clip("video", 0, 0.0, 1.0, 0.0);
        request_clip.path = path.to_string_lossy().into_owned();
        request_clip.media_width = Some(64);
        request_clip.media_height = Some(64);
        let request = PreviewFrameRequest {
            canvas: [0, 0, 0, 255],
            time: 0.5,
            width: 64,
            height: 64,
            rate_num: 30,
            rate_den: 1,
            clips: vec![request_clip],
            color_space: crate::ColorSpace::Sdr,
        };

        let pool = concat_media::ReaderPool::new(16 * 1024 * 1024, 2);
        let bytes = preview_frame(&pool, &request).expect("previews");
        assert_eq!(bytes.len(), 64 * 64 * 4);
        let centre = (32 * 64 + 32) * 4;
        assert!(
            bytes[centre] > 120 && bytes[centre + 1] < 90,
            "centre pixel should be red-ish, got {:?}",
            &bytes[centre..centre + 4],
        );

        // A clip trimmed past its media's end: the paused monitor at that
        // time must show the last real frame, not a black composite and not
        // an error.
        let mut outliving = clip("video", 0, 0.0, 3.0, 0.0);
        outliving.path = path.to_string_lossy().into_owned();
        let late = PreviewFrameRequest {
            canvas: [0, 0, 0, 255],
            time: 2.5,
            width: 64,
            height: 64,
            rate_num: 30,
            rate_den: 1,
            clips: vec![outliving],
            color_space: crate::ColorSpace::Sdr,
        };
        let bytes = preview_frame(&pool, &late).expect("previews past the media's end");
        assert!(
            bytes[centre] > 120 && bytes[centre + 1] < 90,
            "past the end should freeze on the last frame, got {:?}",
            &bytes[centre..centre + 4],
        );

        // A clip with an effect: the paused monitor must show the treated
        // pixels, not the raw decode. Red footage through Mono comes back
        // grey.
        let mut effected = clip("video", 0, 0.0, 1.0, 0.0);
        effected.path = path.to_string_lossy().into_owned();
        effected.media_width = Some(64);
        effected.media_height = Some(64);
        effected.effects = vec![AppliedFilter::new("concat.mono")];
        let filtered = PreviewFrameRequest {
            canvas: [0, 0, 0, 255],
            time: 0.5,
            width: 64,
            height: 64,
            rate_num: 30,
            rate_den: 1,
            clips: vec![effected],
            color_space: crate::ColorSpace::Sdr,
        };
        let bytes = preview_frame(&pool, &filtered).expect("previews with an effect");
        assert!(
            bytes[centre] < 200 && bytes[centre].abs_diff(bytes[centre + 1]) < 16,
            "the effect must be drawn into the paused frame, got {:?}",
            &bytes[centre..centre + 4],
        );

        let _ = std::fs::remove_file(&path);
    }

    /// A fresh adjustment layer - the colour panel's package at its
    /// defaults, laid over the footage through the command the library
    /// uses - leaves the picture exactly as it was, on the monitor's plan
    /// and through the export's compositing alike; graded, it changes the
    /// picture and the two still agree (#249). Skips without FFmpeg or a
    /// GPU.
    #[test]
    fn a_fresh_adjustment_layer_changes_nothing_on_the_monitor_or_in_the_export() {
        use crate::test_doc::{Doc, at, long, video};
        use concat_core::frame::Frame;
        use concat_doc::commands::{Command, ItemPatch};
        use concat_media::{EncodeOptions, Encoder, FrameSink};

        let (width, height) = (64_u32, 64_u32);
        let path = std::env::temp_dir().join(format!(
            "concat-adjustment-layer-{}.mp4",
            std::process::id()
        ));
        let Ok(mut encoder) = Encoder::create(
            &path,
            width,
            height,
            FrameRate::THIRTY,
            &EncodeOptions {
                crf: 12,
                ..EncodeOptions::default()
            },
        ) else {
            return; // no ffmpeg here
        };
        // Something in every channel at every level, so a grade that moved
        // any of them would show.
        let mut picture = Frame::black(width, height);
        for y in 0..height {
            for x in 0..width {
                picture.set_pixel(x, y, [(x * 4) as u8, (y * 4) as u8, 150, 255]);
            }
        }
        for _ in 0..60 {
            encoder.write_frame(&picture).expect("writes");
        }
        encoder.finish().expect("finishes");
        let Some(mut gpu) = WgpuCompositor::new() else {
            let _ = std::fs::remove_file(&path);
            return; // no renderer here
        };

        let mut doc = Doc::new();
        let media = doc.media(video(&path.to_string_lossy(), 2.0, (width, height), false));
        doc.apply(Command::AddClip {
            media,
            lane: doc.main_lane(),
            start: at(0.0),
            ripple: false,
        });
        let plain = doc.flat();
        let layer_id = doc.item(Command::AddLayerClip {
            start: at(0.0),
            len: Some(long(2.0)),
            package: "concat.adjust".into(),
            name: "Adjustment".into(),
            sound: false,
            lane: None,
        });
        let fresh = doc.flat();
        assert!(
            fresh
                .iter()
                .any(|clip| clip.kind == ClipKind::Layer && clip.track > 0),
            "the layer is over the footage"
        );

        let pool = concat_media::ReaderPool::new(16 * 1024 * 1024, 2);
        let request = |clips: Vec<ExportClip>| PreviewFrameRequest {
            canvas: [0, 0, 0, 255],
            time: 1.0,
            width,
            height,
            rate_num: 30,
            rate_den: 1,
            clips,
            color_space: crate::ColorSpace::Sdr,
        };
        // The window draws the plan with every live treatment folded in;
        // the export draws through `composite_treated`.
        let mut both = |clips: Vec<ExportClip>| -> (Frame, Frame) {
            let sources = preview_sources(&pool, &request(clips)).expect("previews");
            let monitor = gpu.render(sources.plan());
            let export = sources.composite(&mut gpu);
            (monitor, export)
        };
        let furthest = |a: &Frame, b: &Frame| -> u8 {
            a.pixels()
                .iter()
                .zip(b.pixels())
                .map(|(a, b)| a.abs_diff(*b))
                .max()
                .unwrap_or(0)
        };

        let (before, before_export) = both(plain);
        assert_eq!(furthest(&before, &before_export), 0, "untreated");
        let (monitor, export) = both(fresh);
        assert!(
            furthest(&before, &monitor) <= 1,
            "a fresh adjustment layer moved the monitor's picture by {}",
            furthest(&before, &monitor)
        );
        assert!(
            furthest(&before, &export) <= 1,
            "a fresh adjustment layer moved the exported picture by {}",
            furthest(&before, &export)
        );

        // A stop up: the picture changes, the same on both.
        let mut effects: Vec<concat_doc::model::Effect> = doc
            .0
            .items
            .get(layer_id)
            .expect("the layer")
            .effects
            .iter()
            .filter_map(concat_doc::model::Entry::known)
            .cloned()
            .collect();
        if effects.is_empty() {
            effects.push(concat_doc::model::Effect::new(
                concat_doc::commands::placeholder(),
                "concat.adjust",
            ));
        }
        effects[0].params.insert(
            "exposure".into(),
            concat_doc::model::Param::fixed(Some(1.0)),
        );
        doc.apply(Command::UpdateClip {
            item: layer_id,
            patch: ItemPatch {
                effects: Some(effects),
                ..ItemPatch::default()
            },
        });
        let (monitor, export) = both(doc.flat());
        eprintln!(
            "a stop up moves the picture by {} at most; monitor and export differ by {}",
            furthest(&before, &monitor),
            furthest(&monitor, &export)
        );
        assert!(
            furthest(&before, &monitor) > 20,
            "a stop up must show on the monitor"
        );
        assert!(
            furthest(&monitor, &export) <= 1,
            "the monitor and the export disagree by {}",
            furthest(&monitor, &export)
        );
        let _ = std::fs::remove_file(&path);
    }

    /// A still keeps its own shape on the monitor: a portrait photograph
    /// in a square frame stands in the middle with the stage either side
    /// of it, not stretched across the frame (#229). Skips without FFmpeg.
    #[test]
    fn a_still_keeps_its_shape_on_the_monitor() {
        use concat_core::frame::Frame;

        let path = std::env::temp_dir().join("concat-preview-still-test.jpg");
        let mut tall = Frame::black(32, 64);
        tall.fill([200, 30, 30, 255]);
        let Ok(bytes) = concat_media::jpeg(&tall, 90) else {
            return; // no ffmpeg here
        };
        std::fs::write(&path, bytes).expect("writes the still");

        let mut still = clip("image", 0, 0.0, 1.0, 0.0);
        still.path = path.to_string_lossy().into_owned();
        still.media_width = Some(32);
        still.media_height = Some(64);
        let request = PreviewFrameRequest {
            canvas: [0, 0, 0, 255],
            time: 0.5,
            width: 64,
            height: 64,
            rate_num: 30,
            rate_den: 1,
            clips: vec![still],
            color_space: crate::ColorSpace::Sdr,
        };

        let pool = concat_media::ReaderPool::new(16 * 1024 * 1024, 2);
        let bytes = preview_frame(&pool, &request).expect("previews a still");
        assert_eq!(bytes.len(), 64 * 64 * 4);
        let at = |x: usize, y: usize| {
            let index = (y * 64 + x) * 4;
            [bytes[index], bytes[index + 1], bytes[index + 2]]
        };
        let centre = at(32, 32);
        assert!(
            centre[0] > 120 && centre[1] < 90,
            "the still is drawn in the middle, got {centre:?}"
        );
        for x in [2, 61] {
            let edge = at(x, 32);
            assert!(
                edge[0] < 90,
                "the stage shows either side of a portrait still, got {edge:?} at x={x}"
            );
        }
        let _ = std::fs::remove_file(&path);
    }

    /// An export told to stop ends as a cancel, and one that fails ends as
    /// a failure whatever its words say: a folder named `cancelled` in the
    /// path it names does not make it one.
    #[test]
    fn an_export_tells_its_cancel_from_a_failure_under_a_folder_named_cancelled() {
        use concat_core::frame::Frame;
        use concat_media::{EncodeOptions, Encoder, FrameSink};

        let root = std::env::temp_dir().join(format!(
            "concat-export-halt-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |since| since.as_nanos())
        ));
        let folder = root.join("cancelled");
        std::fs::create_dir_all(&folder).expect("a temp dir");
        let source = folder.join("source.mp4");
        let Ok(mut encoder) = Encoder::create(
            &source,
            64,
            64,
            FrameRate::THIRTY,
            &EncodeOptions::default(),
        ) else {
            return; // no ffmpeg here
        };
        for _ in 0..6 {
            encoder.write_frame(&Frame::black(64, 64)).expect("writes");
        }
        encoder.finish().expect("finishes");

        let mut footage = clip("video", 0, 0.0, 0.2, 0.0);
        footage.path = source.to_string_lossy().into_owned();
        footage.media_width = Some(64);
        footage.media_height = Some(64);
        let request = |codec: VideoCodec, output: &Path| ExportRequest {
            canvas: [0, 0, 0, 255],
            output: output.to_string_lossy().into_owned(),
            width: 64,
            height: 64,
            rate_num: 30,
            rate_den: 1,
            crf: 30,
            preset: "ultrafast".into(),
            codec,
            ten_bit: false,
            rate_mode: RateMode::Vbr,
            bitrate_kbps: 0,
            color_range: concat_media::ColorRange::Limited,
            color_space: ColorSpace::Sdr,
            hdr: false,
            effect_time_offset: 0.0,
            clips: vec![footage.clone()],
            resume: None,
        };
        let render = |request: &ExportRequest, stop: bool| {
            let cancel = AtomicBool::new(stop);
            let mut progress = |_: i64, _: i64, _: &'static str| {};
            let reporter = Reporter {
                progress: &mut progress,
                cancel: &cancel,
            };
            render_on(request, None, reporter)
        };

        // Refused for its name, before a frame is drawn: a failure, with
        // the folder's name in its words.
        let misnamed = folder.join("overlay.mp4");
        let failed = render(&request(VideoCodec::ProRes4444, &misnamed), false)
            .expect_err("an .mp4 is refused");
        assert!(!failed.is_cancelled(), "{failed}");
        assert!(
            failed
                .failure()
                .is_some_and(|message| message.contains("cancelled")),
            "the failure names the file, folder and all: {failed}"
        );

        // Told to stop before its first frame: a cancel, and no file. A
        // machine with nothing to draw on fails before the flag is looked
        // at, and that is a failure.
        let output = folder.join("out.mp4");
        let stopped = render(&request(VideoCodec::H264, &output), true);
        if stopped != Err(Halt::Failed(NO_RENDERER.to_owned())) {
            assert_eq!(stopped, Err(Halt::Cancelled));
        }
        assert!(!output.exists(), "a stopped export leaves no file");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The folder the file goes in is made by the export: a phone's
    /// Movies folder does not exist until the first export (#280).
    #[test]
    fn an_export_makes_the_folder_it_writes_into() {
        use concat_core::frame::Frame;
        use concat_media::{EncodeOptions, Encoder, FrameSink};

        let root = std::env::temp_dir().join(format!(
            "concat-export-folder-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |since| since.as_nanos())
        ));
        let source = std::env::temp_dir().join("concat-export-folder-source.mp4");
        let Ok(mut encoder) = Encoder::create(
            &source,
            64,
            64,
            FrameRate::THIRTY,
            &EncodeOptions::default(),
        ) else {
            return; // no ffmpeg here
        };
        for _ in 0..6 {
            encoder.write_frame(&Frame::black(64, 64)).expect("writes");
        }
        encoder.finish().expect("finishes");

        let mut footage = clip("video", 0, 0.0, 0.2, 0.0);
        footage.path = source.to_string_lossy().into_owned();
        footage.media_width = Some(64);
        footage.media_height = Some(64);
        let nested = root.join("Movies").join("Concat");
        let request = ExportRequest {
            canvas: [0, 0, 0, 255],
            output: nested.join("out.mp4").to_string_lossy().into_owned(),
            width: 64,
            height: 64,
            rate_num: 30,
            rate_den: 1,
            crf: 30,
            preset: "ultrafast".into(),
            codec: VideoCodec::H264,
            ten_bit: false,
            rate_mode: RateMode::Vbr,
            bitrate_kbps: 0,
            color_range: concat_media::ColorRange::Limited,
            color_space: ColorSpace::Sdr,
            hdr: false,
            clips: vec![footage],
            effect_time_offset: 0.0,
            resume: None,
        };
        assert!(!nested.exists());
        let cancel = AtomicBool::new(false);
        let mut progress = |_: i64, _: i64, _: &'static str| {};
        let reporter = Reporter {
            progress: &mut progress,
            cancel: &cancel,
        };
        // Whether or not this machine can draw the frames, the folder is
        // there before the first one is asked for.
        let result = render_on(&request, None, reporter);
        assert!(nested.is_dir(), "the export makes its folder: {result:?}");
        if result.is_ok() {
            assert!(nested.join("out.mp4").is_file());
        }
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_file(&source);
    }

    /// A wide clip scaled up on a tall frame keeps the detail its file has
    /// (#989): 2-pixel stripes on a 384-wide source, fitted 108 wide and
    /// scaled back to one to one, come out as stripes, not the grey they
    /// become when the picture is decoded at its fitted size and blown up.
    #[test]
    fn a_clip_scaled_up_keeps_its_files_detail() {
        use concat_core::frame::Frame;
        use concat_media::{EncodeOptions, Encoder, FrameSink};

        let dir = std::env::temp_dir().join(format!(
            "concat-export-scaled-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |since| since.as_nanos())
        ));
        std::fs::create_dir_all(&dir).expect("a folder");
        let source = dir.join("stripes.mp4");
        let options = EncodeOptions {
            crf: 4,
            ..EncodeOptions::default()
        };
        let Ok(mut encoder) = Encoder::create(&source, 384, 216, FrameRate::THIRTY, &options)
        else {
            return; // no ffmpeg here
        };
        let mut pixels = Vec::with_capacity(384 * 216 * 4);
        for _ in 0..216 {
            for x in 0..384u32 {
                let value = if (x / 2) % 2 == 0 { 235 } else { 16 };
                pixels.extend_from_slice(&[value, value, value, 255]);
            }
        }
        let stripes = Frame::from_rgba(384, 216, pixels).expect("a frame");
        for _ in 0..3 {
            encoder.write_frame(&stripes).expect("writes");
        }
        encoder.finish().expect("finishes");

        let mut footage = clip("video", 0, 0.0, 0.1, 0.0);
        footage.path = source.to_string_lossy().into_owned();
        footage.media_width = Some(384);
        footage.media_height = Some(216);
        footage.scale = 384.0 / 108.0;
        let output = dir.join("tall.mp4");
        let request = ExportRequest {
            canvas: [0, 0, 0, 255],
            output: output.to_string_lossy().into_owned(),
            width: 108,
            height: 192,
            rate_num: 30,
            rate_den: 1,
            crf: 4,
            preset: "ultrafast".into(),
            codec: VideoCodec::H264,
            ten_bit: false,
            rate_mode: RateMode::Vbr,
            bitrate_kbps: 0,
            color_range: concat_media::ColorRange::Limited,
            color_space: ColorSpace::Sdr,
            hdr: false,
            effect_time_offset: 0.0,
            clips: vec![footage],
            resume: None,
        };
        let cancel = AtomicBool::new(false);
        let mut progress = |_: i64, _: i64, _: &'static str| {};
        let reporter = Reporter {
            progress: &mut progress,
            cancel: &cancel,
        };
        let Ok(written) = render_on(&request, None, reporter) else {
            let _ = std::fs::remove_dir_all(&dir);
            return; // nothing here draws frames
        };
        let mut decoder = Decoder::open(&written, &DecodeOptions::default()).expect("opens");
        let frame = decoder.next_frame().expect("decodes").expect("a frame");
        let row: Vec<u8> = (10..98)
            .map(|x| frame.pixel(x, 96).expect("a pixel")[0])
            .collect();
        let (low, high) = (row.iter().min().copied(), row.iter().max().copied());
        let _ = std::fs::remove_dir_all(&dir);
        let spread = high.unwrap_or(0) - low.unwrap_or(0);
        assert!(
            spread > 120,
            "the stripes are there, light to dark {spread}: {row:?}"
        );
    }

    /// A compositor that fails a frame - one the device refused, or did not
    /// finish within `DEVICE_WAIT` - does not hang the export or end it:
    /// the frame is drawn again on a fresh device and the file is written
    /// (#297). Lent dead, so its first frame is a failed one.
    #[test]
    fn an_export_goes_on_past_a_failed_frame() {
        use concat_core::frame::Frame;
        use concat_media::{EncodeOptions, Encoder, FrameSink};

        let Some(mut failing) = WgpuCompositor::new() else {
            return; // nothing to draw on here
        };
        // Wider than any GPU makes a texture.
        let mut wide = Frame::transparent(1 << 17, 2);
        wide.fill([255, 255, 255, 255]);
        failing.render(&FramePlan {
            layers: vec![PlannedLayer::picture(
                concat_render::detached_clip(),
                Arc::new(wide),
            )],
            ..FramePlan::empty(16, 16)
        });
        assert!(failing.lost(), "the refused frame failed");

        let dir = std::env::temp_dir().join(format!("concat-export-failed-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let source = dir.join("source.mp4");
        let Ok(mut encoder) = Encoder::create(
            &source,
            64,
            64,
            FrameRate::THIRTY,
            &EncodeOptions::default(),
        ) else {
            return; // no ffmpeg here
        };
        for _ in 0..6 {
            encoder.write_frame(&Frame::black(64, 64)).expect("writes");
        }
        encoder.finish().expect("finishes");
        let mut footage = clip("video", 0, 0.0, 0.2, 0.0);
        footage.path = source.to_string_lossy().into_owned();
        footage.media_width = Some(64);
        footage.media_height = Some(64);
        let output = dir.join("out.mp4");
        let request = ExportRequest {
            canvas: [0, 0, 0, 255],
            output: output.to_string_lossy().into_owned(),
            width: 64,
            height: 64,
            rate_num: 30,
            rate_den: 1,
            crf: 30,
            preset: "ultrafast".into(),
            codec: VideoCodec::H264,
            ten_bit: false,
            rate_mode: RateMode::Vbr,
            bitrate_kbps: 0,
            color_range: concat_media::ColorRange::Limited,
            color_space: ColorSpace::Sdr,
            hdr: false,
            clips: vec![footage],
            effect_time_offset: 0.0,
            resume: None,
        };
        let cancel = AtomicBool::new(false);
        let mut progress = |_: i64, _: i64, _: &'static str| {};
        let reporter = Reporter {
            progress: &mut progress,
            cancel: &cancel,
        };
        let result = render_on(&request, Some(failing), reporter);
        let _ = std::fs::remove_dir_all(&dir);
        result.expect("the export goes on on a fresh device");
    }

    /// An export in an alpha codec writes its own container with its sound
    /// in it - a .mov of ProRes and AAC, a .webm of VP9 and Opus - and one
    /// named for another container is refused before a frame is drawn.
    #[test]
    fn an_alpha_export_writes_its_own_container_with_its_sound() {
        use concat_core::frame::Frame;
        use concat_media::{EncodeOptions, Encoder, FrameSink};

        if WgpuCompositor::new().is_none() {
            eprintln!("nothing to draw on here; skipped");
            return;
        }
        let dir = std::env::temp_dir().join(format!("concat-export-alpha-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let source = dir.join("source.mp4");
        let Ok(mut encoder) = Encoder::create(
            &source,
            64,
            64,
            FrameRate::THIRTY,
            &EncodeOptions::default(),
        ) else {
            return; // no ffmpeg here
        };
        let mut red = Frame::black(64, 64);
        red.fill([200, 40, 40, 255]);
        for _ in 0..15 {
            encoder.write_frame(&red).expect("writes");
        }
        encoder.finish().expect("finishes");
        // Half a second of a 440 Hz tone, 16-bit stereo at 48 kHz.
        let tone = dir.join("tone.wav");
        {
            let samples: Vec<u8> = (0..24_000)
                .flat_map(|index| {
                    let t = f64::from(index) / 48_000.0;
                    let value = (0.5 * (std::f64::consts::TAU * 440.0 * t).sin() * 32767.0) as i16;
                    let [low, high] = value.to_le_bytes();
                    [low, high, low, high]
                })
                .collect();
            let mut bytes = Vec::new();
            bytes.extend_from_slice(b"RIFF");
            bytes.extend_from_slice(&(36 + samples.len() as u32).to_le_bytes());
            bytes.extend_from_slice(b"WAVEfmt ");
            for (value, width) in [
                (16u32, 4),
                (1, 2),
                (2, 2),
                (48_000, 4),
                (192_000, 4),
                (4, 2),
                (16, 2),
            ] {
                bytes.extend_from_slice(&value.to_le_bytes()[..width]);
            }
            bytes.extend_from_slice(b"data");
            bytes.extend_from_slice(&(samples.len() as u32).to_le_bytes());
            bytes.extend_from_slice(&samples);
            std::fs::write(&tone, bytes).expect("writes the tone");
        }

        let mut footage = clip("video", 0, 0.0, 0.5, 0.0);
        footage.path = source.to_string_lossy().into_owned();
        footage.media_width = Some(64);
        footage.media_height = Some(64);
        footage.has_audio = Some(false);
        // Half the frame's size on a clear canvas: the corners are what
        // the file has to keep clear, and the middle the picture (#456).
        footage.scale = 0.5;
        let mut sound = clip("audio", 1, 0.0, 0.5, 0.0);
        sound.path = tone.to_string_lossy().into_owned();
        sound.has_audio = Some(true);
        let request = |codec: VideoCodec, output: &Path| ExportRequest {
            canvas: [0, 0, 0, 0],
            output: output.to_string_lossy().into_owned(),
            width: 64,
            height: 64,
            rate_num: 30,
            rate_den: 1,
            crf: 30,
            preset: "ultrafast".into(),
            codec,
            ten_bit: false,
            rate_mode: RateMode::Vbr,
            bitrate_kbps: 0,
            color_range: concat_media::ColorRange::Limited,
            color_space: ColorSpace::Sdr,
            hdr: false,
            effect_time_offset: 0.0,
            clips: vec![footage.clone(), sound.clone()],
            resume: None,
        };
        let render = |request: &ExportRequest| {
            let cancel = AtomicBool::new(false);
            let mut progress = |_: i64, _: i64, _: &'static str| {};
            let reporter = Reporter {
                progress: &mut progress,
                cancel: &cancel,
            };
            render_on(request, None, reporter)
        };

        for (codec, picture, heard) in [
            (VideoCodec::ProRes4444, "prores", "aac"),
            (VideoCodec::Vp9Alpha, "vp9", "opus"),
        ] {
            if !codec.available() {
                eprintln!("{} not in the linked FFmpeg; skipped", codec.label());
                continue;
            }
            let misnamed = dir.join("overlay.mp4");
            let error = render(&request(codec, &misnamed)).expect_err("an .mp4 is refused");
            assert!(
                error
                    .failure()
                    .is_some_and(|message| message.contains(codec.container())),
                "{error}"
            );
            assert!(!misnamed.exists());

            let output = dir.join(format!("overlay.{}", codec.container()));
            let written = render(&request(codec, &output))
                .unwrap_or_else(|error| panic!("{}: {error}", codec.label()));
            assert_eq!(Path::new(&written), output);
            let info = concat_media::probe(&output).expect("probes");
            assert_eq!(info.video.expect("a picture").codec, picture);
            assert_eq!(info.audio.expect("a sound").codec, heard);
            let mut decoder = Decoder::open(&output, &DecodeOptions::default()).expect("opens");
            let frame = decoder.next_frame().expect("decodes").expect("a frame");
            let corner = frame.pixel(2, 2).expect("a pixel");
            let middle = frame.pixel(32, 32).expect("a pixel");
            assert!(
                corner[3] <= 4,
                "{}: the corner is {corner:?}",
                codec.label()
            );
            assert!(
                middle[3] >= 250,
                "{}: the middle is {middle:?}",
                codec.label()
            );
            assert!(
                middle[0].abs_diff(200) <= 12 && middle[1].abs_diff(40) <= 12,
                "{}: the middle is {middle:?}",
                codec.label()
            );
            let leftovers: Vec<_> = std::fs::read_dir(&dir)
                .expect("lists")
                .filter_map(|entry| entry.ok())
                .filter(|entry| entry.file_name().to_string_lossy().contains(".concat-"))
                .collect();
            assert!(leftovers.is_empty(), "scratch files are removed");
        }

        // An .mp4 keeps no alpha, so the clear canvas is laid over black as
        // the frame is drawn: a half-faded picture comes out half way to
        // black, not at its full colour with the alpha dropped after.
        let mut faded = footage.clone();
        faded.opacity = 0.5;
        let output = dir.join("flat.mp4");
        render(&ExportRequest {
            clips: vec![faded],
            ..request(VideoCodec::H264, &output)
        })
        .expect("an .mp4 of a clear canvas renders");
        let mut decoder = Decoder::open(&output, &DecodeOptions::default()).expect("opens");
        let frame = decoder.next_frame().expect("decodes").expect("a frame");
        let middle = frame.pixel(32, 32).expect("a pixel");
        assert!((130..=170).contains(&middle[0]), "the middle is {middle:?}");
        let corner = frame.pixel(2, 2).expect("a pixel");
        assert!(
            corner[0] <= 8 && corner[3] == 255,
            "the corner is {corner:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A preview drawn on the CPU, its device gone, is the frame where
    /// nothing was left out of it; where something was, the API's preview
    /// is an error saying so and the window's is the picture without it.
    #[test]
    fn a_preview_the_cpu_cannot_draw_whole_is_an_error_for_the_api() {
        let mut ladder = concat_render::Ladder::cpu_only();
        let mut white = concat_core::frame::Frame::transparent(8, 8);
        white.fill([255, 255, 255, 255]);
        let plain = FramePlan {
            layers: vec![PlannedLayer::picture(
                concat_render::detached_clip(),
                Arc::new(white),
            )],
            ..FramePlan::empty(8, 8)
        };
        let frame = drawn_on(&mut ladder, true, |c| c.render(&plain)).expect("the whole frame");
        assert_eq!(frame.pixel(4, 4), Some([255, 255, 255, 255]), "not black");
        let hdr = FramePlan {
            output: Signal::Pq,
            ..plain
        };
        let error = drawn_on(&mut ladder, true, |c| c.render(&hdr)).expect_err("not the frame");
        assert!(error.contains("CPU"), "{error}");
        assert!(drawn_on(&mut ladder, false, |c| c.render(&hdr)).is_ok());
    }

    /// The compositor `drawer` holds, where it is the GPU's.
    fn on_gpu(drawer: Drawer) -> WgpuCompositor {
        match drawer {
            Drawer::Gpu(gpu) => *gpu,
            Drawer::Cpu(_) => panic!("drawing on the CPU, not on a device"),
        }
    }

    /// A device that dies under an export is replaced: first by a fresh
    /// one on the GPU, then by the software adapter; after the third death
    /// no device is asked for again, and the CPU draws the rest.
    #[test]
    fn an_export_goes_on_on_the_cpu_after_enough_device_losses() {
        let Some(dead) = WgpuCompositor::new() else {
            eprintln!("no adapter here; skipped");
            return;
        };
        assert!(
            matches!(
                recovered(
                    DEVICE_LOSSES,
                    Delivery {
                        hdr: false,
                        deep_sdr: false
                    },
                    dead,
                    false
                ),
                Drawer::Cpu(_)
            ),
            "a third loss goes on on the CPU"
        );
        let dead = WgpuCompositor::new().expect("it opened a moment ago");
        let fresh = on_gpu(recovered(
            1,
            Delivery {
                hdr: true,
                deep_sdr: false,
            },
            dead,
            false,
        ));
        assert!(!fresh.lost(), "a machine that draws opens another device");
    }

    /// An export whose device dies and where no other opens - a machine
    /// whose one adapter hands back the dead device - finishes on the CPU
    /// when the CPU draws its frames whole, every frame the clip's picture
    /// and not black. One with an effect the CPU cannot draw stops with an
    /// error that says so, rather than write the frames without it.
    #[test]
    fn an_export_finishes_on_the_cpu_only_where_the_cpu_draws_it_whole() {
        use concat_core::frame::Frame;
        use concat_media::{EncodeOptions, Encoder, FrameSink};

        let Some(dead) = WgpuCompositor::new() else {
            eprintln!("no adapter here; skipped");
            return;
        };
        let dir = std::env::temp_dir().join(format!("concat-export-cpu-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let source = dir.join("source.mp4");
        let Ok(mut encoder) = Encoder::create(
            &source,
            64,
            64,
            FrameRate::THIRTY,
            &EncodeOptions::default(),
        ) else {
            return; // no ffmpeg here
        };
        let mut red = Frame::black(64, 64);
        red.fill([200, 40, 40, 255]);
        for _ in 0..6 {
            encoder.write_frame(&red).expect("writes");
        }
        encoder.finish().expect("finishes");
        let mut footage = clip("video", 0, 0.0, 0.2, 0.0);
        footage.path = source.to_string_lossy().into_owned();
        footage.media_width = Some(64);
        footage.media_height = Some(64);
        footage.has_audio = Some(false);
        let request = |clip: ExportClip, output: &Path| ExportRequest {
            canvas: [0, 0, 0, 255],
            output: output.to_string_lossy().into_owned(),
            width: 64,
            height: 64,
            rate_num: 30,
            rate_den: 1,
            crf: 18,
            preset: "ultrafast".into(),
            codec: VideoCodec::H264,
            ten_bit: false,
            rate_mode: RateMode::Vbr,
            bitrate_kbps: 0,
            color_range: concat_media::ColorRange::Limited,
            color_space: ColorSpace::Sdr,
            hdr: false,
            effect_time_offset: 0.0,
            clips: vec![clip],
            resume: None,
        };
        let render = |request: &ExportRequest, lent: WgpuCompositor| {
            let cancel = AtomicBool::new(false);
            let mut progress = |_: i64, _: i64, _: &'static str| {};
            let reporter = Reporter {
                progress: &mut progress,
                cancel: &cancel,
            };
            render_on(request, Some(lent), reporter)
        };
        NO_DEVICE_OPENS.set(true);

        // Lent dead, so its first frame is a failed one.
        dead.lose_device();
        let output = dir.join("plain.mp4");
        let written = render(&request(footage.clone(), &output), dead);
        let written = written.expect("the CPU draws a plain cut to the end");
        let mut decoder = Decoder::open(&written, &DecodeOptions::default()).expect("opens");
        let mut frames = 0;
        while let Some(frame) = decoder.next_frame().expect("decodes") {
            let middle = frame.pixel(32, 32).expect("a pixel");
            assert!(
                middle[0].abs_diff(200) <= 12 && middle[1].abs_diff(40) <= 12,
                "frame {frames} is {middle:?}, not the clip's red"
            );
            frames += 1;
        }
        assert_eq!(frames, 6, "every frame written");

        let mut effected = footage;
        effected.effects = vec![AppliedFilter::new("concat.mono")];
        let dead = WgpuCompositor::new().expect("it opened a moment ago");
        dead.lose_device();
        let output = dir.join("effected.mp4");
        let error = render(&request(effected, &output), dead)
            .expect_err("the CPU cannot draw the effect, so the export stops");
        assert!(
            error
                .failure()
                .is_some_and(|message| message.contains("only the GPU draws")),
            "{error}"
        );
        assert!(!output.exists(), "no file of frames without the effect");

        NO_DEVICE_OPENS.set(false);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// On a software adapter a plain frame is drawn by the CPU, faster, and
    /// a frame with an effect by the adapter, which draws the effect: the
    /// plain cut comes out the clip's red, the effected one grey. On a GPU,
    /// and with nothing to draw on, every frame stays where it was.
    #[test]
    fn a_software_adapter_leaves_plain_frames_to_the_cpu_and_draws_the_effects() {
        use concat_core::frame::Frame;
        use concat_media::{EncodeOptions, Encoder, FrameSink};

        let plain = concat_render::FramePlan::empty(32, 18);
        assert!(
            !cpu_draws_instead(None, &plain),
            "nothing to draw in place of"
        );
        if let Some(gpu) = WgpuCompositor::new().filter(|gpu| !gpu.on_software_adapter()) {
            assert!(
                !cpu_draws_instead(Some(&gpu), &plain),
                "a GPU draws its own"
            );
        }
        let Some(slow) = WgpuCompositor::software() else {
            eprintln!("no software adapter here; skipped");
            return;
        };
        assert!(cpu_draws_instead(Some(&slow), &plain));

        let dir = std::env::temp_dir().join(format!("concat-export-warp-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let source = dir.join("source.mp4");
        let Ok(mut encoder) = Encoder::create(
            &source,
            64,
            64,
            FrameRate::THIRTY,
            &EncodeOptions::default(),
        ) else {
            return; // no ffmpeg here
        };
        let mut red = Frame::black(64, 64);
        red.fill([200, 40, 40, 255]);
        for _ in 0..6 {
            encoder.write_frame(&red).expect("writes");
        }
        encoder.finish().expect("finishes");
        let mut footage = clip("video", 0, 0.0, 0.2, 0.0);
        footage.path = source.to_string_lossy().into_owned();
        footage.media_width = Some(64);
        footage.media_height = Some(64);
        footage.has_audio = Some(false);
        let request = |clip: ExportClip, output: &Path| ExportRequest {
            canvas: [0, 0, 0, 255],
            output: output.to_string_lossy().into_owned(),
            width: 64,
            height: 64,
            rate_num: 30,
            rate_den: 1,
            crf: 18,
            preset: "ultrafast".into(),
            codec: VideoCodec::H264,
            ten_bit: false,
            rate_mode: RateMode::Vbr,
            bitrate_kbps: 0,
            color_range: concat_media::ColorRange::Limited,
            color_space: ColorSpace::Sdr,
            hdr: false,
            effect_time_offset: 0.0,
            clips: vec![clip],
            resume: None,
        };
        let middles = |clip: ExportClip, name: &str, lent: WgpuCompositor| {
            let cancel = AtomicBool::new(false);
            let mut progress = |_: i64, _: i64, _: &'static str| {};
            let reporter = Reporter {
                progress: &mut progress,
                cancel: &cancel,
            };
            let output = dir.join(name);
            let written =
                render_on(&request(clip, &output), Some(lent), reporter).expect("exports");
            let mut decoder = Decoder::open(&written, &DecodeOptions::default()).expect("opens");
            let mut middles = Vec::new();
            while let Some(frame) = decoder.next_frame().expect("decodes") {
                middles.push(frame.pixel(32, 32).expect("a pixel"));
            }
            middles
        };

        let drawn = middles(footage.clone(), "plain.mp4", slow.sibling());
        assert_eq!(drawn.len(), 6, "every frame written");
        for (index, middle) in drawn.iter().enumerate() {
            assert!(
                middle[0].abs_diff(200) <= 12 && middle[1].abs_diff(40) <= 12,
                "plain frame {index} is {middle:?}, not the clip's red"
            );
        }

        let mut effected = footage;
        effected.effects = vec![AppliedFilter::new("concat.mono")];
        let drawn = middles(effected, "effected.mp4", slow);
        assert_eq!(drawn.len(), 6, "every frame written");
        for (index, middle) in drawn.iter().enumerate() {
            let spread =
                middle[0].max(middle[1]).max(middle[2]) - middle[0].min(middle[1]).min(middle[2]);
            assert!(
                spread <= 12,
                "effected frame {index} is {middle:?}, not grey"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An export lent the window's device goes on on that device after the
    /// first loss - a sibling of the dead compositor, on the same adapter -
    /// rather than opening another, which on a laptop with two GPUs is the
    /// other chip (audit 2026-10-20, H7). Losses past it go to the software
    /// adapter, lent or not.
    #[test]
    fn a_lent_device_is_drawn_on_again_after_the_first_loss() {
        let Some(window) = WgpuCompositor::new() else {
            eprintln!("no adapter here; skipped");
            return;
        };
        let again = on_gpu(recovered(
            1,
            Delivery {
                hdr: false,
                deep_sdr: false,
            },
            window.sibling(),
            true,
        ));
        assert!(!again.lost(), "a sibling opens on a live device");
        let (was, now) = (window.adapter_info(), again.adapter_info());
        assert_eq!((was.name, was.backend), (now.name, now.backend));
        if WgpuCompositor::software().is_some() {
            let slow = on_gpu(recovered(
                2,
                Delivery {
                    hdr: false,
                    deep_sdr: false,
                },
                window.sibling(),
                true,
            ));
            assert!(slow.on_software_adapter(), "the software adapter opens");
        }
    }

    /// An export the window lent no device draws on the previews' device,
    /// and after that device is lost under it, on the previews' next one:
    /// the dead device let go by the export and by the previews before the
    /// next is asked for, so the process never holds two (#824). The
    /// previews draw on the new one too.
    #[test]
    fn an_unlent_export_and_the_previews_go_on_together_after_a_loss() {
        let Ok(first) = best_compositor() else {
            eprintln!("no adapter here; skipped");
            return;
        };
        first.lose_device();
        let next = on_gpu(recovered(
            1,
            Delivery {
                hdr: false,
                deep_sdr: false,
            },
            first,
            false,
        ));
        assert!(!next.lost(), "the export draws on a live device");
        let plan = concat_render::FramePlan::empty(32, 18);
        assert!(
            headless(true, |compositor| compositor.render(&plan)).is_ok(),
            "the previews draw on the GPU after the loss"
        );
        assert!(
            !previews_on_cpu(),
            "not stepped down to the CPU by one loss"
        );
    }

    /// A slow export still moves: a frame that took over a second is
    /// reported whatever its number, and a fast one every fifteen frames
    /// as before.
    #[test]
    fn a_slow_export_reports_every_second() {
        let quick = std::time::Duration::from_millis(30);
        assert!(progress_due(0, quick));
        assert!(!progress_due(1, quick));
        assert!(progress_due(15, quick));
        assert!(progress_due(1, std::time::Duration::from_millis(1200)));
        assert!(progress_due(7, PROGRESS_INTERVAL));
    }

    /// A phone's chip that stops taking frames part way through an export
    /// sends the export round once more on the CPU's encoder; a second
    /// stall, or any other failure, ends it with words that say what was
    /// tried (#491).
    #[test]
    fn a_stalled_hardware_encoder_is_given_one_more_go_in_software() {
        let stall = |hardware| concat_media::Error::Stalled {
            operation: "encode",
            path: "out.mp4".into(),
            detail: "the encoder took no frame for 10 seconds".to_owned(),
            hardware,
        };
        let mut options = EncodeOptions::default();
        again_in_software(&stall(true), &mut options, 120, 480)
            .expect("the first stall on hardware goes again");
        assert!(options.software_only, "and goes again on the CPU");

        // Once: a stall on the CPU, or anything else, then fails.
        let error = again_in_software(&stall(false), &mut options, 30, 480)
            .expect_err("the CPU stalling too ends the export");
        assert!(error.contains("software encoder"), "{error}");
        assert!(error.contains("took no frame for 10 seconds"), "{error}");
        assert!(options.software_only);
        let error = again_in_software(&stall(true), &mut options, 30, 480)
            .expect_err("never a third pass, whatever the encoder says");
        assert!(error.contains("failed too"), "{error}");

        // A stall on the CPU first, or a failure that is not a stall, is
        // said as it always was.
        let mut cpu_first = EncodeOptions::default();
        assert_eq!(
            again_in_software(&stall(false), &mut cpu_first, 30, 480),
            Err("encode failed for out.mp4: the encoder took no frame for 10 seconds".to_owned())
        );
        let refused = concat_media::Error::Ffi {
            operation: "write packet",
            path: "out.mp4".into(),
            detail: "No space left on device".to_owned(),
        };
        let mut options = EncodeOptions::default();
        assert!(again_in_software(&refused, &mut options, 30, 480).is_err());
        assert!(!cpu_first.software_only && !options.software_only);
    }

    /// Only Linux is told to install a software renderer: a phone has
    /// nothing to install, and Windows and macOS have theirs built in.
    #[test]
    fn the_no_renderer_advice_fits_the_platform() {
        assert_eq!(
            NO_RENDERER.contains("lavapipe"),
            cfg!(target_os = "linux"),
            "{NO_RENDERER}"
        );
        if cfg!(target_os = "android") {
            assert!(NO_RENDERER.contains("GPU could not be used"));
        }
    }

    /// The crop and flips are the frame plan's, drawn before the clip's
    /// effects run over the picture; a clip with neither plans none.
    #[test]
    fn geometry_goes_to_the_plan() {
        let mut clips = [
            clip("video", 0, 0.0, 2.0, 0.0),
            clip("video", 0, 2.0, 2.0, 0.0),
        ];
        clips[0].flip_h = true;
        clips[0].crop = Some([0.25, 0.0, 0.0, 0.5]);
        clips[1].flip_v = true;
        clips[1].effects = vec![AppliedFilter::new("concat.mono")];
        let planned = resolve::planned_geometry(&clips[0]).expect("planned");
        assert!(planned.flip_h && !planned.flip_v);
        assert_eq!(planned.crop, concat_render::Crop::of([0.25, 0.0, 0.0, 0.5]));
        let planned = resolve::planned_geometry(&clips[1]).expect("planned, effects or not");
        assert!(planned.flip_v);

        let untouched = clip("video", 0, 0.0, 2.0, 0.0);
        assert_eq!(resolve::planned_geometry(&untouched), None);
    }

    /// The exported frame count is the timeline's own: the last clip's end,
    /// rounded to the frame grid the way the timeline rounds it. A clip
    /// starting half a frame in and running a further 296 and a half ends
    /// on frame 300, and so does one whose ends both round the other way;
    /// rounding the start and the length apart had them end on 301 and 299.
    #[test]
    fn the_exported_frame_count_is_the_timelines_own() {
        for (label, start, length) in [("half", 3.5, 296.5), ("down", 3.4, 296.4)] {
            let clips = vec![clip("video", 0, start / 30.0, length / 30.0, 0.0)];
            let (end, frames) = timeline_extent(&clips, FrameRate::THIRTY, 0.0);
            assert_eq!(end, Rational::new(300, 30), "{label}");
            assert_eq!(frames, 300, "{label}");
            let plan = preview_plan(&clips, 64, 36, 30, 1, ColorSpace::default(), [0, 0, 0, 255]);
            assert_eq!(
                plan.built.timeline.duration(),
                end,
                "{label}: the timeline's own end"
            );
        }
    }

    /// Two clips that touch touch on the frame grid, wherever between
    /// frames they meet: no frame between them is left black (#756), and
    /// none is drawn by both.
    #[test]
    fn touching_clips_touch_on_the_frame_grid() {
        let rate = FrameRate::THIRTY;
        // Starts and cuts at every tenth of a frame, each rounding its own
        // way.
        for start in 0..10 {
            for cut in 0..10 {
                let start = (3.0 + f64::from(start) / 10.0) / 30.0;
                let at = start + (30.0 + f64::from(cut) / 10.0) / 30.0;
                let clips = [
                    clip("video", 0, start, at - start, 0.0),
                    clip("video", 0, at, 1.0, 0.0),
                ];
                let plan =
                    preview_plan(&clips, 64, 36, 30, 1, ColorSpace::default(), [0, 0, 0, 255]);
                let timeline = &plan.built.timeline;
                let first = (start * 30.0).round() as i64;
                for index in first..timeline.frame_count() {
                    let layers = plan_frame(timeline, rate.time_of_frame(index)).layers.len();
                    assert_eq!(
                        layers, 1,
                        "start {start}, cut {at}: frame {index} has {layers} pictures"
                    );
                }
            }
        }
    }

    /// How fast a plain export runs, and where its time goes: ten seconds
    /// of 1080p30 footage that moves, under a sound, written as the export
    /// sheet writes H.264. Ignored: it takes as long as an export does.
    /// `cargo test -p concat-export --release -- --ignored --nocapture
    /// export_speed`. `CONCAT_SPEED_FOOTAGE` names a file to export in
    /// place of the made-up footage, `CONCAT_SPEED_SIZE` the frame
    /// ("3840x2160"), and `CONCAT_SPEED_CODEC` the codec by its name.
    #[test]
    #[ignore = "a measurement, not a check"]
    fn export_speed() {
        use concat_core::frame::Frame;
        use concat_media::{EncodeOptions, Encoder, FrameSink};

        struct Said;
        impl log::Log for Said {
            fn enabled(&self, metadata: &log::Metadata) -> bool {
                metadata.level() <= log::Level::Info
            }
            fn log(&self, record: &log::Record) {
                if record.target().starts_with("concat") {
                    eprintln!("{}", record.args());
                }
            }
            fn flush(&self) {}
        }
        let _ = log::set_logger(&Said);
        log::set_max_level(log::LevelFilter::Info);

        let (width, height, frames) = (1920_u32, 1080_u32, 300_u32);
        let dir = std::env::temp_dir().join("concat-export-speed");
        let _ = std::fs::create_dir_all(&dir);
        let footage_path = dir.join("footage.mp4");
        if !footage_path.is_file() {
            let mut encoder = Encoder::create(
                &footage_path,
                width,
                height,
                FrameRate::THIRTY,
                &EncodeOptions::default(),
            )
            .expect("an encoder");
            let mut frame = Frame::black(width, height);
            for index in 0..frames {
                // A gradient sliding across, and squares crossing it: motion
                // an encoder has to work for, but not noise.
                for (y, row) in frame
                    .pixels_mut()
                    .chunks_exact_mut(width as usize * 4)
                    .enumerate()
                {
                    for (x, pixel) in row.chunks_exact_mut(4).enumerate() {
                        let (x, y, t) = (x as u32, y as u32, index * 7);
                        let square = ((x + t) / 120 + (y + t / 2) / 120) % 2 == 0;
                        pixel.copy_from_slice(&[
                            ((x + t) % 256) as u8,
                            ((y + t / 3) % 256) as u8,
                            if square { 220 } else { 40 },
                            255,
                        ]);
                    }
                }
                encoder.write_frame(&frame).expect("writes");
            }
            encoder.finish().expect("finishes");
        }
        let sound_path = dir.join("sound.wav");
        if !sound_path.is_file() {
            let rate = 48_000_u32;
            let samples: Vec<i16> = (0..rate * 10 * 2)
                .map(|n| {
                    let t = f64::from(n / 2) / f64::from(rate);
                    ((t * 440.0 * std::f64::consts::TAU).sin() * 8000.0) as i16
                })
                .collect();
            let bytes = samples.len() as u32 * 2;
            let mut wav = Vec::new();
            wav.extend_from_slice(b"RIFF");
            wav.extend_from_slice(&(36 + bytes).to_le_bytes());
            wav.extend_from_slice(b"WAVEfmt ");
            for field in [16_u32, 1 | (2 << 16), rate, rate * 4, 4 | (16 << 16)] {
                wav.extend_from_slice(&field.to_le_bytes());
            }
            wav.extend_from_slice(b"data");
            wav.extend_from_slice(&bytes.to_le_bytes());
            for sample in samples {
                wav.extend_from_slice(&sample.to_le_bytes());
            }
            std::fs::write(&sound_path, wav).expect("writes the sound");
        }

        let footage_path =
            std::env::var_os("CONCAT_SPEED_FOOTAGE").map_or(footage_path, std::path::PathBuf::from);
        let footage = concat_media::probe(&footage_path).expect("footage to read");
        let stream = footage.require_video().expect("a picture");
        let (width, height) = std::env::var("CONCAT_SPEED_SIZE")
            .ok()
            .and_then(|size| {
                let (width, height) = size.split_once('x')?;
                Some((width.parse().ok()?, height.parse().ok()?))
            })
            .unwrap_or((width, height));
        let codec = std::env::var("CONCAT_SPEED_CODEC")
            .ok()
            .and_then(|name| VideoCodec::parse(&name))
            .unwrap_or(VideoCodec::H264);
        // `CONCAT_SPEED_CUTS` cuts the ten seconds into that many clips,
        // each from another place in the footage, so every cut is a seek;
        // `CONCAT_SPEED_LAYERS` stacks that many copies, each smaller and
        // off to the side, so none hides the one under it.
        let count = |name: &str| {
            std::env::var(name)
                .ok()
                .and_then(|count| count.parse::<usize>().ok())
                .unwrap_or(1)
                .max(1)
        };
        let (cuts, stacked) = (count("CONCAT_SPEED_CUTS"), count("CONCAT_SPEED_LAYERS"));
        let length = footage
            .duration
            .map_or(10.0, |duration| duration.as_f64())
            .max(1.0);
        let piece = 10.0 / cuts as f64;
        let mut pictures = Vec::new();
        for layer in 0..stacked {
            for cut in 0..cuts {
                // A stride through the file that never runs on from the
                // last clip's out-point.
                let from = ((cut * 7 + layer * 3) % cuts) as f64 * (length - piece).max(0.0)
                    / cuts.max(2) as f64;
                let mut picture = clip("video", layer + 1, cut as f64 * piece, piece, from);
                picture.path = footage_path.to_string_lossy().into_owned();
                picture.media_width = Some(stream.width);
                picture.media_height = Some(stream.height);
                picture.media_duration = Some(length);
                picture.has_audio = Some(false);
                if layer > 0 {
                    picture.scale = 0.9_f64.powi(layer as i32);
                    picture.offset_x = 0.05 * layer as f64;
                }
                pictures.push(picture);
            }
        }
        let mut sound = clip("audio", 0, 0.0, 10.0, 0.0);
        sound.path = sound_path.to_string_lossy().into_owned();
        sound.media_duration = Some(10.0);
        sound.has_audio = Some(true);
        let request = ExportRequest {
            canvas: [0, 0, 0, 255],
            output: dir.join("out.mp4").to_string_lossy().into_owned(),
            width,
            height,
            rate_num: 30,
            rate_den: 1,
            crf: 23,
            preset: "veryfast".into(),
            codec,
            ten_bit: false,
            rate_mode: RateMode::Average,
            bitrate_kbps: 16_000 * (width * height / (1920 * 1080)).max(1),
            color_range: concat_media::ColorRange::Limited,
            color_space: ColorSpace::Sdr,
            hdr: false,
            effect_time_offset: 0.0,
            clips: pictures.into_iter().chain([sound]).collect(),
            resume: None,
        };
        let cancel = AtomicBool::new(false);
        let mut progress = |_: i64, _: i64, _: &'static str| {};
        let begun = std::time::Instant::now();
        let written = render(
            &request,
            Reporter {
                progress: &mut progress,
                cancel: &cancel,
            },
        )
        .expect("exports");
        eprintln!(
            "the whole export: {:.2} s, {} bytes",
            begun.elapsed().as_secs_f64(),
            std::fs::metadata(&written).map_or(0, |meta| meta.len())
        );
    }

    fn temp_export_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "concat-export-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |since| since.as_nanos())
        ));
        std::fs::create_dir_all(&dir).expect("a temp dir");
        dir
    }

    fn tiny_mp4(path: &Path) -> bool {
        use concat_core::frame::Frame;
        use concat_media::{EncodeOptions, Encoder, FrameSink};

        let Ok(mut encoder) =
            Encoder::create(path, 64, 64, FrameRate::THIRTY, &EncodeOptions::default())
        else {
            return false;
        };
        for _ in 0..6 {
            encoder.write_frame(&Frame::black(64, 64)).expect("writes");
        }
        encoder.finish().expect("finishes");
        true
    }

    fn tiny_request(output: &Path, clips: Vec<ExportClip>) -> ExportRequest {
        ExportRequest {
            canvas: [0, 0, 0, 255],
            output: output.to_string_lossy().into_owned(),
            width: 64,
            height: 64,
            rate_num: 30,
            rate_den: 1,
            crf: 30,
            preset: "ultrafast".into(),
            codec: VideoCodec::H264,
            ten_bit: false,
            rate_mode: RateMode::Vbr,
            bitrate_kbps: 0,
            color_range: concat_media::ColorRange::Limited,
            color_space: ColorSpace::Sdr,
            hdr: false,
            effect_time_offset: 0.0,
            clips,
            resume: None,
        }
    }

    /// A missing source at the end of the timeline must be refused up front:
    /// no frames drawn, no output folder made, no file left, and the missing
    /// path named (#720).
    #[test]
    fn missing_source_at_end_refuses_export_before_rendering() {
        let root = temp_export_dir("end-case");
        let valid = root.join("valid.mp4");
        if !tiny_mp4(&valid) {
            let _ = std::fs::remove_dir_all(&root);
            return;
        }
        let missing = root.join("gone-at-end.mp4");
        let mut first = clip("video", 0, 0.0, 0.2, 0.0);
        first.path = valid.to_string_lossy().into_owned();
        first.has_audio = Some(false);
        let mut second = clip("video", 0, 0.2, 0.2, 0.0);
        second.path = missing.to_string_lossy().into_owned();
        second.has_audio = Some(false);

        let out_dir = root.join("out");
        let output = out_dir.join("result.mp4");
        let request = tiny_request(&output, vec![first, second]);
        let cancel = AtomicBool::new(false);
        let mut reports = 0usize;
        let mut progress = |_: i64, _: i64, _: &'static str| reports += 1;
        let err = render_on(
            &request,
            None,
            Reporter {
                progress: &mut progress,
                cancel: &cancel,
            },
        )
        .expect_err("must refuse missing source");
        let Halt::Failed(message) = err else {
            panic!("expected Halt::Failed, got {err:?}");
        };
        let missing_text = missing.to_string_lossy();
        assert!(
            message.contains("source file is missing") && message.contains(missing_text.as_ref()),
            "expected error naming missing file {missing_text}, got: {message}"
        );
        assert_eq!(reports, 0, "expected zero progress reports before refusal");
        assert!(!out_dir.exists(), "output directory must not be created");
        assert!(!output.exists(), "output file must not exist");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// An unmuted audio clip or audio-only video with unknown `has_audio`
    /// must be refused up front rather than silently dropped by probing (#720).
    #[test]
    fn missing_audio_with_unknown_has_audio_refuses_export() {
        let root = temp_export_dir("audio-case");
        let missing_wav = root.join("missing.wav");
        let missing_vid = root.join("missing-audio-only.mp4");

        let mut audio_clip = clip("audio", 0, 0.0, 0.2, 0.0);
        audio_clip.path = missing_wav.to_string_lossy().into_owned();
        audio_clip.has_audio = None;

        let mut audio_only_video = clip("video", 1, 0.0, 0.2, 0.0);
        audio_only_video.path = missing_vid.to_string_lossy().into_owned();
        audio_only_video.hidden = true;
        audio_only_video.muted = false;
        audio_only_video.has_audio = None;

        for (item, expected) in [
            (audio_clip, missing_wav.to_string_lossy().into_owned()),
            (audio_only_video, missing_vid.to_string_lossy().into_owned()),
        ] {
            let output = root.join("never").join("out.mp4");
            let request = tiny_request(&output, vec![item]);
            let cancel = AtomicBool::new(false);
            let mut progress = |_: i64, _: i64, _: &'static str| {};
            let err = render_on(
                &request,
                None,
                Reporter {
                    progress: &mut progress,
                    cancel: &cancel,
                },
            )
            .expect_err("must refuse missing audio clip");
            let Halt::Failed(message) = err else {
                panic!("expected Halt::Failed, got {err:?}");
            };
            assert!(
                message.contains("source file is missing") && message.contains(&expected),
                "expected missing error naming {expected}, got: {message}"
            );
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Duplicate references to the same missing file appear once, and every
    /// distinct missing file is named in order (#720).
    #[test]
    fn multiple_and_duplicate_missing_sources_are_all_named_once() {
        let root = temp_export_dir("multi-case");
        let missing_a = root.join("alpha.mp4");
        let missing_b = root.join("beta.png");

        let mut a1 = clip("video", 0, 0.0, 0.2, 0.0);
        a1.path = missing_a.to_string_lossy().into_owned();
        a1.has_audio = Some(false);
        let mut a2 = clip("video", 0, 0.2, 0.2, 0.0);
        a2.path = missing_a.to_string_lossy().into_owned();
        a2.has_audio = Some(false);
        let mut b = clip("image", 1, 0.0, 0.2, 0.0);
        b.path = missing_b.to_string_lossy().into_owned();

        let output = root.join("out").join("result.mp4");
        let request = tiny_request(&output, vec![a1, a2, b]);
        let cancel = AtomicBool::new(false);
        let mut progress = |_: i64, _: i64, _: &'static str| {};
        let err = render_on(
            &request,
            None,
            Reporter {
                progress: &mut progress,
                cancel: &cancel,
            },
        )
        .expect_err("must refuse missing sources");
        let Halt::Failed(message) = err else {
            panic!("expected Halt::Failed, got {err:?}");
        };
        let a_text = missing_a.to_string_lossy();
        let b_text = missing_b.to_string_lossy();
        assert_eq!(
            message.matches(a_text.as_ref()).count(),
            1,
            "duplicate missing path should be listed once: {message}"
        );
        assert_eq!(
            message.matches(b_text.as_ref()).count(),
            1,
            "second missing path should be listed once: {message}"
        );
        let a_pos = message.find(a_text.as_ref()).expect("alpha present");
        let b_pos = message.find(b_text.as_ref()).expect("beta present");
        assert!(a_pos < b_pos, "expected deterministic order: {message}");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Non-file clips (layer, sound layer, transition) and unread hidden or
    /// muted clips must never cause a missing-file refusal (#720).
    #[test]
    fn missing_check_ignores_non_file_and_unread_clips() {
        let root = temp_export_dir("ignore-case");
        let valid = root.join("valid.mp4");
        if !tiny_mp4(&valid) {
            let _ = std::fs::remove_dir_all(&root);
            return;
        }
        let mut ok_clip = clip("video", 0, 0.0, 0.1, 0.0);
        ok_clip.path = valid.to_string_lossy().into_owned();
        ok_clip.has_audio = Some(false);

        let layer = ExportClip::blank(ClipKind::Layer, 0.0, 0.1, 1);
        let sound_layer = ExportClip::blank(ClipKind::SoundLayer, 0.0, 0.1, 2);
        let transition = ExportClip::blank(ClipKind::Transition, 0.0, 0.1, 3);

        let mut hidden_image = clip("image", 4, 0.0, 0.1, 0.0);
        hidden_image.path = root.join("hidden.png").to_string_lossy().into_owned();
        hidden_image.hidden = true;

        let mut muted_audio = clip("audio", 5, 0.0, 0.1, 0.0);
        muted_audio.path = root.join("muted.wav").to_string_lossy().into_owned();
        muted_audio.muted = true;

        let mut hidden_muted_video = clip("video", 6, 0.0, 0.1, 0.0);
        hidden_muted_video.path = root.join("off.mp4").to_string_lossy().into_owned();
        hidden_muted_video.hidden = true;
        hidden_muted_video.muted = true;

        let mut silent_hidden_video = clip("video", 7, 0.0, 0.1, 0.0);
        silent_hidden_video.path = root.join("silent.mp4").to_string_lossy().into_owned();
        silent_hidden_video.hidden = true;
        silent_hidden_video.muted = false;
        silent_hidden_video.has_audio = Some(false);

        let output = root.join("out.mp4");
        let request = tiny_request(
            &output,
            vec![
                ok_clip,
                layer,
                sound_layer,
                transition,
                hidden_image,
                muted_audio,
                hidden_muted_video,
                silent_hidden_video,
            ],
        );
        let cancel = AtomicBool::new(false);
        let mut progress = |_: i64, _: i64, _: &'static str| {};
        render_on(
            &request,
            None,
            Reporter {
                progress: &mut progress,
                cancel: &cancel,
            },
        )
        .expect("unread and non-file clips must not fail export");
        assert!(output.exists(), "output file should be written");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Empty paths and directory paths on read visual/audio clips are refused
    /// as missing before rendering (#720).
    #[test]
    fn empty_and_directory_source_paths_are_refused() {
        let root = temp_export_dir("empty-dir-case");
        let dir_path = root.join("folder.mp4");
        std::fs::create_dir_all(&dir_path).expect("dir");

        let mut empty_clip = clip("video", 0, 0.0, 0.2, 0.0);
        empty_clip.path.clear();
        empty_clip.has_audio = Some(false);

        let mut dir_clip = clip("image", 0, 0.0, 0.2, 0.0);
        dir_clip.path = dir_path.to_string_lossy().into_owned();

        let out_empty = root.join("out1").join("a.mp4");
        let cancel = AtomicBool::new(false);
        let mut progress = |_: i64, _: i64, _: &'static str| {};
        let err_empty = render_on(
            &tiny_request(&out_empty, vec![empty_clip]),
            None,
            Reporter {
                progress: &mut progress,
                cancel: &cancel,
            },
        )
        .expect_err("empty path must be refused");
        let Halt::Failed(msg_empty) = err_empty else {
            panic!("expected Halt::Failed");
        };
        assert!(
            msg_empty.contains("source file is missing") && msg_empty.contains("(empty path)"),
            "got: {msg_empty}"
        );
        assert!(!out_empty.parent().unwrap().exists());

        let out_dir = root.join("out2").join("b.mp4");
        let err_dir = render_on(
            &tiny_request(&out_dir, vec![dir_clip]),
            None,
            Reporter {
                progress: &mut progress,
                cancel: &cancel,
            },
        )
        .expect_err("directory path must be refused");
        let Halt::Failed(msg_dir) = err_dir else {
            panic!("expected Halt::Failed");
        };
        assert!(
            msg_dir.contains("source file is missing")
                && msg_dir.contains(dir_path.to_string_lossy().as_ref()),
            "got: {msg_dir}"
        );
        assert!(!out_dir.parent().unwrap().exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// When a clip uses voice stems, only active stems (`gain > 0.0`) are
    /// checked for audio; a hidden video's original file and muted stems are
    /// not checked (#720).
    #[test]
    fn voice_stems_check_only_active_stems() {
        let root = temp_export_dir("stems-case");
        let original = root.join("orig.mp4");
        let active_stem = root.join("voice.wav");
        let muted_stem = root.join("rest.wav");

        let mut stemmed = clip("video", 0, 0.0, 0.2, 0.0);
        stemmed.path = original.to_string_lossy().into_owned();
        stemmed.hidden = true;
        stemmed.muted = false;
        stemmed.has_audio = Some(true);
        stemmed.voice = Some(VoiceStems {
            voice: active_stem.to_string_lossy().into_owned(),
            rest: muted_stem.to_string_lossy().into_owned(),
            voice_gain: 1.0,
            rest_gain: 0.0,
        });

        let output = root.join("out").join("result.mp4");
        let cancel = AtomicBool::new(false);
        let mut progress = |_: i64, _: i64, _: &'static str| {};
        let err = render_on(
            &tiny_request(&output, vec![stemmed]),
            None,
            Reporter {
                progress: &mut progress,
                cancel: &cancel,
            },
        )
        .expect_err("missing active stem must be refused");
        let Halt::Failed(message) = err else {
            panic!("expected Halt::Failed, got {err:?}");
        };
        assert!(
            message.contains("source file is missing")
                && message.contains(active_stem.to_string_lossy().as_ref()),
            "active stem must be named: {message}"
        );
        assert!(
            !message.contains(original.to_string_lossy().as_ref()),
            "unread original path must not be named: {message}"
        );
        assert!(
            !message.contains(muted_stem.to_string_lossy().as_ref()),
            "muted stem must not be named: {message}"
        );
        assert!(
            !output.parent().unwrap().exists(),
            "output directory must not be created before refusal"
        );

        let valid = root.join("valid.mp4");
        if tiny_mp4(&valid) {
            let mut ok_clip = clip("video", 0, 0.0, 0.1, 0.0);
            ok_clip.path = valid.to_string_lossy().into_owned();
            ok_clip.has_audio = Some(false);
            let mut both_muted = clip("video", 1, 0.0, 0.1, 0.0);
            both_muted.path = original.to_string_lossy().into_owned();
            both_muted.hidden = true;
            both_muted.muted = false;
            both_muted.has_audio = Some(true);
            both_muted.voice = Some(VoiceStems {
                voice: active_stem.to_string_lossy().into_owned(),
                rest: muted_stem.to_string_lossy().into_owned(),
                voice_gain: 0.0,
                rest_gain: 0.0,
            });
            let out_ok = root.join("both-muted.mp4");
            render_on(
                &tiny_request(&out_ok, vec![ok_clip, both_muted]),
                None,
                Reporter {
                    progress: &mut progress,
                    cancel: &cancel,
                },
            )
            .expect("fully muted stems on hidden video must not refuse export");
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    /// An empty-extent timeline still reports `"the timeline is empty"` before
    /// checking missing source paths (#720).
    #[test]
    fn timeline_empty_check_still_wins_over_missing_sources() {
        let root = temp_export_dir("empty-tl-case");
        let mut zero = clip("video", 0, 0.0, 0.0, 0.0);
        zero.path = root.join("missing.mp4").to_string_lossy().into_owned();
        let output = root.join("out.mp4");
        let cancel = AtomicBool::new(false);
        let mut progress = |_: i64, _: i64, _: &'static str| {};
        let err = render_on(
            &tiny_request(&output, vec![zero]),
            None,
            Reporter {
                progress: &mut progress,
                cancel: &cancel,
            },
        )
        .expect_err("empty timeline must fail");
        let Halt::Failed(message) = err else {
            panic!("expected Halt::Failed");
        };
        assert_eq!(message, "the timeline is empty");
        let _ = std::fs::remove_dir_all(&root);
    }
}
