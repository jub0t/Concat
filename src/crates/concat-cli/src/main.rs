// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! Command line driver for the Concat engine.
//!
//! This exists so the engine can be exercised end to end without a UI. The
//! `render` command is the vertical slice: probe, build a timeline, plan every
//! frame, decode, composite, encode. The `api` command is the Concat API's
//! first transport: JSON-RPC requests in, responses and events out, one per
//! line, so a script in any language edits and exports a project; `serve`
//! is the same API on a socket, for callers that are other processes.
//! `preview` draws one effect's card the way the window draws the
//! catalogue's: a still through the package's own shader on the GPU. `check` is what an author runs on
//! an effect package before sharing it: the same load the window does, its
//! fixtures, and its probes on the GPU, with every fault named.

use std::error::Error;
use std::io::{BufRead, Write};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use clap::{Parser, Subcommand};
use concat_api::rpc::{Call, Message};
use concat_core::time::{FrameRate, Rational};
use concat_core::timeline::{Clip, MediaRef, Timeline, Track, TrackKind};
use concat_media::{EncodeOptions, Encoder, FrameSink, ReaderPool};
use concat_render::{Compositor, WgpuCompositor, plan_frame};

#[derive(Parser)]
#[command(name = "concat-cli", version, about = "Concat engine command line")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Report what is inside a media file.
    Probe {
        /// The file to inspect.
        path: PathBuf,
    },

    /// Decode, composite and re-encode a clip - the end-to-end slice.
    Render {
        /// Source video.
        input: PathBuf,
        /// Where to write the result.
        output: PathBuf,
        /// How many frames to render.
        #[arg(long, default_value_t = 90)]
        frames: u64,
        /// Fade up from black over this many frames. Zero disables the fade.
        #[arg(long, default_value_t = 15)]
        fade: u64,
    },

    /// Speak the Concat API: a JSON-RPC request per line on stdin, a
    /// response per line on stdout, with events from running jobs as they
    /// happen. A bare `{"method": ..., ...}` without the envelope works too.
    Api {
        /// One request to run instead of reading stdin.
        request: Option<String>,
    },

    /// Serve the Concat API on a socket until the process is stopped:
    /// JSON-RPC lines over TCP or a Unix socket. With no address given,
    /// JSON-RPC on 127.0.0.1:7420. Every
    /// connection presents a token first; with none given, one is minted
    /// and printed with the addresses.
    Serve {
        /// The TCP address for JSON-RPC lines, e.g. 127.0.0.1:7420.
        #[arg(long)]
        json: Option<SocketAddr>,
        /// A Unix socket path for JSON-RPC lines.
        #[arg(long)]
        socket: Option<PathBuf>,
        /// The token every connection presents first. Minted when not
        /// given, and printed either way.
        #[arg(long, env = "CONCAT_API_TOKEN")]
        token: Option<String>,
        /// A folder the API may write under: created projects, exports,
        /// preview files. Repeatable. Your home when none is given; `/`
        /// for anywhere.
        #[arg(long = "root", value_name = "DIR")]
        roots: Vec<PathBuf>,
    },

    /// Draw one effect's card - a still through the package's own shader
    /// on the GPU, at its defaults or its manifest's `[card]` settings,
    /// the way the window draws the catalogue's - and write it as a JPEG:
    /// `concat-cli preview still.jpg out.jpg --effect concat.vignette`.
    Preview {
        /// A still, or the first frame of a video.
        input: PathBuf,
        /// Where to write the JPEG.
        output: PathBuf,
        /// The package's catalogue id or alias, e.g. `concat.vignette`.
        #[arg(long)]
        effect: String,
        /// Card width in pixels; the picture is scaled before the effect
        /// runs, so pixel-sized effects look as they will on the card.
        #[arg(long, default_value_t = concat_host::cards::WIDTH)]
        width: u32,
        /// Card height in pixels.
        #[arg(long, default_value_t = concat_host::cards::HEIGHT)]
        height: u32,
        /// For a transition: how far through the cut to draw, `0..=1`, in
        /// place of the card's own moment - to look at a cut frame by frame.
        #[arg(long)]
        progress: Option<f64>,
        /// For an effect: the seconds into its clip to draw, in place of the
        /// card's own moment - to look at a moving effect instant by instant.
        #[arg(long)]
        moment: Option<f64>,
        /// A knob set over the card's own, as `key=value`, e.g.
        /// `--set direction=2`: to look at each of a package's choices.
        /// Repeatable.
        #[arg(long = "set", value_parser = knob)]
        set: Vec<(String, f64)>,
        /// A folder of package folders to draw from as well as the
        /// built-ins, read as the library's are: to look at a package
        /// that is still being made, before it is anywhere the app reads.
        #[arg(long, value_name = "DIR")]
        packages: Option<PathBuf>,
    },

    /// Check effect packages before sharing them: load each folder the way
    /// the window does, hold its id against the built-ins, run its
    /// fixtures and its probes, and name every fault. `path` is one package folder - the
    /// one with `effect.toml` in it - or a folder of them, such as the
    /// app's own effects folder. Exits non-zero when any package fails.
    Check {
        /// A package folder, or a folder of package folders.
        path: PathBuf,
        /// The packages are made for the library, not a person's own: they
        /// may be by `concat`, the author of the packages that ship with
        /// the app.
        #[arg(long)]
        library: bool,
    },
}

