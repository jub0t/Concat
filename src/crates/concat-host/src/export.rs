// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah and Concat contributors

//! Rendering the session to a file.
//!
//! The rendering is `concat-export`'s; what is here is the seam the window
//! uses: the session flattens itself, the window adds the destination and
//! the quality, and the one export that can run at a time reports through a
//! callback and stops through a flag.

use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use concat_core::Halt;
use concat_export::{ExportClip, ExportRequest, Reporter, render_on};
pub use concat_media::{ColorRange, RateMode, VideoCodec};
pub use concat_render::WgpuCompositor;

use crate::jobs::{Job, SingleFlight};
use crate::session::Session;

/// A social-media export preset: the frame size, rate, codec and quality a
/// platform asks uploads at. Picked in the export sheet, it overrides the
/// sheet's resolution, rate, codec and bitrate fields.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ExportPreset {
    #[default]
    None,
    TikTok,
    Reels,
    Shorts,
    YouTube,
}

impl ExportPreset {
    /// The presets the sheet offers, in order.
    pub const ALL: [ExportPreset; 4] = [
        ExportPreset::TikTok,
        ExportPreset::Reels,
        ExportPreset::Shorts,
        ExportPreset::YouTube,
    ];

    /// The name shown in the preset picker.
    pub fn name(self) -> &'static str {
        match self {
            ExportPreset::None => "None",
            ExportPreset::TikTok => "TikTok",
            ExportPreset::Reels => "Reels",
            ExportPreset::Shorts => "Shorts",
            ExportPreset::YouTube => "YouTube",
        }
    }

    /// The output frame size the preset renders at: width × height.
    pub fn size(self) -> (u32, u32) {
        match self {
            ExportPreset::TikTok | ExportPreset::Reels | ExportPreset::Shorts => (1080, 1920),
            ExportPreset::YouTube => (1920, 1080),
            ExportPreset::None => (0, 0),
        }
    }

    /// The frame rate the preset renders at, as a num/den pair.
    pub fn rate(self) -> (i64, i64) {
        match self {
            ExportPreset::TikTok | ExportPreset::Reels | ExportPreset::Shorts | ExportPreset::YouTube => (30, 1),
            ExportPreset::None => (0, 1),
        }
    }

    /// The codec the preset encodes in.
    pub fn codec(self) -> VideoCodec {
        match self {
            ExportPreset::TikTok | ExportPreset::Reels | ExportPreset::Shorts | ExportPreset::YouTube => {
                VideoCodec::H264
            }
            ExportPreset::None => VideoCodec::H264,
        }
    }

    /// The constant rate factor the preset uses.
    pub fn crf(self) -> u8 {
        match self {
            ExportPreset::TikTok | ExportPreset::Reels | ExportPreset::Shorts | ExportPreset::YouTube => 20,
            ExportPreset::None => 20,
        }
    }

    /// The target bitrate in kbps, or 0 for VBR.
    pub fn bitrate_kbps(self) -> u32 {
        match self {
            ExportPreset::TikTok | ExportPreset::Reels | ExportPreset::Shorts => 5_000,
            ExportPreset::YouTube => 8_000,
            ExportPreset::None => 0,
        }
    }
}

