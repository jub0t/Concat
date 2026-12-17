// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! Ctrl+C, and the other ways a terminal or the system asks a process to
//! end, for a process with something to close before it goes: a server
//! whose callers should hear how their jobs ended, and whose renders
//! should take their half-written files with them.
//!
//! [`catch`] turns the first such request into a wake-up for [`wait`]
//! instead of the end of the process there and then. Once [`wait`] has
//! returned the defaults are back, so asking a second time ends the
//! process at once, for a person who will not wait for the close.
//!
//! On Unix the requests are SIGINT (Ctrl+C), SIGTERM (a kill, a service
//! manager) and SIGHUP (the terminal closed). On Windows they are the
//! console's: Ctrl+C, Ctrl+Break, the console closed, a log-off, a
//! shut-down.

/// Makes the next request to end wake [`wait`] rather than end the
/// process. False when that could not be arranged, and the requests end
/// the process as they always did.
pub fn catch() -> bool {
    platform::catch()
}

/// Returns once a request to end has come since [`catch`]; never, when
/// nothing was caught.
pub fn wait() {
    platform::wait();
}

/// Lets Ctrl+C at a terminal pass this process by: for a worker that its
/// parent stops in order - told to, or its pipe closed - and that would
/// otherwise die in the middle of a frame, its files left behind, as the
/// terminal sends the request to every process it started.
pub fn ignore() {
    platform::ignore();
}

#[cfg(unix)]
mod platform {
    use std::ffi::c_int;
    use std::sync::atomic::{AtomicI32, Ordering};

    /// What a terminal, a kill or a service manager asks to end with.
    const SIGNALS: [c_int; 3] = [libc::SIGINT, libc::SIGTERM, libc::SIGHUP];

    /// The pipe a request writes a byte to and [`wait`] reads it from:
    /// writing is the one thing a signal handler may safely do. -1 until
    /// [`catch`] has made it.
    static READ: AtomicI32 = AtomicI32::new(-1);
    static WRITE: AtomicI32 = AtomicI32::new(-1);

    pub(super) fn catch() -> bool {
        if READ.load(Ordering::SeqCst) >= 0 {
            return true;
        }
        let mut ends: [c_int; 2] = [-1, -1];
        // SAFETY: `pipe` fills the two descriptors it is handed.
        if unsafe { libc::pipe(ends.as_mut_ptr()) } != 0 {
            return false;
        }
        // SAFETY: plain fcntl calls on the two descriptors just made.
        // Close-on-exec, so no process started from here holds them; the
        // writing end never blocks, so a handler never waits on a full
        // pipe.
        unsafe {
            for end in ends {
                libc::fcntl(end, libc::F_SETFD, libc::FD_CLOEXEC);
            }
            let flags = libc::fcntl(ends[1], libc::F_GETFL);
            libc::fcntl(ends[1], libc::F_SETFL, flags | libc::O_NONBLOCK);
        }
        WRITE.store(ends[1], Ordering::SeqCst);
        READ.store(ends[0], Ordering::SeqCst);
        for signal in SIGNALS {
            // SAFETY: a zeroed sigaction naming a handler that only writes
            // a byte; the pipe it writes to was made above.
            let installed = unsafe {
                let mut action: libc::sigaction = std::mem::zeroed();
                action.sa_sigaction = on_signal as extern "C" fn(c_int) as libc::sighandler_t;
                // Whatever the request interrupts carries on.
                action.sa_flags = libc::SA_RESTART;
                libc::sigemptyset(&mut action.sa_mask);
                libc::sigaction(signal, &action, std::ptr::null_mut()) == 0
            };
            if !installed {
                give_back();
                return false;
            }
        }
        true
    }

    extern "C" fn on_signal(_: c_int) {
        let pipe = WRITE.load(Ordering::SeqCst);
        if pipe >= 0 {
            let byte = 1u8;
            // SAFETY: write(2) is async-signal-safe; one byte from a local.
            unsafe { libc::write(pipe, (&raw const byte).cast(), 1) };
        }
    }

