// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah and Concat contributors

//! The export sheet: the form, the running render, and the result.
//!
//! The first pane cut out of the window's controller, and the shape every
//! later one follows. The pane owns its state; every way it can change -
//! a field edited, a button pressed, a worker reporting - is one
//! [`ExportMsg`]; [`ExportPane::update`] is the only code that changes the
//! state; and [`ExportPane::data`] is the one place its Slint rows are
//! built. The controller it needs for context - the session, the output
//! size, the job slots - is handed to `update` as the studio, which the
//! pane reads and asks things of but never reaches into for its own
//! fields.

use concat_core::Halt;
use concat_doc::model::{ColorSpace, Frame};
use concat_host::export::{self, ExportPreset, ExportSpec};
use concat_media::ColorRange;

use crate::doc_view;

/// The frame of the sequence showing, as an export of it is made; HD when
/// nothing is showing.
fn showing_frame(studio: &Studio) -> Frame {
    doc_view::sequence(studio.doc()).map_or_else(Frame::hd, |sequence| sequence.frame.clone())
}

/// Whether a picture in this colour is HDR.
fn is_hdr(color: &ColorSpace) -> bool {
    matches!(color, ColorSpace::Hlg | ColorSpace::Pq)
}

use crate::format::{bytes, eta};
use crate::host::{on_ui, spawn_export};
use crate::i18n::{self, t, tf};
use crate::panes::Msg;
use crate::platform;
use crate::studio::{AUDIO_BPS, EXPORT_CRF, EXPORT_SHORT_SIDES, RATES, Studio, home_folder};
use crate::ui::{ExportData, ExportPhase};
use slint::{ModelRc, SharedString, VecModel};

/// Everything that can happen to the export sheet.
#[derive(Clone, Debug)]
pub enum ExportMsg {
    /// The sheet is asked for: the menu, the tray button or ⌘E.
    Open,
    /// The sheet is dismissed.
    Close,
    NameEdited(String),
    RateChanged(i32),
    CodecChanged(i32),
    /// A social-media preset was picked: it overrides resolution, rate,
    /// codec and bitrate.
    PresetChanged(i32),
    TenBitChanged(bool),
    /// For an HDR timeline: written HDR (true), or tone-mapped to SDR.
    HdrChanged(bool),
    /// The target bitrate field, in Mbps: the bitrate becomes a custom one.
    BitrateChanged(f32),
    /// Back to the form after a finished or failed render.
    Again,
    /// Pick the destination folder.
    Browse,
    /// The folder the picker answered with.
    FolderChosen(String),
    /// Show the finished file in the file manager.
    Reveal,
    Start,
    /// Start over a file already there: the confirmation sheet's answer.
    Overwrite,
    Cancel,
    /// The render's worker reporting where it is.
    Progress {
        /// Of the whole, `0..=1`.
        fraction: f32,
        /// What it is doing, in the person's language.
        stage: String,
    },
    /// The render's worker is done: the file written, or why not.
    Finished(Result<String, Halt>),
}

/// The export sheet's state.
pub struct ExportPane {
    pub open: bool,
    pub name: String,
    pub folder: String,
    pub resolution: usize,
    pub rate: usize,
    /// The bitrate is the typed one, not the recommended one for the
    /// frame and the rate.
    pub custom: bool,
    /// Index into `VideoCodec::ALL`.
    pub codec: usize,
    /// Which social-media preset is active, or none.
    pub preset: usize,
    pub ten_bit: bool,
    /// An HDR timeline written tone-mapped to SDR rather than as it is.
    pub sdr: bool,
    /// The typed bitrate in kbps, the one written when `custom`.
    pub bitrate: u32,
    pub phase: ExportPhase,
    pub progress: f32,
    pub stage: String,
    pub message: String,
    /// Where the finished file is, for Reveal.
    pub written: String,
    /// How big the finished file came out, read off the disk: what the
    /// sheet says was written, never its own estimate.
    written_bytes: u64,
    /// How richly the footage on the timeline was recorded, as the bits
    /// H.264 would give each pixel of a frame to match it: the most of any
    /// one file. Read as the sheet opens; nothing when none can be read.
    footage_bpp: Option<f32>,
    /// When the render started, for a real ETA.
    started_at: Option<std::time::Instant>,
}

impl Default for ExportPane {
    fn default() -> Self {
        Self {
            open: false,
            name: "Untitled".into(),
            folder: home_folder("Movies"),
            resolution: 2,
            rate: 0,
            custom: false,
            codec: 0,
            preset: 0,
            ten_bit: false,
            sdr: false,
            bitrate: 8000,
            phase: ExportPhase::Idle,
            progress: 0.0,
            stage: String::new(),
            message: String::new(),
            written: String::new(),
            written_bytes: 0,
            footage_bpp: None,
            started_at: None,
        }
    }
}

