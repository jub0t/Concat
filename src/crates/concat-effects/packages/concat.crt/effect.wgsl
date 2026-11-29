// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

// CRT: the picture on a glass tube, drawn on a tube's count of lines
// whatever the frame's size. The glass bulges, so the picture bows in
// toward its rounded corners and the corners fall dark; each line is a
// beam, soft across its height and fatter where it is bright; a pattern of
// red, green and blue stripes, or staggered dots, sits under it; the light
// spills a little into the glass around it; the room shows faintly in the
// glass, and the tube flickers with a faint band rolling up.
//
// The lines and the mask are drawn as a few smooth waves, each fading out
// as it nears the frame's own pixels, so a small preview shows a calmer
// tube rather than moire. Both keep the picture's average light, so the
// tube does not darken it; what clips in the bright parts the glow gives
// back.

struct Params { curve: f32, lines: f32, mask: f32, glow: f32, flicker: f32 }

const LINES: f32 = 240.0;
const TAU: f32 = 6.28318531;

/// How much of a wave `px` of the frame's pixels long can be drawn: all of
/// it from three pixels, none from a little over two, where a wave beats
/// against the pixels it is drawn on.
fn resolved(px: f32) -> f32 {
    return smoothstep(2.1, 3.0, px);
}

/// The bright light, boxed down to this pass's pixels: sixteen fetches
/// each between four of the layer's, eight of its pixels each way.
/// Weighed by the square of its brightness, so the highlights glow and
/// the rest hardly does.
fn light(uv: vec2<f32>) -> vec4<f32> {
    let t = texel();
    var sum = vec4<f32>(0.0);
    for (var y: i32 = 0; y < 4; y++) {
        for (var x: i32 = 0; x < 4; x++) {
            let at = vec2<f32>(f32(2 * x - 3), f32(2 * y - 3));
            sum += sample_premultiplied(uv + at * t);
        }
    }
    let c = sum / 16.0;
    let level = clamp(luma(c.rgb / max(c.a, 1e-6)), 0.0, 1.0);
    return vec4<f32>(c.rgb * (level * level), c.a);
}

/// `light` spread a few lines wide: a five by five Gaussian whose taps are
/// a line and a quarter apart, so it is as wide on any frame.
fn haze(uv: vec2<f32>) -> vec4<f32> {
    let gap = vec2<f32>(frame.size.y / frame.size.x, 1.0) * (1.25 / LINES);
    var sum = vec4<f32>(0.0);
    var total = 0.0;
    for (var y: i32 = -2; y <= 2; y++) {
        for (var x: i32 = -2; x <= 2; x++) {
            let d = vec2<f32>(f32(x), f32(y));
            let w = exp(-dot(d, d) / 2.4);
            sum += light_at(uv + d * gap) * w;
            total += w;
        }
    }
    return sum / total;
}

