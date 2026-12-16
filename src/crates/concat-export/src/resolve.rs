// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah and Concat contributors

//! The flattened clip list becoming the engine's timeline.
//!
//! `flatten` turns the document into `ExportClip`s; this turns those into
//! a `concat_core::Timeline` plus the per-clip facts the decoders and the
//! compositor need that the engine's model has no field for. It is the
//! one place a document value stops being approximate: every time is
//! quantised to the frame grid here, and every chain, pass, size and mask
//! a clip renders with is decided here. `render` and the preview read
//! what this builds and never look at an `ExportClip` again.

use super::*;
use concat_vision::stabilize::{self, Correction, Motion};

/// The tint a highlighted cutout wears: the interface's accent, the same
/// lime the brushes and the selection are drawn in.
pub(crate) const HIGHLIGHT: [u8; 3] = [0xcb, 0xf5, 0x3f];

/// A cutout as the frame loop runs it: the masks, what to paint on them,
/// and how a decoded pixel finds its place in the source.
pub(crate) struct CutoutJob {
    pub(crate) store: MaskStore,
    pub(crate) cutout: Cutout,
    pub(crate) mapping: Mapping,
    /// The source's width over its height, for round brushes.
    pub(crate) aspect: f32,
}

impl CutoutJob {
    /// The job for a clip, or `None` when it has no cutout or no masks to
    /// cut with.
    /// `treated` says whether the frame the cut is given has the clip's
    /// crop and flips in it already: it has when they run in the decoder's
    /// chain, and not when the frame plan draws them (see
    /// [`planned_geometry`]); the mask is mapped onto the frame as it is.
    pub(crate) fn of(clip: &ExportClip, treated: bool) -> Option<CutoutJob> {
        let cutout = clip.cutout.clone()?;
        if clip.mask_dir.is_empty() {
            return None;
        }
        let aspect = match (clip.media_width, clip.media_height) {
            (Some(width), Some(height)) if width > 0 && height > 0 => width as f32 / height as f32,
            _ => 1.0,
        };
        Some(CutoutJob {
            store: MaskStore::open(Path::new(&clip.mask_dir)),
            cutout,
            mapping: Mapping {
                crop: clip
                    .crop
                    .filter(|_| treated)
                    .map(|edges| edges.map(|edge| edge as f32))
                    .unwrap_or([0.0; 4]),
                flip_h: clip.flip_h && treated,
                flip_v: clip.flip_v && treated,
            },
            aspect,
        })
    }

    /// The frame with its background gone, when the instant has a mask.
    /// `None` leaves the picture whole: an instant not analysed yet is
    /// shown as shot rather than not at all.
    pub(crate) fn cut(&self, frame: &Frame, source_time: Rational) -> Option<Frame> {
        let mask = self
            .store
            .resolved(source_time.as_f64(), &self.cutout, self.aspect)?;
        let mut out = frame.clone();
        concat_vision::cut(&mut out, &mask, &self.mapping);
        Some(out)
    }

    /// The frame whole, with what the cutout keeps tinted over it: the
    /// painting view. `None` as for `cut`.
    pub(crate) fn highlight(&self, frame: &Frame, source_time: Rational) -> Option<Frame> {
        let mask = self
            .store
            .resolved(source_time.as_f64(), &self.cutout, self.aspect)?;
        let mut out = frame.clone();
        concat_vision::highlight(&mut out, &mask, &self.mapping, HIGHLIGHT);
        Some(out)
    }
}

/// A stabilization as the frame loop runs it: the clip's correction for
/// every frame it shows, worked out once from the media's measured
/// movement and the clip's settings when the timeline is built. Nothing
/// is cached past that: the working out is a few milliseconds even for a
/// long clip, and a changed setting is a rebuilt timeline anyway.
pub(crate) struct StabilizeJob {
    correction: Correction,
}

