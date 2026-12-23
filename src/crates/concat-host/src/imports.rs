// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! The work behind the bin's Import and Preparing, for one open project.
//! The window and its server share this small record, never the document.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use serde::Serialize;

/// The same copy can be requested again while it is being written, even
/// after closing and reopening a project. Both requests follow one writer.
#[derive(Clone, Default)]
pub(crate) struct CopyJob(Arc<Mutex<Phase>>);

#[derive(Clone, Copy, Default)]
pub(crate) enum Phase {
    #[default]
    Queued,
    Writing(f32),
    Ready(Duration),
    Failed,
}

impl CopyJob {
    pub(crate) fn set(&self, phase: Phase) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = phase;
    }

    pub(crate) fn phase(&self) -> Phase {
        *self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// A batch lasts until the files have reached the bin and the last
/// scrub copy has finished. Drops that overlap share the same totals.
#[derive(Clone, Default)]
pub struct Imports(Arc<Mutex<Batch>>);

#[derive(Default)]
struct Batch {
    pending: usize,
    probes: Counts,
    copies: HashMap<PathBuf, (String, CopyJob)>,
}

/// One stage, counting a failed file as finished but never as successful.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Clone, Default, Serialize)]
pub struct Counts {
    /// Files requested.
    pub total: usize,
    /// Files that succeeded.
    pub completed: usize,
    /// Files that failed.
    pub failed: usize,
    /// Share of the work finished, from 0 to 100. Zero for an empty stage.
    pub percentage: f64,
}

impl Counts {
    fn measure(&mut self, partial: f64) {
        if self.total > 0 {
            self.percentage =
                100.0 * ((self.completed + self.failed) as f64 + partial) / self.total as f64;
        }
    }
}

/// Scrub copies requested by the window, including any found in its cache.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Proxies {
    /// Copies made, including the fraction of the current file.
    #[serde(flatten)]
    pub counts: Counts,
    /// Waiting for the proxy lane.
    pub queued: usize,
    /// The file being written, without its directory.
    pub current_file: Option<String>,
    /// How far that file is, from 0 to 100.
    pub current_file_percentage: Option<f64>,
    /// Rough time left at the mean cost per copy written in this batch.
    pub estimated_seconds_remaining: Option<u64>,
}

/// How far the import and its scrub copies have got together.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ImportState {
    /// No work requested since opening the project.
    Idle,
    /// Probing files, applying the batch or preparing copies.
    Running,
    /// All the work succeeded.
    Done,
    /// All the work ended, at least one file failed.
    Failed,
}

/// An open project's current or most recent import.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Clone, Serialize)]
pub struct ImportStatus {
    /// Both stages taken together.
    pub state: ImportState,
    /// File probes, before the window applies the batch to the bin.
    pub import: Counts,
    /// Playback preparation, separate from the import itself.
    pub proxies: Proxies,
}

impl Imports {
    fn batch(&self) -> MutexGuard<'_, Batch> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The files picked or dropped, before their worker starts.
    pub fn begin(&self, files: usize) {
        let mut batch = self.batch();
        batch.reset_if_finished();
        batch.pending += 1;
        batch.probes.total += files;
    }

    /// One probe has returned.
    pub fn probed(&self, success: bool) {
        let mut batch = self.batch();
        if success {
            batch.probes.completed += 1;
        } else {
            batch.probes.failed += 1;
        }
    }

    /// The bin has handled the results and queued any copies. Keeping
    /// the batch pending until now prevents a wait ending between stages.
    pub fn applied(&self) {
        self.batch().pending -= 1;
    }

    pub(crate) fn track(&self, copies: HashMap<PathBuf, (String, CopyJob)>) {
        if !copies.is_empty() {
            let mut batch = self.batch();
            batch.reset_if_finished();
            batch.copies.extend(copies);
        }
    }

