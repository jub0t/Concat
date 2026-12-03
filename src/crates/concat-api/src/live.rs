// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah and Concat contributors

//! Live mode (#337): the project open in the window, edited through the
//! window while the person watches.
//!
//! A window and the API it serves share one register of open projects, and
//! the register keeps the API off a folder the window holds. An embedder
//! that sets a [`WindowLink`] lets a request naming that folder through
//! instead, while the window says so ([`WindowLink::live`], a switch on its
//! Automation page). The request is not run on a session of the API's own:
//! the window runs it on its session, on its thread, as a step of its own
//! history marked as the script's, so the person sees each edit land and
//! can undo it, and the script's undo takes back only the script's steps
//! ([`concat_host::session::SCRIPT`]). What a request means stays the API's;
//! the window lends its session, one call at a time.
//!
//! A caller is attached from its first call on the project until
//! `project.close`, or until the API goes: the window shows that a script
//! is editing while one is attached, with a way to stop it.

use std::collections::BTreeSet;
use std::sync::Arc;

use concat_doc::AnyId;
use concat_doc::commands::Command as DocCommand;
use concat_host::Session;

use crate::{ApiError, key_of};

/// The window's half of live mode.
///
/// Every method but [`WindowLink::live`] names the project it was asked
/// about and answers [`ErrorCode::NotOpen`](crate::ErrorCode::NotOpen)
/// when, by the time the window gets to it, the window has another project
/// open or the switch has been turned off. The methods wait for the
/// window, so they are called from the API's thread, never the window's.
pub trait WindowLink: Send + Sync {
    /// Whether the window lets scripts edit its project just now.
    fn live(&self) -> bool;

    /// The window's session as it stands, to read or render from.
    fn read(&self, path: &str) -> Result<Lent, ApiError>;

    /// Applies one edit, as one step of the window's history marked as the
    /// script's.
    fn apply(&self, path: &str, command: DocCommand) -> Result<Lent, ApiError>;

    /// Takes back the script's latest step, or makes it again when
    /// `back` is false; refused when that step is the person's.
    fn step(&self, path: &str, back: bool) -> Result<Lent, ApiError>;

    /// Saves the project as the window's own save does.
    fn save(&self, path: &str) -> Result<(), ApiError>;

    /// A caller has started editing the project: the window says so.
    fn attach(&self, path: &str);

    /// The caller is done with the project; the project stays open in
    /// the window.
    fn detach(&self, path: &str);
}

/// The window's session as a call left it.
pub struct Lent {
    /// A copy of the session, without its history.
    pub session: Session,
    /// Whether the script has a step of its own to undo.
    pub can_undo: bool,
    /// Whether the script has a step of its own to redo.
    pub can_redo: bool,
    /// What the edit made, when the call was one.
    pub created: Option<AnyId>,
}

/// The window, when there is one, and which of its projects a caller has
/// attached to, so each is detached when the API goes.
#[derive(Default)]
pub(crate) struct Live {
    window: Option<Arc<dyn WindowLink>>,
    attached: BTreeSet<String>,
}

impl Live {
    pub(crate) fn set_window(&mut self, window: Arc<dyn WindowLink>) {
        self.window = Some(window);
    }

    pub(crate) fn has_window(&self) -> bool {
        self.window.is_some()
    }

    /// The window, when the switch is on. Whether `path` is the window's
    /// project is the caller's to have checked against the register.
    pub(crate) fn window(&self) -> Option<Arc<dyn WindowLink>> {
        self.window.as_ref().filter(|window| window.live()).cloned()
    }

    /// Notes a caller at work on `path`, telling the window the first time.
    pub(crate) fn attach(&mut self, window: &dyn WindowLink, path: &str) {
        if self.attached.insert(key_of(path)) {
            window.attach(path);
        }
    }

    /// The caller is done with `path`.
    pub(crate) fn detach(&mut self, path: &str) {
        if self.attached.remove(&key_of(path))
            && let Some(window) = &self.window
        {
            window.detach(path);
        }
    }
}

impl Drop for Live {
    /// A server that stops leaves no project marked as being edited.
    fn drop(&mut self) {
        if let Some(window) = &self.window {
            for key in &self.attached {
                window.detach(key);
            }
        }
    }
}