impl StabilizeJob {
    /// The job for a clip, or `None` when it is not stabilized or its
    /// media's movement has not been measured.
    pub(crate) fn of(clip: &ExportClip) -> Option<StabilizeJob> {
        let settings = clip.stabilize?;
        if clip.kind != ClipKind::Video || clip.motion_dir.is_empty() {
            return None;
        }
        let motion = Motion::read(Path::new(&clip.motion_dir))?;
        // The same clamp the picture's own pacing applies; a curve's mean
        // is its speed.
        let speed = audio::clamp_speed(clip.speed);
        let range = (
            clip.source_start,
            clip.source_start + clip.duration.max(0.0) * speed,
        );
        let correction = stabilize::path::correct(&motion, range, speed, &settings);
        (!correction.is_empty()).then_some(StabilizeJob { correction })
    }

    /// The correction for the frame on screen at `source_time`, as the
    /// compositor takes it.
    pub(crate) fn warp_at(&self, source_time: Rational) -> concat_render::Warp {
        let map = self.correction.at(source_time.as_f64());
        concat_render::Warp {
            a: map.a as f32,
            b: map.b as f32,
            tx: map.tx as f32,
            ty: map.ty as f32,
        }
    }

    /// The zoom the clip is drawn at, `>= 1`.
    pub(crate) fn zoom(&self) -> f64 {
        self.correction.zoom
    }
}

/// An engine timeline plus the per-clip facts the decoders need that the
/// engine's model has no field for.
pub(crate) struct BuiltTimeline {
    pub(crate) timeline: Timeline,
    /// Clips that are stills: one-frame streams, decoded looping.
    pub(crate) stills: std::collections::HashSet<ClipId>,
    /// Contain-fitted decode size per clip, where the source's size is known.
    pub(crate) decode_sizes: HashMap<ClipId, (u32, u32)>,
    /// Each picture's track, so a treatment knows what lies beneath it.
    pub(crate) tracks: HashMap<ClipId, usize>,
    /// The crop and flips the frame plan draws. See [`planned_geometry`].
    pub(crate) geometry: HashMap<ClipId, PlannedGeometry>,
    /// The fades to a colour and wipes the frame plan draws, per clip.
    pub(crate) shapes: HashMap<ClipId, Vec<crate::TransitionShape>>,
    /// The levels the clip's file is read as, where the person has said.
    pub(crate) ranges: HashMap<ClipId, concat_media::ColorRange>,
    /// The clip's applied effects: the passes are resolved from them at
    /// each frame, because a knob with keys is worth something different
    /// each frame and the resolution is cheap.
    pub(crate) chains: HashMap<ClipId, Vec<AppliedFilter>>,
    /// A title's per-word reveal order, for the clips that have one -
    /// carried beside `chains` rather than inside it, since it is baked
    /// once by the host and never resolved per frame the way effects are.
    pub(crate) reveal_maps: HashMap<ClipId, Arc<RevealMap>>,
    /// The clip whose cutout is drawn tinted rather than cut, if one is.
    pub(crate) highlight: Option<ClipId>,
    /// The layers: treatments over the stack, by span.
    pub(crate) treatments: Vec<Treatment>,
    /// The packaged transitions over cuts, resolved before the timeline.
    pub(crate) transitions: Vec<TransitionSpan>,
    /// The clips whose background a mask takes away.
    pub(crate) cutouts: HashMap<ClipId, CutoutJob>,
    /// What fills the frame behind each picture that has a background; see
    /// [`crate::with_backdrops`].
    pub(crate) backdrops: HashMap<ClipId, crate::ExportBackdrop>,
    /// The clips whose camera shake is taken out.
    pub(crate) stabilized: HashMap<ClipId, StabilizeJob>,
}

/// A transition, as the compositor draws it: over `[start, end)`, the
/// stack beneath `track` drawn twice - as it is before the cut, `from`'s
/// clips in it and `to`'s left out, and as it is after, the other way
/// round - and the two combined through the package's two-input shader.
/// With no cut under it both sets are empty and the two pictures are the
/// same. A machine with no GPU dissolves between them instead.
#[derive(Clone, Debug)]
pub(crate) struct TransitionSpan {
    pub(crate) start: Rational,
    pub(crate) end: Rational,
    pub(crate) track: usize,
    pub(crate) id: String,
    pub(crate) params: BTreeMap<String, f64>,
    /// The outgoing side's clips: the clip before the cut and its stand-in
    /// after it. Filled in as the timeline is built.
    pub(crate) from: std::collections::HashSet<ClipId>,
    /// The incoming side's: the clip after the cut and its stand-in before.
    pub(crate) to: std::collections::HashSet<ClipId>,
}

