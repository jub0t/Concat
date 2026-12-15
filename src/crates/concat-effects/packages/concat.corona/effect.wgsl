// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

// Corona: a cold haze breathing out of the brightest parts of the picture.
//
// Only the haze's brightness is carried through the passes: the
// display-encoded light of what glows, premultiplied by alpha, reduced to
// its Rec. 709 luma.
//
//  - `glare2` weighs every layer pixel against the threshold on its own and
//    averages the result, by area, into pixels two of the layer's wide. A
//    thin bright line keeps its glow, since it is never averaged with the
//    dark beside it before it is weighed.
//  - `glare4` to `glare64` each take a tent average of the picture before,
//    at half its size: a light keeps its weight and its place to a fraction
//    of a pixel as it moves, so its haze neither flickers nor hops.
//  - `haze_x` spreads the coarsest of those whose pixels are still no wider
//    than half the haze's sigma along its rows, and `haze_y` spreads what
//    that drew down its columns. The two stand for a round Gaussian cut off
//    at two sigmas from its middle and normalised: each axis weighs a pixel
//    by what that round kernel gives the whole line of pixels at the same
//    distance, so a straight edge of light glows exactly as under it, the
//    total light is the same, and a point's haze is round to within a tenth
//    down to a tenth of its peak; along each axis it fades to nothing at
//    two sigmas without a step. The sigma is the Radius as a share of the
//    layer's longer side, so the haze looks the same on a card, a preview
//    and a 4K export, and on a portrait clip as on a landscape one.
//  - `effect` reads the haze back, tints it from white towards a cold blue
//    by Coolness, and adds it by Amount to the pixel's own colour in the
//    display encoding. The pixel keeps its alpha, so nothing is added
//    where the layer is clear.
//
// Past the picture's edges the light is that of the layer's own outermost
// row or column, as if it went on beyond them, so a bright sky touching the
// top stays evenly lit right up to it. Every reduced picture carries those
// edges alongside the average: in green, on its first and last columns, the
// layer's own first and last columns averaged down their length; in blue,
// on its first and last rows, the layer's first and last rows averaged
// along theirs; in alpha, on its four corners, the layer's corner pixels.
// `haze_x` reads the columns for its taps past either side and, on its own
// first and last rows, lays the same Gaussian along the edge rows into
// green and blue, which `haze_y` reads for its taps past the top and the
// bottom.
//
// What a pixel of any pass reads is bounded by `MOST_READS` whatever the
// layer's size and the knobs, and the threshold and the encoding are worked
// out once per layer pixel, in `glare2`.

struct Params {
    threshold: f32,
    radius: f32,
    amount: f32,
    cool: f32,
}

/// Where the round Gaussian is cut, in sigmas from its middle.
const CUT: f32 = 2.0;

/// The variance along one axis of the round Gaussian cut at `CUT`, in
/// sigmas squared: (1 - 3 e^-2) / (1 - e^-2).
const CUT_VARIANCE: f32 = 0.68697;

/// The most reads a pixel of a haze pass makes; past it - a layer far
/// larger than 8K at the widest radius - the Gaussian's tails are cut
/// shorter, evenly on both sides, and it is still normalised.
const MOST_READS: i32 = 160;

/// The colour of the haze at full Coolness.
const COLD: vec3<f32> = vec3<f32>(0.55, 0.78, 1.0);

/// The knobs, each held to the range the manifest declares whatever a
/// project edited by hand or a call through the API carries: the threshold
/// as a display level, the radius in percent, the amount as the scale on
/// the haze, the coolness as a share.
struct Settings {
    onset: f32,
    radius: f32,
    lift: f32,
    cool: f32,
}

fn settings() -> Settings {
    let onset = clamp(params.threshold, 20.0, 95.0) / 100.0;
    let radius = clamp(params.radius, 4.0, 60.0);
    let lift = clamp(params.amount, 0.0, 100.0) * 0.018;
    let cool = clamp(params.cool, 0.0, 100.0) / 100.0;
    return Settings(onset, radius, lift, cool);
}

/// The size in pixels of a pass's picture drawn `shrink` times smaller than
/// the layer, as the host draws it: the layer's size divided, rounded up.
fn cells(shrink: f32) -> vec2<f32> {
    return ceil(frame.size / shrink);
}

