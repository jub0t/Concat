// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah and Concat contributors

//! Live mode (#337): the project on screen, lent to the API's server.
//!
//! The server runs the API on a thread of its own; the window's state never
//! leaves the event-loop thread. So a request naming the project on screen
//! is not run where it arrives: the server's thread hands it to the event
//! loop with `slint::invoke_from_event_loop`, the window runs it against
//! its own session the way one of its own edits runs - a step of the
//! window's history, marked as the script's, with the caches and the
//! monitor brought up to date and the state published - and the answer
//! goes back over a channel while the server's thread waits.
//!
//! The window never waits on the server, so the wait cannot turn into a
//! deadlock; it is bounded all the same, so a window that is closing, or
//! busy for long, costs a caller [`PATIENCE`] and an error rather than the
//! server's thread.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

use concat_api::{ApiError, ErrorCode, Lent, WindowLink};
use concat_doc::commands::Command;

use crate::host::Shell;
use crate::studio::{Studio, same_folder};

/// How long a caller waits for the window to answer.
const PATIENCE: Duration = Duration::from_secs(10);

/// The window's side of [`WindowLink`], made for each server the
/// Automation page starts.
pub struct Live {
    /// The Automation page's "Let scripts edit the project that's open",
    /// shared with the window.
    switch: Arc<AtomicBool>,
}

impl Live {
    /// The window's project, lent while `switch` is on.
    pub fn new(switch: Arc<AtomicBool>) -> Live {
        Live { switch }
    }

    /// Runs `body` on the event loop against the window's state, when the
    /// window still has `path` open and the switch is still on by the time
    /// it gets there, publishes what changed, and waits for the answer.
    fn on_window<T: Send + 'static>(
        &self,
        path: &str,
        body: impl FnOnce(&mut Studio) -> Result<T, String> + Send + 'static,
    ) -> Result<T, ApiError> {
        let (reply, answer) = mpsc::channel();
        let switch = Arc::clone(&self.switch);
        let path = path.to_owned();
        slint::invoke_from_event_loop(move || {
            let mut outcome = None;
            Shell::with(|shell, app| {
                let result = {
                    let mut studio = shell.studio.borrow_mut();
                    let open = studio
                        .session
                        .as_ref()
                        .is_some_and(|session| same_folder(session.path(), &path));
                    if open && switch.load(Ordering::Relaxed) {
                        studio.script_attached(&path);
                        body(&mut studio).map_err(refused)
                    } else {
                        Err(not_open(&path))
                    }
                };
                shell.studio.borrow().publish(&app, &shell.models);
                outcome = Some(result);
            });
            // The receiver gone means the caller stopped waiting; nobody
            // is left to tell.
            let _ = reply.send(outcome.unwrap_or_else(|| Err(closing())));
        })
        .map_err(|_| closing())?;
        match answer.recv_timeout(PATIENCE) {
            Ok(result) => result,
            Err(RecvTimeoutError::Timeout) => Err(ApiError::failed(format!(
                "the window did not answer within {} s: it may be busy with a dialog or a long task",
                PATIENCE.as_secs()
            ))),
            Err(RecvTimeoutError::Disconnected) => Err(closing()),
        }
    }

    /// Tells the window something, without waiting.
    fn tell(&self, body: impl FnOnce(&mut Studio) + Send + 'static) {
        crate::host::on_ui(move |studio, _, _| body(studio));
    }
}

impl WindowLink for Live {
    fn live(&self) -> bool {
        self.switch.load(Ordering::Relaxed)
    }

    fn read(&self, path: &str) -> Result<Lent, ApiError> {
        self.on_window(path, |studio| studio.script_lent(None))
    }

    fn apply(&self, path: &str, command: Command) -> Result<Lent, ApiError> {
        self.on_window(path, move |studio| studio.script_apply(command))
    }

    fn step(&self, path: &str, back: bool) -> Result<Lent, ApiError> {
        self.on_window(path, move |studio| studio.script_step(back))
    }

    fn save(&self, path: &str) -> Result<(), ApiError> {
        // The window's own save: the document captured now, written on the
        // save lane, and any failure said in the window as it is for the
        // person's saves.
        self.on_window(path, |studio| {
            studio.save(false);
            Ok(())
        })
    }

    fn attach(&self, path: &str) {
        let path = path.to_owned();
        self.tell(move |studio| studio.script_attached(&path));
    }

    fn detach(&self, path: &str) {
        let path = path.to_owned();
        self.tell(move |studio| studio.script_detached(Some(&path)));
    }
}

/// The edit layer's no, as the code the API gives it.
fn refused(message: String) -> ApiError {
    ApiError::new(ErrorCode::Refused, message)
}

fn not_open(path: &str) -> ApiError {
    ApiError::new(
        ErrorCode::NotOpen,
        format!(
            "{path} is not open for scripts: the window has another project open, or \"Let scripts edit the project that's open\" is off"
        ),
    )
}

fn closing() -> ApiError {
    ApiError::failed("the window is closing")
}
