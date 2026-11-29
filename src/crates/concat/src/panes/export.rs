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
use concat_host::export::{self, ExportSpec};
use concat_media::ColorRange;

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
    TenBitChanged(bool),
    /// For an HDR timeline: written HDR (true), or tone-mapped to SDR.
    HdrChanged(bool),
    /// The target bitrate field, in Mbps: the bitrate becomes a custom one.
    BitrateChanged(f32),
    /// Apply TikTok-ready vertical upload defaults: H.264 MP4, 8-bit SDR, 30 fps, 10 Mbps.
    ApplyTikTokPreset,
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
    /// The phone has moved the file to where it shows it - the path under
    /// the phone's storage - or could not, and the file is where it was.
    Published(Result<String, String>),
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
    /// When the render started, for a real ETA.
    started_at: Option<std::time::Instant>,
}

impl Default for ExportPane {
    fn default() -> Self {
        Self {
            open: false,
            name: "Untitled".into(),
            // An iPhone's sandbox has no Movies the app may make, as it has
            // no Desktop (#299); Documents is the folder Files shows, and a
            // finished export goes on to Photos from there.
            folder: home_folder(if cfg!(target_os = "ios") {
                "Documents/Exports"
            } else {
                "Movies"
            }),
            resolution: 2,
            rate: 0,
            custom: false,
            codec: 0,
            ten_bit: false,
            sdr: false,
            bitrate: 8000,
            phase: ExportPhase::Idle,
            progress: 0.0,
            stage: String::new(),
            message: String::new(),
            written: String::new(),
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
                self.follow_canvas(studio);
                // For beginner Threads projects, automatically pick the smoothest
                // TikTok-ready export settings matching the background video's native
                // FPS (1:1 cadence, zero 30->59.94 judder) and capped cleanly at 1080p.
                if let Some(bg_rate) = threads_bg_native_rate(studio) {
                    let ladder = Self::ladder(studio);
                    let target_short = Self::own_short(studio).min(1080);
                    if let Some(rung) = ladder.iter().position(|&r| r == target_short) {
                        self.resolution = rung;
                    }
                    let rates = Self::rates(studio);
                    if let Some(idx) = rates
                        .iter()
                        .position(|&(n, d)| n * bg_rate.1 == bg_rate.0 * d)
                    {
                        self.rate = idx;
                    }
                    self.codec = concat_media::VideoCodec::ALL
                        .iter()
                        .position(|c| *c == concat_media::VideoCodec::H264)
                        .unwrap_or(0);
                    self.ten_bit = false;
                    self.sdr = true;
                    let fps = crate::studio::fps_of(bg_rate.0, bg_rate.1.max(1));
                    self.bitrate = if fps > 35.0 { 14_000 } else { 10_000 };
                    self.custom = true;
                }
            }
            ExportMsg::Close => self.open = false,
            ExportMsg::NameEdited(name) => self.name = name,
            ExportMsg::RateChanged(index) => {
                self.rate = (index.max(0) as usize).min(Self::rates(studio).len() - 1);
            }
            // A codec this device cannot encode is not taken: the picker
            // says so under it, and the choice before stands.
            ExportMsg::CodecChanged(index) => {
                let index = (index.max(0) as usize).min(concat_media::VideoCodec::ALL.len() - 1);
                if writable(concat_media::VideoCodec::ALL[index]) {
                    self.codec = index;
                }
            }
            ExportMsg::TenBitChanged(on) => self.ten_bit = on,
            ExportMsg::HdrChanged(on) => self.sdr = !on,
            ExportMsg::BitrateChanged(mbps) => {
                if mbps.is_finite() {
                    self.bitrate = ((mbps * 1000.0).round() as u32).clamp(500, 400_000);
                    self.custom = true;
                }
            }
            ExportMsg::ApplyTikTokPreset => self.apply_tiktok_preset(studio),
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
                self.written = written.clone();
                // A phone moves the file to where its gallery shows it, and
                // the sheet says "finished" once it is there.
                let handed = platform::publish_export(written.into(), |result| {
                    on_ui(move |studio, _, _| {
                        studio.handle(Msg::Export(ExportMsg::Published(result)));
                    });
                });
                if !handed {
                    studio.notify(&t("export.exportFinished"), false);
                }
            }
            ExportMsg::Published(Ok(path)) => {
                self.written = path;
                studio.notify(&t("export.exportFinished"), false);
            }
            ExportMsg::Published(Err(error)) => {
                let folder = platform::published_folder().unwrap_or_default();
                studio.notify(&tf("export.couldNotPublish", &[&folder, &error]), true);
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
        let video = studio.project().active().video;
        Self::rates_around((video.rate_num, video.rate_den.max(1)))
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
    /// one YouTube asks uploads at for the frame - 5 Mbps at 720p, 8 at
    /// 1080p, 16 at 1440p and 40 at 4K, half again above 30 fps - which
    /// every other platform takes too, less for HEVC and AV1, which spend
    /// fewer bits on the same picture, and a quarter more at ten bits.
    /// Rounded to half a megabit, as a person would say it. The
    /// recommended one follows the frame, the rate and the codec until a
    /// bitrate is typed.
    pub fn target_kbps(&self, studio: &Studio) -> u32 {
        if self.custom {
            return self.bitrate;
        }
        let (width, height) = self.size(studio);
        let (num, den) = self.rate(studio);
        let fps = num as f32 / den.max(1) as f32;
        let base = match width.min(height) {
            0..=480 => 2_500.0,
            481..=720 => 5_000.0,
            721..=1080 => 8_000.0,
            1081..=1440 => 16_000.0,
            _ => 40_000.0,
        };
        let motion = if fps > 30.5 { 1.5 } else { 1.0 };
        let deep = if self.deep(studio) { 1.25 } else { 1.0 };
        let kbps = base * motion * self.codec(studio).size_factor() * deep;
        ((kbps / 500.0).round() * 500.0).max(500.0) as u32
    }

    /// The file's size, in bytes: the bitrate is an average the encoder
    /// keeps to, so this is what is written, give or take.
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
        let see_through = studio.timeline().video.canvas[3] < 255;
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
            && studio.timeline().video.color_space.is_hdr()
            && !self.sdr
            && deep.ten_bit_available()
            && writable(deep)
    }

