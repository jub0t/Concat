// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! Frames a GPU never finished, remembered from one start to the next.
//!
//! A device that stops finishing frames can freeze the whole machine with
//! it - the pointer moving and nothing else, until the power button - and
//! a run that ends that way says nothing on its way out (#994). So the
//! record is made before it can be needed: a frame waited for past
//! [`OVERDUE`] leaves a mark naming its adapter, taken off when the wait
//! ends; a process that dies inside the wait leaves it behind. A frame
//! that never finished at all, which the process lived through, is
//! written down as it happens. The next start reads both with
//! [`take_last`] and keeps off the GPU.
//!
//! A card the system reset is another matter: the machine lived, and the
//! frame that hung it may have been another program's. The run it happened
//! in goes on without that card; only two runs in a row keep the next off
//! it, or one bad moment would leave a fast machine drawing slowly until
//! somebody found the switch.
//!
//! [`OVERDUE`]: concat_render::gpu::OVERDUE

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use crate::dirs::AppDirs;
use crate::jobs::Tripwire;

/// The folder the marks are kept in, under the app's data.
const FOLDER: &str = "gpu-hang";
/// A frame that never finished, the adapter's name in it.
const HUNG: &str = "hung";
/// A card the system reset under a frame in the last run, and one it reset
/// in the run before that, the adapter's name in each.
const RESET: &str = "reset";
const RESET_BEFORE: &str = "reset-before";
/// The adapter an overdue mark names, beside its tripwire.
const ADAPTER: &str = "adapter";
/// Each process's overdue mark is a folder of its own, named with this and
/// its id: an export's worker waits on frames beside the window.
const OVERDUE_PREFIX: &str = "overdue-";

/// Where the marks are kept.
fn folder(dirs: &AppDirs) -> PathBuf {
    dirs.data.join(FOLDER)
}

/// The watch [`install`] hands every compositor in the process.
struct Watch {
    folder: PathBuf,
    /// How many waits are overdue now, and the mark they share: on while
    /// any is, off once none is.
    overdue: Mutex<(usize, Option<Tripwire>)>,
}

impl concat_render::gpu::HangWatch for Watch {
    fn overdue(&self, adapter: &str, begun: bool) {
        let Ok(mut held) = self.overdue.lock() else {
            return;
        };
        let (count, mark) = &mut *held;
        if begun {
            *count += 1;
            if mark.is_none() {
                let dir = self
                    .folder
                    .join(format!("{OVERDUE_PREFIX}{}", std::process::id()));
                let wire = Tripwire::arm(&dir);
                let _ = std::fs::write(dir.join(ADAPTER), adapter);
                *mark = Some(wire);
                log::warn!(
                    "gpu: a frame on {adapter} has not finished in {}; should Concat not live through it, the next start keeps off this GPU",
                    concat_log::span(concat_render::gpu::OVERDUE)
                );
            }
        } else {
            *count = count.saturating_sub(1);
            if *count == 0 && mark.take().is_some() {
                log::info!("gpu: the overdue frame on {adapter} finished, or was given up");
            }
        }
    }

    fn hung(&self, adapter: &str, reset: bool) {
        let _ = std::fs::create_dir_all(&self.folder);
        let mark = if reset { RESET } else { HUNG };
        if let Err(error) = std::fs::write(self.folder.join(mark), adapter) {
            log::warn!(
                "gpu: could not write down that {adapter} hung: {error}; the next start may draw on it again"
            );
        }
        if reset {
            log::error!(
                "gpu: the system reset {adapter} under a frame; it is given up for this run, and for the next ones should that happen twice in a row"
            );
        } else {
            log::error!(
                "gpu: {adapter} did not finish a frame within {}; it is given up, and the next start keeps off the GPU",
                concat_log::span(concat_render::gpu::DEVICE_WAIT)
            );
        }
    }
}

/// Has every compositor in this process tell of frames it waits too long
/// for (see the module's notes). For a desktop's window and the workers
/// it starts; the first call in a process wins.
pub fn install(dirs: &AppDirs) {
    concat_render::gpu::watch_hangs(Box::new(Watch {
        folder: folder(dirs),
        overdue: Mutex::new((0, None)),
    }));
}

/// The adapter a frame was left unfinished on since the last start read
/// the marks: one that never finished, or one a process died waiting for.
/// The marks are taken off as they are read - the caller keeps what it
/// learned - except those of a Concat still running beside this one.
pub fn take_last(dirs: &AppDirs) -> Option<String> {
    take_from(&folder(dirs))
}