/// Which of a picture's columns (in x) and rows (in y) the pixel at `cell`
/// keeps an edge of the layer for, as the centre of the matching column or
/// row of a finer picture `fine` pixels in size: its first, its last, or -1
/// for none. A picture one pixel wide keeps the first.
fn edge_of(cell: vec2<f32>, size: vec2<f32>, fine: vec2<f32>) -> vec2<f32> {
    let last = select(vec2<f32>(-1.0), fine - 0.5, cell == size - 1.0);
    return select(last, vec2<f32>(0.5), cell == vec2<f32>(0.0));
}

/// How much a pixel of colour `c` (straight alpha) glows: its level - the
/// luma of its display encoding, negative channels counted as none, times
/// its alpha - times the share the threshold lets through, which rises
/// along a smoothstep from the threshold to 0.3 above it, never past 1.
fn glow_of(c: vec4<f32>) -> f32 {
    let onset = settings().onset;
    let level = luma(to_display(max(c.rgb, vec3<f32>(0.0)))) * c.a;
    return level * smoothstep(onset, min(onset + 0.3, 1.0), level);
}

/// The glow of the layer pixels under one pixel of `glare2`, averaged by
/// the area of each the pixel covers: two layer pixels each way on a layer
/// of even size; on an odd one a little less than two, reaching into a
/// third. On an edge column or row it keeps that edge's own pixels too.
fn glare2(uv: vec2<f32>) -> vec4<f32> {
    let size = cells(2.0);
    let span = frame.size / size;
    let cell = floor(uv * size);
    let start = cell * span;
    let end = start + span;
    let corner = floor(start);
    let edge = edge_of(cell, size, frame.size) - 0.5;
    var area = 0.0;
    var side = 0.0;
    var rim = 0.0;
    var point = 0.0;
    for (var j = 0; j < 3; j++) {
        let y = corner.y + f32(j);
        let tall = min(end.y, y + 1.0) - max(start.y, y);
        if (tall <= 0.0) {
            continue;
        }
        for (var i = 0; i < 3; i++) {
            let x = corner.x + f32(i);
            let wide = min(end.x, x + 1.0) - max(start.x, x);
            if (wide <= 0.0) {
                continue;
            }
            let v = glow_of(sample((vec2<f32>(x, y) + 0.5) / frame.size));
            area += wide * tall * v;
            if (x == edge.x) {
                side += tall * v;
            }
            if (y == edge.y) {
                rim += wide * v;
                if (x == edge.x) {
                    point = v;
                }
            }
        }
    }
    return vec4<f32>(area / (span.x * span.y), side / span.y, rim / span.x, point);
}

/// Along one axis, the tent average a coarser picture of `coarse` pixels
/// takes of a finer one of `fine` for its pixel about `u` (0..1). The tent
/// is as wide each side as the coarser pixel, so it spans at most four of
/// the finer pixels, which two bilinear reads cover. Returns where the two
/// reads fall, in the finer picture's pixels, then the share of the average
/// each carries.
fn tent_axis(u: f32, fine: f32, coarse: f32) -> vec4<f32> {
    let span = fine / coarse;
    let mid = (floor(u * coarse) + 0.5) * span;
    let left = floor(mid - span - 0.5) + 1.0;
    let gap = abs(vec4<f32>(left) + vec4<f32>(0.5, 1.5, 2.5, 3.5) - vec4<f32>(mid));
    let w = max(vec4<f32>(1.0) - gap / span, vec4<f32>(0.0));
    let near = w.x + w.y;
    let far = w.z + w.w;
    let whole = near + far;
    return vec4<f32>(
        left + 0.5 + w.y / max(near, 1e-6),
        left + 2.5 + w.w / max(far, 1e-6),
        near / whole,
        far / whole
    );
}

/// Where a reduced picture's pixel under `uv` reads the finer picture
/// before it, `fine` pixels in size, every point in that picture's uv: four
/// reads whose shares make the tent average of the glow; two down the edge
/// column the pixel keeps, two along its edge row, and its corner.
struct Reads {
    glow: mat4x2<f32>,
    glow_shares: vec4<f32>,
    side: mat2x2<f32>,
    rim: mat2x2<f32>,
    edge_shares: vec4<f32>,
    corner: vec2<f32>,
    keeps: vec2<bool>,
}