impl ExportPane {
    /// Applies one message. The studio is the rest of the window, for
    /// what the sheet needs to know and to start; the pane's own state is
    /// `self`, and while this runs the studio's copy of it is a blank the
    /// pane must not read.
    pub fn update(&mut self, msg: ExportMsg, studio: &mut Studio) {
        match msg {
            ExportMsg::Open => {
                self.open = true;
                self.phase = ExportPhase::Idle;
                self.message.clear();
                // The timeline's own size: the one rung that can be picked;
                // and its own rate, first on the rate list. Destination
                // folder is set when the project opens (#750 / #836): the
                // project folder, or a Browse pick remembered for it.
                self.resolution = Self::own_rung(studio);
                self.rate = 0;
                self.footage_bpp = footage_bpp(studio);
                self.follow_canvas(studio);
            }
            ExportMsg::Close => self.open = false,
            ExportMsg::NameEdited(name) => self.name = name,
            ExportMsg::RateChanged(index) => {
                self.rate = (index.max(0) as usize).min(Self::rates(studio).len() - 1);
                self.preset = ExportPreset::ALL.len();
            }
            // A codec this device cannot encode is not taken: the picker
            // says so under it, and the choice before stands.
            ExportMsg::CodecChanged(index) => {
                let index = (index.max(0) as usize).min(concat_media::VideoCodec::ALL.len() - 1);
                if writable(concat_media::VideoCodec::ALL[index]) {
                    self.codec = index;
                }
                self.preset = ExportPreset::ALL.len();
            }
            /// A social-media preset was picked: it overrides resolution,
            /// rate, codec and bitrate. Picking "None" leaves the sheet's
            /// own choices alone.
            ExportMsg::PresetChanged(index) => {
                let presets = ExportPreset::ALL;
                let index = (index.max(0) as usize).min(presets.len());
                self.preset = index;
                if index < presets.len() {
                    let preset = presets[index];
                    if preset != ExportPreset::None {
                        self.apply_preset(studio, preset);
                    }
                }
            }
            ExportMsg::TenBitChanged(on) => self.ten_bit = on,
            ExportMsg::HdrChanged(on) => self.sdr = !on,
            ExportMsg::BitrateChanged(mbps) => {
                if mbps.is_finite() {
                    self.bitrate = ((mbps * 1000.0).round() as u32).clamp(500, 400_000);
                    self.custom = true;
                    self.preset = ExportPreset::ALL.len();
                }
            }
            ExportMsg::Again => {
                self.phase = ExportPhase::Idle;
                self.progress = 0.0;
            }
            // The picker runs with the studio unborrowed and answers as a
            // message of its own; see `host::after_dialog`.
            ExportMsg::Browse => {
                let title = i18n::t("export.exportTo");
                let current = self.folder.clone();
                crate::host::after_dialog(
                    move || platform::pick_folder(&title, &current),
                    |studio, _, _, folder| {
                        studio.handle(Msg::Export(ExportMsg::FolderChosen(
                            folder.to_string_lossy().into_owned(),
                        )));
                    },
                );
            }
            ExportMsg::FolderChosen(folder) => {
                self.folder = folder;
                // Remember the Browse pick for this project so the next open
                // uses it instead of the project folder (#836).
                if let Some(session) = studio.session.as_ref() {
                    let path = session.path().to_string();
                    studio
                        .prefs
                        .export_folders
                        .insert(path, self.folder.clone());
                    studio.prefs.save(&studio.host.dirs);
                }
            }
            ExportMsg::Reveal => {
                if !self.written.is_empty()
                    && let Err(error) = platform::reveal(&self.written)
                {
                    studio.notify(&i18n::tf("export.couldNotShowFile", &[&error]), true);
                }
            }
            ExportMsg::Start => self.start(studio),
            ExportMsg::Overwrite => self.begin(studio, true),
            ExportMsg::Cancel => {
                studio.host.exporter.cancel();
                self.phase = ExportPhase::Idle;
                self.progress = 0.0;
            }
            ExportMsg::Progress { fraction, stage } => {
                if self.phase == ExportPhase::Running {
                    // Gone back: the export started again from its first
                    // frame on the slower encoder, and the time left is
                    // reckoned from there.
                    if fraction < self.progress {
                        self.started_at = Some(std::time::Instant::now());
                    }
                    self.progress = fraction.clamp(0.0, 1.0);
                    self.stage = stage;
                }
            }
            ExportMsg::Finished(Ok(written)) => {
                self.phase = ExportPhase::Done;
                self.progress = 1.0;
                self.written_bytes = std::fs::metadata(&written).map_or(0, |meta| meta.len());
                self.written = written;
                studio.notify(&t("export.exportFinished"), false);
            }
            // Cancelled: nothing to say. Asked for through the sheet, it
            // already went back to idle; stopped any other way, it does
            // so here rather than go on showing an export that has ended.
            ExportMsg::Finished(Err(Halt::Cancelled)) => {
                if self.phase == ExportPhase::Running {
                    self.phase = ExportPhase::Idle;
                    self.progress = 0.0;
                }
            }
            // A failure is said whatever the sheet shows: Cancel pressed
            // as an export was failing does not make its failure a cancel.
            ExportMsg::Finished(Err(Halt::Failed(error))) => {
                self.phase = ExportPhase::Failed;
                self.message = error.clone();
                studio.notify(&tf("export.exportFailed", &[&error]), true);
            }
        }
    }