fn main() -> Result<(), Box<dyn Error>> {
    // A crash names the module it happened in on standard error, as the
    // window's does; see concat-host's crash.rs.
    concat_host::crash::catch();
    // The engine's log on standard error, as the MCP server's: standard
    // output stays the commands' answers, and a script's run says what the
    // engine did - an export resumed, an encoder refused - where it used to
    // say nothing. No file, so scripted runs never push the window's own
    // logs out of the folder.
    let _ = concat_host::logs::open_console(None);
    // An export of its own API's, in a process of its own: started as
    // `concat-cli --worker export` by the `api` and `serve` commands below,
    // so a crash in the render is an `export.failed` for their caller and
    // not their process gone (#762).
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() == Some(concat_worker::FLAG) {
        // Ctrl+C at the terminal reaches every process it started. This one
        // is stopped by its parent - asked to, or its pipe closed - at a
        // frame's end, its files tidied; never by the key in mid-frame.
        concat_host::interrupt::ignore();
        let job = args.next().unwrap_or_default();
        let table = [concat_worker::entry::<concat_host::export_apart::Export>()];
        let status = concat_worker::serve(&table, &job);
        // Its last lines, out to its caller before the process goes: the
        // console writes them from a thread of its own.
        log::logger().flush();
        std::process::exit(status);
    }
    let command = Cli::parse().command;
    if matches!(command, Command::Api { .. } | Command::Serve { .. })
        && let Ok(program) = std::env::current_exe()
    {
        concat_host::export_apart::serve_from(program);
    }
    // The imported effects and looks, for the commands that draw an edit
    // through the API: without them an edit that uses one exported without
    // it. Without the window's shader trial, which needs its device.
    if matches!(command, Command::Api { .. } | Command::Serve { .. })
        && let Ok(dirs) = concat_host::AppDirs::locate()
    {
        let refused = concat_effects::Catalogue::install(&concat_effects::Sources {
            own: &dirs.effects(),
            library: &concat_host::packs::effects(&dirs),
            carried: None,
            recalled: &concat_host::packs::recalled(&dirs),
        });
        for error in refused.all() {
            log::warn!("effects: a package was not loaded: {error}");
        }
    }
    let ran = match command {
        Command::Probe { path } => probe(&path),
        Command::Render {
            input,
            output,
            frames,
            fade,
        } => render(&input, &output, frames, fade),
        Command::Api { request } => api(request),
        Command::Serve {
            json,
            socket,
            token,
            roots,
        } => serve(json, socket, token, roots),
        Command::Preview {
            input,
            output,
            effect,
            width,
            height,
            progress,
            moment,
            set,
            packages,
        } => {
            if let Some(folder) = &packages {
                let dirs = concat_host::AppDirs::locate()?;
                // The folder named is the one asked to be drawn: what the
                // app's library has recalled does not stand in its way.
                let refused = concat_effects::Catalogue::install(&concat_effects::Sources {
                    own: &dirs.effects(),
                    library: folder,
                    carried: None,
                    recalled: &[],
                });
                for error in refused.all() {
                    log::warn!("effects: a package was not loaded: {error}");
                }
            }
            preview(
                &input,
                &output,
                &effect,
                (width, height),
                progress,
                moment,
                &set,
            )
        }
        Command::Check { path, library } => check(&path, library),
    };
    log::logger().flush();
    ran
}