    /// Reads only the records kept by the workers. No disk scan or probe.
    pub fn status(&self) -> ImportStatus {
        let batch = self.batch();
        let mut import = batch.probes.clone();
        import.measure(0.0);
        let mut proxies = Proxies::default();
        proxies.counts.total = batch.copies.len();
        let mut elapsed = Duration::ZERO;
        let mut written = 0;
        let mut partial = 0.0;
        for (name, job) in batch.copies.values() {
            match job.phase() {
                Phase::Queued => proxies.queued += 1,
                Phase::Writing(fraction) => {
                    let fraction = f64::from(fraction).clamp(0.0, 0.999);
                    partial += fraction;
                    proxies.current_file = Some(name.clone());
                    proxies.current_file_percentage = Some(100.0 * fraction);
                }
                Phase::Ready(time) => {
                    proxies.counts.completed += 1;
                    if !time.is_zero() {
                        elapsed += time;
                        written += 1;
                    }
                }
                Phase::Failed => proxies.counts.failed += 1,
            }
        }
        let counts = &mut proxies.counts;
        counts.measure(partial);
        let left = counts.total - counts.completed - counts.failed;
        if written > 0 && left > 0 {
            proxies.estimated_seconds_remaining = Some(
                (elapsed.as_secs_f64() / f64::from(written) * (left as f64 - partial)).ceil()
                    as u64,
            );
        }
        let state = if batch.pending > 0 || left > 0 {
            ImportState::Running
        } else if import.failed + counts.failed > 0 {
            ImportState::Failed
        } else if import.total + counts.total == 0 {
            ImportState::Idle
        } else {
            ImportState::Done
        };
        ImportStatus {
            state,
            import,
            proxies,
        }
    }
}

impl Batch {
    fn reset_if_finished(&mut self) {
        if self.pending == 0
            && self
                .copies
                .values()
                .all(|(_, job)| matches!(job.phase(), Phase::Ready(_) | Phase::Failed))
        {
            *self = Self::default();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlapping_drops_do_not_finish_between_probing_and_applying() {
        let imports = Imports::default();
        assert_eq!(imports.status().state, ImportState::Idle);
        imports.begin(1);
        imports.begin(1);
        imports.probed(true);
        imports.applied();
        assert_eq!(imports.status().import.percentage, 50.0);
        imports.probed(false);
        assert_eq!(imports.status().state, ImportState::Running);
        imports.applied();
        let status = imports.status();
        assert_eq!(status.state, ImportState::Failed);
        assert_eq!(status.import.failed, 1);
        assert_eq!(status.import.percentage, 100.0);
        imports.begin(1);
        imports.probed(true);
        imports.applied();
        assert_eq!(imports.status().state, ImportState::Done);
        assert_eq!(imports.status().import.total, 1);
    }

    #[test]
    fn copies_count_partial_work_and_only_time_new_encodes() {
        let imports = Imports::default();
        let cached = CopyJob::default();
        cached.set(Phase::Ready(Duration::ZERO));
        let done = CopyJob::default();
        let current = CopyJob::default();
        let last = CopyJob::default();
        imports.track(HashMap::from([
            ("a".into(), ("cached".into(), cached)),
            ("b".into(), ("new".into(), done.clone())),
            ("c".into(), ("clip.mov".into(), current.clone())),
            ("d".into(), ("last".into(), last.clone())),
        ]));
        assert_eq!(imports.status().proxies.estimated_seconds_remaining, None);
        done.set(Phase::Ready(Duration::from_secs(10)));
        current.set(Phase::Writing(0.5));
        let status = imports.status();
        assert_eq!(status.state, ImportState::Running);
        let copies = status.proxies;
        assert_eq!(copies.queued, 1);
        assert_eq!(copies.current_file.as_deref(), Some("clip.mov"));
        assert_eq!(copies.current_file_percentage, Some(50.0));
        assert_eq!(copies.counts.percentage, 62.5);
        assert_eq!(copies.estimated_seconds_remaining, Some(15));
        current.set(Phase::Failed);
        last.set(Phase::Writing(1.0));
        assert!(imports.status().proxies.counts.percentage < 100.0);
        last.set(Phase::Ready(Duration::from_secs(5)));
        let status = imports.status();
        assert_eq!(status.state, ImportState::Failed);
        assert_eq!(status.proxies.counts.completed, 3);
        assert_eq!(status.proxies.counts.failed, 1);
        assert_eq!(status.proxies.counts.percentage, 100.0);
        assert_eq!(status.proxies.estimated_seconds_remaining, None);
    }
}