    /// The resolution ladder for this project: the standard short sides,
    /// with the project's own among them where it is not already - a
    /// custom frame has its own rung - from largest to smallest.
    fn ladder(studio: &Studio) -> Vec<u32> {
        let mut rungs: Vec<u32> = EXPORT_SHORT_SIDES.to_vec();
        let own = Self::own_short(studio);
        if !rungs.contains(&own) {
            rungs.push(own);
        }
        rungs.sort_unstable_by(|a, b| b.cmp(a));
        rungs
    }

    /// The rates the sheet offers: the timeline's own first - what it is
    /// exported at unless the person picks another - then every other
    /// rate a project can be made at. A 25 fps cut used to export at 30
    /// unless someone noticed (audit 2026-10-04, #8).
    fn rates(studio: &Studio) -> Vec<(i64, i64)> {
        let rate = showing_frame(studio).rate;
        Self::rates_around((i64::from(rate.num()), i64::from(rate.den()).max(1)))
    }

    /// [`ExportPane::rates`] for a timeline at `own`.
    fn rates_around(own: (i64, i64)) -> Vec<(i64, i64)> {
        let same = |(num, den): (i64, i64)| num * own.1 == own.0 * den;
        std::iter::once(own)
            .chain(
                RATES
                    .iter()
                    .map(|&(_, num, den)| (num, den))
                    .filter(|&rate| !same(rate)),
            )
            .collect()
    }

    /// The rate the export renders at.
    fn rate(&self, studio: &Studio) -> (i64, i64) {
        let rates = Self::rates(studio);
        rates[self.rate.min(rates.len() - 1)]
    }

    /// A rate as the sheet names it: "23.976 fps", "25 fps".
    fn rate_name((num, den): (i64, i64)) -> String {
        let name = match RATES.iter().find(|&&(_, n, d)| n * den == num * d) {
            Some((name, _, _)) => (*name).to_owned(),
            None => {
                let fps = format!("{:.3}", crate::studio::fps_of(num, den));
                fps.trim_end_matches('0').trim_end_matches('.').to_owned()
            }
        };
        format!("{name} fps")
    }

    /// The project's short side, in pixels.
    fn own_short(studio: &Studio) -> u32 {
        let (width, height) = studio.output_size();
        width.min(height).max(2)
    }

    /// The rung of the ladder that is the project's own size: the one
    /// the sheet lets be picked, since an edit exports at the size it was
    /// cut at. https://github.com/jub0t/Concat/issues/109
    fn own_rung(studio: &Studio) -> usize {
        let own = Self::own_short(studio);
        Self::ladder(studio)
            .iter()
            .position(|rung| *rung == own)
            .unwrap_or(0)
    }

    /// `short` scaled along the project's aspect and rounded to even
    /// dimensions, which is what the encoder's chroma subsampling needs.
    fn frame_for(studio: &Studio, short: u32) -> (u32, u32) {
        let (project_w, project_h) = studio.output_size();
        let (project_w, project_h) = (project_w.max(1) as f64, project_h.max(1) as f64);
        let even = |side: f64| ((side / 2.0).round() as u32 * 2).max(2);
        if project_w >= project_h {
            (even(short as f64 * project_w / project_h), short)
        } else {
            (short, even(short as f64 * project_h / project_w))
        }
    }

    /// The frame the export renders at: the sheet's rung of the ladder,
    /// along the project's aspect.
    pub fn size(&self, studio: &Studio) -> (u32, u32) {
        let ladder = Self::ladder(studio);
        let short = ladder[self.resolution.min(ladder.len() - 1)];
        Self::frame_for(studio, short)
    }

    /// The bitrate the file is written at, in kbps: the typed one, or the
    /// recommended one, which follows the frame, the rate, the codec and
    /// the footage until a bitrate is typed. Rounded to half a megabit,
    /// as a person would say it.
    ///
    /// The recommended one is never less than what YouTube asks uploads
    /// at for the frame - 5 Mbps at 720p, 8 at 1080p, 16 at 1440p and 40
    /// at 4K, half again above 30 fps - which every other platform takes
    /// too, less for HEVC and AV1, which spend fewer bits on the same
    /// picture, and a quarter more at ten bits. Nor is it less than the
    /// footage was recorded at, up to twice that: a phone's 1080p is
    /// about 16 Mbps, and an export of it at 8 would throw half of it
    /// away when nobody asked for a smaller file.
    pub fn target_kbps(&self, studio: &Studio) -> u32 {
        if self.custom {
            return self.bitrate;
        }
        let (width, height) = self.size(studio);
        let (num, den) = self.rate(studio);
        let fps = num as f32 / den.max(1) as f32;
        recommended_kbps(
            (width, height),
            fps,
            self.codec(studio).size_factor() * if self.deep(studio) { 1.25 } else { 1.0 },
            self.footage_bpp,
        )
    }

