// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! Regression test for re-entrant `Awake::hold` inside an external wake hook.

use std::sync::mpsc;
use std::time::Duration;

use concat_host::awake::{Awake, Hook, install};

#[test]
fn awake_reentrant_hook_does_not_deadlock() {
    let hook: Hook = Box::new(|on: bool| {
        if on {
            let _nested = Awake::hold();
        }
    });
    install(hook);

    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let hold = Awake::hold();
        drop(hold);
        let _ = tx.send(());
    });

    rx.recv_timeout(Duration::from_secs(2))
        .expect("re-entrant Awake::hold inside hook must not deadlock");
}