/// What the window decides about an export: where it goes, how good it is,
/// and any rasterised titles rejoining as image clips.
#[derive(Clone, Debug, Default)]
pub struct ExportSpec {
    /// The file to write.
    pub output: String,
    /// Constant rate factor; lower is better quality and a bigger file.
    pub crf: u8,
    /// The x264 speed/size preset name, e.g. "medium".
    pub preset: String,
    /// What to encode to.
    pub codec: VideoCodec,
    /// Ten bits a channel rather than eight.
    pub ten_bit: bool,
    /// VBR (the CRF carries the quality) or CBR (the bitrate is the
    /// target). VBR by default, so the sheet's Advanced section being off
    /// means the file is what it always was.
    pub rate_mode: concat_media::RateMode,
    /// Target bitrate in kbps, used when `rate_mode` is CBR.
    pub bitrate_kbps: u32,
    /// The levels the file is written in and tagged with. Video range,
    /// 16-235, unless the sheet's Advanced section says full.
    /// https://github.com/jub0t/Concat/issues/103
    pub color_range: ColorRange,
    /// An HDR timeline written as HDR, its own HLG or PQ, rather than
    /// tone-mapped to SDR. Nothing for an SDR timeline.
    pub hdr: bool,
    /// A social-media preset: TikTok, Reels, Shorts or YouTube. When set,
    /// it overrides the sheet's resolution, rate, codec and bitrate.
    pub export_preset: ExportPreset,
}

/// One progress report: which frame of how many, in which stage.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Progress {
    /// Frames done.
    pub frame: i64,
    /// Frames in total.
    pub total: i64,
    /// What the exporter is doing: "rendering", "mixing audio", "muxing";
    /// "rendering in software" ([`concat_export::RENDERING_IN_SOFTWARE`])
    /// when the hardware encoder stopped part way and the video is being
    /// rendered again from its first frame on the CPU, the frame count
    /// back at nothing.
    pub stage: &'static str,
}

/// The session flattened into a request the engine can render.
pub fn request(session: &Session, spec: &ExportSpec, titles: Vec<ExportClip>) -> ExportRequest {
    request_for(
        &session.document(),
        std::path::Path::new(session.path()),
        spec,
        titles,
    )
}

/// [`request`] from a copy of the edit and its folder rather than the
/// session, for a thread of the export's own: the window hands over a
/// snapshot and goes on answering while the flattening is done. The
/// frame and rate of the sequence showing; an empty request when the
/// document shows none.
pub fn request_for(
    project: &concat_doc::Document<concat_doc::model::Model>,
    project_dir: &std::path::Path,
    spec: &ExportSpec,
    titles: Vec<ExportClip>,
) -> ExportRequest {
    let showing = project.view.showing;
    let frame = showing
        .and_then(|sequence| project.sequences.get(sequence))
        .map_or_else(concat_doc::model::Frame::hd, |sequence| {
            sequence.frame.clone()
        });
    let mut clips = match showing {
        Some(sequence) => concat_export::flatten::clips(project, sequence, Some(project_dir)),
        None => Vec::new(),
    };
    clips.extend(titles);
    let resume = resume_for(project, &clips);
    let canvas = frame.canvas;
    ExportRequest {
        output: spec.output.clone(),
        width: frame.width.get(),
        height: frame.height.get(),
        rate_num: i64::from(frame.rate.num()),
        rate_den: i64::from(frame.rate.den()),
        crf: spec.crf,
        preset: spec.preset.clone(),
        codec: spec.codec,
        ten_bit: spec.ten_bit,
        rate_mode: spec.rate_mode,
        bitrate_kbps: spec.bitrate_kbps,
        color_range: spec.color_range,
        color_space: concat_export::ColorSpace::of(&frame.color),
        hdr: spec.hdr,
        export_preset: match spec.export_preset {
            ExportPreset::None => None,
            p => Some(p.name().to_owned()),
        },
        effect_time_offset: 0.0,
        canvas: [canvas.r, canvas.g, canvas.b, canvas.a],
        clips,
        resume,
    }
}

/// What the edit is, so an export of it that stops is taken up where it
/// stopped (see `concat_export::parts`): the project as it would be saved,
/// and every file its clips read by size and time of change, so a file
/// replaced under the same name is not taken for the one already drawn.
/// None when the project will not write, and the export starts over.
fn resume_for(
    project: &concat_doc::Document<concat_doc::model::Model>,
    clips: &[ExportClip],
) -> Option<concat_export::parts::Resume> {
    let mut text = concat_doc::file::write(project);
    let mut paths: Vec<&str> = clips.iter().map(|clip| clip.path.as_str()).collect();
    paths.sort_unstable();
    paths.dedup();
    for path in paths {
        let stamp = std::fs::metadata(path)
            .map(|meta| (meta.len(), meta.modified().ok()))
            .ok();
        text.push_str(&format!("\n{path} {stamp:?}"));
    }
    Some(concat_export::parts::Resume {
        key: concat_export::parts::digest(&text),
        ..Default::default()
    })
}