    /// The file's size, in bytes, before it is written: the bitrate is an
    /// average the encoder holds to, and comes in under on footage too
    /// calm to need it, so this is the most it should come to, about.
    pub fn size_bytes(&self, studio: &Studio) -> f32 {
        let video = self.target_kbps(studio) as f32 * 1000.0;
        (video + AUDIO_BPS) * studio.duration().max(1.0) / 8.0
    }

    /// The codec a sheet opens on follows the canvas (#456): a timeline
    /// that lets something show through opens on ProRes 4444, which every
    /// editor takes with its alpha (VP9 where ProRes cannot be written),
    /// and an opaque one leaves an alpha codec picked for an overlay
    /// before for H.264, rather than writing it hundreds of megabits it
    /// has no use for. Within the sheet the pick is the person's.
    fn follow_canvas(&mut self, studio: &Studio) {
        use concat_media::VideoCodec;
        let chosen = VideoCodec::ALL[self.codec.min(VideoCodec::ALL.len() - 1)];
        let see_through = showing_frame(studio).canvas.a < 255;
        let wanted = if see_through && !chosen.keeps_alpha() {
            [VideoCodec::ProRes4444, VideoCodec::Vp9Alpha]
                .into_iter()
                .find(|codec| writable(*codec))
        } else if !see_through && chosen.keeps_alpha() {
            Some(VideoCodec::H264)
        } else {
            None
        };
        if let Some(index) =
            wanted.and_then(|codec| VideoCodec::ALL.iter().position(|c| *c == codec))
        {
            self.codec = index;
        }
    }

    /// The codec the sheet has chosen - HEVC for an HDR file where H.264
    /// was, since H.264 does not carry HDR.
    pub fn codec(&self, studio: &Studio) -> concat_media::VideoCodec {
        let codec =
            concat_media::VideoCodec::ALL[self.codec.min(concat_media::VideoCodec::ALL.len() - 1)];
        if self.hdr(studio) && codec == concat_media::VideoCodec::H264 {
            concat_media::VideoCodec::Hevc
        } else {
            codec
        }
    }

    /// Applies a social-media preset to the sheet's own fields: resolution
    /// rung, rate, codec and bitrate. Leaves `custom` false so the bitrate
    /// estimate still follows the frame and rate.
    fn apply_preset(&mut self, studio: &Studio, preset: ExportPreset) {
        // Resolution: find the ladder rung closest to the preset's short side.
        let (width, height) = preset.size();
        let short = width.min(height);
        let ladder = Self::ladder(studio);
        self.resolution = ladder
            .iter()
            .position(|rung| *rung == short)
            .unwrap_or(0);
        // Rate: find the rate matching the preset's num/den.
        let (num, den) = preset.rate();
        self.rate = Self::rates(studio)
            .iter()
            .position(|&(n, d)| n == num && d == den)
            .unwrap_or(0);
        // Codec: H.264.
        self.codec = concat_media::VideoCodec::ALL
            .iter()
            .position(|c| *c == preset.codec())
            .unwrap_or(0);
        // Bitrate: the preset's recommendation, as a custom bitrate.
        let kbps = preset.bitrate_kbps();
        if kbps > 0 {
            self.bitrate = kbps;
            self.custom = true;
        }
    }

    /// Whether the file is written HDR: the timeline is, the sheet was
    /// not told to tone-map it to SDR, and the codec an HDR file would be
    /// written in can be written at ten bits here - on a phone it cannot,
    /// and the file is tone-mapped rather than failing.
    pub fn hdr(&self, studio: &Studio) -> bool {
        let chosen =
            concat_media::VideoCodec::ALL[self.codec.min(concat_media::VideoCodec::ALL.len() - 1)];
        let deep = match chosen {
            concat_media::VideoCodec::H264 => concat_media::VideoCodec::Hevc,
            codec => codec,
        };
        // An overlay that keeps its alpha is written SDR: the export
        // tone-maps an HDR timeline for it.
        !chosen.keeps_alpha()
            && is_hdr(&showing_frame(studio).color)
            && !self.sdr
            && deep.ten_bit_available()
            && writable(deep)
    }

    /// Whether the file is written at ten bits: HDR always, SDR when the
    /// switch asks and the codec can be written that deep here.
    pub fn deep(&self, studio: &Studio) -> bool {
        self.hdr(studio) || (self.ten_bit && self.codec(studio).ten_bit_available())
    }

    /// Starts the render on a worker, once the name is a file's and no
    /// file is already there; its reports come back as messages.
    fn start(&mut self, studio: &mut Studio) {
        self.begin(studio, false);
    }

