// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! Regression tests for zero-dimension frames and large `downscale` factors in `concat-vision`.

use concat_core::frame::Frame;
use concat_vision::enhance::{Tile, area_resize, downscale, window_planes};

#[test]
fn enhance_handles_zero_dimensions_and_large_downscale_factors() {
    let zero = Frame::black(0, 0);
    let tile = Tile {
        x: 0,
        y: 0,
        width: 1,
        height: 1,
    };
    let planes = window_planes(&zero, tile);
    assert!(planes.iter().all(|&v| v == 0.0));

    let resized = area_resize(&zero, 4, 4);
    assert_eq!((resized.width(), resized.height()), (4, 4));

    let ds_zero = downscale(&zero, 2);
    assert_eq!((ds_zero.width(), ds_zero.height()), (0, 0));

    let small = Frame::black(4, 4);
    let ds_big = downscale(&small, 65_536);
    assert_eq!((ds_big.width(), ds_big.height()), (0, 0));

    let ds_max = downscale(&small, u32::MAX);
    assert_eq!((ds_max.width(), ds_max.height()), (0, 0));
}
