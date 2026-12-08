// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! The GPU guard: a phone whose graphics driver crashed the last run draws
//! one way lower from then on - Vulkan, then OpenGL ES, then the CPU.
//!
//! A driver that dies takes the process with it, so the preview's own
//! ladder (a lost device steps down a rung) never gets to run: the next
//! launch went straight back to the same driver and died the same way,
//! every time a project opened (#906: `vulkan.sp9863a.so`, a Unisoc
//! SC9863A's Vulkan driver, five seconds into a project). The run's log
//! already ends in the crash line, with the file the fault was in; this
//! reads it at the next start. A crash in a Vulkan driver's file means
//! OpenGL ES from now on; one in a GL driver's means the CPU; one in a
//! driver library that serves both steps down one from where that run
//! started. Not only while starting: a driver that dies on the fifth
//! frame of a project is as bad as one that dies on the first.
//!
//! The step is kept for this build of Concat on this system. A new build,
//! or the phone's own update, tries the GPU again: a driver an update fixed
//! should not leave a phone drawing slowly for good.

use std::path::Path;

/// The lowest way of drawing: 0 Vulkan, 1 OpenGL ES, 2 the CPU.
pub(crate) const CPU: u8 = 2;

/// What a crashed run's file says of the drivers: the rung to draw at,
/// given the one that run started at, or None where the crash was not in
/// a graphics driver.
pub(crate) fn rung_after(crash_line: &str, started_at: u8) -> Option<u8> {
    let module = crashed_in(crash_line)?.to_ascii_lowercase();
    let name = module.rsplit('/').next().unwrap_or(&module);
    let rung = if name.starts_with("vulkan.") || name.starts_with("libvulkan") {
        1
    } else if name.starts_with("libgles") || name.starts_with("libegl") || name.contains("_gles") {
        CPU
    } else if SHARED_DRIVERS.iter().any(|prefix| name.starts_with(prefix)) {
        started_at.saturating_add(1)
    } else {
        return None;
    };
    // A driver that crashed the rung a run was on rules that rung out too.
    Some(rung.max(started_at.saturating_add(1)).min(CPU))
}

/// The files of drivers that serve Vulkan and OpenGL ES both: Mali's one
/// library, Adreno's kernel and shader compilers, PowerVR's services.
const SHARED_DRIVERS: &[&str] = &[
    "libmali",
    "libgsl",
    "libllvm-glnext",
    "libllvm-qgl",
    "libllvm-qcom",
    "libadreno",
    "libsrv_um",
    "libpvr",
    "libimg",
    "libufwriter",
    "libusc",
    "libglslcompiler",
];

/// The file a crash line names: `... crash: SIGSEGV (bad memory access)
/// at 0x0 in vulkan.sp9863a.so+0xc7090` is `vulkan.sp9863a.so`.
fn crashed_in(line: &str) -> Option<&str> {
    if !line.contains("crash:") {
        return None;
    }
    let after = &line[line.rfind(" in ")? + 4..];
    let module = after.split(['+', ' ']).next()?.trim();
    (!module.is_empty()).then_some(module)
}

/// The guard's file: the rung, and the build and system it holds for.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Kept {
    pub rung: u8,
    pub holds_for: String,
}

impl Kept {
    fn read(path: &Path) -> Kept {
        let Ok(text) = std::fs::read_to_string(path) else {
            return Kept::default();
        };
        let mut lines = text.lines();
        let rung = lines
            .next()
            .and_then(|line| line.trim().parse().ok())
            .unwrap_or(0);
        let holds_for = lines.next().unwrap_or_default().to_owned();
        Kept {
            rung: rung.min(CPU),
            holds_for,
        }
    }

    fn write(&self, path: &Path) {
        if let Err(error) = std::fs::write(path, format!("{}\n{}\n", self.rung, self.holds_for)) {
            log::warn!(
                "gpu guard: could not keep the way of drawing in {} ({error})",
                path.display()
            );
        }
    }
}

/// The rung this start draws at, from what was kept and how the last run
/// ended. `this` names the build and system; `crash` is the last run's
/// crash line when it died.
pub(crate) fn settle(kept: Kept, this: &str, crash: Option<&str>) -> Kept {
    let started_at = if kept.holds_for == this { kept.rung } else { 0 };
    let rung = crash
        .and_then(|line| rung_after(line, started_at))
        .unwrap_or(started_at);
    Kept {
        rung,
        holds_for: this.to_owned(),
    }
}