    /// [`ExportPane::start`], with `overwrite` saying the person has
    /// answered the sheet that asked about the file already there.
    fn begin(&mut self, studio: &mut Studio, overwrite: bool) {
        if studio.session.is_none() {
            return;
        }
        if doc_view::items(studio.committed()).is_empty() {
            self.phase = ExportPhase::Failed;
            self.message = t("export.nothingTimelineExport");
            return;
        }
        // The name is a file's, or the sheet says what is wrong with it: an
        // empty one wrote a hidden `.mp4`, and a slash made folders (audit
        // 2026-10-09, finding 7).
        let Some(name) = file_name(&self.name) else {
            self.phase = ExportPhase::Failed;
            self.message = t("export.nameNeedsToBeAFileName");
            return;
        };
        // A social-media preset overrides the sheet's own resolution, rate,
        // codec and bitrate before the spec is built.
        if self.preset < ExportPreset::ALL.len() {
            let preset = ExportPreset::ALL[self.preset];
            if preset != ExportPreset::None {
                self.apply_preset(studio, preset);
            }
        }
        let output = format!(
            "{}/{name}.{}",
            self.folder.trim_end_matches('/'),
            self.codec(studio).container()
        );
        // A file already there is replaced once the person has said so:
        // the confirmation sheet asks, and its answer comes back as
        // `Overwrite`. Nothing is written until then; the engine renders
        // beside the file and renames over it at the end.
        if !overwrite && std::path::Path::new(&output).exists() {
            studio.confirm = Some(crate::studio::Confirm::ReplaceExport { path: output });
            return;
        }
        let job = match studio.host.exporter.begin() {
            Ok(job) => job,
            Err(error) => {
                self.phase = ExportPhase::Failed;
                self.message = error;
                return;
            }
        };
        let Some(session) = studio.session.as_ref() else {
            return;
        };
        let spec = ExportSpec {
            output: output.clone(),
            // Unused at an average bitrate; the quality the encoder falls
            // back on were it ever not given one.
            crf: EXPORT_CRF,
            preset: "veryfast".into(),
            codec: self.codec(studio),
            ten_bit: self.deep(studio),
            rate_mode: concat_media::RateMode::Average,
            bitrate_kbps: self.target_kbps(studio),
            // Video range, what every player and every platform expects.
            color_range: ColorRange::Limited,
            hdr: self.hdr(studio),
        };
        // What the export's thread needs, taken here and nothing more: a
        // copy of the edit, its folder, the frame and the rate, and the
        // handles on the painter and the monitor. Everything that takes
        // time is done on that thread - the titles painted, which waits
        // on the fonts a preview worker holds for the whole of its batch;
        // the edit flattened; the preview's decoders closed; the GPU
        // chosen - and the window goes on answering: hundreds of captions
        // are seconds of painting on a phone, and Android closes an app
        // whose window does not answer a touch for five.
        let project = session.document();
        let project_dir = std::path::PathBuf::from(session.path());
        let (width, height) = self.size(studio);
        let (num, den) = self.rate(studio);
        let titles = std::sync::Arc::clone(&studio.host.titles);
        let monitor = studio.host.monitor.clone();

        studio.pause();
        self.phase = ExportPhase::Running;
        self.progress = 0.0;
        self.stage = t("export.preparing");
        self.message.clear();
        self.written.clear();
        self.started_at = Some(std::time::Instant::now());

        spawn_export(
            move || {
                let job = job;
                let cancel = job.cancel_flag();
                let stopped = || cancel.load(std::sync::atomic::Ordering::Relaxed);
                let mut report = |progress: export::Progress| {
                    let fraction = if progress.total > 0 {
                        progress.frame as f32 / progress.total as f32
                    } else {
                        0.0
                    };
                    let stage = match progress.stage {
                        "rendering" => t("export.renderingVideo"),
                        concat_export::RENDERING_IN_SOFTWARE => t("export.renderingInSoftware"),
                        "mixing audio" => t("export.mixingAudio"),
                        "muxing" => t("export.finalisingFile"),
                        other => other.to_owned(),
                    };
                    on_ui(move |studio, _, _| {
                        studio.handle(Msg::Export(ExportMsg::Progress { fraction, stage }));
                    });
                };
                // In a process of its own, on a device of its own, where
                // the machine can start one: a driver, decoder or encoder
                // that crashes there costs the export, and never the
                // editor (#868, #824); a crash in the driver costs one
                // try, drawn again on the CPU (#762). The
                // titles are painted there too. Where no helper starts - a
                // sandbox that forbids it - or when CONCAT_EXPORT_IN_PROCESS
                // is set, the export runs here.
                if std::env::var_os("CONCAT_EXPORT_IN_PROCESS").is_none()
                    && let Ok(program) = std::env::current_exe()
                {
                    let apart = concat_host::export_apart::Order::new(
                        &project,
                        project_dir.clone(),
                        &spec,
                        width,
                        height,
                        num,
                        den,
                    );
                    // The monitor's idle decoders let go first, as below:
                    // the chip has few decoder sessions, and the helper's
                    // own decoders need them.
                    concat_host::scheduler()
                        .pool()
                        .close_idle(std::time::Duration::ZERO);
                    if let Some(result) =
                        concat_host::export_apart::run(&program, &apart, cancel, &mut report)
                    {
                        return result;
                    }
                }
                // At the export's own frame, not the project's: a 4K export
                // of an HD edit was its captions painted at HD and scaled
                // up, soft. The API's export paints them so too.
                let Some(titles) = titles.clips_unless(&project, width, height, cancel) else {
                    return Err(Halt::Cancelled);
                };
                let titles = titles.into_iter().map(|title| title.clip).collect();
                let mut request = export::request_for(&project, &project_dir, &spec, titles);
                request.width = width;
                request.height = height;
                request.rate_num = num;
                request.rate_den = den;
                // The monitor's readers that sit idle are closed now rather
                // than ten seconds on by the sweep: on a phone up to three of
                // them hold MediaCodec decoder sessions, which the chip has
                // few of and its encoder and the export's own decoders need.
                // A reader comes back on the next frame the monitor asks of
                // it; the cached frames stay.
                let closed = concat_host::scheduler()
                    .pool()
                    .close_idle(std::time::Duration::ZERO);
                if closed > 0 {
                    log::debug!("export: closed {closed} idle preview decoder(s) before starting");
                }
                if stopped() {
                    return Err(Halt::Cancelled);
                }
                // The export draws on the window's device - a sibling of the
                // monitor's compositor - not on a second device opened
                // through the drivers for the export alone, which on Windows
                // laptops with NVIDIA chips took the whole app down at the
                // first frame with nothing in the log (issue #202). Not on
                // Vulkan, whose queue the window submits to from its own
                // thread (#324); see `Monitor::off_thread`. None there or
                // without a GPU, and the render then opens what it can.
                let compositor = monitor.off_thread();
                export::run_on(&request, compositor, cancel, &mut report)
            },
            |studio, _, _, result| studio.handle(Msg::Export(ExportMsg::Finished(result))),
        );
    }

