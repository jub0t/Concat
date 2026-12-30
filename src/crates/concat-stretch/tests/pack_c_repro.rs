// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! Regression tests for low sample rates and non-finite time maps in `concat-stretch`.

use std::panic::{AssertUnwindSafe, catch_unwind};

use concat_stretch::{Constant, Source, Stretch, hop};

struct Silence {
    left: usize,
}

impl Source for Silence {
    fn read(&mut self, into: &mut Vec<f32>) -> bool {
        if self.left == 0 {
            return false;
        }
        let n = self.left.min(256);
        into.extend(std::iter::repeat_n(0.0, n));
        self.left -= n;
        true
    }
}

#[test]
fn repro_c1_stretch_hop_and_nan_position() {
    // 1. Low rates must not shift-overflow or wrap to absurdly large hops.
    assert_eq!(hop(64), 1);
    assert_eq!(hop(0), 1);
    assert_eq!(hop(48_000), 256);

    // 2. Stretch::render with NaN time map position must terminate with finite silence.
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let res = catch_unwind(AssertUnwindSafe(|| {
            let mut s = Stretch::new(
                48_000,
                1,
                |_out: f64| f64::NAN,
                Silence { left: 4096 },
                Some(4096),
            );
            let mut out = vec![0.0f32; 256];
            s.render(&mut out);
            out.iter().all(|v| v.is_finite())
        }));
        let _ = tx.send(res);
    });
    assert!(matches!(
        rx.recv_timeout(std::time::Duration::from_secs(2)),
        Ok(Ok(true))
    ));

    // 3. Stretch::render with +inf time map position must terminate with finite silence.
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let res = catch_unwind(AssertUnwindSafe(|| {
            let mut s = Stretch::new(
                48_000,
                1,
                |_out: f64| f64::INFINITY,
                Silence { left: 4096 },
                Some(4096),
            );
            let mut out = vec![0.0f32; 256];
            s.render(&mut out);
            out.iter().all(|v| v.is_finite())
        }));
        let _ = tx.send(res);
    });
    assert!(matches!(
        rx.recv_timeout(std::time::Duration::from_secs(2)),
        Ok(Ok(true))
    ));

    // Sanity: normal constant map still works.
    let mut normal = Stretch::new(48_000, 1, Constant(1.0), Silence { left: 4096 }, Some(4096));
    let mut out = vec![0.0f32; 256];
    normal.render(&mut out);
    assert!(out.iter().all(|v| v.is_finite()));
}