/// Reads the last run's end and the kept rung, says what changed, keeps the
/// result, and returns the rung this run draws at. Called once, after the
/// log is open and before the engine starts a thread.
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub(crate) fn start(data: &Path) -> u8 {
    let path = data.join("gpu-guard");
    let kept = Kept::read(&path);
    let this = format!(
        "{} · {}",
        concat_host::machine::build(),
        concat_host::machine::system()
    );
    let crash = concat_host::logs::previous()
        .filter(|run| run.died())
        .and_then(|run| run.last_error.clone());
    let before = if kept.holds_for == this { kept.rung } else { 0 };
    if kept.rung > 0 && kept.holds_for != this {
        log::info!("gpu guard: a new build or system update, so the GPU is tried again");
    }
    let settled = settle(kept, &this, crash.as_deref());
    let how = match settled.rung {
        0 => "Vulkan",
        1 => "OpenGL ES",
        _ => "the CPU",
    };
    if settled.rung > before {
        log::warn!(
            "gpu guard: the last run crashed in the phone's graphics driver ({}); this phone draws with {how} until Concat or the phone updates",
            crash.as_deref().and_then(crashed_in).unwrap_or("?")
        );
    } else if settled.rung > 0 {
        log::info!(
            "gpu guard: drawing with {how}, after an earlier crash in the phone's graphics driver"
        );
    }
    settled.write(&path);
    settled.rung
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPRD: &str = "FATAL [spike-render] crash: SIGSEGV (bad memory access) at 0x0 in vulkan.sp9863a.so+0xc7090";

    #[test]
    fn a_crash_in_a_vulkan_driver_moves_to_gl() {
        assert_eq!(crashed_in(SPRD), Some("vulkan.sp9863a.so"));
        assert_eq!(rung_after(SPRD, 0), Some(1));
    }

    #[test]
    fn a_crash_in_a_gl_driver_moves_to_the_cpu() {
        let line = "FATAL [render] crash: SIGSEGV (bad memory access) at 0x8 in /vendor/lib64/egl/libGLESv2_adreno.so+0x1234";
        assert_eq!(rung_after(line, 1), Some(CPU));
    }

    #[test]
    fn a_shared_driver_steps_one_down_from_where_the_run_started() {
        let line = "FATAL [render] crash: SIGSEGV (bad memory access) at 0x0 in libmali.so+0x99";
        assert_eq!(rung_after(line, 0), Some(1));
        assert_eq!(rung_after(line, 1), Some(CPU));
        assert_eq!(rung_after(line, CPU), Some(CPU));
    }

    #[test]
    fn a_vulkan_crash_on_gl_still_steps_down() {
        // A run already on GL that dies in a file named for Vulkan (a
        // loader shared between them) does not go back up.
        assert_eq!(rung_after(SPRD, 1), Some(CPU));
    }

    #[test]
    fn other_crashes_change_nothing() {
        let line = "FATAL [worker] crash: SIGSEGV (bad memory access) at 0x10 in libonnxruntime.so+0x1a2b3c";
        assert_eq!(rung_after(line, 0), None);
        assert_eq!(rung_after("12:00:00 ERROR panic at render.rs:10", 0), None);
    }

    #[test]
    fn the_rung_holds_for_the_build_and_system_it_was_set_on() {
        let kept = settle(Kept::default(), "a · phone", Some(SPRD));
        assert_eq!(kept.rung, 1);
        let again = settle(kept, "a · phone", None);
        assert_eq!(again.rung, 1, "a clean run keeps it");
        let updated = settle(again, "b · phone", None);
        assert_eq!(updated.rung, 0, "a new build tries the GPU again");
    }

    #[test]
    fn the_file_reads_back() {
        let dir = std::env::temp_dir().join(format!("concat-gpu-guard-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("gpu-guard");
        let kept = Kept {
            rung: 1,
            holds_for: "Concat 0.2.14 · Android 13".to_owned(),
        };
        kept.write(&path);
        assert_eq!(Kept::read(&path), kept);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
