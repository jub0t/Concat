// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

struct Params { shutter: f32, limit: f32 }

// A box-filtered guide at quarter resolution. Compress bright highlights
// so a few HDR pixels cannot dominate a block's matching error.
fn motion_now(uv: vec2<f32>) -> vec4<f32> {
    let d = 1.0 / frame.size;
    let e = vec2<f32>(d.x, -d.y);
    let c = (sample_premultiplied(uv+d) + sample_premultiplied(uv-d)
           + sample_premultiplied(uv+e) + sample_premultiplied(uv-e)) * 0.25;
    let l = max(dot(c.rgb, vec3<f32>(0.25, 0.6, 0.15)), 0.0);
    return vec4<f32>(l / (1.0 + l) + c.a * 0.25, 0.0, 0.0, 1.0);
}

// The compositor supplies the preceding guide during playback. Without
// history (first frame or seek), matching the guide to itself gives zero.
fn motion_before(uv: vec2<f32>) -> vec4<f32> {
    return motion_now_at(uv);
}

fn mismatch(uv: vec2<f32>, delta: vec2<f32>) -> f32 {
    let pixel = motion_now_texel();
    var error = 0.0;
    for (var y = -1; y <= 1; y++) {
        for (var x = -1; x <= 1; x++) {
            let p = uv + vec2<f32>(f32(x), f32(y)) * pixel * 2.0;
            error += abs(motion_now_at(p).r - motion_before_at(p + delta * pixel).r);
        }
    }
    return error / 9.0;
}

// Search a neighbourhood at successively smaller steps. Prefer the
// shortest match and reject ambiguous matches and unrelated pictures.
fn flow(uv: vec2<f32>) -> vec4<f32> {
    let zero = vec2<f32>(0.0);
    let still = mismatch(uv, zero);
    if (still < 0.003) { return vec4<f32>(0.0); }
    var best = still;
    var shift = zero;
    var stride = 8.0;
    for (var level = 0; level < 5; level++) {
        let centre = shift;
        for (var y = -1; y <= 1; y++) {
            for (var x = -1; x <= 1; x++) {
                if (x == 0 && y == 0) { continue; }
                let candidate = centre + vec2<f32>(f32(x), f32(y)) * stride;
                let score = mismatch(uv, candidate) + 0.0006 * length(candidate);
                if (score < best) {
                    best = score;
                    shift = candidate;
                }
            }
        }
        stride *= 0.5;
    }
    let confidence = (1.0 - smoothstep(0.25, 0.75, best / still))
                   * (1.0 - smoothstep(0.025, 0.07, best));
    // Split signs to work on normalized render targets too.
    let v = shift * confidence / 16.0;
    return vec4<f32>(max(v, zero), max(-v, zero));
}

fn effect(uv: vec2<f32>) -> vec4<f32> {
    let packed = flow_at(uv);
    let delta = (packed.xy - packed.zw) * 16.0 * motion_now_texel();
    let speed = length(delta * frame.size);
    let span = min(params.limit, speed * params.shutter * 0.01);
    if (span < 0.5) { return sample(uv); }
    let taps = min(32, i32(ceil(span)) + 1);
    let line = delta * (span / speed);
    var sum = vec4<f32>(0.0);
    for (var i = 0; i < taps; i++) {
        let t = f32(i) / f32(taps - 1) - 0.5;
        sum += sample_premultiplied(uv + line * t);
    }
    return vec4<f32>(sum.rgb / max(sum.a, 1e-6), sum.a / f32(taps));
}
