// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah and Concat contributors

//! The launch screen's sheet: a new project's name, place, shape, size
//! and rate, the verb that opens one that already exists, and the project
//! grid's own two verbs.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use concat_host::projects;
use concat_project::commands::{ClipPatch, Command, NewMedia, TrimEdge};
use concat_project::model::{
    ClipMotion, ClipMove, KeyEase, KeyProperty, MediaKind, MediaOrigin,
};

use crate::i18n::{t, tf};
use crate::panes::threads::ThreadsBuildOptions;
use crate::platform;
use crate::studio::{
    ASPECTS, RATES, SIZES, Studio, custom_frame, custom_rate, fps_of, frame_size, home_folder,
};
use crate::ui::StartData;

/// Everything that can happen to the launch screen's sheet.
#[derive(Clone, Debug)]
pub enum StartMsg {
    /// Put up the sheet a new project is described on.
    Compose,
    /// Take it down, keeping what was typed for next time.
    Dismiss,
    NameEdited(String),
    LocationEdited(String),
    /// The frame's shape: 16:9, 9:16, 1:1, 4:3.
    AspectChanged(i32),
    /// The frame's size, as the short edge: 720p, 1080p, 4K.
    SizeChanged(i32),
    RateChanged(i32),
    /// The custom frame's sides and rate, as typed.
    CustomWidth(f32),
    CustomHeight(f32),
    CustomFps(f32),
    /// What shows where no picture covers the frame, `[r, g, b, a]`.
    CanvasChanged([u8; 4]),
    DismissError,
    /// Pick where the project folder goes.
    Browse,
    /// The folder the picker answered with.
    FolderChosen(String),
    Create,
    /// Open a project that already exists, picked from disk.
    Open,
    /// The folder the Open picker answered with.
    OpenChosen(PathBuf),
    /// Make a project of a CapCut draft, picked from CapCut's drafts.
    ImportCapcut,
    OpenRecent(String),
    ForgetRecent(String),
    /// Show a project's folder in the file manager.
    RevealRecent(String),
    /// What the projects' search field holds now.
    SearchEdited(String),
    /// How the projects are ordered: [`SORT_RECENT`] or [`SORT_NAME`].
    Sort(i32),
    /// One of the learn-and-community cards, or the version line, by the
    /// name [`link`] knows it by.
    Link(String),
    /// Files or folders dropped on the launch screen: a project folder
    /// opens, and anything else starts a new project to go into.
    Dropped(Vec<PathBuf>),
}

/// The projects in the order they were last opened, newest first.
pub const SORT_RECENT: i32 = 0;
/// The projects by name, A to Z.
pub const SORT_NAME: i32 = 1;

#[derive(Clone)]
struct SavedProjectSetup {
    name: String,
    aspect: usize,
    size: usize,
    rate: usize,
    custom_size: (u32, u32),
    custom_rate: (i64, i64),
}

struct ThreadsProjectSetup {
    options: ThreadsBuildOptions,
    saved: SavedProjectSetup,
}

pub(crate) const THREADS_MEME_DURATION: f64 = 1.5;
const CONCAT_DEFAULT_IMAGE_DURATION: f64 = 5.0;

/// The recents the grid shows: those whose name or folder holds every
/// word of the query, ignoring case, newest first or by name. A missing
/// folder is found and sorted like any other.
pub fn shown<'a>(
    recents: &'a [projects::Recent],
    query: &str,
    sort: i32,
) -> Vec<&'a projects::Recent> {
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    let mut shown: Vec<&projects::Recent> = recents
        .iter()
        .filter(|recent| {
            let name = recent.info.name.to_lowercase();
            let path = recent.info.path.to_lowercase();
            words
                .iter()
                .all(|word| name.contains(word.as_str()) || path.contains(word.as_str()))
        })
        .collect();
    if sort == SORT_NAME {
        shown.sort_by_cached_key(|recent| recent.info.name.to_lowercase());
    }
    shown
}

/// The official site, which the guides and the developer docs are pages of.
const SITE: &str = "https://concat.standalones.org";
/// The repository: the code, the issues, the releases.
pub const REPOSITORY: &str = "https://github.com/jub0t/Concat";

/// Where each of the launch screen's links goes, by the name the screen
/// sends. One table, so a moved page is one line here. Every address is a
/// page of the website's own content - src/content/guides in its
/// repository - or the repository's, and None for a name nobody sends.
/// "shortcuts" is not here: it opens Settings, not a page.
pub fn link(name: &str) -> Option<String> {
    Some(match name {
        "guides" => format!("{SITE}/guides/"),
        "report" => format!("{SITE}/guides/report-a-problem/"),
        "github" => REPOSITORY.to_owned(),
        // The gradient card: this version's "What's new" post on the
        // website's blog, the polished telling of its release notes.
        "news" => format!(
            "{SITE}/blog/whats-new-in-{}/",
            env!("CARGO_PKG_VERSION").replace('.', "-")
        ),
        // The invite the README carries.
        "discord" => "https://discord.gg/DVuPfpXfqP".to_owned(),
        // The notes for the release this build is, under the tag the
        // release workflow pushes.
        "release-notes" => format!("{REPOSITORY}/releases/tag/v{}", env!("CARGO_PKG_VERSION")),
        _ => return None,
    })
}

/// The sheet on the launch screen.
pub struct StartPane {
    /// The sheet is up. Down again once the project it describes opens,
    /// and not before: a create that fails keeps the form, and its notice,
    /// on screen.
    pub composing: bool,
    pub name: String,
    pub location: String,
    /// Index into [`ASPECTS`].
    pub aspect: usize,
    /// Index into [`SIZES`], or one past its end for a custom frame.
    pub size: usize,
    /// Index into [`RATES`], or one past its end for a custom rate.
    pub rate: usize,
    /// The custom frame, even on both sides; seeded from the preset that
    /// was picked when Custom was, so the fields start from a real frame.
    pub custom_size: (u32, u32),
    /// The custom rate, as an exact fraction.
    pub custom_rate: (i64, i64),
    /// What shows where no picture covers the frame (#456): black, as
    /// every project before it had.
    pub canvas: [u8; 4],
    pub busy: bool,
    pub error: String,
    /// The projects' search, as typed; empty shows them all.
    pub query: String,
    /// [`SORT_RECENT`] or [`SORT_NAME`].
    pub sort: i32,
    /// Media dropped on the launch screen, waiting for the project the
    /// sheet is about to make: imported into it once it opens, and let go
    /// if the sheet is put down instead.
    pub dropped: Vec<PathBuf>,
    /// A Threads extraction waiting for the regular project sheet to finish.
    threads_setup: Option<ThreadsProjectSetup>,
}

impl Default for StartPane {
    fn default() -> Self {
        Self {
            composing: false,
            name: untitled(),
            location: default_location(),
            aspect: 0,
            // 1080p, not the first of the three. The size everything else
            // in the app assumes, and the one a phone and a desk agree on.
            size: 1,
            rate: 3,
            custom_size: (1920, 1080),
            custom_rate: (30, 1),
            canvas: [0, 0, 0, 255],
            busy: false,
            error: String::new(),
            query: String::new(),
            sort: SORT_RECENT,
            dropped: Vec::new(),
            threads_setup: None,
        }
    }
}

/// Where a new project goes unless told otherwise; see [`location_on`].
/// On an iPhone the folder is made here, so that the Files app shows it
/// from the first launch and not only from the first project.
fn default_location() -> String {
    #[cfg(not(target_os = "ios"))]
    let desktop = dirs::desktop_dir();
    #[cfg(target_os = "ios")]
    let desktop = None;
    let location = location_on(std::env::consts::OS, desktop, home_folder);
    if cfg!(target_os = "ios")
        && !location.is_empty()
        && let Err(error) = std::fs::create_dir_all(&location)
    {
        log::warn!(
            "project: wanted the new-project folder {location} and could not make it: {error}; the first project makes it"
        );
    }
    location
}

/// Where a new project goes on `os`: a Concat folder on the desktop. The
/// desktop the system names, not `~/Desktop`: on Windows OneDrive often
/// moves it, and on Linux it is called what the desktop's language calls
/// it. A phone has no desk: an iPhone's live in the
/// app's Documents, the one folder of its sandbox the Files app can show:
/// `~/Desktop` there is a folder the app is not allowed to make, and every
/// new project failed with EPERM. https://github.com/jub0t/Concat/issues/299
fn location_on(os: &str, desktop: Option<PathBuf>, home: impl Fn(&str) -> String) -> String {
    match os {
        "ios" => home("Documents/Concat"),
        _ => desktop
            .map(|desktop| desktop.join("Concat").to_string_lossy().into_owned())
            .unwrap_or_else(|| home("Desktop/Concat")),
    }
}

/// What an unnamed project is called, in the interface's language: the name
/// this sheet suggests, the folder it makes, and what the title bar shows
/// until the project is named.
fn untitled() -> String {
    t("common.untitledProject")
}

/// Whether `name` is one this sheet made up rather than one somebody
/// typed: "Untitled project", or that with a number after it.
fn is_untitled(name: &str) -> bool {
    let untitled = untitled();
    let name = name.trim();
    name.is_empty()
        || name == untitled.as_str()
        || name
            .strip_prefix(untitled.as_str())
            .and_then(|rest| rest.strip_prefix(' '))
            .is_some_and(|number| number.parse::<u32>().is_ok_and(|n| n >= 2))
}

/// The first of "Untitled project", "Untitled project 2", ... whose folder
/// is not `taken`. A second new project in the same place used to be
/// refused as "already exists" until it was renamed by hand.
/// https://github.com/jub0t/Concat/issues/151
fn first_free_untitled(taken: impl Fn(&str) -> bool) -> String {
    let untitled = untitled();
    std::iter::once(untitled.clone())
        .chain((2..).map(|n| format!("{untitled} {n}")))
        .find(|name| !taken(&projects::folder_name(name)))
        .expect("the numbers do not run out")
}

