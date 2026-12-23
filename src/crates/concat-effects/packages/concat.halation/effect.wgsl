// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

// Three passes, each at a quarter of the layer's pixels both ways:
//
//  - `light` takes the picture's own light where it is bright, premultiplied
//    by alpha, as the average of the 4x4 block of the layer's pixels it
//    covers: four bilinear fetches, each the mean of a 2x2;
//  - `blur_h` and `blur_v` blur that light with one Gaussian, the same width
//    both ways, so a highlight's halo is round.
//
// The last pass reads the bloom's luminance and lays the tint on with it,
// graded in the display encoding, where the halo of a film burn is judged
// and where 1.0 is white.
//
// What a frame costs is held whatever the knobs and the layer's size: the
// threshold and the display encoding are worked out once per layer pixel in
// `light`, not once per tap, and a blur takes at most `MOST_PAIRS` fetches a
// pixel. At 4K with the radius at its widest the Gaussian wants about 245;
// past `MOST_PAIRS` (an 8K layer) its tails are cut short, still normalised.
// Halation 2 measured its blur in the layer's own pixels and scaled it with
// each pixel's distance from the centre: up to 1,800 fetches a pixel at 4K,
// each doing the threshold again - long enough to cost a small card its
// device - with no halo at all in the middle of the frame and a down pass
// one or two pixels tall.
//
// A picture of one colour comes through both blurs as it went in, so its
// halo is the light of any one of its pixels: the closed form the probes in
// `fixtures.toml` are worked from.

struct Params {
    threshold: f32,
    radius: f32,
    amount: f32,
    tint: f32,
}

/// How far the taps reach, in sigmas: all but 0.27 % of the Gaussian.
const REACH: f32 = 3.0;

/// The most fetches a blur pass makes for one pixel, two of the light's
/// pixels to a fetch: what keeps a frame's cost bounded on any layer.
const MOST_PAIRS: i32 = 256;

/// The knobs as the passes use them, each first held to the range the
/// manifest declares, since a project edited by hand or a call through the
/// API may carry any number: the threshold as a display level, the radius
/// in percent, the amount as the scale on the halo, the tint in percent.
struct Knobs {
    onset: f32,
    radius: f32,
    gain: f32,
    tint: f32,
}

fn knobs() -> Knobs {
    let onset = clamp(params.threshold, 20.0, 95.0) / 100.0;
    let radius = clamp(params.radius, 4.0, 60.0);
    let gain = clamp(params.amount, 0.0, 100.0) * 0.016;
    let tint = clamp(params.tint, -100.0, 100.0);
    return Knobs(onset, radius, gain, tint);
}

/// The Gaussian of sigma `sigma` at a distance `gap` from its middle,
/// unscaled: 1 at the middle.
fn weight(gap: f32, sigma: f32) -> f32 {
    let z = gap / sigma;
    return exp(-0.5 * z * z);
}

/// What of a colour `c` (straight alpha) glows: its light in the working
/// space, negative channels and all, times its alpha and times how far its
/// level has opened the gate. The level is the colour's display brightness,
/// its negative channels counted as none, times its alpha; the gate opens
/// along a smoothstep from the threshold to a quarter above it, never past
/// white. Alpha comes in twice, so a half-clear pixel gives a quarter of the
/// light, and often none at all once its level falls under the threshold.
fn bright(c: vec4<f32>) -> vec4<f32> {
    let onset = knobs().onset;
    let level = luma(to_display(max(c.rgb, vec3<f32>(0.0)))) * c.a;
    let gate = smoothstep(onset, min(onset + 0.25, 1.0), level) * c.a;
    return vec4<f32>(c.rgb * gate, gate);
}

/// The bright light of the 4x4 block of layer pixels under `uv`: four
/// bilinear fetches a layer pixel from its centre, each the mean of a 2x2.
fn light(uv: vec2<f32>) -> vec4<f32> {
    let px = texel();
    var sum = vec4<f32>(0.0);
    for (var y = 0; y < 2; y++) {
        for (var x = 0; x < 2; x++) {
            let offset = vec2<f32>(f32(2 * x - 1), f32(2 * y - 1)) * px;
            sum += bright(sample(uv + offset));
        }
    }
    return sum * 0.25;
}

