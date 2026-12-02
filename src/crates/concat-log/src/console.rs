// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! Standard error, for a run started from a terminal.
//!
//! The same lines the file gets, a line per write. In a terminal the level
//! is coloured and everything that is not the message is dimmed, so the eye
//! lands on what was said and on what went wrong; piped into a file or
//! another program they are plain, as `NO_COLOR` also asks
//! (<https://no-color.org>).
//!
//! Standard error is somebody else's pipe, and nothing says they read it:
//! an agent's MCP client may take it and never look (#917). A write into
//! a full pipe waits for its reader, so a line written on the thread that
//! logged it would stop that thread - and every other thread that logs,
//! behind standard error's lock - for as long as nobody reads. An export
//! finished its file and then never said so. So the lines go to a queue,
//! and one thread of the console's own writes them out: a thread that
//! logs never waits on the reader. When the queue is full the line is
//! counted instead, and the count is written once the reader is back. The
//! file, when there is one, is written before the queue and has every line.

use std::io::{IsTerminal, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, SyncSender, TrySendError};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

/// How many lines may wait for the reader before more are dropped:
/// a few hundred kilobytes, enough for a burst while the reader is
/// merely slow.
const WAITING: usize = 2048;

/// Where console lines go, and whether they are coloured.
pub(crate) struct Console {
    colour: bool,
    /// The writer's queue; `None` when its thread could not start, and
    /// the lines are written where they are logged, as they were before.
    queue: Option<Queue>,
}

struct Queue {
    lines: SyncSender<String>,
    shared: Arc<Shared>,
}

/// What the logging threads and the writer share.
#[derive(Default)]
struct Shared {
    /// Lines dropped since the writer last said so.
    dropped: AtomicU64,
    /// Lines queued and not yet written.
    waiting: Mutex<usize>,
    /// Told when `waiting` comes down to nothing.
    emptied: Condvar,
}

impl Shared {
    fn waiting(&self) -> std::sync::MutexGuard<'_, usize> {
        self.waiting
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// One line fewer waiting.
    fn written(&self) {
        let mut waiting = self.waiting();
        *waiting = waiting.saturating_sub(1);
        if *waiting == 0 {
            self.emptied.notify_all();
        }
    }
}

impl Console {
    pub(crate) fn new() -> Self {
        Console::to(colour(), Box::new(std::io::stderr()))
    }

    /// A console writing into `sink`, from a thread of its own.
    fn to(colour: bool, mut sink: Box<dyn Write + Send>) -> Self {
        let shared = Arc::new(Shared::default());
        let (lines, queued) = mpsc::sync_channel::<String>(WAITING);
        let writer = {
            let shared = Arc::clone(&shared);
            std::thread::Builder::new()
                .name("concat log console".to_owned())
                .spawn(move || {
                    for text in queued {
                        let dropped = shared.dropped.swap(0, Ordering::Relaxed);
                        if dropped > 0 {
                            let _ = writeln!(
                                sink,
                                "---- {dropped} line{} not shown: standard error was full, with nothing reading it ----",
                                if dropped == 1 { "" } else { "s" }
                            );
                        }
                        let _ = sink.write_all(text.as_bytes());
                        let _ = sink.flush();
                        shared.written();
                    }
                })
        };
        Console {
            colour,
            queue: writer.ok().map(|_| Queue { lines, shared }),
        }
    }

    pub(crate) fn colour(&self) -> bool {
        self.colour
    }

    /// Hands whole lines - `text` ends in a newline - to the writer, which
    /// writes each in one write, so two threads' lines do not land inside
    /// each other. Never waits for standard error's reader.
    pub(crate) fn write(&self, text: &str) {
        let Some(queue) = &self.queue else {
            let mut out = std::io::stderr().lock();
            let _ = out.write_all(text.as_bytes());
            return;
        };
        *queue.shared.waiting() += 1;
        match queue.lines.try_send(text.to_owned()) {
            Ok(()) => {}
            Err(TrySendError::Full(_)) => {
                queue.shared.written();
                queue.shared.dropped.fetch_add(1, Ordering::Relaxed);
            }
            Err(TrySendError::Disconnected(_)) => {
                queue.shared.written();
                let _ = std::io::stderr().lock().write_all(text.as_bytes());
            }
        }
    }

    /// Waits until every line handed over has been written, or `patience`
    /// has passed - for a run that is about to end, whose last lines would
    /// otherwise go with it. Whether they were all written.
    pub(crate) fn drain(&self, patience: Duration) -> bool {
        let Some(queue) = &self.queue else {
            return true;
        };
        let waiting = queue.shared.waiting();
        let (waiting, _) = queue
            .shared
            .emptied
            .wait_timeout_while(waiting, patience, |waiting| *waiting > 0)
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *waiting == 0
    }
}