/// [`take_last`] on the marks in `folder`.
fn take_from(folder: &Path) -> Option<String> {
    let named = |path: &Path| {
        std::fs::read_to_string(path)
            .ok()
            .map(|name| name.trim().to_owned())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| "the graphics card".to_owned())
    };
    let mut found = None;
    let hung = folder.join(HUNG);
    if hung.exists() {
        found = Some(named(&hung));
        let _ = std::fs::remove_file(&hung);
    }
    let (reset, before) = (folder.join(RESET), folder.join(RESET_BEFORE));
    if reset.exists() && before.exists() {
        found.get_or_insert_with(|| named(&reset));
        let _ = std::fs::remove_file(&reset);
        let _ = std::fs::remove_file(&before);
    } else if reset.exists() {
        let _ = std::fs::rename(&reset, &before);
    } else {
        let _ = std::fs::remove_file(&before);
    }
    let Ok(entries) = std::fs::read_dir(folder) else {
        return found;
    };
    for entry in entries.flatten() {
        let dir = entry.path();
        let ours = entry
            .file_name()
            .to_str()
            .is_some_and(|name| name.starts_with(OVERDUE_PREFIX));
        if !ours || !dir.is_dir() {
            continue;
        }
        if Tripwire::tripped(&dir) {
            let adapter = named(&dir.join(ADAPTER));
            log::warn!(
                "gpu: the last run ended while a frame on {adapter} was overdue: the machine froze, or Concat was stopped waiting"
            );
            found.get_or_insert(adapter);
            let _ = std::fs::remove_dir_all(&dir);
        } else if !dir.join("running").exists() {
            // A wait that ended: its tripwire went, its folder stayed.
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use concat_render::gpu::HangWatch;

    fn scratch(tag: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "concat-gpu-hang-{tag}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&path);
        path
    }

    fn watch(folder: &Path) -> Watch {
        Watch {
            folder: folder.to_owned(),
            overdue: Mutex::new((0, None)),
        }
    }

    /// A frame that never finished is read once, by name, and gone after.
    #[test]
    fn a_frame_that_never_finished_is_read_on_the_next_start_once() {
        let folder = scratch("hung");
        watch(&folder).hung("Radeon Pro 580X", false);
        assert_eq!(take_from(&folder).as_deref(), Some("Radeon Pro 580X"));
        assert_eq!(take_from(&folder), None, "read once");
        let _ = std::fs::remove_dir_all(&folder);
    }

    /// One reset may be anybody's doing; a card reset in two runs on end
    /// is kept off.
    #[test]
    fn a_card_reset_once_is_tried_again_and_twice_is_not() {
        let folder = scratch("reset");
        let watch = watch(&folder);
        watch.hung("Radeon", true);
        assert_eq!(take_from(&folder), None);
        assert_eq!(take_from(&folder), None, "a run without one between");
        watch.hung("Radeon", true);
        assert_eq!(take_from(&folder), None, "so the count began again");
        watch.hung("Radeon", true);
        assert_eq!(take_from(&folder).as_deref(), Some("Radeon"));
        assert_eq!(take_from(&folder), None);
        let _ = std::fs::remove_dir_all(&folder);
    }

    /// An overdue wait that ended leaves nothing for the next start; one
    /// the process died inside leaves the adapter's name.
    #[test]
    fn only_a_process_that_died_inside_an_overdue_wait_leaves_a_mark() {
        let folder = scratch("overdue");
        let watch = watch(&folder);
        watch.overdue("Radeon", true);
        watch.overdue("Radeon", true);
        watch.overdue("Radeon", false);
        assert!(
            folder
                .join(format!("{OVERDUE_PREFIX}{}", std::process::id()))
                .join("running")
                .exists(),
            "on while any wait is overdue"
        );
        watch.overdue("Radeon", false);
        assert_eq!(take_from(&folder), None, "every wait ended");

        // A process that died with the mark on: its id, and no process.
        let dead = folder.join(format!("{OVERDUE_PREFIX}dead"));
        std::fs::create_dir_all(&dead).expect("a folder");
        std::fs::write(dead.join("running"), "not a running process").expect("writes");
        std::fs::write(dead.join(ADAPTER), "Radeon Pro 580X").expect("writes");
        assert_eq!(take_from(&folder).as_deref(), Some("Radeon Pro 580X"));
        assert!(!dead.exists(), "taken off as it is read");
        let _ = std::fs::remove_dir_all(&folder);
    }
}