    /// The sheet as Slint shows it.
    pub fn data(&self, studio: &Studio) -> ExportData {
        let (width, height) = self.size(studio);
        let (num, den) = self.rate(studio);
        let rate = num as f32 / den as f32;
        let placed = doc_view::items(studio.doc());
        let clips = placed.len();
        let titles = placed
            .iter()
            .filter(|(_, item)| doc_view::title(item).is_some())
            .count();
        let frame = showing_frame(studio);
        let container = self.codec(studio).container();
        ExportData {
            open: self.open,
            name: self.name.as_str().into(),
            // The name as it will be written: trimmed, as `begin` trims it.
            path: format!(
                "{}/{}.{container}",
                self.folder.trim_end_matches('/'),
                self.name.trim()
            )
            .into(),
            format: format!("{width} × {height} · {rate:.2} fps").into(),
            duration: {
                let whole = studio.duration().max(0.0) as i32;
                format!("{}:{:02}", whole / 60, whole % 60).into()
            },
            contents: if titles > 0 {
                tf("export.contentsClipsTitles", &[&clips, &titles])
            } else {
                tf("export.contentsClips", &[&clips])
            }
            .into(),
            resolution: self.resolution as i32,
            resolutions: {
                let sizes: Vec<SharedString> = Self::ladder(studio)
                    .iter()
                    .map(|rung| {
                        let (width, height) = Self::frame_for(studio, *rung);
                        format!("{width} × {height}").into()
                    })
                    .collect();
                ModelRc::new(VecModel::from(sizes))
            },
            rate: self.rate as i32,
            rates: {
                let names: Vec<SharedString> = Self::rates(studio)
                    .into_iter()
                    .map(|rate| Self::rate_name(rate).into())
                    .collect();
                ModelRc::new(VecModel::from(names))
            },
            rate_details: {
                let mut details: Vec<SharedString> =
                    vec![SharedString::new(); Self::rates(studio).len()];
                details[0] = t("export.timelineSize").into();
                ModelRc::new(VecModel::from(details))
            },
            codec: concat_media::VideoCodec::ALL
                .iter()
                .position(|codec| *codec == self.codec(studio))
                .unwrap_or(0) as i32,
            /// Index into `ExportPreset::ALL`, or `ALL.len()` for none.
            preset: self.preset as i32,
            presets: {
                let names: Vec<SharedString> = ExportPreset::ALL
                    .iter()
                    .map(|p| p.name().into())
                    .collect();
                ModelRc::new(VecModel::from(names))
            },
            h264_encodable: writable(concat_media::VideoCodec::H264),
            hevc_encodable: writable(concat_media::VideoCodec::Hevc),
            av1_encodable: writable(concat_media::VideoCodec::Av1),
            prores_encodable: writable(concat_media::VideoCodec::ProRes4444),
            vp9_alpha_encodable: writable(concat_media::VideoCodec::Vp9Alpha),
            see_through: frame.canvas.a < 255,
            keeps_alpha: self.codec(studio).keeps_alpha(),
            rate_controlled: self.codec(studio).rate_controlled(),
            ten_bit: self.ten_bit,
            hdr_timeline: is_hdr(&frame.color),
            hdr: self.hdr(studio),
            deep_available: concat_media::VideoCodec::ALL
                .iter()
                .any(|codec| codec.ten_bit_available()),
            hdr_label: match frame.color {
                ColorSpace::Pq => "HDR (PQ)",
                _ => "HDR (HLG)",
            }
            .into(),
            target: self.target_kbps(studio) as f32 / 1000.0,
            encoding: {
                // "HEVC 10-bit · hardware": the standard, the depth when it
                // is the deeper one, and whether the platform's own encoder
                // will be doing it.
                let codec = self.codec(studio);
                let mut words = vec![codec.label().to_owned()];
                if self.deep(studio) {
                    words.push("10-bit".to_owned());
                }
                if self.hdr(studio) {
                    words.push(
                        match frame.color {
                            ColorSpace::Pq => "PQ",
                            _ => "HLG",
                        }
                        .to_owned(),
                    );
                }
                if codec
                    .hardware_encoded_known(true, self.deep(studio))
                    .unwrap_or(false)
                {
                    words.push(format!("· {}", t("export.hardware")));
                }
                words.join(" ")
            }
            .into(),
            size_chosen: bytes(self.size_bytes(studio)).into(),
            phase: self.phase,
            progress: self.progress,
            stage: self.stage.as_str().into(),
            eta: if self.phase == ExportPhase::Running && self.progress > 0.02 {
                self.started_at
                    .map(|started| {
                        let elapsed = started.elapsed().as_secs_f32();
                        eta(elapsed / self.progress * (1.0 - self.progress)).into()
                    })
                    .unwrap_or_default()
            } else {
                slint::SharedString::new()
            },
            message: self.message.as_str().into(),
            done_size: bytes(self.written_bytes as f32).into(),
            // The average the file came to, sound and all, over its
            // length: what was written, to set beside what was asked.
            done_mbps: if self.written_bytes > 0 {
                format!("{:.1}", self.written_bytes as f32 * 8.0 / studio.duration().max(0.001) / 1_000_000.0)
            } else {
                String::new()
            }
            .into(),
            empty: clips == 0,
        }
    }
}