    /// Whether the file is written at ten bits: HDR always, SDR when the
    /// switch asks and the codec can be written that deep here.
    pub fn deep(&self, studio: &Studio) -> bool {
        self.hdr(studio) || (self.ten_bit && self.codec(studio).ten_bit_available())
    }

    /// Configures the sheet for smooth TikTok uploads: MP4 (H.264), 8-bit SDR,
    /// 1080p max (crisp & butter-smooth on every device without 2K/4K stutter),
    /// exact 1:1 timeline native FPS when within 23.9–60 fps (preventing 30→59.94
    /// frame-duplication judder), and 10–14 Mbps bitrate.
    pub fn apply_tiktok_preset(&mut self, studio: &Studio) {
        let video = studio.project().active().video;
        // Cap export resolution at 1080p (or keep the project's own size if <= 1080p)
        // so beginners never accidentally export heavy 1440p/4K files that stutter on playback.
        let ladder = Self::ladder(studio);
        let own = Self::own_short(studio);
        let target_short = own.min(1080);
        if let Some(rung) = ladder.iter().position(|&r| r == target_short) {
            self.resolution = rung;
        } else {
            self.resolution = Self::own_rung(studio);
        }
        self.apply_tiktok_preset_for_rate((video.rate_num, video.rate_den.max(1)));
    }