fn reads_of(uv: vec2<f32>, fine: vec2<f32>, coarse: vec2<f32>) -> Reads {
    let across = tent_axis(uv.x, fine.x, coarse.x);
    let down = tent_axis(uv.y, fine.y, coarse.y);
    let edge = edge_of(floor(uv * coarse), coarse, fine);
    return Reads(
        mat4x2<f32>(
            vec2<f32>(across.x, down.x) / fine,
            vec2<f32>(across.y, down.x) / fine,
            vec2<f32>(across.x, down.y) / fine,
            vec2<f32>(across.y, down.y) / fine
        ),
        vec4<f32>(across.z, across.w, across.z, across.w) * vec4<f32>(down.z, down.z, down.w, down.w),
        mat2x2<f32>(vec2<f32>(edge.x, down.x) / fine, vec2<f32>(edge.x, down.y) / fine),
        mat2x2<f32>(vec2<f32>(across.x, edge.y) / fine, vec2<f32>(across.y, edge.y) / fine),
        vec4<f32>(down.z, down.w, across.z, across.w),
        edge / fine,
        edge >= vec2<f32>(0.0)
    );
}

fn glare4(uv: vec2<f32>) -> vec4<f32> {
    let p = reads_of(uv, cells(2.0), cells(4.0));
    let seen = vec4<f32>(glare2_at(p.glow[0]).r, glare2_at(p.glow[1]).r, glare2_at(p.glow[2]).r, glare2_at(p.glow[3]).r);
    var kept = vec4<f32>(dot(seen, p.glow_shares), 0.0, 0.0, 0.0);
    if (p.keeps.x) {
        kept.g = dot(vec2<f32>(glare2_at(p.side[0]).g, glare2_at(p.side[1]).g), p.edge_shares.xy);
    }
    if (p.keeps.y) {
        kept.b = dot(vec2<f32>(glare2_at(p.rim[0]).b, glare2_at(p.rim[1]).b), p.edge_shares.zw);
    }
    if (all(p.keeps)) {
        kept.a = glare2_at(p.corner).a;
    }
    return kept;
}

fn glare8(uv: vec2<f32>) -> vec4<f32> {
    let p = reads_of(uv, cells(4.0), cells(8.0));
    let seen = vec4<f32>(glare4_at(p.glow[0]).r, glare4_at(p.glow[1]).r, glare4_at(p.glow[2]).r, glare4_at(p.glow[3]).r);
    var kept = vec4<f32>(dot(seen, p.glow_shares), 0.0, 0.0, 0.0);
    if (p.keeps.x) {
        kept.g = dot(vec2<f32>(glare4_at(p.side[0]).g, glare4_at(p.side[1]).g), p.edge_shares.xy);
    }
    if (p.keeps.y) {
        kept.b = dot(vec2<f32>(glare4_at(p.rim[0]).b, glare4_at(p.rim[1]).b), p.edge_shares.zw);
    }
    if (all(p.keeps)) {
        kept.a = glare4_at(p.corner).a;
    }
    return kept;
}

fn glare16(uv: vec2<f32>) -> vec4<f32> {
    let p = reads_of(uv, cells(8.0), cells(16.0));
    let seen = vec4<f32>(glare8_at(p.glow[0]).r, glare8_at(p.glow[1]).r, glare8_at(p.glow[2]).r, glare8_at(p.glow[3]).r);
    var kept = vec4<f32>(dot(seen, p.glow_shares), 0.0, 0.0, 0.0);
    if (p.keeps.x) {
        kept.g = dot(vec2<f32>(glare8_at(p.side[0]).g, glare8_at(p.side[1]).g), p.edge_shares.xy);
    }
    if (p.keeps.y) {
        kept.b = dot(vec2<f32>(glare8_at(p.rim[0]).b, glare8_at(p.rim[1]).b), p.edge_shares.zw);
    }
    if (all(p.keeps)) {
        kept.a = glare8_at(p.corner).a;
    }
    return kept;
}

fn glare32(uv: vec2<f32>) -> vec4<f32> {
    let p = reads_of(uv, cells(16.0), cells(32.0));
    let seen = vec4<f32>(glare16_at(p.glow[0]).r, glare16_at(p.glow[1]).r, glare16_at(p.glow[2]).r, glare16_at(p.glow[3]).r);
    var kept = vec4<f32>(dot(seen, p.glow_shares), 0.0, 0.0, 0.0);
    if (p.keeps.x) {
        kept.g = dot(vec2<f32>(glare16_at(p.side[0]).g, glare16_at(p.side[1]).g), p.edge_shares.xy);
    }
    if (p.keeps.y) {
        kept.b = dot(vec2<f32>(glare16_at(p.rim[0]).b, glare16_at(p.rim[1]).b), p.edge_shares.zw);
    }
    if (all(p.keeps)) {
        kept.a = glare16_at(p.corner).a;
    }
    return kept;
}