/// The bitrate recommended for a `size` frame at `fps`, in kbps, for a
/// codec that spends `factor` of H.264's bits on the same picture: the
/// upload rung for the frame, or the footage's own richness
/// (`footage_bpp`, see [`footage_bpp`]) where that is more, up to twice
/// the rung. Rounded to half a megabit.
fn recommended_kbps((width, height): (u32, u32), fps: f32, factor: f32, footage_bpp: Option<f32>) -> u32 {
    let rung = match width.min(height) {
        0..=480 => 2_500.0,
        481..=720 => 5_000.0,
        721..=1080 => 8_000.0,
        1081..=1440 => 16_000.0,
        _ => 40_000.0,
    };
    let motion = if fps > 30.5 { 1.5 } else { 1.0 };
    let upload = rung * motion * factor;
    let footage = footage_bpp.map_or(0.0, |bpp| {
        bpp * width as f32 * height as f32 * fps.max(1.0) * factor / 1000.0
    });
    let kbps = footage.min(upload * 2.0).max(upload);
    ((kbps / 500.0).round() * 500.0).max(500.0) as u32
}

/// How many of H.264's bits a file in `codec` (as the probe names it)
/// spends on a picture H.264 would: none for the intermediate and
/// lossless codecs, whose rate says how they store a picture, not how
/// much of one was kept, and for any it does not know.
fn codec_factor(codec: &str) -> Option<f32> {
    let codec = codec.to_ascii_lowercase();
    if codec.contains("hevc") || codec.contains("265") {
        Some(0.6)
    } else if codec.contains("av1") {
        Some(0.5)
    } else if codec.contains("vp9") {
        Some(0.8)
    } else if codec.contains("h264") || codec.contains("avc") || codec.contains("vp8") {
        Some(1.0)
    } else if codec.contains("mpeg4") || codec.contains("mpeg2") {
        Some(1.6)
    } else {
        None
    }
}

/// The richest footage on the showing timeline, in H.264 bits per pixel
/// of a frame: each moving picture's file size over its length, less
/// its sound, over its pixels a second and its codec's factor. `None`
/// when no file on it can be read so.
fn footage_bpp(studio: &Studio) -> Option<f32> {
    let doc = studio.doc();
    let mut seen = std::collections::HashSet::new();
    doc_view::items(doc)
        .into_iter()
        .filter_map(|(_, item)| doc_view::media_id(item))
        .filter(|id| seen.insert(*id))
        .filter_map(|id| {
            let media = doc_view::media(doc, id)?;
            if media.kind != concat_doc::model::MediaKind::Video || media.placeholder {
                return None;
            }
            let factor = codec_factor(media.video_codec.as_deref()?)?;
            let size = media.size?;
            let fps = media.rate?.display_per_second() as f32;
            let seconds = media.length?.dur().display_seconds() as f32;
            let bytes = std::fs::metadata(&media.path).ok()?.len() as f32;
            let sound = if media.has_sound { AUDIO_BPS } else { 0.0 };
            let video = (bytes * 8.0 / seconds.max(0.1) - sound).max(0.0);
            let pixels = size.width.get() as f32 * size.height.get() as f32 * fps.max(1.0);
            Some(video / pixels / factor)
        })
        .filter(|bpp| bpp.is_finite() && *bpp > 0.0)
        .reduce(f32::max)
}

