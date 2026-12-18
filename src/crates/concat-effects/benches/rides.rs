// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah and Concat contributors

//! What a renderer asks of an applied filter for every frame of every
//! layer that carries one: the whole panel's parameters at an instant,
//! and one knob's ride within it. These run per frame, so they are
//! measured - a change here is a change a graded export pays for once per
//! frame per layer, and a preview pays for again on every redraw.

use std::hint::black_box;

use concat_core::animate::Ease;
use concat_effects::{AppliedFilter, ParamKey};
use criterion::{Criterion, criterion_group, criterion_main};

/// The colour panel every picture clip carries, set the way a grade
/// leaves it; riding, two of its knobs are keyed six times over with
/// eased segments between - the way a real ride looks.
fn panel(riding: bool) -> AppliedFilter {
    let mut filter = AppliedFilter::new("concat.adjust");
    for (key, value) in [
        ("temperature", 5900.0),
        ("tint", 4.0),
        ("saturation", 12.0),
        ("exposure", 0.35),
        ("contrast", 18.0),
        ("highlights", -10.0),
        ("shadows", 8.0),
        ("vignette", 15.0),
    ] {
        filter.params.insert(key.to_owned(), value);
    }
    if riding {
        for (key, span) in [("saturation", 36.0), ("exposure", 1.1)] {
            filter.keys.insert(
                key.to_owned(),
                (0..6)
                    .map(|step| ParamKey {
                        at: step as f64 / 5.0,
                        value: span * (step as f64 - 2.0) / 5.0,
                        ease: if step % 2 == 0 {
                            Ease::IN_OUT
                        } else {
                            Ease::OUT
                        },
                    })
                    .collect(),
            );
        }
    }
    filter
}

fn reads(c: &mut Criterion) {
    let still = panel(false);
    let riding = panel(true);
    // The smallest ride a panel carries: one knob keyed, against the
    // panel where none is.
    let mut one = panel(false);
    one.keys.insert(
        "saturation".to_owned(),
        (0..6)
            .map(|step| ParamKey {
                at: step as f64 / 5.0,
                value: 36.0 * (step as f64 - 2.0) / 5.0,
                ease: if step % 2 == 0 {
                    Ease::IN_OUT
                } else {
                    Ease::OUT
                },
            })
            .collect(),
    );

    let mut group = c.benchmark_group("ride");
    group.bench_function("a still panel's parameters at an instant", |b| {
        b.iter(|| black_box(still.params_at(black_box(0.42))))
    });
    group.bench_function("a riding panel's parameters at an instant", |b| {
        b.iter(|| black_box(riding.params_at(black_box(0.42))))
    });
    group.bench_function("one knob riding in a panel's parameters", |b| {
        b.iter(|| black_box(one.params_at(black_box(0.42))))
    });
    group.finish();
}

criterion_group!(benches, reads);
criterion_main!(benches);