impl StartPane {
    /// Opens the normal new-project sheet with vertical video defaults and
    /// remembers the user's previous choices so the quick flow does not
    /// change later project creation.
    pub fn begin_threads_creation(&mut self, options: ThreadsBuildOptions) {
        let saved = SavedProjectSetup {
            name: self.name.clone(),
            aspect: self.aspect,
            size: self.size,
            rate: self.rate,
            custom_size: self.custom_size,
            custom_rate: self.custom_rate,
        };
        let title = options.extraction.title.trim();
        self.name = if title.is_empty() {
            self.free_untitled()
        } else {
            title.to_owned()
        };
        self.aspect = ASPECTS
            .iter()
            .position(|(name, _, _)| *name == "9:16")
            .unwrap_or(0);
        self.size = SIZES
            .iter()
            .position(|(name, _)| *name == "1080p")
            .unwrap_or(1);
        // Match the background video's exact native FPS if chosen (avoiding 30->59.94 judder),
        // otherwise default to crisp, beginner-safe 30 fps.
        let bg_rate = options
            .bg_video_path
            .as_deref()
            .and_then(probe_native_video_rate);
        self.rate = if let Some((num, den)) = bg_rate {
            RATES
                .iter()
                .position(|&(_, n, d)| n * den == num * d)
                .unwrap_or_else(|| {
                    RATES
                        .iter()
                        .position(|(name, _, _)| *name == "30")
                        .unwrap_or(6)
                })
        } else {
            RATES
                .iter()
                .position(|(name, _, _)| *name == "30")
                .unwrap_or(6)
        };
        self.composing = true;
        self.error.clear();
        self.dropped.clear();
        self.threads_setup = Some(ThreadsProjectSetup { options, saved });
    }

    fn restore_project_setup(&mut self, saved: SavedProjectSetup) {
        self.name = saved.name;
        self.aspect = saved.aspect;
        self.size = saved.size;
        self.rate = saved.rate;
        self.custom_size = saved.custom_size;
        self.custom_rate = saved.custom_rate;
    }

    fn place_threads_frames(
        options: &ThreadsBuildOptions,
        project_path: &Path,
        studio: &mut Studio,
    ) {
        studio.frames_state.syncing_bg = true;
        let extraction = &options.extraction;
        let voiceovers = &options.voiceovers;
        let video = studio.project().active().video;
        let frame_w = video.width.max(360);
        let frame_h = video.height.max(640);

        let media_dir = project_path.join("media");
        let audio_dir = project_path.join("audio");
        let media_dir_ready = match std::fs::create_dir_all(&media_dir) {
            Ok(()) => true,
            Err(error) => {
                studio.notify(&format!("Could not create the media folder: {error}"), true);
                false
            }
        };
        let audio_dir_ready = match std::fs::create_dir_all(&audio_dir) {
            Ok(()) => true,
            Err(error) => {
                studio.notify(
                    &format!("Could not create the voiceover folder: {error}"),
                    true,
                );
                false
            }
        };

        // Import deduplicated per-scene meme images/videos into the project media folder.
        let mut meme_ids: HashMap<PathBuf, Option<(String, f64, bool)>> = HashMap::new();
        let mut requested_memes = 0usize;
        let mut placed_memes = 0usize;
        if media_dir_ready {
            for frame in &extraction.frames {
                let Some(source) = frame.meme_path.as_ref() else {
                    continue;
                };
                requested_memes += 1;
                if meme_ids.contains_key(source) {
                    continue;
                }
                let idx = meme_ids.len() + 1;
                let info = import_threads_meme(source, idx, &media_dir, studio);
                meme_ids.insert(source.clone(), info);
            }
        }

        // Render and import vertical gradient backdrop for bottom track T1 (always kept as fallback).
        let backdrop_rgb = if media_dir_ready {
            render_backdrop_rgb(options.card_theme, frame_w, frame_h)
        } else {
            None
        };
        let backdrop_media_id = backdrop_rgb
            .as_ref()
            .and_then(|rgb| save_and_import_jpeg(rgb, "threads-backdrop.jpg", &media_dir, studio));

        let fonts = concat_text::Fonts::new();
        let mut at = 0.0f64;
        let mut scene_cuts: Vec<f64> = Vec::with_capacity(extraction.frames.len());
        let mut last_card_clip: Option<String> = None;
        let mut cards_placed = 0usize;
        let mut audio_clips = Vec::with_capacity(extraction.frames.len());
        let mut sfx_placements: Vec<(f64, crate::threads_sfx::SfxPreset, Option<PathBuf>)> =
            Vec::new();
        let mut audio_count = 0usize;
        let mut speech_spans: Vec<(f64, f64)> = Vec::with_capacity(extraction.frames.len() + 2);
        let mut karaoke_scenes: Vec<(String, f64, f64, Vec<crate::edge_tts::WordTiming>)> =
            Vec::with_capacity(extraction.frames.len());

        // Optional opening Intro card (Logo/Icon + opening sound) at t = 0.0 before Post & Comments.
        if options.branding.intro.has_content() {
            let (intro_dur, has_intro_audio) = crate::panes::branding::apply_intro_sequence(
                &options.branding,
                options.card_theme,
                project_path,
                studio,
            );
            if intro_dur > 0.0 {
                scene_cuts.push(0.0);
                if has_intro_audio {
                    speech_spans.push((0.0, intro_dur));
                }
                at = intro_dur;
            }
        }

        for (index, frame) in extraction.frames.iter().enumerate() {
            scene_cuts.push(at);
            let mut audio_duration = voiceovers
                .get(index)
                .map(|audio| audio.duration_seconds)
                .unwrap_or_default();
            let mut voice_media_id = None;
            if audio_dir_ready && let Some(audio) = voiceovers.get(index) {
                let ext = crate::vieneu_tts::audio_extension(&audio.bytes);
                let path = audio_dir.join(format!("threads-frame-{}.{ext}", index + 1));
                match std::fs::write(&path, &audio.bytes) {
                    Ok(()) => match concat_host::media::probe(&path.to_string_lossy()) {
                        Ok(summary) => {
                            audio_duration = summary
                                .duration
                                .unwrap_or(audio_duration)
                                .max(audio_duration);
                            let mut item = summary.to_new_media();
                            item.origin = Some(MediaOrigin::Speech);
                            voice_media_id = import_media_item(item, &summary.path, studio);
                        }
                        Err(error) => log::error!(
                            "threads: could not read generated voiceover for {}: {error}",
                            frame.label
                        ),
                    },
                    Err(error) => log::error!(
                        "threads: could not save generated voiceover for {}: {error}",
                        frame.label
                    ),
                }
            }

            let scene_duration = audio_duration.max(3.5) + 0.35;
            speech_spans.push((at, at + scene_duration));
            let spoken_text = crate::tgs::spoken_text_for(frame);
            let word_timings = voiceovers
                .get(index)
                .map(|audio| audio.word_timings.clone())
                .unwrap_or_default();
            karaoke_scenes.push((
                spoken_text,
                at,
                audio_duration.max(1.0),
                word_timings,
            ));

            // Render authentic Threads mock post card PNG on T2 with subtle pop entrance.
            let has_post_video = frame.video_bytes.as_ref().is_some_and(|b| !b.is_empty());
            if media_dir_ready {
                let replying_to = if !frame.is_post
                    && !frame.id.starts_with("custom-")
                    && !extraction.post_frame.username.trim().is_empty()
                {
                    format!(
                        "{} @{}",
                        t("threads.replyingTo"),
                        extraction.post_frame.username.trim()
                    )
                } else {
                    String::new()
                };
                let avatar = frame.avatar_bytes.as_deref().and_then(decode_avatar_pixels);
                let media = frame.media_bytes.as_deref().and_then(decode_avatar_pixels);
                let spec = concat_text::threads_card::ThreadsCardSpec {
                    is_post: frame.is_post,
                    author_name: frame.author.clone(),
                    author_handle: frame.username.clone(),
                    timestamp: frame.timestamp.clone(),
                    verified: frame.verified,
                    badge: frame.label.clone(),
                    replying_to,
                    text: frame.text.clone(),
                    likes: frame.likes.clone(),
                    replies: frame.replies.clone(),
                    reposts: frame.reposts.clone(),
                    avatar,
                    media,
                    media_is_video: frame.media_is_video,
                    theme: options.card_theme,
                };
                if let Some(card_media_id) = render_and_import_card(
                    &fonts,
                    &spec,
                    backdrop_rgb.as_ref(),
                    index + 1,
                    frame_w,
                    frame_h,
                    &media_dir,
                    studio,
                ) && let Some(clip_id) = place_still_clip(
                    studio,
                    card_media_id,
                    "T2",
                    at,
                    scene_duration,
                    Some(0.40),
                ) {
                    if has_post_video {
                        // Fade the post card out right as narration finishes so the full post video fades in seamlessly.
                        studio.apply(Command::UpdateClip {
                            clip_id: clip_id.clone(),
                            patch: ClipPatch {
                                motion: Some(Some(ClipMotion {
                                    enter: Some(ClipMove {
                                        kind: "pop".to_owned(),
                                        seconds: 0.40,
                                    }),
                                    exit: Some(ClipMove {
                                        kind: "fade".to_owned(),
                                        seconds: 0.35,
                                    }),
                                    cycle: None,
                                })),
                                ..Default::default()
                            },
                        });
                    }
                    last_card_clip = Some(clip_id);
                    cards_placed += 1;
                }
            }

            if let Some(media_id) = voice_media_id {
                audio_count += 1;
                audio_clips.push(Command::AddClip {
                    media_id,
                    track_id: "T3".to_owned(),
                    start: at,
                    ripple: false,
                });
            }

            // If this Threads post/comment attaches a video, fade it in right after narration ends
            // and play the full video clip (keeping its original audio and ducking BGM under it).
            let mut post_video_dur = 0.0f64;
            if media_dir_ready
                && let Some(video_bytes) = frame.video_bytes.as_deref()
                && !video_bytes.is_empty()
                && let Some((vid_media_id, vid_dur, vid_has_audio)) =
                    import_threads_post_video(video_bytes, index + 1, &media_dir, studio)
            {
                let video_start = at + scene_duration;
                if let Some(vid_clip_id) = studio.apply(Command::AddClip {
                    media_id: vid_media_id,
                    track_id: "T2".to_owned(),
                    start: video_start,
                    ripple: false,
                }) {
                    let fade_in_s = 0.45f64.min(vid_dur * 0.25);
                    let fade_out_s = 0.35f64.min(vid_dur * 0.25);
                    studio.apply(Command::UpdateClip {
                        clip_id: vid_clip_id.clone(),
                        patch: ClipPatch {
                            name: Some(format!("threads-post-video-{}", index + 1)),
                            volume: Some(1.0),
                            fade_in: Some(0.20f64.min(vid_dur * 0.20)),
                            fade_out: Some(0.25f64.min(vid_dur * 0.20)),
                            motion: Some(Some(ClipMotion {
                                enter: Some(ClipMove {
                                    kind: "fade".to_owned(),
                                    seconds: fade_in_s,
                                }),
                                exit: Some(ClipMove {
                                    kind: "fade".to_owned(),
                                    seconds: fade_out_s,
                                }),
                                cycle: None,
                            })),
                            ..Default::default()
                        },
                    });
                    let actual_end = studio
                        .project()
                        .active()
                        .clip(&vid_clip_id)
                        .map(|c| c.start + c.duration)
                        .unwrap_or(video_start + vid_dur);
                    post_video_dur = (actual_end - video_start).max(0.5);
                    scene_cuts.push(video_start);
                    if vid_has_audio {
                        speech_spans.push((video_start, video_start + post_video_dur));
                    }
                    last_card_clip = Some(vid_clip_id);
                }
            }

            let after_scene_end = at + scene_duration + post_video_dur;
            if frame.sfx_preset != crate::threads_sfx::SfxPreset::Off {
                sfx_placements.push((after_scene_end, frame.sfx_preset, frame.sfx_path.clone()));
            }

            if let Some(source) = frame.meme_path.as_ref() {
                let meme_media = meme_ids.get(source).and_then(Option::as_ref).cloned();
                if let Some((media_id, meme_dur, is_image)) = meme_media {
                    let placed_id = if is_image {
                        place_still_clip(
                            studio,
                            media_id,
                            "T2",
                            after_scene_end,
                            meme_dur,
                            Some(0.30),
                        )
                    } else {
                        place_video_clip_trimmed(
                            studio,
                            media_id,
                            "T2",
                            after_scene_end,
                            meme_dur,
                            false,
                        )
                    };
                    if let Some(clip_id) = placed_id {
                        let meme_scale = if options.meme_scale.is_finite() && options.meme_scale > 0.0
                        {
                            options.meme_scale.clamp(0.25, 1.50)
                        } else {
                            1.0
                        };
                        if (meme_scale - 1.0).abs() > 1e-4 {
                            studio.apply(Command::SetClipTransform {
                                clip_id,
                                scale: Some(f64::from(meme_scale)),
                                offset_x: None,
                                offset_y: None,
                                rotation: None,
                                stretch_x: None,
                                stretch_y: None,
                            });
                        }
                        placed_memes += 1;
                    }
                    at = after_scene_end + meme_dur;
                } else {
                    at = after_scene_end;
                }
            } else {
                at = after_scene_end;
            }
        }

        let main_end = at.max(1.0);
        // Append optional 2-part Outro (Part 1: Affiliate video; Part 2: Thank-You / Subscribe card + voice)
        // right after the Threads Post + Comments + Memes.
        let (total_duration, affiliate_kept_audio, thank_you_speech_span) =
            if options.branding.outro.has_any() {
                crate::panes::branding::apply_outro_sequence(
                    &options.branding,
                    options.card_theme,
                    main_end,
                    options.outro_voice.as_ref(),
                    project_path,
                    studio,
                )
            } else {
                (main_end, false, None)
            };
        if let Some(span) = thank_you_speech_span {
            speech_spans.push(span);
        }
        let total_duration = total_duration.max(main_end);

        let placed_custom_bg = if let Some(pool_dir) = options.bg_pool_dir.as_ref() {
            place_threads_broll_pool(pool_dir, &scene_cuts, total_duration, studio)
        } else if let Some(bg_path) = options.bg_video_path.as_ref() {
            place_threads_background(bg_path, total_duration, studio)
        } else {
            false
        };
        if !placed_custom_bg
            && let Some(media_id) = backdrop_media_id
        {
            let _ = place_still_clip(studio, media_id, "T1", 0.0, total_duration, None);
        }

        if let Some(last_clip) = last_card_clip {
            studio.selection = vec![last_clip];
        }

        let voice_clips_added = if !audio_clips.is_empty() {
            studio
                .apply(Command::Batch {
                    commands: audio_clips,
                })
                .is_some()
        } else {
            false
        };

        // Per-scene sound effects on a dedicated SFX track.
        if audio_dir_ready && !sfx_placements.is_empty() {
            place_threads_sfx(&sfx_placements, &audio_dir, studio);
        }

        // Persist lightweight frame metadata so the in-editor Frames panel shows friendly labels
        // and remembers voice settings + spoken scripts for regenerating voiceovers.
        write_threads_frames_metadata(project_path, options);

        // 6.2 Auto-BGM loop on T4 with fade-in/out and ducking under voiceovers.
        // If the Affiliate video keeps its own audio, BGM fades out cleanly right before it!
        if audio_dir_ready && options.bgm_preset != crate::threads_bgm::BgmPreset::Off {
            let bgm_duration = if affiliate_kept_audio {
                main_end
            } else {
                total_duration
            };
            place_threads_bgm(options, bgm_duration, &speech_spans, &audio_dir, studio);
        }

        // 7.1 Dynamic word-by-word karaoke subtitles on a dedicated top track.
        if options.karaoke_style != crate::threads_karaoke::KaraokeStyle::Off
            && !karaoke_scenes.is_empty()
            && let Some(karaoke_track_id) = studio.apply(Command::AddTrack { bottom: false })
        {
            let mut karaoke_commands = Vec::new();
            for (text, scene_start, dur, timings) in &karaoke_scenes {
                karaoke_commands.extend(
                    crate::threads_karaoke::build_scene_karaoke_commands(
                        &karaoke_track_id,
                        text,
                        *scene_start,
                        *dur,
                        timings,
                        options.karaoke_style,
                    ),
                );
            }
            if !karaoke_commands.is_empty() {
                let _ = studio.apply(Command::Batch {
                    commands: karaoke_commands,
                });
            }
        }

        // 8. Channel Logo / Anti-Reup Watermark placed LAST on the topmost track
        // so it covers every frame cleanly (cards, memes, subtitles, and outro).
        if options.branding.logo.has_content() {
            let _ = crate::panes::branding::apply_logo_overlay(
                &options.branding.logo,
                total_duration,
                project_path,
                studio,
            );
        }

        if cards_placed == extraction.frames.len()
            && voice_clips_added
            && audio_count == extraction.frames.len()
        {
            studio.notify(&t("threads.voiceoversAdded"), false);
        } else {
            studio.notify(&t("threads.voiceoversImportPartial"), true);
        }
        if requested_memes > 0 {
            if placed_memes == requested_memes {
                studio.notify(&t("threads.memeAdded"), false);
            } else {
                studio.notify(&t("threads.memeImportPartial"), true);
            }
        }
        let mut export = std::mem::take(&mut studio.export);
        export.apply_tiktok_preset(studio);
        studio.export = export;
        studio.frames_state.syncing_bg = false;
    }