    pub fn apply_tiktok_preset_for_rate(&mut self, own_rate: (i64, i64)) {
        self.codec = concat_media::VideoCodec::ALL
            .iter()
            .position(|codec| *codec == concat_media::VideoCodec::H264)
            .unwrap_or(0);
        self.ten_bit = false;
        self.sdr = true;
        let fps = crate::studio::fps_of(own_rate.0, own_rate.1.max(1));
        let rates = Self::rates_around(own_rate);
        // Preserve the timeline's exact 1:1 native FPS whenever it's already a standard
        // smooth TikTok rate (23.9..=60.0 fps); only snap to 30 fps for unusual rates.
        self.rate = if (23.9..=60.1).contains(&fps) {
            0
        } else {
            rates
                .iter()
                .position(|&(num, den)| num == 30 && den == 1)
                .unwrap_or(0)
        };
        let export_rate = rates[self.rate.min(rates.len() - 1)];
        let export_fps = crate::studio::fps_of(export_rate.0, export_rate.1.max(1));
        self.bitrate = if export_fps > 35.0 { 14_000 } else { 10_000 };
        self.custom = true;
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
        if studio.timeline().clips.is_empty() {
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
        let project = session.project().clone();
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
                // phone, a sandbox that forbids it - or when
                // CONCAT_EXPORT_IN_PROCESS is set, the export runs here, as
                // it always did.
                #[cfg(not(target_os = "ios"))]
                if std::env::var_os("CONCAT_EXPORT_IN_PROCESS").is_none()
                    && let Ok(program) = std::env::current_exe()
                {
                    let apart = concat_host::export_apart::Order::new(
                        project.clone(),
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
        let clips = studio.timeline().clips.len();
        let titles = studio
            .timeline()
            .clips
            .iter()
            .filter(|clip| clip.kind == concat_project::model::ClipKind::Text)
            .count();
        let container = self.codec(studio).container();
        ExportData {
            open: self.open,
            name: self.name.as_str().into(),
            // Where the file ends up: on a phone, the folder its gallery
            // shows, not the app's own that the export writes into.
            // The name as it will be written: trimmed, as `begin` trims it.
            path: match platform::published_folder() {
                Some(folder) => format!("{folder}/{}.{container}", self.name.trim()),
                None => format!(
                    "{}/{}.{container}",
                    self.folder.trim_end_matches('/'),
                    self.name.trim()
                ),
            }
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
            h264_encodable: writable(concat_media::VideoCodec::H264),
            hevc_encodable: writable(concat_media::VideoCodec::Hevc),
            av1_encodable: writable(concat_media::VideoCodec::Av1),
            prores_encodable: writable(concat_media::VideoCodec::ProRes4444),
            vp9_alpha_encodable: writable(concat_media::VideoCodec::Vp9Alpha),
            see_through: studio.timeline().video.canvas[3] < 255,
            keeps_alpha: self.codec(studio).keeps_alpha(),
            rate_controlled: self.codec(studio).rate_controlled(),
            ten_bit: self.ten_bit,
            hdr_timeline: studio.timeline().video.color_space.is_hdr(),
            hdr: self.hdr(studio),
            deep_available: concat_media::VideoCodec::ALL
                .iter()
                .any(|codec| codec.ten_bit_available()),
            hdr_label: match studio.timeline().video.color_space {
                concat_project::model::ColorSpace::Pq => "HDR (PQ)",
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
                        match studio.timeline().video.color_space {
                            concat_project::model::ColorSpace::Pq => "PQ",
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
            done_size: bytes(self.size_bytes(studio)).into(),
            empty: clips == 0,
            tiktok_preset_active: self.codec(studio) == concat_media::VideoCodec::H264
                && !self.deep(studio)
                && self.custom
                && self.bitrate == 10_000
                && self.rate(studio) == (30, 1),
        }
    }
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

/// For a Threads project with a background video on its bottom track, returns the background
/// video's snapped native frame rate so Export defaults to exact 1:1 smooth cadence.
fn threads_bg_native_rate(studio: &Studio) -> Option<(i64, i64)> {
    let project = studio.project();
    let is_threads = project
        .media
        .iter()
        .any(|m| m.name.to_ascii_lowercase().starts_with("threads-card-"));
    if !is_threads {
        return None;
    }
    let bg_tid = crate::panes::start::background_track_id(project)?;
    let bg_clip = project
        .active()
        .clips
        .iter()
        .find(|c| c.track_id == bg_tid && c.kind == concat_project::model::ClipKind::Video)?;
    let media = project.media.iter().find(|m| m.id == bg_clip.media_id)?;
    let fraction = media.frame_rate_fraction.as_deref().and_then(|s| {
        let (n, d) = s.split_once('/')?;
        Some((n.parse::<i64>().ok()?, d.parse::<i64>().ok()?))
    });
    crate::panes::start::snap_standard_rate(fraction, media.frame_rate)
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[test]
    fn tiktok_preset_configures_h264_sdr_30fps_10mbps() {
        let mut pane = ExportPane::default();
        pane.ten_bit = true;
        pane.codec = 2;
        // Standard smooth rates (24/30/60 fps) are kept 1:1 to avoid frame-duplication judder.
        pane.apply_tiktok_preset_for_rate((30, 1));
        assert_eq!(
            concat_media::VideoCodec::ALL[pane.codec],
            concat_media::VideoCodec::H264
        );
        assert!(!pane.ten_bit);
        assert!(pane.sdr);
        assert!(pane.custom);
        assert_eq!(pane.bitrate, 10_000);
        let rates30 = ExportPane::rates_around((30, 1));
        assert_eq!(rates30[pane.rate], (30, 1));

        // 60 fps footage stays 60 fps with higher 14 Mbps bitrate.
        pane.apply_tiktok_preset_for_rate((60, 1));
        let rates60 = ExportPane::rates_around((60, 1));
        assert_eq!(rates60[pane.rate], (60, 1));
        assert_eq!(pane.bitrate, 14_000);

        // Unusual low rates (e.g. 10 fps) snap up to 30 fps.
        pane.apply_tiktok_preset_for_rate((10, 1));
        let rates10 = ExportPane::rates_around((10, 1));
        assert_eq!(rates10[pane.rate], (30, 1));
    }
}