/// Whether `codec` can be written here, as far as is known without
/// opening an encoder on the window's thread, which on a phone is seconds
/// of a window that does not answer. Until the start-up probe has found
/// out (`concat_media::encode::probe_encoders`), H.264 - which every
/// platform writes, a phone through its own software encoder where its
/// chip turns the export away - and whatever needs no encoder opened to
/// know.
fn writable(codec: concat_media::VideoCodec) -> bool {
    codec
        .encodable_known()
        .unwrap_or(codec == concat_media::VideoCodec::H264)
}

/// The typed name as the file's, or `None` for one that cannot be: empty
/// once trimmed, a dot or two, or holding a character no file system
/// here takes. The set is Windows' - a slash and a backslash, the colon,
/// the quote and the wildcards, the angle brackets and the bar - on every
/// platform, so a project's export is named the same wherever it is
/// opened; a control character is refused with them.
fn file_name(typed: &str) -> Option<String> {
    let name = typed.trim();
    if name.is_empty() || name.chars().all(|c| c == '.') {
        return None;
    }
    let refused = |c: char| c.is_control() || r#"/\:*?"<>|"#.contains(c);
    (!name.chars().any(refused)).then(|| name.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The bitrate recommended never throws away footage nobody asked to
    /// make smaller: a
    /// phone's 1080p at about 16 Mbps exports at 16, not YouTube's 8; a
    /// screen recording thinner than the rung gets the rung; and a
    /// camera's rich file is held to twice the rung, not copied.
    #[test]
    fn the_recommended_bitrate_follows_the_footage() {
        let hd = (1080, 1920);
        assert_eq!(recommended_kbps(hd, 30.0, 1.0, None), 8_000);
        // An iPhone's 1080p30 in H.264: about 16 Mbps, 0.26 bits a pixel.
        let phone = 16_000_000.0 / (1080.0 * 1920.0 * 30.0);
        assert_eq!(recommended_kbps(hd, 30.0, 1.0, Some(phone)), 16_000);
        // The same written as HEVC asks HEVC's share of it.
        assert_eq!(recommended_kbps(hd, 30.0, 0.6, Some(phone)), 9_500);
        // A screen recording at 2 Mbps: the rung.
        let screen = 2_000_000.0 / (1080.0 * 1920.0 * 30.0);
        assert_eq!(recommended_kbps(hd, 30.0, 1.0, Some(screen)), 8_000);
        // A camera's 100 Mbps: twice the rung, no more.
        let camera = 100_000_000.0 / (1080.0 * 1920.0 * 30.0);
        assert_eq!(recommended_kbps(hd, 30.0, 1.0, Some(camera)), 16_000);
        // 4K footage exported at 1080p is matched per pixel, not per file.
        let uhd = 44_000_000.0 / (3840.0 * 2160.0 * 30.0);
        assert_eq!(recommended_kbps(hd, 30.0, 1.0, Some(uhd)), 11_000);
    }

    #[test]
    fn codecs_are_weighed_by_what_they_keep() {
        assert_eq!(codec_factor("h264"), Some(1.0));
        assert_eq!(codec_factor("hevc"), Some(0.6));
        assert_eq!(codec_factor("prores"), None);
        assert_eq!(codec_factor("rawvideo"), None);
    }

    /// A name is a file's or the export does not start: trimmed, never
    /// empty, never a path, and none of the characters Windows refuses.
    #[test]
    fn the_file_name_is_a_file_name() {
        assert_eq!(file_name("  My cut "), Some("My cut".to_owned()));
        assert_eq!(file_name("cut.final"), Some("cut.final".to_owned()));
        assert_eq!(file_name("Ünïcödé 日本"), Some("Ünïcödé 日本".to_owned()));
        for bad in [
            "", "   ", ".", "..", "a/b", r"a\b", "c:d", "a?b", "<a>", "a|b", "a\"b", "a*", "a\tb",
        ] {
            assert_eq!(file_name(bad), None, "{bad:?}");
        }
    }

    /// The timeline's rate leads the list and is not offered twice; the
    /// NTSC fractions keep their camera names.
    #[test]
    fn the_timeline_rate_comes_first() {
        let rates = ExportPane::rates_around((25, 1));
        assert_eq!(rates[0], (25, 1));
        assert_eq!(rates.iter().filter(|rate| **rate == (25, 1)).count(), 1);
        assert_eq!(rates.len(), RATES.len());
        let rates = ExportPane::rates_around((50, 2));
        assert_eq!(rates.len(), RATES.len(), "25 written as 50/2 is still 25");
        let odd = ExportPane::rates_around((15, 1));
        assert_eq!((odd[0], odd.len()), ((15, 1), RATES.len() + 1));
        assert_eq!(ExportPane::rate_name((24000, 1001)), "23.976 fps");
        assert_eq!(ExportPane::rate_name((25, 1)), "25 fps");
        assert_eq!(ExportPane::rate_name((15, 1)), "15 fps");
        assert_eq!(ExportPane::rate_name((12500, 1000)), "12.5 fps");
    }
}
