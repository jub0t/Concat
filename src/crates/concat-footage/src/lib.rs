// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! What is in a file, and the edits that act on it.
//!
//! Everything here is one of three things:
//!
//! - **a fact** about a media file - where somebody speaks, the words,
//!   how loud each moment is. A fact is in the file's own seconds and
//!   knows nothing of the timeline, so one listening serves every clip
//!   cut from the file, at any speed, in any project;
//! - **the [store]**, which keeps facts by the file they are of. Nothing
//!   is found twice: a second run, a copy of the clip, the same recording
//!   in next week's project all read what the first run found;
//! - **a plan**, which reads facts and a clip and says what to cut, in
//!   the file's seconds. [`edits`] turns a plan into one command on the
//!   document, so the desktop, the phone and an agent make the same edit
//!   and one undo takes it back.
//!
//! Finding a fact is slow and belongs on a worker; reading one and
//! planning from it is not, and can follow a slider as it is dragged.

pub mod beat_edit;
pub mod edits;
pub mod fillers;
pub mod moments;
pub mod pauses;
pub mod people;
pub mod picture;
pub mod reframe;
pub mod shots;
pub mod sound;
pub mod store;
#[cfg(test)]
mod synthetic;
pub mod transcript;
pub mod words;