/// The stdin transport. Every line in is one call; every line out is one
/// JSON object, a response or an event, written whole under stdout's lock
/// and flushed, so a caller reading a pipe sees progress as it happens and
/// never half a line. A line that is not a call gets an error response and
/// the loop goes on. At the end of input the jobs still running - an export
/// begun on the last line - are waited for, so their events are written
/// before the process exits.
fn api(single: Option<String>) -> Result<(), Box<dyn Error>> {
    let mut api = concat_api::Api::new(Arc::new(|event| emit(&Message::Event(event))))?;
    let mut serve = |line: &str| {
        let (id, response) = match Call::parse(line) {
            Ok(call) => (call.id, api.dispatch(call.request)),
            Err((id, error)) => (id, concat_api::Response::Error(error)),
        };
        emit(&Message::Reply { id, response });
    };
    match single {
        Some(line) => serve(&line),
        None => {
            for line in std::io::stdin().lock().lines() {
                let line = line?;
                if line.trim().is_empty() {
                    continue;
                }
                serve(&line);
            }
        }
    }
    api.finish();
    Ok(())
}

/// One line to stdout. A line that cannot be written is a caller that
/// went away, and the loop learns that from stdin's end.
fn emit(message: &Message) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{}", message.to_json());
    let _ = out.flush();
}

/// The socket transports, until the process is asked to end - Ctrl+C, a
/// kill, the terminal closed - and then stopped in order: the callers'
/// running jobs cancelled, each caller told how its ended, the renders'
/// half-written files gone with them. A second request ends the process
/// at once. Where they listen is printed, one line each, and then the
/// token they take, so a script that started this knows where to connect
/// and what to present.
fn serve(
    json: Option<SocketAddr>,
    socket: Option<PathBuf>,
    token: Option<String>,
    roots: Vec<PathBuf>,
) -> Result<(), Box<dyn Error>> {
    // Before anything listens, so a request to end that comes early is
    // waited for like any other.
    concat_host::interrupt::catch();
    let nothing_asked = json.is_none() && socket.is_none();
    let config = concat_server::Config {
        json: json.or_else(|| nothing_asked.then(|| DEFAULT_JSON.parse().expect("an address"))),
        socket,
        token,
        roots,
        // The listing is the window's: a server in a terminal prints its
        // address and token for whoever started it.
        discovery: None,
    };
    let server = concat_server::Server::start(config, concat_api::Api::new)?;
    if let Some(address) = server.json_addr() {
        println!(
            "Concat API {}: JSON-RPC on {address}",
            concat_api::API_VERSION
        );
    }
    if let Some(path) = server.socket_path() {
        println!(
            "Concat API {}: JSON-RPC on {}",
            concat_api::API_VERSION,
            path.display()
        );
    }
    println!(
        "Concat API {}: token {}",
        concat_api::API_VERSION,
        server.token()
    );
    let roots = server.roots();
    println!(
        "Concat API {}: writes under {}",
        concat_api::API_VERSION,
        if roots.is_empty() {
            "anywhere".to_owned()
        } else {
            roots
                .iter()
                .map(|root| root.display().to_string())
                .collect::<Vec<_>>()
                .join(", ")
        }
    );
    concat_host::interrupt::wait();
    log::info!(
        "serve: asked to end; stopping, with {} running jobs cancelled",
        server.running_jobs()
    );
    if !server.stop_within(concat_server::STOP_PATIENCE) {
        log::warn!(
            "serve: still not wound down after {} s; ending anyway",
            concat_server::STOP_PATIENCE.as_secs()
        );
    }
    Ok(())
}

/// Where `serve` listens when not told: loopback, on a port nothing else
/// is known to use.
const DEFAULT_JSON: &str = "127.0.0.1:7420";

/// `effect`'s card drawn from `input`, scaled to `width` by `height`, as
/// a JPEG at `output`.
fn preview(
    input: &Path,
    output: &Path,
    effect: &str,
    (width, height): (u32, u32),
    progress: Option<f64>,
    moment: Option<f64>,
    set: &[(String, f64)],
) -> Result<(), Box<dyn Error>> {
    let catalogue = concat_effects::Catalogue::builtin();
    let mut package = catalogue
        .get(effect)
        .ok_or_else(|| format!("no package answers to {effect}"))?
        .clone();
    let mut card = package.manifest.card.clone().unwrap_or_default();
    if let Some(progress) = progress {
        if package.transition().is_none() {
            return Err(
                format!("{effect} is not a transition; --progress is a point in a cut").into(),
            );
        }
        card.progress = Some(progress.clamp(0.0, 1.0));
    }
    if let Some(moment) = moment {
        if package.transition().is_some() {
            return Err(format!("{effect} is a transition; give --progress, not --moment").into());
        }
        card.moment = Some(moment.max(0.0));
    }
    for (key, value) in set {
        if package.manifest.owner(key).is_none() {
            return Err(format!("{effect} has no knob {key}").into());
        }
        card.params.insert(key.clone(), *value);
    }
    package.manifest.card = Some(card);
    let card = concat_host::cards::Card::of(catalogue, &package, Path::new(""))
        .ok_or_else(|| format!("{effect} draws no picture to make a card of"))?;
    let compositor =
        WgpuCompositor::new().ok_or("no GPU or software renderer is available to draw with")?;
    let mut painter = concat_host::cards::Painter::new(compositor, input, width, height)?;
    painter.draw_to(&card, output)?;
    println!("{} -> {}", package.id(), output.display());
    Ok(())
}