impl TransitionSpan {
    pub(crate) fn covers(&self, time: Rational) -> bool {
        self.start <= time && time < self.end
    }

    /// How far through the cut `time` is, `0..=1`.
    pub(crate) fn progress(&self, time: Rational) -> f64 {
        let span = self.end.as_f64() - self.start.as_f64();
        if span <= 0.0 {
            return 1.0;
        }
        ((time.as_f64() - self.start.as_f64()) / span).clamp(0.0, 1.0)
    }
}

/// A layer clip, as the compositor needs it: when, over which tracks, what
/// effects, and how hard.
#[derive(Clone, Debug)]
pub(crate) struct Treatment {
    pub(crate) start: Rational,
    pub(crate) end: Rational,
    pub(crate) track: usize,
    /// The layer's applied effects, resolved to passes at each frame, so a
    /// keyed knob rides.
    pub(crate) effects: Vec<AppliedFilter>,
    pub(crate) strength: f32,
    pub(crate) ramp_in: f64,
    pub(crate) ramp_out: f64,
}

impl Treatment {
    pub(crate) fn covers(&self, time: Rational) -> bool {
        self.start <= time && time < self.end
    }

    /// The shader passes at `time`, each keyed knob at its value there. A
    /// layer is never a title, so it never carries a reveal map.
    pub(crate) fn passes_at(&self, time: Rational) -> Vec<ShaderPass> {
        let span = (self.end - self.start).as_f64();
        let at = if span > 0.0 {
            ((time - self.start).as_f64() / span).clamp(0.0, 1.0)
        } else {
            0.0
        };
        Catalogue::builtin().shader_passes_at(&self.effects, at, None)
    }

    /// How hard the treatment is applied at `time`: the strength, eased in
    /// and out over the ramps at either end.
    pub(crate) fn strength_at(&self, time: Rational) -> f32 {
        let at = time.as_f64() - self.start.as_f64();
        let left = self.end.as_f64() - time.as_f64();
        let mut ramp = 1.0_f64;
        if self.ramp_in > 0.0 && at < self.ramp_in {
            ramp = ramp.min(at / self.ramp_in);
        }
        if self.ramp_out > 0.0 && left < self.ramp_out {
            ramp = ramp.min(left / self.ramp_out);
        }
        (f64::from(self.strength) * ramp.clamp(0.0, 1.0)) as f32
    }
}

