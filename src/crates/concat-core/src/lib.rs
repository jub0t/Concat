// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! Core vocabulary of the Concat engine.
//!
//! This crate holds the types that every other crate needs to agree on, and
//! nothing else. It has no dependencies and does no IO.
//!
//! - [`time`] - exact rational timestamps. Every time value in Concat is a
//!   [`time::Rational`] number of seconds. Never `f64`.
//! - [`arena`] - generational arenas and `Copy` handles, the way Concat models
//!   graphs.
//! - [`frame`] - a decoded RGBA8 image buffer.
//! - [`halt`] - how work that can be told to stop says whether it was
//!   cancelled or failed.
//! - [`timeline`] - projects, tracks and clips.
//!
//! If you are about to add a dependency to this crate, the thing you are adding
//! probably belongs in `concat-media` or `concat-render` instead.

pub mod animate;
pub mod arena;
#[cfg(test)]
mod curve_tidy_tests;
pub mod frame;
#[cfg(test)]
mod frame_rate_tests;
pub mod halt;
pub mod mask;
pub mod motion;
pub mod retime;
pub mod shader;
#[cfg(test)]
mod speed_curve_tests;
pub mod time;
pub mod timeline;

pub use frame::Frame;
pub use halt::Halt;
pub use retime::SpeedCurve;
pub use shader::{Lut, RevealMap, ShaderPass, Stage, TransitionPass};
pub use time::{FrameRate, Rational, TimeRange};
pub use timeline::{Blend, Clip, ClipId, Project, Timeline, Track, TrackId, TrackKind};

/// Set when this process asks to draw in software without mutating
/// `CONCAT_GPU` in the process environment.
static DRAW_IN_SOFTWARE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Records that this process should draw in software from here on.
///
/// Safe to call from any thread without mutating process environment
/// variables. Child worker processes inherit this choice through
/// `concat-worker` setting `CONCAT_GPU=software` on their `Command`.
pub fn set_draw_in_software() {
    DRAW_IN_SOFTWARE.store(true, std::sync::atomic::Ordering::Release);
}

/// Whether this process asked to draw in software, either via
/// [`set_draw_in_software`] or via `CONCAT_GPU=software` in the
/// environment.
pub fn software_asked() -> bool {
    DRAW_IN_SOFTWARE.load(std::sync::atomic::Ordering::Acquire)
        || std::env::var("CONCAT_GPU")
            .is_ok_and(|value| value.trim().eq_ignore_ascii_case("software"))
}
