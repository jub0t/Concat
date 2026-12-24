// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah and Concat contributors

//! The editor window as a program: what a desktop launches.
//! Everything is in the library; see `lib.rs`.

// Hide the console window on Windows in release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod launch;

use launch::Launch;

fn main() -> Result<(), slint::PlatformError> {
    // First of all, so that even `--version` says where it crashed if it
    // does: v0.2.7-rc.4's Windows on ARM build died there with nothing
    // but an exit code (#326). It writes to standard error until the log
    // opens, and to both after.
    concat_host::crash::catch();
    let launch = launch::parse(std::env::args_os().skip(1));
    // Before the log, the GPU and the window: all this proves is that the
    // executable and the libraries it links were loaded, and it should
    // prove nothing else. A write that fails - a closed pipe, a GUI build
    // with no standard output - is not a reason to panic.
    if launch == Ok(Launch::Version) {
        use std::io::Write;
        let _ = writeln!(std::io::stdout(), "concat {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    // The API's contract, for a client generator or the docs: no log, no
    // GPU, nothing on standard output but the document.
    if launch == Ok(Launch::Schema) {
        use std::io::Write;
        let text = serde_json::to_string_pretty(&concat_api::contract_schema())
            .map_err(|error| slint::PlatformError::Other(error.to_string()))?;
        let _ = writeln!(std::io::stdout(), "{text}");
        return Ok(());
    }
    // The window's own helper: it opens the system's encoders so the
    // window does not have to, and a driver that crashes under one takes
    // this process down instead. No log, so a helper that dies leaves no
    // crash for the next launch to find, and nothing on standard output
    // but its answers.
    // Risky work in a process of its own: its log to standard error, which
    // the window copies into its own, and its answers on standard output.
    if let Ok(Launch::Worker(job)) = &launch {
        let _ = concat_host::logs::open_console(None);
        // An export's frames are waited for here, on a GPU that may hang:
        // written down as the window's are (see `concat_host::gpu_hang`).
        if let Ok(dirs) = concat_host::AppDirs::locate() {
            concat_host::gpu_hang::install(&dirs);
        }
        let table = [
            concat_worker::entry::<concat_host::export_apart::Export>(),
            concat_worker::entry::<concat_speech::apart::Transcribe>(),
            concat_worker::entry::<concat_speech::apart::Speak>(),
        ];
        let status = concat_worker::serve(&table, job);
        // Its last lines, out to the window before the process goes:
        // the console writes them from a thread of its own.
        log::logger().flush();
        std::process::exit(status);
    }
    // This program serves export workers (the table above), so the
    // exports its API starts - an agent's, a script's - run in one too, as
    // the Export sheet's do (#762).
    if let Ok(program) = std::env::current_exe() {
        concat_host::export_apart::serve_from(program);
    }
    if launch == Ok(Launch::ProbeEncoders) {
        concat_media::encode::apart::answer();
        return Ok(());
    }
    // Before the log and the window too: what this proves is that whisper's
    // CPU kernels load on this CPU, and nothing else should be in the way.
    if launch == Ok(Launch::WhisperCpu) {
        use std::io::Write;
        let cpu = concat_speech::transcribe::cpu_backend().map_err(slint::PlatformError::Other)?;
        let _ = writeln!(std::io::stdout(), "whisper runs on {cpu}");
        return Ok(());
    }
    // An agent's MCP server: no window, no GPU, and standard output kept
    // for the protocol alone. The engine's log goes to standard error,
    // which the agent's client shows; not to a file, where every agent
    // session would push one of the window's own logs out of the folder.
    if let Ok(Launch::Mcp(mode)) = launch {
        let mode = mode
            .or_else(|| {
                std::env::var("CONCAT_MCP_MODE")
                    .ok()
                    .and_then(|word| concat_mcp::Mode::parse(&word))
            })
            .unwrap_or_default();
        let _ = concat_host::logs::open_console(None);
        // The imported effects and looks, as the window has them: an
        // agent's export of an edit that uses one drew it without.
        // Without the window's shader trial, which needs its device; a
        // package that hangs here hangs this server, not an editor.
        if let Ok(dirs) = concat_host::AppDirs::locate() {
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
        let served = concat_mcp::run(mode).map_err(|error| {
            log::error!("api: the MCP server for an agent stopped: {error}; Concat exits");
            slint::PlatformError::Other(error)
        });
        log::logger().flush();
        return served;
    }
    // A desktop's console is its standard error, which a packaged build
    // has wired to nowhere; hence the file underneath it.
    concat::open_logging(None);
    // A failure here is the one this binary would otherwise swallow: with
    // no console, the runtime's "Error: ..." on standard error is lost.
    // https://github.com/jub0t/Concat/issues/135
    let launch = launch
        .map_err(slint::PlatformError::Other)
        .inspect_err(concat::report_startup_failure)?;
    match launch {
        Launch::Normal(project) => {
            concat::run_with_project(project).inspect_err(concat::report_startup_failure)
        }
        Launch::Software => {
            concat::draw_in_software();
            concat::run_with_project(None).inspect_err(concat::report_startup_failure)
        }
        Launch::DataDir(directory) => {
            let dirs = concat_host::AppDirs::under(&directory);
            let _ = std::fs::create_dir_all(&dirs.config);
            concat::run_with_project_in(dirs, None).inspect_err(concat::report_startup_failure)
        }
        // Logged and returned, never put up in a dialog: a smoke run is a
        // machine's, and a modal box with nobody to press OK would hang it
        // rather than fail it. Returning the error exits non-zero.
        Launch::Smoke => concat::smoke().inspect_err(|error| {
            log::error!("smoke: could not start: {error}");
        }),
        Launch::SmokeExport(clip) => concat::smoke_export(clip).inspect_err(|error| {
            log::error!("smoke: could not start: {error}");
        }),
        // Answered above, before the log was opened.
        Launch::Version
        | Launch::Schema
        | Launch::WhisperCpu
        | Launch::Mcp(_)
        | Launch::ProbeEncoders
        | Launch::Worker(_) => Ok(()),
    }
}