/// A `--set` argument, `key=value`.
fn knob(text: &str) -> Result<(String, f64), String> {
    let (key, value) = text
        .split_once('=')
        .ok_or_else(|| format!("{text}: a knob is set as key=value"))?;
    let value = value
        .trim()
        .parse::<f64>()
        .map_err(|error| format!("{text}: {error}"))?;
    Ok((key.trim().to_owned(), value))
}

/// Every package at `path` through the loader and its fixtures, one line
/// per package and one per fault. The built-ins are what the ids are held
/// against: a user package cannot take a name the window already knows.
fn check(path: &Path, library: bool) -> Result<(), Box<dyn Error>> {
    let folders = if path.join("effect.toml").is_file() {
        vec![path.to_path_buf()]
    } else {
        let folders = concat_effects::package_folders(path)?;
        if folders.is_empty() {
            return Err(format!(
                "{}: no package here - a package is a folder with an effect.toml in it",
                path.display()
            )
            .into());
        }
        folders
    };
    let taken = concat_effects::Catalogue::builtin();
    let mut failed = 0;
    let mut gpu = None;
    for folder in &folders {
        let mut problems = concat_effects::Package::check_folder_as(folder, taken, library);
        if problems.is_empty() {
            problems = check_probes(folder, library, &mut gpu);
        }
        if problems.is_empty() {
            println!("ok    {}", folder.display());
        } else {
            failed += 1;
            println!("FAIL  {}", folder.display());
            for problem in problems {
                for line in problem.lines() {
                    println!("      {line}");
                }
            }
        }
    }
    if failed > 0 {
        return Err(format!("{failed} of {} package(s) failed", folders.len()).into());
    }
    println!("{} package(s) checked", folders.len());
    Ok(())
}

/// The probes of the package in `folder`, each run on the GPU, one line
/// per probe that does not hold. The compositor is made on the first
/// package that has any, and a machine that cannot make one says so as a
/// fault: a probe that did not run has not passed.
fn check_probes(folder: &Path, library: bool, gpu: &mut Option<WgpuCompositor>) -> Vec<String> {
    // A folder that does not load was reported by `check_folder`.
    let read = if library {
        concat_effects::Package::from_library(folder)
    } else {
        concat_effects::Package::from_folder(folder)
    };
    let Ok(package) = read else {
        return Vec::new();
    };
    if package.probes.is_empty() {
        return Vec::new();
    }
    if gpu.is_none() {
        *gpu = WgpuCompositor::new();
    }
    let Some(gpu) = gpu.as_mut() else {
        return vec![format!(
            "{}: no GPU or software renderer is available to run its probes on",
            package.id()
        )];
    };
    let mut problems = Vec::new();
    for (n, probe) in package.probes.iter().enumerate() {
        let label = probe.label(n);
        let got = match (package.probe_pass(probe), package.probe_transition(probe)) {
            (Some(pass), _) => gpu.probe(&[pass], probe.input, 8, 0.0),
            (None, Some(cut)) => {
                gpu.probe_transition(&cut, probe.input, probe.to.unwrap_or_default(), 8, 0.0)
            }
            (None, None) => continue,
        };
        match got {
            Some(got) => {
                if let Err(error) = probe.check(got) {
                    problems.push(format!("{}: {label}\n  {error}", package.id()));
                }
            }
            None => problems.push(format!("{}: {label}: the GPU did not answer", package.id())),
        }
    }
    problems
}

