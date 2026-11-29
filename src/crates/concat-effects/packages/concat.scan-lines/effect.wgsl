// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

// Scan Lines: dark lines over a clean picture, a count of them down the
// frame whatever its size. The last part of every line is dark, as thick
// as Thickness says and as dark as Strength; Roll drifts the lines down
// the frame, and Interlace dims every other line, the odd ones on one
// field and the even ones on the next.
//
// Each line is weighed over the height of the pixel it falls on, so its
// edges are as sharp as the frame can draw them and no sharper; lines too
// close for the frame's pixels fade to the shade they average to rather
// than beat against the pixels, as on a small preview.

struct Params { count: f32, thickness: f32, strength: f32, roll: f32, interlace: f32 }

/// How much of `[0, x]`, counted in lines, is dark, the last `duty` of
/// every line being so.
fn dark_to(x: f32, duty: f32) -> f32 {
    return floor(x) * duty + clamp(fract(x) - (1.0 - duty), 0.0, duty);
}

/// The dark share of a span `w` lines tall about `x`.
fn dark_over(x: f32, w: f32, duty: f32) -> f32 {
    let low = x - 0.5 * w;
    let base = floor(low);
    return (dark_to(low + w - base, duty) - dark_to(low - base, duty)) / w;
}

/// How much of a pattern repeating every `px` of the frame's pixels can be
/// drawn: all of it from three pixels, none from a little over two, where
/// it beats against the pixels it is drawn on.
fn drawn(px: f32) -> f32 {
    return smoothstep(2.1, 3.0, px);
}

fn effect(uv: vec2<f32>) -> vec4<f32> {
    let c = sample(uv);
    let count = max(params.count, 1.0);
    let duty = clamp(params.thickness, 0.0, 100.0) / 100.0;
    let s = clamp(params.strength, 0.0, 100.0) / 100.0;
    let il = clamp(params.interlace, 0.0, 100.0) / 100.0;
    // Six lines a second at the most: slow enough that a frame never
    // moves them half a line, which would read as standing still.
    let speed = clamp(params.roll, 0.0, 100.0) / 100.0 * 6.0;
    let t = frame.time;
    // The pattern repeats every two lines, so the drift is kept to that
    // and stays exact however long the clip.
    let travel = t * speed;
    let drift = travel - 2.0 * floor(travel * 0.5);
    let x = uv.y * count - drift;
    let px = frame.size.y / count;
    let w = max(1.0 / px, 0.15);
    let lines = mix(duty, dark_over(x, w, duty), drawn(px));
    // Every other line dimmed, which ones turning over with each field.
    let field = floor(t * 30.0);
    let odd = field - 2.0 * floor(field * 0.5);
    let pair = mix(0.5, dark_over((x + odd) * 0.5, w * 0.5, 0.5), drawn(px * 2.0));
    let shade = (1.0 - s * lines) * (1.0 - s * il * 0.6 * pair);
    return vec4<f32>(c.rgb * shade, c.a);
}