/// Converts the flattened clip list into an engine timeline.
pub(crate) fn build_timeline(
    request: &ExportRequest,
    rate: FrameRate,
    visible: &[&ExportClip],
    mut transitions: Vec<TransitionSpan>,
) -> BuiltTimeline {
    let mut timeline = Timeline::new(request.width, request.height, rate);
    timeline.canvas = request.canvas;
    let mut stills = std::collections::HashSet::new();
    let mut decode_sizes: HashMap<ClipId, (u32, u32)> = HashMap::new();
    let mut tracks_of: HashMap<ClipId, usize> = HashMap::new();
    let mut treatments: Vec<Treatment> = Vec::new();
    let mut geometry: HashMap<ClipId, PlannedGeometry> = HashMap::new();
    let mut shapes: HashMap<ClipId, Vec<crate::TransitionShape>> = HashMap::new();
    let mut ranges: HashMap<ClipId, concat_media::ColorRange> = HashMap::new();
    let mut chains: HashMap<ClipId, Vec<AppliedFilter>> = HashMap::new();
    let mut reveal_maps: HashMap<ClipId, Arc<RevealMap>> = HashMap::new();
    let mut cutouts: HashMap<ClipId, CutoutJob> = HashMap::new();
    let mut backdrops: HashMap<ClipId, crate::ExportBackdrop> = HashMap::new();
    let mut stabilized: HashMap<ClipId, StabilizeJob> = HashMap::new();
    let mut highlight: Option<ClipId> = None;

    let lanes = visible.iter().map(|clip| clip.track).max().unwrap_or(0) + 1;
    let tracks: Vec<_> = (0..lanes)
        .map(|index| timeline.add_track(Track::new(format!("T{index}"), TrackKind::Video)))
        .collect();

    for clip in visible {
        // Quantise to the frame grid on the way in. The UI works in f64
        // seconds; the engine works in exact rationals, and this is the seam
        // where a value stops being approximate. The two ends are rounded,
        // not the start and the length: two clips that touch then touch on
        // the grid too, where a start and a length rounded apart left a
        // frame between them black (#756) or drew one frame twice over.
        // Both are rounded on the grid of the timeline the clips were cut
        // from, so a stretch rendered alone cuts where a whole export does.
        let start = quantise_at(clip.start, rate, request.effect_time_offset);
        let duration = clip_end(clip, rate, request.effect_time_offset) - start;
        if duration.is_zero() {
            continue;
        }

        // A layer has no pixels to decode: it is a treatment over the
        // stack, kept beside the timeline rather than in it.
        if clip.kind == ClipKind::Layer {
            let effects = shaded(&clip.effects);
            if !effects.is_empty() {
                treatments.push(Treatment {
                    start,
                    end: start + duration,
                    track: clip.track,
                    effects,
                    strength: clip.opacity.clamp(0.0, 1.0) as f32,
                    ramp_in: clip.fade_in.max(0.0),
                    ramp_out: clip.fade_out.max(0.0),
                });
            }
            continue;
        }

        let mut engine_clip = Clip::new(MediaRef::new(&clip.path), start, duration);
        engine_clip.source_start = quantise(clip.source_start, rate);
        // A still is one picture, held: read once and the same frame drawn
        // at every instant, which the compositor then never uploads twice.
        // Paced like footage, a title was decoded, converted, copied and
        // uploaded again at every frame it was on (#754).
        engine_clip.hold = clip.hold || clip.kind == ClipKind::Image;
        // The same clamp the audio path applies, so a 2x clip means the same
        // thing to picture and sound. A still has no meaningful rate.
        if clip.kind != ClipKind::Image {
            engine_clip.speed =
                Rational::approximate(audio::clamp_speed(clip.speed)).unwrap_or(Rational::ONE);
            engine_clip.retime = clip.engine_curve();
        }
        engine_clip.animation = animation_of(&clip.animation);
        engine_clip.motion = clip.motion.filter(|motion| !motion.is_empty());
        engine_clip.frozen = clip
            .frozen
            .map(|(local, length)| concat_core::timeline::Frozen { local, length });
        engine_clip.blend = concat_core::timeline::Blend::parse(&clip.blend);
        engine_clip.masks.clone_from(&clip.masks);
        engine_clip.overscan = overscan_of(clip);
        engine_clip.transform = Transform {
            scale: clip.scale,
            offset_x: clip.offset_x,
            offset_y: clip.offset_y,
            rotation: clip.rotation,
            stretch_x: clip.stretch_x,
            stretch_y: clip.stretch_y,
        };
        engine_clip.opacity = clip.opacity.clamp(0.0, 1.0) as f32;
        // Quantised like every other time: the ramp must land on the same
        // frame grid the overlap does, or the dissolve ends a frame early.
        engine_clip.video_fade_in = quantise(clip.video_fade_in, rate);

        if let Some(id) = timeline.add_clip(tracks[clip.track], engine_clip) {
            // A stand-in is stacked where the clip it extends is.
            tracks_of.insert(id, clip.stack_at.unwrap_or(clip.track));
            for &(span, incoming) in &clip.roles {
                if let Some(span) = transitions.get_mut(span) {
                    if incoming {
                        span.to.insert(id);
                    } else {
                        span.from.insert(id);
                    }
                }
            }
            if clip.kind == ClipKind::Image {
                stills.insert(id);
            }
            let planned = planned_geometry(clip);
            let steadied = StabilizeJob::of(clip);
            if let Some(size) = fitted_size(request, clip, planned.is_some()) {
                // A picture drawn larger than its fitted size - by its scale,
                // its stretch, its keys or a stabilizer's zoom - is decoded
                // that much larger too, up to the file's own size, so being
                // drawn large costs no sharpness the file had. Decoded at
                // the fitted size, a 16:9 clip scaled up on a 9:16 frame was
                // a third of its width blown up (#989). Not for a clip with
                // shader effects: those run at the fitted size, their sizes
                // tuned in its pixels, so a larger picture would only be
                // drawn down to it again first.
                let drawn = if shaded(&clip.effects).is_empty() {
                    drawn_scale(clip.scale, clip.stretch_x, clip.stretch_y, &clip.animation)
                } else {
                    1.0
                };
                let zoom = steadied.as_ref().map_or(1.0, |job| job.zoom().max(1.0)) * drawn;
                let size = match (clip.media_width, clip.media_height) {
                    (Some(width), Some(height)) => grown(size, (width, height), zoom),
                    _ => size,
                };
                decode_sizes.insert(id, size);
            }
            if let Some(job) = steadied {
                stabilized.insert(id, job);
            }
            if !clip.transition_shapes.is_empty() {
                shapes.insert(id, clip.transition_shapes.clone());
            }
            if let Some(planned) = planned {
                geometry.insert(id, planned);
            }
            if let Some(range) = clip.color_range {
                ranges.insert(id, range);
            }
            let effects = shaded(&clip.effects);
            if !effects.is_empty() {
                chains.insert(id, effects);
            }
            if let Some(map) = &clip.reveal_map {
                reveal_maps.insert(id, Arc::clone(map));
            }
            if let Some(job) = CutoutJob::of(clip, planned.is_none()) {
                cutouts.insert(id, job);
            }
            if clip.highlighted {
                highlight = Some(id);
            }
            if let Some(backdrop) = &clip.backdrop {
                backdrops.insert(id, backdrop.clone());
            }
        }
    }

    BuiltTimeline {
        timeline,
        stills,
        decode_sizes,
        tracks: tracks_of,
        treatments,
        transitions,
        geometry,
        shapes,
        ranges,
        chains,
        reveal_maps,
        cutouts,
        stabilized,
        highlight,
        backdrops,
    }
}