fn probe(path: &PathBuf) -> Result<(), Box<dyn Error>> {
    let info = concat_media::probe(path)?;

    println!("{}", info.path.display());
    match info.duration {
        Some(duration) => println!("  duration  {:.3}s ({duration})", duration.as_f64()),
        None => println!("  duration  unknown"),
    }

    match &info.video {
        Some(video) => println!(
            "  video     #{} {} {}x{} @ {} ({})",
            video.index,
            video.codec,
            video.width,
            video.height,
            video.frame_rate,
            video.frame_rate.fps()
        ),
        None => println!("  video     none"),
    }

    // Every audio stream, the default first: a recording with its tracks
    // apart lists them all, and a clip may play any one.
    if info.audio_streams.is_empty() {
        println!("  audio     none");
    }
    for audio in &info.audio_streams {
        let name = match (audio.title.is_empty(), audio.language.is_empty()) {
            (true, true) => String::new(),
            (false, true) => format!(" \"{}\"", audio.title),
            (true, false) => format!(" [{}]", audio.language),
            (false, false) => format!(" \"{}\" [{}]", audio.title, audio.language),
        };
        println!(
            "  audio     #{} {} {} Hz, {} channels{name}",
            audio.index, audio.codec, audio.sample_rate, audio.channels
        );
    }

    Ok(())
}

/// The vertical slice.
///
/// Frames come from the reader pool by (media, source time), which is what
/// makes this loop correct for *any* plan - overlapping clips, gaps, jumps -
/// not just one clip played start to finish. The shortcut this function
/// carried for its whole early life is gone; the pool it was waiting for
/// exists (`concat_media::pool`).
fn render(input: &PathBuf, output: &PathBuf, frames: u64, fade: u64) -> Result<(), Box<dyn Error>> {
    let info = concat_media::probe(input)?;
    let video = info.require_video()?;
    let (width, height) = (video.width, video.height);
    let rate = video.frame_rate;

    let timeline = single_clip_timeline(input, width, height, rate, frames);

    let pool = ReaderPool::with_defaults();
    let mut encoder = Encoder::create(output, width, height, rate, &EncodeOptions::default())?;
    // The GPU, or the software adapter where the machine has none.
    let mut compositor =
        WgpuCompositor::new().ok_or("no GPU or software renderer is available to draw with")?;

    println!("rendering {frames} frames at {width}x{height} {rate}");

    for index in 0..frames {
        let mut plan = plan_frame(&timeline, rate.time_of_frame(index as i64));
        // The plan says what is on screen; the pool fills in the pictures.
        // A gap in the timeline is a plan with no layers, and black.
        for layer in &mut plan.layers {
            let frame = pool.frame_at(
                &layer.media,
                layer.source_time,
                width,
                height,
                false,
                None,
                None,
                None,
                // Straight to the GPU compositor: deep for an HDR source.
                true,
            )?;
            layer.source = Some(frame);
            layer.opacity *= fade_in(index, fade);
        }
        let composed = compositor.render(&plan);

        encoder.write_frame(&composed)?;
    }

    encoder.finish()?;
    println!("wrote {} frames to {}", encoder.written(), output.display());
    Ok(())
}

fn single_clip_timeline(
    input: &PathBuf,
    width: u32,
    height: u32,
    rate: FrameRate,
    frames: u64,
) -> Timeline {
    let mut timeline = Timeline::new(width, height, rate);
    let track = timeline.add_track(Track::new("V1", TrackKind::Video));
    let duration = rate.time_of_frame(frames as i64);
    timeline
        .add_clip(
            track,
            Clip::new(MediaRef::new(input), Rational::ZERO, duration),
        )
        .expect("the track was just added");
    timeline
}

/// Ramps from 0.0 to 1.0 over the first `fade` frames.
fn fade_in(index: u64, fade: u64) -> f32 {
    if fade == 0 || index >= fade {
        1.0
    } else {
        index as f32 / fade as f32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_fade_ramps_then_holds() {
        assert_eq!(fade_in(0, 10), 0.0);
        assert_eq!(fade_in(5, 10), 0.5);
        assert_eq!(fade_in(10, 10), 1.0);
        assert_eq!(fade_in(99, 10), 1.0);
    }

    #[test]
    fn a_zero_length_fade_is_fully_opaque_immediately() {
        assert_eq!(fade_in(0, 0), 1.0);
    }

    #[test]
    fn the_timeline_covers_exactly_the_requested_frames() {
        let timeline =
            single_clip_timeline(&PathBuf::from("a.mp4"), 1920, 1080, FrameRate::NTSC_30, 90);
        assert_eq!(timeline.frame_count(), 90);
        assert_eq!(timeline.clip_count(), 1);
    }
}
