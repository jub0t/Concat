// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

// Fade to White. The outgoing shot is lifted in a straight line until the
// frame is pure white exactly half way through, and the incoming shot comes
// back down the same line out of it. The line runs in the display encoding,
// so the wash reads as even to the eye. A level already above white is
// brought down to white with the rest rather than pushed further up, and the
// shots trade places at the middle, where white hides both. Alpha is the
// shot's own throughout: only its colour washes out.

/// How far into the wash the cut is at `p`: none at either end, all of it at
/// the middle, rising and falling in straight lines.
fn depth_at(p: f32) -> f32 {
    return 1.0 - abs(1.0 - 2.0 * p);
}

/// `shot` carried a share `k` of the way to `level`, both in the display
/// encoding, with its alpha left as it was.
fn dip(shot: vec4<f32>, level: vec3<f32>, k: f32) -> vec4<f32> {
    let seen = to_display(shot.rgb) * (1.0 - k) + level * k;
    return vec4<f32>(from_display(seen), shot.a);
}

fn transition(spot: vec2<f32>, along: f32) -> vec4<f32> {
    let p = clamp(along, 0.0, 1.0);
    // One picture is read: the outgoing one until the middle, the incoming
    // one from it on.
    var shot: vec4<f32>;
    if (p < 0.5) {
        shot = from_at(spot);
    } else {
        shot = to_at(spot);
    }
    return dip(shot, vec3<f32>(1.0), depth_at(p));
}