/// Renders `request` and returns the path written, reporting through
/// `progress` and stopping at the next frame once `cancel` is set, which
/// ends it with [`Halt::Cancelled`]. Blocks for the whole render: run it on
/// its own thread. Draws on a device of its own; [`run_on`] draws on one
/// the caller lends.
pub fn run(
    request: &ExportRequest,
    cancel: &AtomicBool,
    progress: impl FnMut(Progress),
) -> Result<String, Halt> {
    run_on(request, None, cancel, progress)
}

/// [`run`] drawing on `compositor` where the caller has one to lend: the
/// window's, a sibling of its monitor's (see `Monitor::sibling`), so the
/// export draws on the device that has drawn the monitor all along rather
/// than opening a second one through the drivers, which on Windows laptops
/// with NVIDIA chips took the app down at the first frame (issue #202).
/// `None` draws as [`run`] does.
pub fn run_on(
    request: &ExportRequest,
    compositor: Option<WgpuCompositor>,
    cancel: &AtomicBool,
    mut progress: impl FnMut(Progress),
) -> Result<String, Halt> {
    // What a death part way through needs to be read: what was asked for,
    // which stage it was in, and how far that stage had got. The stages
    // and every quarter of one are a handful of lines an export.
    let fps = request.rate_num as f64 / request.rate_den.max(1) as f64;
    log::info!(
        "export: {}x{} {fps:.3} fps · {}{} · {} kbps · {} clips",
        request.width,
        request.height,
        request.codec.name(),
        if request.ten_bit { " 10-bit" } else { "" },
        request.bitrate_kbps,
        request.clips.len(),
    );
    let mut stage_now = "";
    let mut quarter = 0;
    let mut reached = (0, 0);
    let mut report = |frame: i64, total: i64, stage: &'static str| {
        if stage != stage_now {
            log::info!("export: {stage} · {total} frames");
            stage_now = stage;
            quarter = 0;
        }
        let now = if total > 0 { frame * 4 / total } else { 0 };
        if (1..4).contains(&now) && now > quarter {
            log::info!("export: {stage} · frame {frame} of {total}");
            quarter = now;
        }
        reached = (frame, total);
        progress(Progress {
            frame,
            total,
            stage,
        });
    };
    let result = render_on(
        request,
        compositor,
        Reporter {
            progress: &mut report,
            cancel,
        },
    );
    // How it ended, and where its time went, is the engine's own line
    // (`render_on`); this adds only how far a stopped one had got.
    if result.is_err() {
        let (frame, total) = reached;
        log::info!("export: stopped in {stage_now} at frame {frame} of {total}");
    }
    result
}

/// The slot for the one export that can run at a time - enforced, not
/// documented: a second export while one runs is refused instead of racing
/// the first for its temp files and cancel flag.
#[derive(Clone, Default)]
pub struct Exporter {
    slot: Arc<SingleFlight>,
}

impl Exporter {
    /// An idle exporter.
    pub fn new() -> Self {
        Self::default()
    }

    /// Claims the slot for a new export, whose cancel flag the render polls.
    pub fn begin(&self) -> Result<Job, String> {
        self.slot.begin("export")
    }

    /// Asks the running export to stop at the next frame. Idle is a no-op.
    pub fn cancel(&self) {
        self.slot.cancel();
    }

    /// Whether an export is running.
    pub fn is_busy(&self) -> bool {
        self.slot.is_busy()
    }
}