    /// Applies one message. The studio is the rest of the window; while
    /// this runs the studio's copy of the pane is a blank it must not read.
    pub fn update(&mut self, msg: StartMsg, studio: &mut Studio) {
        match msg {
            StartMsg::Compose => {
                self.composing = true;
                // A name somebody typed is kept for next time; one this
                // sheet made up moves on past the folders already there.
                if is_untitled(&self.name) {
                    self.name = self.free_untitled();
                }
            }
            StartMsg::Dismiss => {
                self.composing = false;
                // The notice belongs to the attempt it reported on, not to
                // the next time the sheet comes up; and so do the files
                // dropped to start it.
                self.error.clear();
                self.dropped.clear();
                if let Some(setup) = self.threads_setup.take() {
                    self.restore_project_setup(setup.saved);
                }
            }
            StartMsg::NameEdited(name) => self.name = name,
            StartMsg::LocationEdited(path) => self.location = path,
            StartMsg::AspectChanged(index) => {
                self.aspect = (index.max(0) as usize).min(ASPECTS.len() - 1);
            }
            StartMsg::SizeChanged(index) => {
                let index = (index.max(0) as usize).min(SIZES.len());
                if index == SIZES.len() && !self.custom_frame() {
                    self.custom_size = self.frame();
                }
                self.size = index;
            }
            StartMsg::RateChanged(index) => {
                let index = (index.max(0) as usize).min(RATES.len());
                if index == RATES.len() && !self.custom_rate_on() {
                    self.custom_rate = self.rate();
                }
                self.rate = index;
            }
            StartMsg::CustomWidth(width) => {
                self.custom_size = custom_frame(width, self.custom_size.1 as f32);
            }
            StartMsg::CustomHeight(height) => {
                self.custom_size = custom_frame(self.custom_size.0 as f32, height);
            }
            StartMsg::CustomFps(fps) => self.custom_rate = custom_rate(f64::from(fps)),
            StartMsg::CanvasChanged(canvas) => self.canvas = canvas,
            StartMsg::DismissError => self.error.clear(),
            // The picker runs with the studio unborrowed and answers as a
            // message of its own; see `host::after_dialog`.
            StartMsg::Browse => {
                let title = t("start.whereShouldProjectFolder");
                let current = self.location.clone();
                crate::host::after_dialog(
                    move || platform::pick_folder(&title, &current),
                    |studio, _, _, folder| {
                        studio.handle(crate::panes::Msg::Start(StartMsg::FolderChosen(
                            folder.to_string_lossy().into_owned(),
                        )));
                    },
                );
            }
            StartMsg::FolderChosen(folder) => self.location = folder,
            StartMsg::Create => self.create(studio),
            StartMsg::Open => self.open(),
            StartMsg::OpenChosen(folder) => Self::open_chosen(&folder, &self.location, studio),
            StartMsg::ImportCapcut => {
                let title = t("start.importCapcut");
                let drafts = concat_host::capcut::drafts_folder()
                    .map(|folder| folder.to_string_lossy().into_owned())
                    .unwrap_or_default();
                crate::host::after_dialog(
                    move || platform::pick_folder(&title, &drafts),
                    |studio, _, _, folder| {
                        studio.handle(crate::panes::Msg::Start(StartMsg::OpenChosen(folder)));
                    },
                );
            }
            // Both of the grid's verbs report through the toast, as Open
            // does: the sheet is down while a card is pressed, and a notice
            // inside it would go unseen.
            StartMsg::OpenRecent(path) => {
                // A folder that has gone says so in words, not as the
                // manifest file it could not read.
                if !projects::is_project(Path::new(&path)) {
                    studio.notify(&tf("start.folderMissing", &[&path]), true);
                    studio.recents = projects::recents(&studio.host.dirs.config);
                    return;
                }
                if let Err(error) = studio.open_project_at(&path) {
                    studio.notify(&error, true);
                }
            }
            StartMsg::ForgetRecent(path) => {
                if let Err(error) = projects::forget(&studio.host.dirs.config, &path) {
                    studio.notify(&error, true);
                }
                studio.recents = projects::recents(&studio.host.dirs.config);
            }
            StartMsg::RevealRecent(path) => {
                if let Err(error) = platform::reveal(&path) {
                    studio.notify(&error, true);
                }
            }
            StartMsg::SearchEdited(query) => self.query = query,
            StartMsg::Sort(sort) => {
                self.sort = if sort == SORT_NAME {
                    SORT_NAME
                } else {
                    SORT_RECENT
                };
            }
            StartMsg::Link(name) => {
                if name == "shortcuts" {
                    use crate::panes::settings::{SHORTCUTS_PAGE, SettingsMsg};
                    studio.handle(crate::panes::Msg::Settings(SettingsMsg::Open));
                    studio.handle(crate::panes::Msg::Settings(SettingsMsg::PageChanged(
                        SHORTCUTS_PAGE,
                    )));
                    return;
                }
                let Some(url) = link(&name) else {
                    log::warn!(
                        "start: the launch screen asked for a link called {name:?}, which there is none of; nothing opened"
                    );
                    return;
                };
                if let Err(error) = platform::open_link(&url) {
                    studio.notify(&tf("start.couldNotOpenLink", &[&url, &error]), true);
                }
            }
            StartMsg::Dropped(paths) => self.dropped_on(paths, studio),
        }
    }

