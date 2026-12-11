// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

// Page Curl: the last shot is a sheet of paper lying on the next one. A
// fold line crosses the frame; ahead of it the sheet still lies flat, and
// behind it the sheet has lifted, gone round a roll standing on the line,
// and come back over the flat part face down. Each point of the frame
// looks straight down and takes the topmost thing under it: the sheet's
// underside coming back over, the underside on the top of the roll, the
// sheet's face on the roll's near side, the flat sheet, or the next shot.
//
// Everything is measured in frame heights, so the roll is as round on a
// tall frame as on a wide one.

struct Params { direction: f32 }

const PI: f32 = 3.14159265;
// The roll's radius, in frame heights.
const RADIUS: f32 = 0.11;
// How much of white the underside takes: paper, with the picture
// showing through it.
const PAPER: f32 = 0.72;

// Leaves and lands with no jolt.
fn ease(p: f32) -> f32 {
    let q = clamp(p, 0.0, 1.0);
    return q * q * (3.0 - 2.0 * q);
}

// Whether a point, across in frame heights and down, is on the sheet.
fn on_sheet(q: vec2<f32>, aspect: f32) -> bool {
    return q.x >= 0.0 && q.x <= aspect && q.y >= 0.0 && q.y <= 1.0;
}

// The sheet's underside at one of its points, in light `light`.
fn underside(face: vec4<f32>, light: f32) -> vec4<f32> {
    // White at the face's own alpha, so a see-through shot's underside is
    // as see-through as its face.
    let paper = mix(face.rgb, vec3<f32>(face.a), PAPER);
    return vec4<f32>(paper * light, face.a);
}

fn transition(uv: vec2<f32>, progress: f32) -> vec4<f32> {
    let p = clamp(progress, 0.0, 1.0);
    let pick = i32(round(clamp(params.direction, 0.0, 3.0)));
    let from_right = pick == 0 || pick == 2;
    let corner = pick <= 1;
    let aspect = frame.size.x / frame.size.y;
    let size = vec2<f32>(aspect, 1.0);
    let q = uv * size;

    // Where the fold starts and which way it travels: from a bottom
    // corner it leans up the frame, from a side it goes straight across.
    var travel = normalize(vec2<f32>(-1.0, select(0.0, -0.55, corner)));
    var start = vec2<f32>(aspect, select(0.5, 1.0, corner));
    var far = vec2<f32>(0.0, 0.0);
    if (!from_right) {
        travel.x = -travel.x;
        start.x = 0.0;
        far.x = aspect;
    }
    // The fold has the whole sheet behind it, roll and all, at the end.
    let reach = dot(far - start, travel);
    let fold = ease(p) * (reach + 1.7 * RADIUS);
    // How far along the travel this point is, and how far past the fold.
    let along = dot(q - start, travel);
    let past = along - fold;
    // Shadows come in and go out with the move, so both ends of the cut
    // are the shots untouched.
    let lit = smoothstep(0.0, 0.08, p) * (1.0 - smoothstep(0.92, 1.0, p));

    // The sheet's points that can lie under this one, each by how far
    // behind the fold it was before it lifted. On the roll a point sits
    // at an angle from the fold line; `turn` is the near side's.
    let turn = asin(clamp(-past / RADIUS, 0.0, 1.0));
    let near = q + (fold - RADIUS * turn - along) * travel;
    let top = q + (fold - RADIUS * (PI - turn) - along) * travel;
    let over = q + (fold - PI * RADIUS - past - along) * travel;

    let next = to_at(uv);
    let lying = from_at(uv);
    let near_face = from_at(near / size);
    let top_face = from_at(top / size);
    let over_face = from_at(over / size);

    // The next shot, in the roll's shadow beside it.
    let shadow = 1.0 - 0.42 * lit * smoothstep(-RADIUS - 0.14, -RADIUS, past);
    var colour = vec4<f32>(next.rgb * shadow, next.a);

    if (past > 0.0) {
        // The flat sheet, shaded where the roll stands over it.
        let shade = 1.0 - 0.3 * lit * (1.0 - smoothstep(0.0, 0.1, past));
        colour = vec4<f32>(lying.rgb * shade, lying.a);
        // The underside coming back over it, darker towards its edge.
        if (on_sheet(over, aspect)) {
            colour = underside(over_face, 0.94 - 0.1 * smoothstep(0.0, 0.5, past));
        }
    } else if (past > -RADIUS) {
        // The roll. Its near side is the sheet's face turning away from
        // the light; its top is the underside turning up into it.
        if (on_sheet(near, aspect)) {
            let shade = 1.0 - 0.4 * sin(turn);
            colour = vec4<f32>(near_face.rgb * shade, near_face.a);
        }
        if (on_sheet(top, aspect)) {
            colour = underside(top_face, mix(0.5, 0.94, cos(turn)));
        }
    }
    return colour;
}