/// The crop and flips the frame plan draws for a clip.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct PlannedGeometry {
    pub(crate) crop: concat_render::Crop,
    pub(crate) flip_h: bool,
    pub(crate) flip_v: bool,
}

/// The crop and flips the frame plan draws for this clip, or `None` when
/// it has neither. The plan crops and flips the picture as it draws it,
/// before the clip's effects run over it: a vignette is centred on the
/// picture as cropped, a wipe on a mirrored clip still wipes the way the
/// frame is seen. A stabilized clip always has them drawn by the plan,
/// even when it has neither: its correction is of the whole picture as
/// shot, before any crop, so the decoder must hand over the whole of it.
pub(crate) fn planned_geometry(clip: &ExportClip) -> Option<PlannedGeometry> {
    let crop = clip
        .crop
        .map_or(concat_render::Crop::NONE, concat_render::Crop::of);
    let stabilized = clip.stabilize.is_some() && !clip.motion_dir.is_empty();
    if crop.is_none() && !clip.flip_h && !clip.flip_v && !stabilized {
        return None;
    }
    Some(PlannedGeometry {
        crop,
        flip_h: clip.flip_h,
        flip_v: clip.flip_v,
    })
}

/// The enabled entries of a chain whose package has a shader: the ones
/// resolved to passes each frame. A link to a package not installed here
/// draws nothing.
pub(crate) fn shaded(effects: &[AppliedFilter]) -> Vec<AppliedFilter> {
    let catalogue = Catalogue::builtin();
    effects
        .iter()
        .filter(|applied| {
            applied.enabled
                && catalogue
                    .get(&applied.id)
                    .is_some_and(|package| package.shader().is_some())
        })
        .cloned()
        .collect()
}