    /// Files or folders dropped on the launch screen. A project folder
    /// among them opens, the first if there are several, as Open would;
    /// anything else is media, and puts up the new-project sheet with the
    /// files waiting to go into the project it makes.
    fn dropped_on(&mut self, paths: Vec<PathBuf>, studio: &mut Studio) {
        if self.busy {
            return;
        }
        if let Some(folder) = paths
            .iter()
            .find(|path| projects::is_project(path) || concat_host::capcut::is_draft(path))
        {
            self.dropped.clear();
            self.composing = false;
            Self::open_chosen(folder, &self.location, studio);
            return;
        }
        let media: Vec<PathBuf> = paths.into_iter().filter(|path| path.is_file()).collect();
        if media.is_empty() {
            studio.notify(&t("start.dropNothingToOpen"), true);
            return;
        }
        // A second drop while the sheet is up adds to the first.
        for path in media {
            if !self.dropped.contains(&path) {
                self.dropped.push(path);
            }
        }
        if !self.composing {
            self.update(StartMsg::Compose, studio);
        }
    }

    /// Makes the project the sheet describes and opens it. The sheet comes
    /// down with the project open behind it; a failure leaves it up, with
    /// the reason in its notice.
    fn create(&mut self, studio: &mut Studio) {
        let name = self.name.trim().to_owned();
        let name = if name.is_empty() {
            self.free_untitled()
        } else {
            name
        };
        let (width, height) = self.frame();
        let (num, den) = self.rate();
        if self.location.trim().is_empty() {
            self.error = t("start.chooseWhereProjectFolder");
            return;
        }
        let opened = projects::create(&self.location, &name, width, height, num, den, self.canvas)
            .inspect_err(|error| {
                log::error!(
                    "project: making {name} failed: {error}; the new-project sheet stays up"
                );
            })
            .and_then(|info| {
                let path = info.path.clone();
                studio.open_project(info).map(|()| PathBuf::from(path))
            });
        self.busy = false;
        match opened {
            Ok(project_path) => {
                if let Some(setup) = self.threads_setup.take() {
                    self.restore_project_setup(setup.saved);
                    Self::place_threads_frames(&setup.options, &project_path, studio);
                }
                studio.prefs.last_project_location = Some(self.location.clone());
                studio.prefs.save(&studio.host.dirs);
                self.composing = false;
                self.error.clear();
                // What was dropped to start it goes in, the way an import
                // does: probed on a worker, with its own notice.
                let dropped = std::mem::take(&mut self.dropped);
                if !dropped.is_empty() {
                    studio.handle(crate::panes::Msg::Media(
                        crate::panes::media_bin::MediaMsg::Import(dropped),
                    ));
                }
            }
            Err(error) => self.error = error,
        }
    }

    /// Opens a project folder that already exists.
    ///
    /// The folder is checked before it is read, so picking the wrong one
    /// says which folder and what was wrong with it rather than reporting a
    /// missing file by its path — which is what `projects::open` has to say
    /// about a folder that was never a project in the first place.
    ///
    /// This is also what File › Open project does, from the menu bar of a
    /// window that already has a project in it. That is why it reports
    /// through the toast rather than through the sheet's notice: the sheet
    /// is down when this is pressed, and half the presses of this never see
    /// the launch screen at all.
    ///
    /// The picker runs with the studio unborrowed, as Browse's does, and
    /// the folder comes back as [`StartMsg::OpenChosen`]; see
    /// `host::after_dialog`.
    fn open(&self) {
        let title = t("start.openAProject");
        let current = self.location.clone();
        crate::host::after_dialog(
            move || platform::pick_folder(&title, &current),
            |studio, _, _, folder| {
                studio.handle(crate::panes::Msg::Start(StartMsg::OpenChosen(folder)));
            },
        );
    }

    /// The folder Open was answered with: checked, then opened. A CapCut
    /// draft is made a project of first, under `location` - where a new
    /// project goes - and the draft itself is left as it was (#477).
    fn open_chosen(folder: &Path, location: &str, studio: &mut Studio) {
        let path = folder.to_string_lossy().into_owned();
        if !projects::is_project(folder) && concat_host::capcut::is_draft(folder) {
            Self::import_capcut(folder, location, studio);
            return;
        }
        if !projects::is_project(folder) {
            studio.notify(&tf("start.notConcatProjectFolder", &[&path]), true);
            return;
        }
        if let Err(error) = studio.open_project_at(&path) {
            studio.notify(&error, true);
        }
    }

    /// Makes a project of the CapCut draft in `folder` and opens it, saying
    /// how much of it came across: what did not is named in the log.
    fn import_capcut(folder: &Path, location: &str, studio: &mut Studio) {
        let imported = concat_host::capcut::import(folder, location);
        match imported {
            Ok(import) => {
                let left = import.notes.len();
                if let Err(error) = studio.open_project(import.project) {
                    studio.notify(&error, true);
                    return;
                }
                let said = if left == 0 {
                    t("start.capcutImported")
                } else {
                    tf("start.capcutImportedSome", &[&left])
                };
                studio.notify(&said, false);
            }
            Err(error) => {
                log::error!(
                    "project: making a project of the draft {} failed: {error}; nothing was made",
                    folder.display()
                );
                studio.notify(&tf("start.capcutImportFailed", &[&error]), true);
            }
        }
    }

    /// The first untitled name with no folder of that name where the sheet
    /// says the project goes. Any folder counts, not only a project: a new
    /// project is not made inside something that is already there.
    fn free_untitled(&self) -> String {
        let location = self.location.trim();
        if location.is_empty() {
            return untitled();
        }
        first_free_untitled(|folder| Path::new(location).join(folder).exists())
    }

    /// Whether the frame is typed rather than picked.
    fn custom_frame(&self) -> bool {
        self.size >= SIZES.len()
    }

    /// Whether the rate is typed rather than picked.
    fn custom_rate_on(&self) -> bool {
        self.rate >= RATES.len()
    }

    /// The frame the sheet describes: the typed one, or the shape at the
    /// size.
    fn frame(&self) -> (u32, u32) {
        if self.custom_frame() {
            self.custom_size
        } else {
            frame_size(self.aspect, self.size)
        }
    }

    /// The rate the sheet describes, as an exact fraction.
    fn rate(&self) -> (i64, i64) {
        if self.custom_rate_on() {
            self.custom_rate
        } else {
            let (_, num, den) = RATES[self.rate];
            (num, den)
        }
    }