fn glare64(uv: vec2<f32>) -> vec4<f32> {
    let p = reads_of(uv, cells(32.0), cells(64.0));
    let seen = vec4<f32>(glare32_at(p.glow[0]).r, glare32_at(p.glow[1]).r, glare32_at(p.glow[2]).r, glare32_at(p.glow[3]).r);
    var kept = vec4<f32>(dot(seen, p.glow_shares), 0.0, 0.0, 0.0);
    if (p.keeps.x) {
        kept.g = dot(vec2<f32>(glare32_at(p.side[0]).g, glare32_at(p.side[1]).g), p.edge_shares.xy);
    }
    if (p.keeps.y) {
        kept.b = dot(vec2<f32>(glare32_at(p.rim[0]).b, glare32_at(p.rim[1]).b), p.edge_shares.zw);
    }
    if (all(p.keeps)) {
        kept.a = glare32_at(p.corner).a;
    }
    return kept;
}

/// Reduced picture `rung` at `uv`: 0 is `glare4`, each next one half the
/// size, up to 4, `glare64`.
fn glare_at(rung: i32, uv: vec2<f32>) -> vec4<f32> {
    if (rung <= 0) {
        return glare4_at(uv);
    }
    if (rung == 1) {
        return glare8_at(uv);
    }
    if (rung == 2) {
        return glare16_at(uv);
    }
    if (rung == 3) {
        return glare32_at(uv);
    }
    return glare64_at(uv);
}

/// How the haze is laid: from which reduced picture and that picture's
/// size; the Gaussian's sigma and reach in its pixels, across and down; and
/// the size of the haze passes' own pictures.
struct Lay {
    rung: i32,
    size: vec2<f32>,
    sigma: vec2<f32>,
    reach: vec2<f32>,
    haze: vec2<f32>,
}

/// The haze's sigma is Radius/100 x half the layer's longer side. It is
/// laid from the coarsest reduced picture whose pixels are no wider than
/// half of it - but none finer than the haze pictures themselves, which the
/// manifest draws at the radius rounded down to a power of two from 4 to
/// 32. The reductions and the final read-back each blur a little on their
/// own - a variance of a quarter of the reduced picture's pixel squared,
/// less three quarters, and a sixth of the haze picture's - so the kernel
/// is narrowed until the two together spread as far as the kernel of the
/// full sigma alone.
fn lay() -> Lay {
    let radius = settings().radius;
    let sigma = radius / 100.0 * 0.5 * max(frame.size.x, frame.size.y);
    var haze_step = 4.0;
    if (radius >= 8.0) {
        haze_step = 8.0;
    }
    if (radius >= 16.0) {
        haze_step = 16.0;
    }
    if (radius >= 32.0) {
        haze_step = 32.0;
    }
    var step = haze_step;
    for (var n = 0; n < 4; n++) {
        if (step >= 64.0 || 4.0 * step > sigma) {
            break;
        }
        step *= 2.0;
    }
    let size = cells(step);
    let blurred = 0.25 * step * step - 0.75 + haze_step * haze_step / 6.0;
    let narrowed = sqrt(max(sigma * sigma - blurred / CUT_VARIANCE, 0.25 * sigma * sigma));
    let per_pixel = size / frame.size;
    let most = f32(MOST_READS / 2 - 1);
    return Lay(
        i32(round(log2(step))) - 2,
        size,
        max(narrowed * per_pixel, vec2<f32>(0.3)),
        clamp(CUT * narrowed * per_pixel, vec2<f32>(0.5), vec2<f32>(most)),
        cells(haze_step)
    );
}

/// The error function for `x` of 0 or more, by a rational fit that is
/// within 1.5e-7 of it.
fn erf_of(x: f32) -> f32 {
    let t = 1.0 / (1.0 + 0.3275911 * x);
    let series = t * (0.254829592 + t * (-0.284496736 + t * (1.421413741 + t * (-1.453152027 + t * 1.061405429))));
    return 1.0 - series * exp(-x * x);
}

/// What one axis weighs a pixel at `d` from the middle by, for a round
/// Gaussian of sigma `s` cut at `CUT` sigmas: the kernel summed over the
/// whole line of pixels at that distance, which is the Gaussian at `d`
/// times the share of the crossing line inside the cut. Nothing from `CUT`
/// sigmas out.
fn line_weight(d: f32, s: f32) -> f32 {
    let z = d / s;
    let half_chord = sqrt(max(CUT * CUT - z * z, 0.0));
    return exp(-0.5 * z * z) * erf_of(half_chord * 0.70710678);
}