/// The Gaussian's sigma in the light's pixels: `params.radius` as a share
/// of the layer's height, so a halo reads the same on a phone and a 4K cut.
/// A quarter of the radius, so the default 22 % is a sigma of 5.5 % of the
/// height - about 59 pixels on a 1080p layer.
fn sigma_of(rows: f32) -> f32 {
    return max(knobs().radius / 100.0 * rows * 0.25, 0.5);
}

/// How many fetches cover the Gaussian of sigma `s` to `REACH` sigmas.
fn pairs_of(s: f32) -> i32 {
    return min(i32(ceil(REACH * s)) + 1, MOST_PAIRS);
}

/// One fetch of a blur: the two neighbouring pixels whose centres sit at
/// `a` and `a + 1` along the line, weighed by the Gaussian of sigma `s`
/// about `centre`. In x, where along the line the single bilinear read that
/// mixes the two in those proportions falls; in y, the two weights summed.
/// A pair too far out for either weight to register weighs nothing.
fn pair_at(a: f32, centre: f32, s: f32) -> vec2<f32> {
    let wa = weight(a - centre, s);
    let wb = weight(a + 1.0 - centre, s);
    let both = wa + wb;
    if (both <= 0.0) {
        return vec2<f32>(a, 0.0);
    }
    return vec2<f32>(a + wb / both, both);
}

/// The light weighed along its row about `uv`, two pixels to a fetch.
fn blur_h(uv: vec2<f32>) -> vec4<f32> {
    let size = 1.0 / light_texel();
    let s = sigma_of(size.y);
    let pairs = pairs_of(s);
    let centre = uv.x * size.x;
    let first = floor(centre - f32(pairs) + 0.5) + 0.5;
    var acc = vec4<f32>(0.0);
    var mass = 0.0;
    // Counted to `pairs`, not to `MOST_PAIRS` with a way out: Direct3D's older
    // compiler unrolls a loop whose end it knows, all 256 rounds of it, and
    // the device was lost over it.
    for (var n = 0; n < pairs; n++) {
        let tap = pair_at(first + 2.0 * f32(n), centre, s);
        if (tap.y > 0.0) {
            acc += light_at(vec2<f32>(tap.x / size.x, uv.y)) * tap.y;
            mass += tap.y;
        }
    }
    if (mass <= 0.0) {
        return light_at(uv);
    }
    return acc / mass;
}

/// `blur_h` weighed down its column about `uv`, the same Gaussian.
fn blur_v(uv: vec2<f32>) -> vec4<f32> {
    let size = 1.0 / blur_h_texel();
    let s = sigma_of(size.y);
    let pairs = pairs_of(s);
    let centre = uv.y * size.y;
    let first = floor(centre - f32(pairs) + 0.5) + 0.5;
    var acc = vec4<f32>(0.0);
    var mass = 0.0;
    for (var n = 0; n < pairs; n++) {
        let tap = pair_at(first + 2.0 * f32(n), centre, s);
        if (tap.y > 0.0) {
            acc += blur_h_at(vec2<f32>(uv.x, tap.x / size.y)) * tap.y;
            mass += tap.y;
        }
    }
    if (mass <= 0.0) {
        return blur_h_at(uv);
    }
    return acc / mass;
}

/// The halo's colour at a Tint of `t`, -100 to 100: full red always, with
/// green and blue rising from a deep red through red-orange to orange.
fn rim_colour(t: f32) -> vec3<f32> {
    let s = t / 100.0;
    return vec3<f32>(1.0, 0.42 + 0.30 * s, 0.16 + 0.12 * s);
}

/// The layer with its halo added in the display encoding: the bloom's
/// luminance, tinted and scaled by the amount, on top of the pixel's own
/// encoded colour. The pixel keeps its alpha, so the halo never shows past
/// the layer's own coverage.
fn effect(spot: vec2<f32>) -> vec4<f32> {
    let k = knobs();
    let own = sample(spot);
    let bloom = luma(blur_v_at(spot).rgb) * k.gain;
    let lifted = to_display(own.rgb) + rim_colour(k.tint) * bloom;
    return vec4<f32>(from_display(lifted), own.a);
}