/// The engine's keys for a flattened clip's animation, or None for none.
pub(crate) fn animation_of(keys: &[ExportKey]) -> Option<Animation> {
    use concat_core::animate::{Ease, Key, Track};
    if keys.is_empty() {
        return None;
    }
    let mut tracks: [Vec<Key>; 8] = Default::default();
    for key in keys {
        let slot = match key.property.as_str() {
            "scale" => 0,
            "offsetX" => 1,
            "offsetY" => 2,
            "rotation" => 3,
            "stretchX" => 4,
            "stretchY" => 5,
            "opacity" => 6,
            "volume" => 7,
            _ => continue,
        };
        let [x1, y1, x2, y2] = key.ease;
        tracks[slot].push(Key {
            at: key.at,
            value: key.value,
            ease: Ease::new(x1, y1, x2, y2),
        });
    }
    let [scale, x, y, rotation, wide, tall, opacity, volume] = tracks;
    let animation = Animation {
        scale: Track::new(scale),
        offset_x: Track::new(x),
        offset_y: Track::new(y),
        rotation: Track::new(rotation),
        stretch_x: Track::new(wide),
        stretch_y: Track::new(tall),
        opacity: Track::new(opacity),
        volume: Track::new(volume),
    };
    (!animation.is_empty()).then_some(animation)
}

/// The source's contain-fitted size inside the output frame, or `None` when
/// the UI never learnt the source's dimensions.
/// `whole` asks for the uncropped picture - the frame plan crops it - at
/// the scale that fits the part the crop keeps, so the kept part lands at
/// the same size either way and a crop costs no sharpness.
pub(crate) fn fitted_size(
    request: &ExportRequest,
    clip: &ExportClip,
    whole: bool,
) -> Option<(u32, u32)> {
    let source_width = clip.media_width.filter(|value| *value > 0)?;
    let source_height = clip.media_height.filter(|value| *value > 0)?;
    let (media_width, media_height) = (source_width, source_height);
    // What is left after the crop is what gets fitted.
    let (media_width, media_height) = match clip.crop {
        Some([left, top, right, bottom]) => (
            (f64::from(media_width) * (1.0 - left - right).max(0.1))
                .round()
                .max(2.0) as u32,
            (f64::from(media_height) * (1.0 - top - bottom).max(0.1))
                .round()
                .max(2.0) as u32,
        ),
        None => (media_width, media_height),
    };

    let fit = (f64::from(request.width) / f64::from(media_width))
        .min(f64::from(request.height) / f64::from(media_height))
        * overscan_of(clip);
    let (fit_width, fit_height) = if whole {
        (source_width, source_height)
    } else {
        (media_width, media_height)
    };
    let width = ((f64::from(fit_width) * fit).round() as u32).max(2);
    let height = ((f64::from(fit_height) * fit).round() as u32).max(2);
    // Even, because a decoder asked for an odd width may round it itself and
    // then every frame read is misaligned by a pixel's worth of bytes.
    Some((width & !1, height & !1))
}

/// The most a clip is ever drawn over its fitted size: its scale times the
/// larger of its two stretches, each times its largest key. A key multiplies
/// the clip's own value (a user's keys come with a neutral one), so the
/// largest key bounds every instant. Never under one: a clip drawn smaller
/// than it fits is still decoded at its fitted size.
fn drawn_scale(scale: f64, stretch_x: f64, stretch_y: f64, keys: &[crate::ExportKey]) -> f64 {
    let most = |property: &str| {
        keys.iter()
            .filter(|key| key.property == property && key.value.is_finite())
            .fold(1.0_f64, |most, key| most.max(key.value.abs()))
    };
    let stretch = (stretch_x.abs() * most("stretchX")).max(stretch_y.abs() * most("stretchY"));
    let drawn = scale.abs() * most("scale") * stretch;
    if drawn.is_finite() {
        drawn.max(1.0)
    } else {
        1.0
    }
}

