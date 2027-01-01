// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

struct Params { duration: f32 }

// Sparkle in: over `duration` seconds from the start of its clip the layer
// is swept into view from the left behind a wavy front, and a shimmer of
// snow is thrown off wherever the front crosses something drawn - bright
// flakes that drift down, twinkle and fade. The flakes are light added over
// the layer, so they show past the edges of the words too. Once the
// duration is up the layer is handed back exactly as it came.

/// Flakes to the layer's height, in the coarser of the two sizes.
const ROWS: f32 = 30.0;

/// How far through the way in, 0..1.
fn progress() -> f32 {
    return clamp(frame.clip_time / clamp(params.duration, 0.1, 3.0), 0.0, 1.0);
}

/// When the front reaches `uv`, as a share of the way in: left before
/// right, the line of it waved. Never past 0.55, so everything it starts
/// has the time to finish.
fn front(uv: vec2<f32>) -> f32 {
    let wave = 0.5 + 0.5 * sin(uv.y * 11.0 + uv.x * 4.0);
    return 0.55 * clamp(0.8 * uv.x + 0.2 * wave, 0.0, 1.0);
}

/// How much of the layer is drawn about `uv`, 0..1, within `reach` of it:
/// what a flake needs under it to be thrown at all.
fn drawn_near(uv: vec2<f32>, reach: vec2<f32>) -> f32 {
    var a = sample(uv).a;
    a += sample(uv + vec2<f32>(reach.x, 0.0)).a;
    a += sample(uv - vec2<f32>(reach.x, 0.0)).a;
    a += sample(uv + vec2<f32>(0.0, reach.y)).a;
    a += sample(uv - vec2<f32>(0.0, reach.y)).a;
    return min(a * 0.5, 1.0);
}

/// The light of the flakes of one size at `uv`: `rows` of them to the
/// layer's height, one to a cell, each hashed from its cell so the same
/// frame always draws the same snow.
fn flakes(uv: vec2<f32>, rows: f32, seed: f32, p: f32) -> vec3<f32> {
    let cell = frame.size.y / rows;
    let at = uv * frame.size / cell;
    let home = floor(at);
    var light = vec3<f32>(0.0);
    for (var y = -1; y <= 1; y++) {
        for (var x = -1; x <= 1; x++) {
            let id = home + vec2<f32>(f32(x), f32(y));
            let a = hash(id, seed);
            let b = hash(id, seed + 1.0);
            let c = hash(id, seed + 2.0);
            let d = hash(id, seed + 3.0);
            let origin = id + vec2<f32>(a, b);
            let origin_uv = origin * cell / frame.size;
            // Thrown a little before the front arrives - never before the
            // way in starts - and gone well before it is over.
            let born = max(front(origin_uv) + (c - 0.5) * 0.12 - 0.05, 0.0);
            let age = (p - born) / (0.3 + 0.14 * d);
            if (age <= 0.0 || age >= 1.0) {
                continue;
            }
            let lit = drawn_near(origin_uv, vec2<f32>(0.6 * cell) / frame.size);
            if (lit <= 0.0) {
                continue;
            }
            // Down and a little aside, swaying: never further than the
            // next cell, which is as far as a pixel looks for a flake.
            let sway = 0.2 * sin(age * 6.2831853 + d * 6.2831853);
            let from_flake = at - origin - vec2<f32>((c - 0.5) * 0.5 + sway, 0.2 + 0.5 * d) * age;
            let size = 0.05 + 0.11 * a * a;
            let core = exp(-dot(from_flake, from_flake) / (size * size));
            // A four-pointed glint through it, flickering.
            let across = max(1.0 - abs(from_flake.x) / (size * 5.0), 0.0) * exp(-abs(from_flake.y) / (size * 0.18));
            let down = max(1.0 - abs(from_flake.y) / (size * 5.0), 0.0) * exp(-abs(from_flake.x) / (size * 0.18));
            let twinkle = 0.5 + 0.5 * sin(frame.clip_time * 38.0 + b * 6.2831853);
            let life = smoothstep(0.0, 0.15, age) * (1.0 - smoothstep(0.35, 1.0, age));
            let tint = mix(vec3<f32>(1.0), vec3<f32>(0.72, 0.88, 1.0), c);
            light += tint * (core * 1.6 + (across + down) * twinkle * 0.9) * life * lit;
        }
    }
    return light;
}

fn effect(uv: vec2<f32>) -> vec4<f32> {
    let c = sample(uv);
    let p = progress();
    if (p >= 1.0) {
        return c;
    }
    let at = front(uv);
    let shown = smoothstep(at, at + 0.3, p);
    let alpha = c.a * shown;
    // The words flare white as the front crosses them.
    let flare = c.a * shown * (1.0 - shown) * 2.0;
    let light = flakes(uv, ROWS, 11.0, p) + flakes(uv, ROWS * 1.9, 37.0, p) * 0.8;
    let cover = clamp(max(max(light.r, light.g), light.b), 0.0, 1.0);
    let out_alpha = alpha + cover * (1.0 - alpha);
    if (out_alpha < 1e-5) {
        return vec4<f32>(c.rgb, 0.0);
    }
    let lit = c.rgb * alpha + vec3<f32>(flare) + light;
    return vec4<f32>(lit / out_alpha, out_alpha);
}
