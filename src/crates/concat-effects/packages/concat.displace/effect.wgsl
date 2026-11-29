// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

// Displace: the picture read from a little way off, by a field of pushes
// that moves with time. The field is smooth noise in a few sizes added
// together, or a sine for Wave, measured in heights of the frame so it
// looks the same at any size, and a push off the edge of the picture is
// read back from inside it as in a mirror, so no empty border shows.

struct Params { amount: f32, size: f32, speed: f32, style: f32 }

const TAU: f32 = 6.28318531;

/// Smooth noise in -1..1 at `p`, a whole cell apart from one random level
/// to the next, eased between them so it has no creases.
fn noise(p: vec2<f32>, seed: f32) -> f32 {
    let cell = floor(p);
    let f = p - cell;
    let e = f * f * f * (f * (f * 6.0 - 15.0) + 10.0);
    let a = hash(cell, seed);
    let b = hash(cell + vec2<f32>(1.0, 0.0), seed);
    let c = hash(cell + vec2<f32>(0.0, 1.0), seed);
    let d = hash(cell + vec2<f32>(1.0, 1.0), seed);
    return mix(mix(a, b, e.x), mix(c, d, e.x), e.y) * 2.0 - 1.0;
}

/// A push across and down at `p`, from noise moving `drift` cells.
fn push(p: vec2<f32>, drift: vec2<f32>, seed: f32) -> vec2<f32> {
    return vec2<f32>(noise(p + drift, seed), noise(p + drift + vec2<f32>(17.3, 5.9), seed + 1.0));
}

/// `u` folded back into 0..1 as in a mirror at each edge; 0..1 itself
/// untouched.
fn mirror(u: vec2<f32>) -> vec2<f32> {
    let t = abs(u);
    let f = t - 2.0 * floor(t * 0.5);
    return select(f, 2.0 - f, f > vec2<f32>(1.0));
}

fn effect(uv: vec2<f32>) -> vec4<f32> {
    let amount = clamp(params.amount, 0.0, 100.0) / 100.0;
    let size = clamp(params.size, 0.0, 100.0) / 100.0;
    let speed = clamp(params.speed, 0.0, 100.0) / 100.0;
    let style = i32(round(clamp(params.style, 0.0, 3.0)));
    let aspect = frame.size.x / frame.size.y;
    // A ripple from three hundredths of the frame's height to half of it,
    // and the push at its most a share of that.
    let ripple = 0.03 * pow(16.0, size);
    let reach = amount * (0.005 + 0.15 * ripple);
    let at = vec2<f32>(uv.x * aspect, uv.y);
    let t = frame.time * speed;

    var d = vec2<f32>(0.0);
    if (style == 0) {
        // Heat haze: fine, rising, pushing mostly sideways.
        let p = at / (ripple * 0.5);
        let n = push(p, vec2<f32>(0.0, t * 1.6), 1.0) * 0.65
            + push(p * 2.3, vec2<f32>(0.4 * t, t * 2.9), 3.0) * 0.35;
        d = n * vec2<f32>(1.0, 0.35);
    } else if (style == 1) {
        // Water: broad and slow, two swells crossing.
        let p = at / (ripple * 1.4);
        d = push(p, vec2<f32>(0.22, 0.15) * t, 5.0) * 0.6
            + push(p * 1.7, vec2<f32>(-0.19, 0.24) * t, 7.0) * 0.4;
    } else if (style == 2) {
        // Turbulence: rough, three sizes each turning its own way.
        let p = at / ripple;
        d = push(p, vec2<f32>(0.5, -0.3) * t, 9.0) * 0.5
            + push(p * 2.1, vec2<f32>(-0.7, 0.6) * t, 11.0) * 0.3
            + push(p * 4.3, vec2<f32>(0.9, 1.1) * t, 13.0) * 0.2;
        d = d * 1.3;
    } else {
        // Wave: a clean sine, each row pushed sideways.
        d = vec2<f32>(sin(TAU * (at.y / ripple - 0.5 * t)), 0.0);
    }

    let moved = uv + d * reach / vec2<f32>(aspect, 1.0);
    return sample(mirror(moved));
}