    /// The sheet as Slint shows it.
    pub fn data(&self) -> StartData {
        let (width, height) = self.frame();
        let (num, den) = self.rate();
        StartData {
            composing: self.composing,
            name: self.name.as_str().into(),
            location: self.location.as_str().into(),
            aspect: self.aspect as i32,
            size: self.size as i32,
            rate: self.rate as i32,
            size_readout: format!("{width} x {height}").into(),
            canvas: slint::Color::from_argb_u8(
                self.canvas[3],
                self.canvas[0],
                self.canvas[1],
                self.canvas[2],
            ),
            custom_width: width as f32,
            custom_height: height as f32,
            custom_fps: fps_of(num, den) as f32,
            frame_aspect: width as f32 / height.max(1) as f32,
            rate_readout: format!("{num}/{den} fps").into(),
            rate_options: slint::ModelRc::from(std::rc::Rc::new(slint::VecModel::from(
                RATES
                    .iter()
                    .map(|(label, _, _)| slint::SharedString::from(format!("{label} fps")))
                    .chain(std::iter::once(t("common.custom").into()))
                    .collect::<Vec<_>>(),
            ))),
            busy: self.busy,
            error: self.error.as_str().into(),
            dropped: self.dropped.len() as i32,
            query: self.query.as_str().into(),
            sort: self.sort,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An iPhone's projects go in its Documents, whatever a desktop would
    /// have said; a desktop's go on the desktop the system names.
    #[test]
    fn each_platform_has_a_place_for_new_projects() {
        let home = |name: &str| format!("/home/{name}");
        let desktop = || Some(PathBuf::from("/desk"));
        assert_eq!(
            location_on("ios", desktop(), home),
            "/home/Documents/Concat"
        );
        assert_eq!(location_on("ios", None, home), "/home/Documents/Concat");
        assert_eq!(
            PathBuf::from(location_on("macos", desktop(), home)),
            Path::new("/desk").join("Concat")
        );
        assert_eq!(location_on("linux", None, home), "/home/Desktop/Concat");
    }

    /// The next untitled name skips every folder already there, and starts
    /// over at the plain name once that is free again.
    #[test]
    fn a_second_untitled_project_gets_a_name_of_its_own() {
        // The name is the interface's, so the test holds English while it
        // reads it: another test may choose a language at any moment.
        let _english = crate::i18n::language_lock();
        assert_eq!(first_free_untitled(|_| false), "Untitled project");
        let taken = ["Untitled project", "Untitled project 2"];
        assert_eq!(
            first_free_untitled(|folder| taken.contains(&folder)),
            "Untitled project 3"
        );
        let taken = ["Untitled project 2"];
        assert_eq!(
            first_free_untitled(|folder| taken.contains(&folder)),
            "Untitled project"
        );
    }

    /// The search finds by every word, in the name or the folder, and the
    /// sort by name ignores case; the list's own order is the recent one.
    #[test]
    fn the_projects_search_and_sort() {
        let recent = |name: &str, path: &str| projects::Recent {
            info: projects::ProjectInfo {
                canvas: [0, 0, 0, 255],
                path: path.into(),
                name: name.into(),
                width: 1920,
                height: 1080,
                rate_num: 30,
                rate_den: 1,
                opened_at: 0,
            },
            present: true,
            edited_at: None,
        };
        let list = [
            recent("beach vlog", "/v/summer/beach"),
            recent("Podcast 12", "/v/pods/12"),
            recent("Apple ad", "/v/clients/apple"),
        ];
        let names = |shown: Vec<&projects::Recent>| -> Vec<String> {
            shown
                .iter()
                .map(|recent| recent.info.name.clone())
                .collect()
        };
        assert_eq!(
            names(shown(&list, "", SORT_RECENT)),
            ["beach vlog", "Podcast 12", "Apple ad"]
        );
        assert_eq!(
            names(shown(&list, "", SORT_NAME)),
            ["Apple ad", "beach vlog", "Podcast 12"]
        );
        assert_eq!(names(shown(&list, "SUMMER", SORT_RECENT)), ["beach vlog"]);
        assert_eq!(names(shown(&list, "pod 12", SORT_RECENT)), ["Podcast 12"]);
        assert!(shown(&list, "nothing", SORT_RECENT).is_empty());
    }

    /// Every link the launch screen sends goes somewhere, and the release
    /// notes are this build's tag.
    #[test]
    fn every_link_has_an_address() {
        for name in [
            "guides",
            "report",
            "github",
            "discord",
            "news",
            "release-notes",
        ] {
            assert!(
                link(name).is_some_and(|url| url.starts_with("https://")),
                "{name}"
            );
        }
        assert_eq!(
            link("release-notes").unwrap(),
            format!("{REPOSITORY}/releases/tag/v{}", env!("CARGO_PKG_VERSION"))
        );
        assert_eq!(link("nowhere"), None);
    }

    /// Only a name the sheet made up is replaced; a typed one is kept.
    #[test]
    fn only_a_made_up_name_moves_on() {
        let _english = crate::i18n::language_lock();
        for name in [
            "",
            "  ",
            "Untitled project",
            "Untitled project 2",
            "Untitled project 41",
        ] {
            assert!(is_untitled(name), "{name:?}");
        }
        for name in [
            "My film",
            "Untitled project 1",
            "Untitled project two",
            "Untitled projects",
            "Untitled project 2 final",
        ] {
            assert!(!is_untitled(name), "{name:?}");
        }
    }

    /// Composing again after a project was made in the same place offers
    /// the next free name, not the one that would be refused.
    #[test]
    fn compose_offers_a_name_that_is_free_in_the_location() {
        let _english = crate::i18n::language_lock();
        let root = std::env::temp_dir().join(format!("concat-untitled-{}", std::process::id()));
        std::fs::create_dir_all(root.join("Untitled project")).unwrap();
        let pane = StartPane {
            location: root.to_string_lossy().into_owned(),
            ..StartPane::default()
        };
        assert_eq!(pane.free_untitled(), "Untitled project 2");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn ducking_keyframes_ramp_down_on_speech_and_lift_during_meme_gap() {
        let speech = vec![(0.0, 4.0), (5.5, 9.0)];
        let keys = build_ducking_keyframes(0.0, 10.0, &speech, 0.06, 0.22);
        assert!(keys.len() >= 4);
        assert!((keys.first().unwrap().0 - 0.0).abs() < 1e-6);
        assert!((keys.first().unwrap().1 - 0.06).abs() < 1e-6);
        // Inside the [4.0, 5.5] meme break, gain lifts to 0.22.
        assert!(
            keys.iter()
                .any(|&(at, val)| at > 0.40 && at < 0.55 && (val - 0.22).abs() < 1e-6)
        );
        // At 0.70 (inside second speech), gain is ducked to 0.06.
        assert!(
            keys.iter()
                .any(|&(at, val)| at > 0.56 && (val - 0.06).abs() < 1e-6)
        );
    }
}

pub(crate) fn import_media_item(
    item: NewMedia,
    stored_path: &str,
    studio: &mut Studio,
) -> Option<String> {
    studio.apply(Command::AddMedia { item }).or_else(|| {
        studio
            .project()
            .media
            .iter()
            .find(|media| media.path == stored_path)
            .map(|media| media.id.clone())
    })
}

/// Saves and imports a downloaded Threads post/comment video file (`MP4`) for full playback.
/// Returns `(media_id, full_duration_seconds, has_audio)`.
fn import_threads_post_video(
    video_bytes: &[u8],
    index: usize,
    media_dir: &Path,
    studio: &mut Studio,
) -> Option<(String, f64, bool)> {
    let path = media_dir.join(format!("threads-post-video-{index}.mp4"));
    if let Err(error) = std::fs::write(&path, video_bytes) {
        log::error!("threads: could not write post video #{index}: {error}");
        return None;
    }
    match concat_host::media::probe(&path.to_string_lossy()) {
        Ok(summary) if summary.kind == MediaKind::Video => {
            let dur = summary.duration.unwrap_or(5.0).max(0.5);
            let has_audio = summary.audio.is_some();
            let stored = summary.path.clone();
            let id = import_media_item(summary.to_new_media(), &stored, studio)?;
            Some((id, dur, has_audio))
        }
        Ok(summary) => {
            log::warn!(
                "threads: post video #{index} probed as {:?}, skipping playback",
                summary.kind
            );
            None
        }
        Err(error) => {
            log::error!("threads: could not probe post video #{index}: {error}");
            None
        }
    }
}

fn import_threads_meme(
    source: &Path,
    idx: usize,
    media_dir: &Path,
    studio: &mut Studio,
) -> Option<(String, f64, bool)> {
    let extension = source
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase)
        .filter(|extension| {
            matches!(
                extension.as_str(),
                "png" | "jpg" | "jpeg" | "webp" | "gif" | "mp4" | "mov" | "webm" | "mkv"
            )
        });
    let Some(extension) = extension else {
        studio.notify(&t("threads.memeUnsupported"), true);
        return None;
    };
    let path = media_dir.join(format!("threads-meme-{idx}.{extension}"));
    if let Err(error) = std::fs::copy(source, &path) {
        studio.notify(&format!("Could not copy the meme file: {error}"), true);
        return None;
    }
    match concat_host::media::probe(&path.to_string_lossy()) {
        Ok(summary) if summary.kind == MediaKind::Image => {
            let stored_path = summary.path.clone();
            let id = import_media_item(summary.to_new_media(), &stored_path, studio)?;
            Some((id, THREADS_MEME_DURATION, true))
        }
        Ok(summary) if summary.kind == MediaKind::Video => {
            let dur = summary
                .duration
                .unwrap_or(THREADS_MEME_DURATION)
                .clamp(0.5, 5.0);
            let stored_path = summary.path.clone();
            let id = import_media_item(summary.to_new_media(), &stored_path, studio)?;
            Some((id, dur, false))
        }
        _ => {
            // Fallback for FFmpeg builds without PNG/WebP decoders: transcode to JPEG.
            let bytes = std::fs::read(&path).ok()?;
            let rgb = image::load_from_memory(&bytes).ok()?.to_rgb8();
            let _ = std::fs::remove_file(&path);
            let id =
                save_and_import_jpeg(&rgb, &format!("threads-meme-{idx}.jpg"), media_dir, studio)?;
            Some((id, THREADS_MEME_DURATION, true))
        }
    }
}

pub(crate) fn place_video_clip_trimmed(
    studio: &mut Studio,
    media_id: String,
    track_id: &str,
    start: f64,
    target_duration: f64,
    mute: bool,
) -> Option<String> {
    let source_dur = studio
        .project()
        .media
        .iter()
        .find(|m| m.id == media_id)
        .and_then(|m| m.duration)
        .unwrap_or(target_duration);
    let clip_id = studio.apply(Command::AddClip {
        media_id,
        track_id: track_id.to_owned(),
        start,
        ripple: false,
    })?;
    let delta = target_duration.max(0.25) - source_dur;
    if delta < -0.02 {
        studio.apply(Command::TrimClip {
            clip_id: clip_id.clone(),
            edge: TrimEdge::End,
            delta,
            ripple: false,
        });
    }
    if mute {
        studio.apply(Command::UpdateClip {
            clip_id: clip_id.clone(),
            patch: ClipPatch {
                muted: Some(true),
                volume: Some(0.0),
                ..Default::default()
            },
        });
    }
    Some(clip_id)
}

fn parse_rate_fraction(raw: &str) -> Option<(i64, i64)> {
    let (n, d) = raw.split_once('/')?;
    let num = n.trim().parse::<i64>().ok()?;
    let den = d.trim().parse::<i64>().ok()?;
    (num > 0 && den > 0).then_some((num, den))
}

fn probe_native_video_rate(path: &Path) -> Option<(i64, i64)> {
    let summary = concat_host::media::probe(&path.to_string_lossy()).ok()?;
    if summary.kind != MediaKind::Video {
        return None;
    }
    let video = summary.video.as_ref()?;
    snap_standard_rate(
        parse_rate_fraction(&video.frame_rate_fraction),
        Some(video.frame_rate),
    )
}

/// Snaps a video's reported frame rate to the nearest standard Concat rate
/// within `23.9..=60.0 fps` so exports keep exact 1:1 native motion cadence.
pub(crate) fn snap_standard_rate(
    fraction: Option<(i64, i64)>,
    float_fps: Option<f64>,
) -> Option<(i64, i64)> {
    let fps = match fraction {
        Some((num, den)) if num > 0 && den > 0 => num as f64 / den as f64,
        _ => float_fps?,
    };
    if !fps.is_finite() || !(10.0..=120.0).contains(&fps) {
        return None;
    }
    // Prefer an exact standard rate when within 0.08 fps; otherwise cap smoothly at 30 or 60 fps.
    const CANDIDATES: &[(i64, i64)] = &[
        (24000, 1001),
        (24, 1),
        (25, 1),
        (30000, 1001),
        (30, 1),
        (48, 1),
        (50, 1),
        (60000, 1001),
        (60, 1),
    ];
    let best = CANDIDATES
        .iter()
        .copied()
        .min_by(|&(n1, d1), &(n2, d2)| {
            let e1 = ((n1 as f64 / d1 as f64) - fps).abs();
            let e2 = ((n2 as f64 / d2 as f64) - fps).abs();
            e1.total_cmp(&e2)
        })?;
    let best_fps = best.0 as f64 / best.1 as f64;
    if (best_fps - fps).abs() <= 0.15 {
        Some(best)
    } else if fps >= 45.0 {
        Some((60, 1))
    } else {
        Some((30, 1))
    }
}

/// Returns the bottom background track id (`T1` when present, or the lowest
/// non-card / non-audio track if `T1` was deleted by the user).
pub(crate) fn background_track_id(project: &concat_project::model::Project) -> Option<String> {
    let timeline = project.active();
    if timeline.tracks.iter().any(|t| t.id == "T1") {
        return Some("T1".to_owned());
    }
    let bottom = timeline.tracks.first()?;
    if matches!(bottom.id.as_str(), "T2" | "T3" | "T4") {
        return None;
    }
    let has_non_bg = timeline.clips.iter().any(|c| {
        if c.track_id != bottom.id {
            return false;
        }
        if matches!(
            c.kind,
            concat_project::model::ClipKind::Audio | concat_project::model::ClipKind::Text
        ) {
            return true;
        }
        let name = project
            .media
            .iter()
            .find(|m| m.id == c.media_id)
            .map(|m| m.name.to_ascii_lowercase())
            .unwrap_or_else(|| c.name.to_ascii_lowercase());
        name.starts_with("threads-card-")
    });
    (!has_non_bg).then(|| bottom.id.clone())
}

/// Ensures a bottom background track exists beneath `T2` and returns its id.
pub(crate) fn ensure_background_track_id(studio: &mut Studio) -> Option<String> {
    if let Some(id) = background_track_id(studio.project()) {
        return Some(id);
    }
    studio.apply(Command::AddTrack { bottom: true })
}

/// Imports and places a background video/image directly from its original path
/// (matching manual Media Bin import: no large file copy, zero proxy duplication).
pub(crate) fn place_threads_background(
    source: &Path,
    total_duration: f64,
    studio: &mut Studio,
) -> bool {
    let summary = match concat_host::media::probe(&source.to_string_lossy()) {
        Ok(summary) if matches!(summary.kind, MediaKind::Video | MediaKind::Image) => summary,
        _ => {
            studio.notify(&t("threads.bgVideoUnsupported"), true);
            return false;
        }
    };
    place_threads_background_summary(summary, total_duration, studio)
}

/// Places an already-probed background video/image summary onto the bottom track,
/// matching Concat's manual import & placement path and auto-matching timeline FPS 1:1.
pub(crate) fn place_threads_background_summary(
    summary: concat_host::media::MediaSummary,
    total_duration: f64,
    studio: &mut Studio,
) -> bool {
    if !matches!(summary.kind, MediaKind::Video | MediaKind::Image) {
        studio.notify(&t("threads.bgVideoUnsupported"), true);
        return false;
    }
    let kind = summary.kind;
    let loop_dur = summary.duration.unwrap_or(total_duration).max(0.5);
    let native_rate = (kind == MediaKind::Video)
        .then(|| {
            summary.video.as_ref().and_then(|v| {
                snap_standard_rate(parse_rate_fraction(&v.frame_rate_fraction), Some(v.frame_rate))
            })
        })
        .flatten();
    let stored = summary.path.clone();
    let Some(media_id) = import_media_item(summary.to_new_media(), &stored, studio) else {
        return false;
    };

    // Auto-match the active timeline & export preset to the background video's exact native FPS
    // (e.g. 30/1 for 30fps footage, 60/1 for 60fps footage) so preview and exported MP4 have
    // exact 1:1 cadence with zero frame-duplication judder.
    if let Some((rate_num, rate_den)) = native_rate {
        let timeline_id = studio.project().active_timeline_id.clone();
        let mut video = studio.project().active().video;
        if video.rate_num * rate_den != rate_num * video.rate_den.max(1) {
            video.rate_num = rate_num;
            video.rate_den = rate_den;
            studio.apply(Command::SetTimelineVideo { timeline_id, video });
        }
        let mut export = std::mem::take(&mut studio.export);
        export.apply_tiktok_preset(studio);
        studio.export = export;
    }

    // Proxy creation is handled automatically by Studio::request_media_art() on the exact same
    // path as manual Media Bin import (respecting scrub_copies & reusing cached proxies).
    place_background_media_on_t1(&media_id, kind, loop_dur, total_duration, studio)
}

/// Probes all video/image files inside `pool_dir` and lays out varied rotating B-roll clips
/// across `[0 .. total_duration]` on `T1` (zero file copy, native FPS match).
pub(crate) fn place_threads_broll_pool(
    pool_dir: &Path,
    scene_cuts: &[f64],
    total_duration: f64,
    studio: &mut Studio,
) -> bool {
    let paths = crate::threads_assets::scan_bg_pool_folder(pool_dir);
    let summaries: Vec<concat_host::media::MediaSummary> = paths
        .into_iter()
        .filter_map(|p| concat_host::media::probe(&p.to_string_lossy()).ok())
        .filter(|s| matches!(s.kind, MediaKind::Video | MediaKind::Image))
        .collect();
    place_broll_pool_summaries(summaries, scene_cuts, total_duration, studio)
}

/// Lays out already-probed B-roll pool summaries across `[0 .. total_duration]` on the bottom
/// background track, switching clips naturally at `scene_cuts` (and ~5s beats) to prevent
/// repetitive visuals while keeping exact 1:1 native FPS and smooth manual-import proxies.
pub(crate) fn place_broll_pool_summaries(
    summaries: Vec<concat_host::media::MediaSummary>,
    scene_cuts: &[f64],
    total_duration: f64,
    studio: &mut Studio,
) -> bool {
    if summaries.is_empty() {
        return false;
    }

    // Match active timeline & export preset to the first video's native FPS.
    let native_rate = summaries.iter().find_map(|s| {
        if s.kind != MediaKind::Video {
            return None;
        }
        s.video.as_ref().and_then(|v| {
            snap_standard_rate(parse_rate_fraction(&v.frame_rate_fraction), Some(v.frame_rate))
        })
    });

    let mut imported: Vec<(String, MediaKind, f64)> = Vec::with_capacity(summaries.len());
    for summary in summaries {
        let kind = summary.kind;
        let dur = summary.duration.unwrap_or(total_duration).max(0.5);
        let stored = summary.path.clone();
        if let Some(id) = import_media_item(summary.to_new_media(), &stored, studio) {
            imported.push((id, kind, dur));
        }
    }
    if imported.is_empty() {
        return false;
    }

    if let Some((rate_num, rate_den)) = native_rate {
        let timeline_id = studio.project().active_timeline_id.clone();
        let mut video = studio.project().active().video;
        if video.rate_num * rate_den != rate_num * video.rate_den.max(1) {
            video.rate_num = rate_num;
            video.rate_den = rate_den;
            studio.apply(Command::SetTimelineVideo { timeline_id, video });
        }
        let mut export = std::mem::take(&mut studio.export);
        export.apply_tiktok_preset(studio);
        studio.export = export;
    }

    let Some(track_id) = ensure_background_track_id(studio) else {
        return false;
    };

    let segments = crate::threads_assets::plan_broll_segments(
        imported.len(),
        scene_cuts,
        total_duration.max(1.0),
    );
    let mut placed_any = false;
    for (seg_start, seg_dur, pool_idx) in segments {
        let (ref media_id, kind, media_dur) = imported[pool_idx % imported.len()];
        let fill = needs_fill_framing(media_id, studio);
        if kind == MediaKind::Image {
            if let Some(clip_id) =
                place_still_clip(studio, media_id.clone(), &track_id, seg_start, seg_dur, None)
            {
                if fill {
                    studio.apply(Command::FrameClip {
                        clip_id,
                        framing: concat_project::model::Framing::Fill,
                        at: 0.0,
                    });
                }
                placed_any = true;
            }
            continue;
        }
        // Tile cleanly inside [seg_start .. seg_start + seg_dur] if source clip is shorter than segment.
        let mut at = seg_start;
        let seg_end = seg_start + seg_dur;
        let safe_dur = media_dur.max(0.5);
        for _ in 0..40 {
            let rem = seg_end - at;
            if rem <= 0.05 {
                break;
            }
            let clip_dur = rem.min(safe_dur);
            let Some(clip_id) =
                place_video_clip_trimmed(studio, media_id.clone(), &track_id, at, clip_dur, true)
            else {
                break;
            };
            if fill {
                studio.apply(Command::FrameClip {
                    clip_id,
                    framing: concat_project::model::Framing::Fill,
                    at: 0.0,
                });
            }
            placed_any = true;
            at += clip_dur;
        }
    }
    placed_any
}

/// Returns true when the media's aspect ratio differs meaningfully from the active timeline
/// (e.g. 16:9 landscape footage on a 9:16 vertical timeline) and therefore needs `Framing::Fill`.
pub(crate) fn needs_fill_framing(media_id: &str, studio: &Studio) -> bool {
    let project = studio.project();
    let video = project.active().video;
    let Some(item) = project.media.iter().find(|m| m.id == media_id) else {
        return false;
    };
    let (Some(mw), Some(mh)) = (item.width, item.height) else {
        return false;
    };
    if mw == 0 || mh == 0 || video.width == 0 || video.height == 0 {
        return false;
    }
    let media_aspect = f64::from(mw) / f64::from(mh);
    let frame_aspect = f64::from(video.width) / f64::from(video.height);
    (media_aspect - frame_aspect).abs() / frame_aspect > 0.01
}

/// Places an already-imported background image or looped video across `[0, total_duration]`
/// on the bottom background track (recreating a bottom track if `T1` was deleted),
/// applying `Framing::Fill` only when aspect ratios differ, and keeping loop cuts clean.
pub(crate) fn place_background_media_on_t1(
    media_id: &str,
    kind: MediaKind,
    loop_dur: f64,
    total_duration: f64,
    studio: &mut Studio,
) -> bool {
    let Some(track_id) = ensure_background_track_id(studio) else {
        return false;
    };
    let fill = needs_fill_framing(media_id, studio);

    if kind == MediaKind::Image {
        let Some(clip_id) =
            place_still_clip(studio, media_id.to_owned(), &track_id, 0.0, total_duration, None)
        else {
            return false;
        };
        if fill {
            studio.apply(Command::FrameClip {
                clip_id,
                framing: concat_project::model::Framing::Fill,
                at: 0.0,
            });
        }
        return true;
    }

    let safe_loop = loop_dur.max(0.5);
    let mut at = 0.0f64;
    let mut placed_any = false;
    for _ in 0..200 {
        let remaining = total_duration - at;
        if remaining <= 0.05 {
            break;
        }
        let clip_dur = remaining.min(safe_loop);
        let Some(clip_id) =
            place_video_clip_trimmed(studio, media_id.to_owned(), &track_id, at, clip_dur, true)
        else {
            break;
        };
        // Only apply Framing::Fill when aspect ratios differ (e.g. 16:9 on 9:16);
        // same-aspect 9:16 clips stay at native default scale 1.0 like manual placement.
        if fill {
            studio.apply(Command::FrameClip {
                clip_id,
                framing: concat_project::model::Framing::Fill,
                at: 0.0,
            });
        }
        placed_any = true;
        at += clip_dur;
    }
    placed_any
}

fn place_threads_sfx(
    placements: &[(f64, crate::threads_sfx::SfxPreset, Option<PathBuf>)],
    audio_dir: &Path,
    studio: &mut Studio,
) {
    let Some(sfx_track_id) = studio.apply(Command::AddTrack { bottom: true }) else {
        return;
    };
    let mut cached_media: HashMap<PathBuf, Option<String>> = HashMap::new();
    for (idx, (at, preset, custom_path)) in placements.iter().enumerate() {
        let src_path = match preset {
            crate::threads_sfx::SfxPreset::Off => continue,
            crate::threads_sfx::SfxPreset::Custom => {
                let Some(path) = custom_path.clone() else {
                    continue;
                };
                path
            }
            p => match crate::threads_sfx::ensure_preset_wav(&studio.host.dirs.data, *p) {
                Ok(path) => path,
                Err(_) => continue,
            },
        };
        let media_id = if let Some(existing) = cached_media.get(&src_path) {
            existing.clone()
        } else {
            let ext = src_path
                .extension()
                .and_then(|e| e.to_str())
                .map(str::to_ascii_lowercase)
                .filter(|e| !e.is_empty())
                .unwrap_or_else(|| "wav".to_owned());
            let stem = preset.slug().unwrap_or("custom");
            let dest = audio_dir.join(format!("threads-sfx-{stem}-{}.{ext}", idx + 1));
            let imported = if std::fs::copy(&src_path, &dest).is_ok() {
                concat_host::media::probe(&dest.to_string_lossy())
                    .ok()
                    .filter(|s| s.kind == MediaKind::Audio)
                    .and_then(|s| {
                        let stored = s.path.clone();
                        import_media_item(s.to_new_media(), &stored, studio)
                    })
            } else {
                None
            };
            cached_media.insert(src_path, imported.clone());
            imported
        };
        if let Some(media_id) = media_id {
            if let Some(clip_id) = studio.apply(Command::AddClip {
                media_id,
                track_id: sfx_track_id.clone(),
                start: at.max(0.0),
                ripple: false,
            }) {
                studio.apply(Command::UpdateClip {
                    clip_id,
                    patch: ClipPatch {
                        volume: Some(0.8),
                        ..Default::default()
                    },
                });
            }
        }
    }
}

fn write_threads_frames_metadata(project_path: &Path, options: &ThreadsBuildOptions) {
    let entries: Vec<serde_json::Value> = options
        .extraction
        .frames
        .iter()
        .enumerate()
        .map(|(i, frame)| {
            serde_json::json!({
                "index": i + 1,
                "label": frame.label,
                "author": if frame.username.is_empty() { frame.author.clone() } else { format!("@{}", frame.username) },
                "text": frame.text,
                "spokenText": crate::tgs::spoken_text_for(frame),
                "isPost": frame.is_post,
            })
        })
        .collect();
    let payload = serde_json::json!({
        "ttsEngine": options.tts_engine.index(),
        "refAudioPath": options.ref_audio_path.as_ref().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default(),
        "voiceId": options.voice_id,
        "voiceRate": options.voice_rate,
        "karaokeStyle": options.karaoke_style.index(),
        "cardTheme": match options.card_theme {
            concat_text::threads_card::ThreadsCardTheme::Dark => 0,
            concat_text::threads_card::ThreadsCardTheme::Light => 1,
        },
        "autoFitBg": true,
        "bgmPreset": options.bgm_preset.index(),
        "bgmName": if options.bgm_preset == crate::threads_bgm::BgmPreset::Custom {
            options
                .bgm_custom_path
                .as_ref()
                .and_then(|p| p.file_name())
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default()
        } else {
            String::new()
        },
        "bgmVolume": options.bgm_volume,
        "frames": entries,
    });
    if let Ok(bytes) = serde_json::to_vec_pretty(&payload) {
        let _ = std::fs::write(project_path.join("threads-frames.json"), bytes);
    }
}

pub(crate) fn render_backdrop_rgb(
    theme: concat_text::threads_card::ThreadsCardTheme,
    width: u32,
    height: u32,
) -> Option<image::RgbImage> {
    let png = match concat_text::threads_card::render_threads_backdrop(theme, width, height) {
        Ok(png) => png,
        Err(error) => {
            log::error!("threads: could not render backdrop: {error}");
            return None;
        }
    };
    match image::load_from_memory(&png) {
        Ok(img) => Some(img.to_rgb8()),
        Err(error) => {
            log::error!("threads: could not decode rendered backdrop: {error}");
            None
        }
    }
}

pub(crate) fn save_and_import_jpeg(
    rgb: &image::RgbImage,
    filename: &str,
    media_dir: &Path,
    studio: &mut Studio,
) -> Option<String> {
    let mut jpeg = Vec::new();
    let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 94);
    if let Err(error) = encoder.encode_image(rgb) {
        log::error!("threads: could not encode {filename}: {error}");
        return None;
    }
    let path = media_dir.join(filename);
    if let Err(error) = std::fs::write(&path, &jpeg) {
        log::error!("threads: could not write {filename}: {error}");
        return None;
    }
    match concat_host::media::probe(&path.to_string_lossy()) {
        Ok(summary) if summary.kind == MediaKind::Image => {
            let stored = summary.path.clone();
            import_media_item(summary.to_new_media(), &stored, studio)
        }
        Ok(summary) => {
            log::error!(
                "threads: unexpected media kind {:?} when probing {filename}",
                summary.kind
            );
            None
        }
        Err(error) => {
            log::error!("threads: could not probe {filename}: {error}");
            None
        }
    }
}

fn render_and_import_card(
    fonts: &concat_text::Fonts,
    spec: &concat_text::threads_card::ThreadsCardSpec,
    backdrop: Option<&image::RgbImage>,
    number: usize,
    width: u32,
    height: u32,
    media_dir: &Path,
    studio: &mut Studio,
) -> Option<String> {
    let rendered = match concat_text::threads_card::render_threads_card(fonts, spec, width, height)
    {
        Ok(rendered) => rendered,
        Err(error) => {
            log::error!("threads: could not render card {number}: {error}");
            return None;
        }
    };
    // Save transparent RGBA PNG first so any Background Video on T1 shows through behind the card.
    let png_path = media_dir.join(format!("threads-card-{number}.png"));
    if std::fs::write(&png_path, &rendered.png).is_ok() {
        if let Ok(summary) = concat_host::media::probe(&png_path.to_string_lossy())
            && summary.kind == MediaKind::Image
        {
            let stored = summary.path.clone();
            if let Some(id) = import_media_item(summary.to_new_media(), &stored, studio) {
                return Some(id);
            }
        }
        let _ = std::fs::remove_file(&png_path);
    }

    let card_rgba = match image::load_from_memory(&rendered.png) {
        Ok(img) => img.to_rgba8(),
        Err(error) => {
            log::error!("threads: could not decode rendered card {number}: {error}");
            return None;
        }
    };
    let (cw, ch) = card_rgba.dimensions();
    let mut out = if let Some(bg) = backdrop
        && bg.width() == cw
        && bg.height() == ch
    {
        bg.clone()
    } else {
        let fill = match spec.theme {
            concat_text::threads_card::ThreadsCardTheme::Dark => image::Rgb([14, 16, 22]),
            concat_text::threads_card::ThreadsCardTheme::Light => image::Rgb([242, 244, 248]),
        };
        image::RgbImage::from_pixel(cw, ch, fill)
    };

    // Straight-alpha composite the rendered Threads card over the vertical backdrop.
    for (dst, src) in out.pixels_mut().zip(card_rgba.pixels()) {
        let a = f32::from(src[3]) / 255.0;
        if a <= 0.0 {
            continue;
        }
        let inv = 1.0 - a;
        dst[0] = (f32::from(src[0]) * a + f32::from(dst[0]) * inv).round() as u8;
        dst[1] = (f32::from(src[1]) * a + f32::from(dst[1]) * inv).round() as u8;
        dst[2] = (f32::from(src[2]) * a + f32::from(dst[2]) * inv).round() as u8;
    }

    save_and_import_jpeg(&out, &format!("threads-card-{number}.jpg"), media_dir, studio)
}

fn decode_avatar_pixels(bytes: &[u8]) -> Option<concat_text::threads_card::AvatarPixels> {
    let img = image::load_from_memory(bytes).ok()?;
    let rgba = img.to_rgba8();
    let (width, height) = rgba.dimensions();
    Some(concat_text::threads_card::AvatarPixels {
        width,
        height,
        rgba: rgba.into_raw(),
    })
}

pub(crate) fn place_still_clip(
    studio: &mut Studio,
    media_id: String,
    track_id: &str,
    start: f64,
    duration: f64,
    pop_seconds: Option<f64>,
) -> Option<String> {
    let clip_id = studio.apply(Command::AddClip {
        media_id,
        track_id: track_id.to_owned(),
        start,
        ripple: false,
    })?;
    let delta = duration.max(0.25) - CONCAT_DEFAULT_IMAGE_DURATION;
    if delta.abs() > 1e-4 {
        studio.apply(Command::TrimClip {
            clip_id: clip_id.clone(),
            edge: TrimEdge::End,
            delta,
            ripple: false,
        });
    }
    if let Some(seconds) = pop_seconds {
        studio.apply(Command::UpdateClip {
            clip_id: clip_id.clone(),
            patch: ClipPatch {
                motion: Some(Some(ClipMotion {
                    enter: Some(ClipMove {
                        kind: "pop".to_owned(),
                        seconds,
                    }),
                    exit: None,
                    cycle: None,
                })),
                ..Default::default()
            },
        });
    }
    Some(clip_id)
}

fn place_threads_bgm(
    options: &ThreadsBuildOptions,
    total_duration: f64,
    speech_spans: &[(f64, f64)],
    audio_dir: &Path,
    studio: &mut Studio,
) {
    let (src_path, tag) = match options.bgm_preset {
        crate::threads_bgm::BgmPreset::Off => return,
        crate::threads_bgm::BgmPreset::Custom => {
            let Some(custom) = options.bgm_custom_path.clone() else {
                studio.notify(&t("threads.bgmCustomMissing"), true);
                return;
            };
            (custom, "custom")
        }
        preset => match crate::threads_bgm::ensure_preset_wav(&studio.host.dirs.data, preset) {
            Ok(path) => (path, preset.slug().unwrap_or("preset")),
            Err(error) => {
                studio.notify(&error, true);
                return;
            }
        },
    };
    let dest_stem = format!("threads-bgm-{tag}");
    let _ = place_bgm_audio(
        &src_path,
        &dest_stem,
        options.bgm_volume,
        total_duration,
        speech_spans,
        audio_dir,
        "T4",
        studio,
    );
}

/// Copies, probes, loops, and auto-ducks `src_path` onto `track_id` across `[0.0 .. total_duration]`.
/// Shared by Threads project creation (`start.rs`) and live in-editor BGM switching (`frames.rs`).
pub(crate) fn place_bgm_audio(
    src_path: &Path,
    dest_stem: &str,
    bgm_volume: f32,
    total_duration: f64,
    speech_spans: &[(f64, f64)],
    audio_dir: &Path,
    track_id: &str,
    studio: &mut Studio,
) -> bool {
    let _ = std::fs::create_dir_all(audio_dir);
    let ext = src_path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(str::to_ascii_lowercase)
        .filter(|ext| !ext.is_empty())
        .unwrap_or_else(|| "wav".to_owned());
    let dest = audio_dir.join(format!("{dest_stem}.{ext}"));
    if let Err(error) = std::fs::copy(src_path, &dest) {
        studio.notify(&format!("Could not copy BGM file: {error}"), true);
        return false;
    }

    let summary = match concat_host::media::probe(&dest.to_string_lossy()) {
        Ok(summary) if summary.kind == MediaKind::Audio => summary,
        Ok(_) => {
            studio.notify(&t("threads.bgmUnsupported"), true);
            return false;
        }
        Err(error) => {
            studio.notify(&format!("{}: {error}", t("threads.bgmUnsupported")), true);
            return false;
        }
    };

    let loop_dur = summary.duration.unwrap_or(0.0).max(0.5);
    let stored = summary.path.clone();
    let Some(media_id) = import_media_item(summary.to_new_media(), &stored, studio) else {
        return false;
    };

    let base_vol = f64::from(bgm_volume).clamp(0.02, 0.55);
    let duck_vol = (base_vol * 0.38).clamp(0.015, 0.16);
    let swell_vol = (base_vol * 1.15).clamp(base_vol, 0.60);

    let mut at = 0.0f64;
    let mut is_first = true;
    let mut placed_any = false;
    for _ in 0..200 {
        let remaining = total_duration - at;
        if remaining <= 0.05 {
            break;
        }
        let clip_dur = remaining.min(loop_dur);
        let is_last = (total_duration - (at + clip_dur)) <= 0.05;
        let Some(clip_id) = studio.apply(Command::AddClip {
            media_id: media_id.clone(),
            track_id: track_id.to_owned(),
            start: at,
            ripple: false,
        }) else {
            break;
        };
        placed_any = true;
        if loop_dur - clip_dur > 0.02 {
            studio.apply(Command::TrimClip {
                clip_id: clip_id.clone(),
                edge: TrimEdge::End,
                delta: clip_dur - loop_dur,
                ripple: false,
            });
        }

        let keys = build_ducking_keyframes(at, clip_dur, speech_spans, duck_vol, swell_vol);
        let has_variation = keys
            .first()
            .is_some_and(|&(_, first)| keys.iter().any(|&(_, v)| (v - first).abs() > 0.01));
        studio.apply(Command::UpdateClip {
            clip_id: clip_id.clone(),
            patch: ClipPatch {
                volume: Some(if has_variation { base_vol } else { duck_vol }),
                fade_in: is_first.then(|| 0.6f64.min(clip_dur * 0.25)),
                fade_out: is_last.then(|| 1.4f64.min(clip_dur * 0.35)),
                ..Default::default()
            },
        });
        if has_variation {
            for (frac, value) in keys {
                studio.apply(Command::SetClipKey {
                    clip_id: clip_id.clone(),
                    property: KeyProperty::Volume,
                    at: frac,
                    value,
                    ease: KeyEase::LINEAR,
                });
            }
        }

        at += clip_dur;
        is_first = false;
    }
    placed_any
}

pub(crate) fn build_ducking_keyframes(
    clip_start: f64,
    clip_dur: f64,
    speech_spans: &[(f64, f64)],
    duck_vol: f64,
    swell_vol: f64,
) -> Vec<(f64, f64)> {
    let clip_end = clip_start + clip_dur.max(0.1);
    let in_speech = |t: f64| {
        speech_spans
            .iter()
            .any(|&(s, e)| t >= s - 1e-4 && t <= e + 1e-4)
    };
    let mut raw: Vec<(f64, f64)> = Vec::new();
    raw.push((0.0, if in_speech(clip_start) { duck_vol } else { swell_vol }));

    for (idx, &(s, e)) in speech_spans.iter().enumerate() {
        // Duck in cleanly right before speech starts if preceded by a break.
        if s > clip_start + 0.25 && s < clip_end {
            raw.push((((s - 0.18 - clip_start) / clip_dur).clamp(0.0, 1.0), swell_vol));
            raw.push((((s + 0.04 - clip_start) / clip_dur).clamp(0.0, 1.0), duck_vol));
        }
        // Only swell between speech segments when there is a meaningful pause (e.g., 1.5s meme).
        let next_start = speech_spans
            .get(idx + 1)
            .map(|&(ns, _)| ns)
            .unwrap_or(f64::INFINITY);
        if next_start - e >= 0.55 && e >= clip_start && e < clip_end - 0.1 {
            raw.push((((e - 0.05 - clip_start) / clip_dur).clamp(0.0, 1.0), duck_vol));
            raw.push((((e + 0.18 - clip_start) / clip_dur).clamp(0.0, 1.0), swell_vol));
        }
    }
    raw.push((1.0, if in_speech(clip_end) { duck_vol } else { swell_vol }));

    raw.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut merged: Vec<(f64, f64)> = Vec::with_capacity(raw.len());
    for (pos, val) in raw {
        if let Some(last) = merged.last_mut() {
            if (pos - last.0).abs() <= 0.006 {
                last.1 = val;
                continue;
            }
        }
        merged.push((pos, val));
    }
    merged
}