/// Whether to colour: never when `NO_COLOR` is set to anything, always when
/// `CLICOLOR_FORCE` is, and otherwise when standard error is a terminal
/// that takes the escapes.
fn colour() -> bool {
    let set = |name: &str| std::env::var_os(name).is_some_and(|value| !value.is_empty());
    if set("NO_COLOR") {
        return false;
    }
    if set("CLICOLOR_FORCE") {
        return true;
    }
    std::io::stderr().is_terminal() && escapes_work()
}

/// A terminal anywhere but Windows reads the escapes as they are.
#[cfg(not(windows))]
fn escapes_work() -> bool {
    std::env::var_os("TERM").is_none_or(|term| term != "dumb")
}

/// A Windows console reads them once it has been asked to, and says no
/// when it is one that cannot.
#[cfg(windows)]
fn escapes_work() -> bool {
    use windows_sys::Win32::System::Console::{
        ENABLE_VIRTUAL_TERMINAL_PROCESSING, GetConsoleMode, GetStdHandle, STD_ERROR_HANDLE,
        SetConsoleMode,
    };
    // SAFETY: the handle is the process's own standard error, asked for
    // and used at once; the mode is read into a local and written back
    // with one bit added.
    unsafe {
        let handle = GetStdHandle(STD_ERROR_HANDLE);
        let mut mode = 0;
        if GetConsoleMode(handle, &mut mode) == 0 {
            return false;
        }
        mode & ENABLE_VIRTUAL_TERMINAL_PROCESSING != 0
            || SetConsoleMode(handle, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING) != 0
    }
}

/// The escape that starts a level's colour: errors bold red, warnings
/// yellow, the ordinary green, and the two quiet levels blue and grey.
pub(crate) fn paint(level: log::Level) -> &'static str {
    match level {
        log::Level::Error => "\x1b[1;31m",
        log::Level::Warn => "\x1b[33m",
        log::Level::Info => "\x1b[32m",
        log::Level::Debug => "\x1b[34m",
        log::Level::Trace => "\x1b[90m",
    }
}

/// Dimmed, for what frames a line: its time, its thread, its module.
pub(crate) const DIM: &str = "\x1b[2m";

/// Back to the terminal's own colours.
pub(crate) const RESET: &str = "\x1b[0m";

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    /// A reader of standard error: what it has taken, and, until `open`
    /// is sent, a reader that takes nothing - its pipe is full.
    struct Reader {
        taken: Arc<Mutex<Vec<u8>>>,
        open: Option<mpsc::Receiver<()>>,
    }

    impl Write for Reader {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            if let Some(open) = self.open.take() {
                let _ = open.recv();
            }
            self.taken.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn console(shut: bool) -> (Console, Arc<Mutex<Vec<u8>>>, mpsc::Sender<()>) {
        let taken = Arc::default();
        let (open, opened) = mpsc::channel();
        let reader = Reader {
            taken: Arc::clone(&taken),
            open: shut.then_some(opened),
        };
        (Console::to(false, Box::new(reader)), taken, open)
    }

    fn text(taken: &Mutex<Vec<u8>>) -> String {
        String::from_utf8(taken.lock().unwrap().clone()).unwrap()
    }

    /// #917: an agent's client that never read the server's standard
    /// error stopped every thread that logged, and an export that had
    /// written its file never said it was done.
    #[test]
    fn a_reader_that_stopped_reading_never_holds_up_a_line() {
        let (console, taken, open) = console(true);
        let lines = WAITING * 3;
        let began = Instant::now();
        for line in 0..lines {
            console.write(&format!("line {line}\n"));
        }
        assert!(
            began.elapsed() < Duration::from_secs(5),
            "{lines} lines took {:?} with nobody reading",
            began.elapsed()
        );
        assert!(
            !console.drain(Duration::from_millis(50)),
            "nothing can drain while the reader is away"
        );

        open.send(()).unwrap();
        assert!(console.drain(Duration::from_secs(10)), "drained once read");
        let out = text(&taken);
        let written = out.lines().filter(|line| line.starts_with("line ")).count();
        // A writer thread that starts late takes a line after some were
        // dropped, so the count can come in more than one note.
        let notes: Vec<&str> = out
            .lines()
            .filter(|line| line.contains("not shown"))
            .collect();
        assert!(!notes.is_empty(), "the dropped lines are counted");
        let dropped: usize = notes
            .iter()
            .map(|note| {
                note.trim_start_matches("---- ")
                    .split(' ')
                    .next()
                    .and_then(|count| count.parse::<usize>().ok())
                    .expect("a count")
            })
            .sum();
        assert_eq!(written + dropped, lines, "{notes:?}");
        assert_eq!(
            out.lines().find(|line| line.starts_with("line ")),
            Some("line 0"),
            "the first line is kept"
        );
    }

    #[test]
    fn a_drain_waits_for_every_line_in_order() {
        let (console, taken, _open) = console(false);
        for line in 0..500 {
            console.write(&format!("line {line}\n"));
        }
        assert!(console.drain(Duration::from_secs(10)));
        let expected: String = (0..500).map(|line| format!("line {line}\n")).collect();
        assert_eq!(text(&taken), expected);
    }
}