    pub(super) fn wait() {
        let pipe = READ.load(Ordering::SeqCst);
        loop {
            if pipe < 0 {
                // Nothing caught: nothing will come through here.
                std::thread::park();
                continue;
            }
            let mut byte = 0u8;
            // SAFETY: one byte into a local, from the pipe `catch` made.
            let read = unsafe { libc::read(pipe, (&raw mut byte).cast(), 1) };
            if read == 1 {
                break;
            }
            if read < 0 && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted
            {
                continue;
            }
            // The pipe is broken, which nothing here does: the requests go
            // back to ending the process as they would have.
            give_back();
            std::thread::park();
        }
        give_back();
    }

    /// The default for every request: the process ends.
    fn give_back() {
        for signal in SIGNALS {
            // SAFETY: the disposition every process starts with.
            unsafe { libc::signal(signal, libc::SIG_DFL) };
        }
    }

    pub(super) fn ignore() {
        // SAFETY: the disposition that lets the signal pass.
        unsafe { libc::signal(libc::SIGINT, libc::SIG_IGN) };
    }
}

#[cfg(windows)]
mod platform {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Condvar, Mutex, PoisonError};

    use windows_sys::Win32::System::Console::{
        CTRL_BREAK_EVENT, CTRL_C_EVENT, SetConsoleCtrlHandler,
    };
    use windows_sys::core::BOOL;

    /// Whether a request has come, and the wake-up [`wait`] waits on. The
    /// console runs its handler on a thread of its own, which may lock.
    static ASKED: Mutex<bool> = Mutex::new(false);
    static WAKE: Condvar = Condvar::new();
    /// Set once [`wait`] has returned: a request after it ends the process.
    static WOKEN: AtomicBool = AtomicBool::new(false);

    pub(super) fn catch() -> bool {
        // SAFETY: registers a handler that only locks, signals and parks.
        unsafe { SetConsoleCtrlHandler(Some(on_control), 1) != 0 }
    }

    unsafe extern "system" fn on_control(kind: u32) -> BOOL {
        if WOKEN.load(Ordering::SeqCst) {
            // Not handled: the console's default, which ends the process.
            return 0;
        }
        *ASKED.lock().unwrap_or_else(PoisonError::into_inner) = true;
        WAKE.notify_all();
        if kind == CTRL_C_EVENT || kind == CTRL_BREAK_EVENT {
            return 1;
        }
        // The console closed, a log-off or a shut-down: the process ends as
        // soon as this returns, so it does not, and the close goes on until
        // it ends the process itself or the system's grace runs out.
        loop {
            std::thread::park();
        }
    }

    pub(super) fn wait() {
        let mut asked = ASKED.lock().unwrap_or_else(PoisonError::into_inner);
        while !*asked {
            asked = WAKE.wait(asked).unwrap_or_else(PoisonError::into_inner);
        }
        WOKEN.store(true, Ordering::SeqCst);
    }

    pub(super) fn ignore() {
        // SAFETY: no handler and "add": the process ignores Ctrl+C.
        unsafe { SetConsoleCtrlHandler(None, 1) };
    }
}

#[cfg(not(any(unix, windows)))]
mod platform {
    pub(super) fn catch() -> bool {
        false
    }

    pub(super) fn wait() {
        loop {
            std::thread::park();
        }
    }

    pub(super) fn ignore() {}
}

#[cfg(all(test, unix))]
mod tests {
    use std::time::Duration;

    /// A request raised in this process wakes the wait, and the default is
    /// back after it.
    #[test]
    fn a_caught_request_wakes_the_wait_once() {
        assert!(super::catch());
        let waiter = std::thread::spawn(super::wait);
        std::thread::sleep(Duration::from_millis(50));
        // SAFETY: a signal to this process, which `catch` has a handler for.
        assert_eq!(unsafe { libc::raise(libc::SIGTERM) }, 0);
        waiter.join().expect("woken");
        // SAFETY: reads the disposition without changing it.
        let now = unsafe {
            let mut action: libc::sigaction = std::mem::zeroed();
            libc::sigaction(libc::SIGTERM, std::ptr::null(), &mut action);
            action.sa_sigaction
        };
        assert_eq!(now, libc::SIG_DFL, "a second request ends the process");
    }
}
