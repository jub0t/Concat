// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

struct Params { progress: f32 }

// RGB split out: as `progress` goes from 0 to 100 the layer's red, green
// and blue slide apart - red up and to the left, blue down and to the
// right - while each is smeared wide along the rows and less down the
// columns, and the whole fades away. At 0 the layer is handed back exactly
// as it came; at 100 nothing of it is left. Two passes: `across` smears
// each colour along its row from its own place, `effect` smears that down
// the columns. The light is smeared premultiplied by its alpha, and each
// colour keeps a coverage of its own, so a fringe shows past the edge of
// the words in the one colour that reached there.

/// Taps either side of the middle one, each way.
const TAPS: i32 = 16;

/// How far the taps reach, in sigmas.
const REACH: f32 = 2.5;

fn amount() -> f32 {
    return clamp(params.progress, 0.0, 100.0) / 100.0;
}

/// The smear's sigma across and down, in pixels: a share of the layer's
/// height, so it looks the same at any size.
fn sigma() -> vec2<f32> {
    return vec2<f32>(0.045, 0.02) * frame.size.y * amount();
}

/// How far red is pulled from green, in pixels; blue goes as far the
/// other way.
fn split() -> vec2<f32> {
    return vec2<f32>(-0.05, -0.012) * frame.size.y * amount();
}

fn weight(i: i32) -> f32 {
    let d = f32(i) / f32(TAPS) * REACH;
    return exp(-0.5 * d * d);
}

/// Each colour premultiplied and smeared along the row from its own place,
/// and the widest of their three coverages as the alpha.
fn across(uv: vec2<f32>) -> vec4<f32> {
    let apart = split() / frame.size;
    let step = vec2<f32>(sigma().x * REACH / f32(TAPS) / frame.size.x, 0.0);
    // The taps stand several pixels apart at a wide smear, which a hard
    // edge shows as stripes down the picture. Each pixel shifts its taps
    // by its own share of a step, so the stripes are grain instead, and
    // the smear down the columns averages that away.
    let shift = hash(floor(uv * frame.size), 1.0) - 0.5;
    var colour = vec3<f32>(0.0);
    var cover = vec3<f32>(0.0);
    var total = 0.0;
    for (var i = -TAPS; i <= TAPS; i++) {
        let w = weight(i);
        let at = uv + step * (f32(i) + shift);
        let red = sample_premultiplied(at - apart);
        let green = sample_premultiplied(at);
        let blue = sample_premultiplied(at + apart);
        colour += vec3<f32>(red.r, green.g, blue.b) * w;
        cover += vec3<f32>(red.a, green.a, blue.a) * w;
        total += w;
    }
    return vec4<f32>(colour, max(max(cover.r, cover.g), cover.b)) / total;
}

fn effect(uv: vec2<f32>) -> vec4<f32> {
    let p = amount();
    if (p <= 0.0) {
        return sample(uv);
    }
    let step = vec2<f32>(0.0, sigma().y * REACH / f32(TAPS) / frame.size.y);
    var sum = vec4<f32>(0.0);
    var total = 0.0;
    for (var i = -TAPS; i <= TAPS; i++) {
        let w = weight(i);
        sum += across_at(uv + step * f32(i)) * w;
        total += w;
    }
    let smeared = sum / total;
    let alpha = clamp(smeared.a, 0.0, 1.0);
    let fade = 1.0 - smoothstep(0.3, 1.0, p);
    return vec4<f32>(smeared.rgb / max(alpha, 1e-6), alpha * fade);
}