fn effect(uv: vec2<f32>) -> vec4<f32> {
    let cv = clamp(params.curve, 0.0, 100.0) / 100.0;
    let ln = clamp(params.lines, 0.0, 100.0) / 100.0;
    let mk = clamp(params.mask, 0.0, 100.0) / 100.0;
    let gl = clamp(params.glow, 0.0, 100.0) / 100.0;
    let fl = clamp(params.flicker, 0.0, 100.0) / 100.0;
    let aspect = frame.size.x / frame.size.y;

    // The bulge: each point read from further out the further it is from
    // the middle across the other way, so the edges bow toward the corners.
    let q = uv * 2.0 - 1.0;
    let at = uv + (uv - 0.5) * (q.yx * q.yx) * vec2<f32>(0.08, 0.13) * cv;
    let c = sample(at);

    // The screen's edge: a rounded rectangle in the bulged picture, soft
    // over a pixel, its corners rounder the more the glass bulges.
    let r = 0.07 * cv;
    let e = (abs(at - 0.5) - 0.5) * vec2<f32>(aspect, 1.0) + r;
    let outside = length(max(e, vec2<f32>(0.0))) + min(max(e.x, e.y), 0.0) - r;
    let px = 1.0 / frame.size.y;
    let screen = select(1.0, 1.0 - smoothstep(-0.5 * px, 0.5 * px, outside), cv > 0.0);

    // The beams. Each channel's beam is a Gaussian across its line, wider
    // the brighter the channel, drawn as its first two waves; their sum
    // over a line is the line's light, so the average holds.
    let per_line = frame.size.y / LINES;
    let phase = cos(TAU * (fract(at.y * LINES) - 0.5));
    let phase2 = 2.0 * phase * phase - 1.0;
    let level = clamp(to_display(max(c.rgb, vec3<f32>(0.0))), vec3<f32>(0.0), vec3<f32>(1.0));
    let sigma = mix(vec3<f32>(0.17), vec3<f32>(0.33), level);
    let s2 = sigma * sigma * (TAU * TAU * 0.5);
    let beam = vec3<f32>(1.0) + 2.0 * exp(-s2) * phase * resolved(per_line)
        + 2.0 * exp(-4.0 * s2) * phase2 * resolved(per_line * 0.5);
    let beams = mix(vec3<f32>(1.0), max(beam, vec3<f32>(0.0)), ln);

    // The mask: red, green and blue each lit a third of a stripe, a third
    // of a stripe apart, drawn as the first two waves of that; in stripes
    // a line wide at the fine end, and toward the coarse end wider, every
    // other line's shifted half a stripe, as a mask of dots is. A stripe
    // is a whole count of the frame's pixels as near its width in lines as
    // there is, laid on the frame flat: so it repeats on the pixels exactly
    // and never beats against them, however small the frame.
    let coarse = smoothstep(0.3, 1.0, mk);
    let wide = mix(1.0, 1.6, coarse) * per_line;
    let stripe = max(round(wide), 1.0);
    let row = floor(at.y * LINES);
    let shift = smoothstep(0.45, 0.75, mk) * 0.5 * (row - 2.0 * floor(row * 0.5));
    let across = floor(uv.x * frame.size.x) / stripe + shift;
    let third = vec3<f32>(0.0, 1.0, 2.0) / 3.0;
    let turn = TAU * (vec3<f32>(across) - third);
    let lit = vec3<f32>(1.0) + 1.654 * cos(turn) * resolved(wide)
        + 0.827 * cos(2.0 * turn) * resolved(wide * 0.5);
    let mask = mix(vec3<f32>(1.0), max(lit, vec3<f32>(0.0)), 0.8 * mk);

    var rgb = c.rgb * beams * mask;
    rgb = rgb + haze_at(at).rgb * (0.45 * gl);

    // The glass: darker toward its edges, and a faint cool reflection of a
    // window in the upper left and a dimmer one at the lower right.
    let dark = 1.0 - 0.45 * cv * smoothstep(0.35, 2.0, dot(q, q));
    let upper = q - vec2<f32>(-0.72, -0.78);
    let lower = q - vec2<f32>(0.8, 0.82);
    let room = 0.022 * exp(-dot(upper, upper) / 0.09) + 0.01 * exp(-dot(lower, lower) / 0.06);
    rgb = rgb * dark + vec3<f32>(0.9, 0.95, 1.0) * (room * cv);

    // The tube's flicker, a few percent from frame to frame, and a faint
    // band of light rolling slowly up the screen.
    let t = frame.time;
    let jitter = hash(vec2<f32>(floor(t * 30.0), 1.0), 5.0) - 0.5;
    let rise = fract(at.y + fract(t * 0.11) + 0.5) - 0.5;
    let band = exp(-(rise / 0.07) * (rise / 0.07));
    rgb = rgb * (1.0 + fl * (0.06 * jitter + 0.07 * band));

    return vec4<f32>(rgb * screen, c.a);
}