/// The Gaussian laid along row `v` (uv) of the reduced picture `g` names,
/// about `here` (in its pixels), over channel `channel` of it: its pixel
/// centres in reach two neighbours to a bilinear read, and those past the
/// first or last column standing for `before` or `after`.
fn along_row(g: Lay, here: f32, v: f32, channel: i32, before: f32, after: f32) -> f32 {
    let last = g.size.x - 1.0;
    let lo = ceil(here - g.reach.x - 0.5);
    let hi = floor(here + g.reach.x - 0.5);
    var acc = 0.0;
    var mass = 0.0;
    for (var n = 0; n < MOST_READS; n++) {
        let a = lo + 2.0 * f32(n);
        if (a > hi) {
            break;
        }
        let wa = line_weight(a + 0.5 - here, g.sigma.x);
        var wb = 0.0;
        if (a + 1.0 <= hi) {
            wb = line_weight(a + 1.5 - here, g.sigma.x);
        }
        mass += wa + wb;
        if (a >= 0.0 && a + 1.0 <= last) {
            let x = (a + 0.5 + wb / max(wa + wb, 1e-30)) / g.size.x;
            acc += (wa + wb) * glare_at(g.rung, vec2<f32>(x, v))[channel];
            continue;
        }
        for (var k = 0; k < 2; k++) {
            let at = a + f32(k);
            let w = select(wa, wb, k == 1);
            if (w <= 0.0) {
                continue;
            }
            if (at < 0.0) {
                acc += w * before;
            } else if (at > last) {
                acc += w * after;
            } else {
                acc += w * glare_at(g.rung, vec2<f32>((at + 0.5) / g.size.x, v))[channel];
            }
        }
    }
    return acc / max(mass, 1e-30);
}

/// The reduced picture laid along its rows about `uv`. On the haze's first
/// row the layer's top edge row is laid the same way into green, and on its
/// last row the bottom edge row into blue.
fn haze_x(uv: vec2<f32>) -> vec4<f32> {
    let g = lay();
    let here = uv.x * g.size.x;
    let first = 0.5 / g.size;
    let last = 1.0 - first;
    let left = glare_at(g.rung, vec2<f32>(first.x, uv.y)).g;
    let right = glare_at(g.rung, vec2<f32>(last.x, uv.y)).g;
    var laid = vec4<f32>(along_row(g, here, uv.y, 0, left, right), 0.0, 0.0, 1.0);
    let row = floor(uv.y * g.haze.y);
    if (row == 0.0) {
        let before = glare_at(g.rung, first).a;
        let after = glare_at(g.rung, vec2<f32>(last.x, first.y)).a;
        laid.g = along_row(g, here, first.y, 2, before, after);
    }
    if (row == g.haze.y - 1.0) {
        let before = glare_at(g.rung, vec2<f32>(first.x, last.y)).a;
        let after = glare_at(g.rung, last).a;
        laid.b = along_row(g, here, last.y, 2, before, after);
    }
    return laid;
}

/// `haze_x` laid down its column about `uv`, read at the row centres of the
/// reduced picture it was laid from; past the top and the bottom, the edge
/// rows `haze_x` laid.
fn haze_y(uv: vec2<f32>) -> vec4<f32> {
    let g = lay();
    let here = uv.y * g.size.y;
    let last = g.size.y - 1.0;
    let top = haze_x_at(vec2<f32>(uv.x, 0.5 / g.haze.y)).g;
    let bottom = haze_x_at(vec2<f32>(uv.x, 1.0 - 0.5 / g.haze.y)).b;
    let lo = ceil(here - g.reach.y - 0.5);
    let hi = floor(here + g.reach.y - 0.5);
    var acc = 0.0;
    var mass = 0.0;
    for (var n = 0; n < MOST_READS; n++) {
        let row = lo + f32(n);
        if (row > hi) {
            break;
        }
        let w = line_weight(row + 0.5 - here, g.sigma.y);
        mass += w;
        if (row < 0.0) {
            acc += w * top;
        } else if (row > last) {
            acc += w * bottom;
        } else {
            acc += w * haze_x_at(vec2<f32>(uv.x, (row + 0.5) / g.size.y)).r;
        }
    }
    return vec4<f32>(acc / max(mass, 1e-30), 0.0, 0.0, 1.0);
}

fn effect(spot: vec2<f32>) -> vec4<f32> {
    let knobs = settings();
    let own = sample(spot);
    let haze = haze_y_at(spot).r * knobs.lift;
    let tone = mix(vec3<f32>(1.0), COLD, knobs.cool);
    return vec4<f32>(from_display(to_display(own.rgb) + tone * haze), own.a);
}