/// `size` made `zoom` times larger, but never past the file's own `media`
/// size (a decoder asked for more only invents pixels) nor under `size`.
/// Even both ways, as `fitted_size` keeps it.
fn grown(size: (u32, u32), media: (u32, u32), zoom: f64) -> (u32, u32) {
    if zoom <= 1.0 {
        return size;
    }
    let grow = zoom
        .min(f64::from(media.0) / f64::from(size.0.max(1)))
        .min(f64::from(media.1) / f64::from(size.1.max(1)))
        .max(1.0);
    (
        ((f64::from(size.0) * grow).round() as u32).max(2) & !1,
        ((f64::from(size.1) * grow).round() as u32).max(2) & !1,
    )
}

/// The clip's overscan, held to what it can mean: one, or more for a
/// picture several frames across; a number that is not one is one.
fn overscan_of(clip: &ExportClip) -> f64 {
    if clip.overscan.is_finite() {
        clip.overscan.max(1.0)
    } else {
        1.0
    }
}

pub(crate) fn quantise(seconds: f64, rate: FrameRate) -> Rational {
    rate.time_of_frame(frame_of(seconds, rate))
}

/// The frame nearest `seconds`, never before the first.
fn frame_of(seconds: f64, rate: FrameRate) -> i64 {
    (seconds * rate.fps().as_f64()).round().max(0.0) as i64
}

/// `seconds` on a render that starts `origin` seconds into the timeline it
/// was cut from, rounded onto that timeline's frame grid and counted from
/// the render's first frame. Rounded on the render's own grid instead, a
/// stretch starting between two frames would have its cuts a frame off
/// where a whole export puts them. At an origin of zero it is
/// [`quantise`].
pub(crate) fn quantise_at(seconds: f64, rate: FrameRate, origin: f64) -> Rational {
    let frames = frame_of(seconds + origin, rate) - frame_of(origin, rate);
    rate.time_of_frame(frames.max(0))
}

/// Where a clip ends on the frame grid: its end rounded as its start is,
/// so the clip after it, starting where it ends, starts on the same frame.
pub(crate) fn clip_end(clip: &ExportClip, rate: FrameRate, origin: f64) -> Rational {
    quantise_at(clip.start + clip.duration, rate, origin)
}

#[cfg(test)]
mod tests {
    use super::{drawn_scale, grown};
    use crate::ExportKey;

    fn key(property: &str, value: f64) -> ExportKey {
        ExportKey {
            property: property.to_owned(),
            at: 0.5,
            value,
            ease: [0.0, 0.0, 1.0, 1.0],
        }
    }

    /// #989: a 1920x1080 clip at 227% on a 1080x1920 frame fits at 1080x608,
    /// and is drawn 2452 wide: it is decoded at the file's full size, not
    /// at the fitted third of it (608 is 607.5 rounded, so the width comes
    /// out two pixels short of the file's).
    #[test]
    fn a_clip_scaled_up_is_decoded_up_to_its_files_size() {
        let zoom = drawn_scale(2.27, 1.0, 1.0, &[]);
        assert_eq!(grown((1080, 608), (1920, 1080), zoom), (1918, 1080));
        assert_eq!(grown((1080, 608), (1920, 1080), 1.5), (1620, 912));
    }

    #[test]
    fn a_clip_drawn_at_or_under_its_fit_keeps_its_fitted_size() {
        assert_eq!(drawn_scale(1.0, 1.0, 1.0, &[]), 1.0);
        assert_eq!(drawn_scale(0.5, 1.0, 1.0, &[]), 1.0);
        assert_eq!(grown((1080, 608), (1920, 1080), 1.0), (1080, 608));
        // A file smaller than its fit is never asked for less than the fit.
        assert_eq!(grown((1080, 608), (640, 360), 3.0), (1080, 608));
    }

    #[test]
    fn keys_and_stretches_count_at_their_largest() {
        let keys = [key("scale", 1.0), key("scale", 2.0), key("offsetX", 9.0)];
        assert_eq!(drawn_scale(1.0, 1.0, 1.0, &keys), 2.0);
        assert_eq!(
            drawn_scale(1.5, 1.0, 1.2, &[key("stretchY", 2.0)]),
            1.5 * 2.4
        );
        assert_eq!(drawn_scale(f64::NAN, 1.0, 1.0, &[]), 1.0);
    }
}
