// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah and Concat contributors

//! The GPU compositor against the CPU reference: the same plans, and the
//! pictures must agree. Every test skips on a machine without an adapter,
//! and says so.

use std::collections::BTreeMap;
use std::sync::Arc;

use concat_core::frame::Frame;
use concat_core::shader::{Lut, RevealMap, ShaderPass};
use concat_core::timeline::{Blend, Transform};

use super::*;
use crate::CpuCompositor;
use crate::metrics::ssim;
use crate::plan::{Backdrop, Crop, Transition, Warp, detached_clip};

fn gpu() -> Option<WgpuCompositor> {
    let compositor = WgpuCompositor::new();
    if compositor.is_none() {
        // CI installs a software Vulkan driver so this suite runs there; a
        // machine that says it must run and has no adapter is a broken
        // setup, not a skip.
        assert!(
            std::env::var_os("CONCAT_REQUIRE_GPU").is_none(),
            "CONCAT_REQUIRE_GPU is set and no GPU adapter is usable"
        );
        eprintln!("no usable GPU adapter; skipping");
    }
    compositor
}

/// [`gpu`], for the suites that draw every package or a wide blur: skipped
/// on a software adapter unless `CONCAT_REQUIRE_GPU` is set, as the effect
/// cards are (concat-host's cards.rs). On Windows' WARP each of them ran
/// past five minutes, every compile going through FXC and every pixel
/// through the CPU, and never finished. Linux's lavapipe runs them under
/// `CONCAT_REQUIRE_GPU`, and a real GPU always does.
fn heavy_gpu() -> Option<WgpuCompositor> {
    let gpu = gpu()?;
    if gpu.on_software_adapter() && std::env::var_os("CONCAT_REQUIRE_GPU").is_none() {
        eprintln!("a software adapter only, and CONCAT_REQUIRE_GPU is not set; skipping");
        return None;
    }
    Some(gpu)
}

fn solid(width: u32, height: u32, rgba: [u8; 4]) -> Frame {
    let mut frame = Frame::transparent(width, height);
    frame.fill(rgba);
    frame
}

/// A picture with something in it everywhere: a diagonal gradient and a
/// dark bar, so a misplaced or mirrored picture is caught.
fn gradient(width: u32, height: u32) -> Frame {
    let mut frame = Frame::transparent(width, height);
    for y in 0..height {
        for x in 0..width {
            let r = (x * 255 / width.max(1)) as u8;
            let g = (y * 255 / height.max(1)) as u8;
            let bar = x > width / 3 && x < width / 2 && y > height / 4;
            let b = if bar { 20 } else { 200 };
            frame.set_pixel(x, y, [r, g, b, 255]);
        }
    }
    frame
}

fn layer(frame: Frame) -> PlannedLayer {
    PlannedLayer::picture(detached_clip(), Arc::new(frame))
}

fn plan(width: u32, height: u32, layers: Vec<PlannedLayer>) -> FramePlan {
    FramePlan {
        layers,
        ..FramePlan::empty(width, height)
    }
}

/// A package's pass: `id` with `body` as its shader and `params` as the
/// manifest's parameter table, resolved to `values`, drawn on the display
/// level - the picture a look written by eye reads.
fn package(
    id: &str,
    body: &str,
    params: &str,
    values: &[(&str, f64)],
    intensity: f32,
) -> ShaderPass {
    let manifest = concat_effects::Manifest::parse(&format!(
        "format = 2\n[effect]\nid = \"{id}\"\nname = \"Test\"\nkind = \"effect\"\n{params}\n[wgsl]\nentry = \"effect.wgsl\"\nspace = \"display\"\n"
    ))
    .expect("a manifest");
    let shader = concat_effects::Shader::compile(&manifest, body).expect("compiles");
    let values: BTreeMap<String, f64> = values
        .iter()
        .map(|(key, value)| ((*key).to_owned(), *value))
        .collect();
    shader.pass(&values, &manifest.params, intensity, None, None)
}

const INVERT: &str = "fn effect(uv: vec2<f32>) -> vec4<f32> { let c = sample(uv); return vec4<f32>(vec3<f32>(1.0) - c.rgb, c.a); }";

/// Both compositors draw `plan`; the pictures must agree to `least` by
/// SSIM, and every pixel's alpha must be opaque.
fn assert_parity(name: &str, plan: &FramePlan, least: f64) {
    let Some(mut gpu) = gpu() else { return };
    let expected = CpuCompositor.render(plan);
    let actual = gpu.render(plan);
    let score = ssim(&expected, &actual);
    eprintln!("parity {name}: ssim {score:.4}");
    assert!(
        score >= least,
        "{name}: cpu and gpu differ, ssim {score:.4} < {least}"
    );
    assert!(
        actual.pixels().chunks_exact(4).all(|px| px[3] == 255),
        "{name}: opaque"
    );
}

#[test]
fn empty_output_is_opaque_black() {
    let Some(mut gpu) = gpu() else { return };
    let frame = gpu.render(&FramePlan::empty(4, 4));
    assert_eq!(frame.pixel(0, 0), Some([0, 0, 0, 255]));
    assert_eq!(frame.pixel(3, 3), Some([0, 0, 0, 255]));
}

/// On a see-through canvas the frame comes back with straight alpha, as
/// the CPU reference makes it: clear where nothing covers it, opaque under
/// an opaque picture, and half covered under a half-faded one, in that
/// picture's own colour rather than darkened towards the clear (#456).
#[test]
fn a_see_through_canvas_keeps_the_alpha_of_what_covers_it() {
    let Some(mut gpu) = gpu() else { return };
    let square = Arc::new(solid(4, 4, [200, 40, 40, 255]));
    let plan = FramePlan {
        canvas: [0, 0, 0, 0],
        layers: vec![PlannedLayer::picture(detached_clip(), square.clone())],
        ..FramePlan::empty(8, 4)
    };
    let frame = gpu.render(&plan);
    assert_eq!(frame.pixel(0, 2).map(|p| p[3]), Some(0));
    let pixel = frame.pixel(4, 2).expect("a pixel");
    assert!(pixel[3] == 255 && pixel[0].abs_diff(200) <= 1, "{pixel:?}");

    let mut faded = PlannedLayer::picture(detached_clip(), square);
    faded.opacity = 0.5;
    let frame = gpu.render(&FramePlan {
        layers: vec![faded],
        ..plan
    });
    let pixel = frame.pixel(4, 2).expect("a pixel");
    assert!(pixel[3].abs_diff(128) <= 1, "{pixel:?}");
    assert!(
        pixel[0].abs_diff(200) <= 2 && pixel[1].abs_diff(40) <= 2,
        "{pixel:?}"
    );

    // And an opaque canvas after it is opaque again.
    let frame = gpu.render(&FramePlan::empty(4, 4));
    assert_eq!(frame.pixel(1, 1), Some([0, 0, 0, 255]));
}

/// The canvas colour comes back out as it went in: cleared in linear
/// light through the upload's gamma and resolved back, within a level.
#[test]
fn an_empty_frame_is_the_canvas_colour() {
    let Some(mut gpu) = gpu() else { return };
    for canvas in [
        [0, 177, 64, 255],
        [255, 255, 255, 255],
        [0, 71, 187, 255],
        [31, 31, 31, 255],
    ] {
        let frame = gpu.render(&FramePlan {
            canvas,
            ..FramePlan::empty(4, 4)
        });
        let pixel = frame.pixel(2, 2).expect("a pixel");
        for channel in 0..3 {
            assert!(
                pixel[channel].abs_diff(canvas[channel]) <= 1,
                "{canvas:?} came back {pixel:?}"
            );
        }
        assert_eq!(pixel[3], 255);
    }
}

#[test]
fn plain_layers_match_the_cpu_reference_to_the_pixel() {
    let Some(mut gpu) = gpu() else { return };
    let mut top = layer(solid(3, 3, [0, 0, 255, 160]));
    top.transform = Transform {
        offset_x: 2.0 / 8.0,
        offset_y: 1.0 / 8.0,
        ..Transform::default()
    };
    let plan = plan(8, 8, vec![layer(solid(8, 8, [255, 0, 0, 255])), top]);
    let expected = CpuCompositor.render(&plan);
    let actual = gpu.render(&plan);
    for (index, (want, got)) in expected
        .pixels()
        .chunks_exact(4)
        .zip(actual.pixels().chunks_exact(4))
        .enumerate()
    {
        for channel in 0..4 {
            let difference = (i32::from(want[channel]) - i32::from(got[channel])).abs();
            assert!(
                difference <= 1,
                "pixel {index} channel {channel}: cpu {want:?} vs gpu {got:?}"
            );
        }
    }
}

/// A stabilized frame is its source resampled through the correction: a
/// warp of a whole number of pixels draws each pixel from that far over,
/// to the level, and the edge it pulls into view holds the source's last
/// column, as the sampler reads past an edge.
#[test]
fn a_stabilized_frame_is_the_source_through_its_warp() {
    let Some(mut gpu) = gpu() else { return };
    let (w, h) = (64u32, 48u32);
    let source = gradient(w, h);
    let mut shifted = layer(source.clone());
    // Each point drawn is read 6 px right of and 3 px below itself.
    shifted.warp = Warp {
        a: 1.0,
        b: 0.0,
        tx: 6.0 / h as f32,
        ty: 3.0 / h as f32,
    };
    let out = gpu.render(&plan(w, h, vec![shifted]));
    for y in 0..h {
        for x in 0..w {
            let want = source
                .pixel((x + 6).min(w - 1), (y + 3).min(h - 1))
                .expect("inside");
            let got = out.pixel(x, y).expect("inside");
            for channel in 0..3 {
                let difference = (i32::from(want[channel]) - i32::from(got[channel])).abs();
                assert!(
                    difference <= 1,
                    "({x}, {y}) channel {channel}: want {want:?}, got {got:?}"
                );
            }
        }
    }

    // A turn and a zoom about the centre: a point of the picture reads
    // from where the turn and the zoom send it. Probed on the smooth
    // gradient, away from the bar, whose edge the two blend differently
    // (the GPU in light, the reference in its stored levels).
    let (angle, zoom) = (8f32.to_radians(), 1.0 / 1.15);
    let mut turned = layer(source.clone());
    turned.warp = Warp {
        a: zoom * angle.cos(),
        b: zoom * angle.sin(),
        tx: 0.0,
        ty: 0.0,
    };
    let out = gpu.render(&plan(w, h, vec![turned.clone()]));
    let probe = |x: f32, y: f32| {
        let (nx, ny) = (
            (x - w as f32 / 2.0) / h as f32,
            (y - h as f32 / 2.0) / h as f32,
        );
        let (mx, my) = (
            turned.warp.a * nx - turned.warp.b * ny,
            turned.warp.b * nx + turned.warp.a * ny,
        );
        (
            mx * h as f32 + w as f32 / 2.0,
            my * h as f32 + h as f32 / 2.0,
        )
    };
    for (x, y) in [(52u32, 10u32), (10, 36), (48, 40), (40, 6)] {
        let (sx, sy) = probe(x as f32 + 0.5, y as f32 + 0.5);
        let want = crate::reference::sample_bilinear(&source, sx - 0.5, sy - 0.5);
        let got = out.pixel(x, y).expect("inside");
        for channel in 0..3 {
            assert!(
                (want[channel] - f32::from(got[channel])).abs() <= 3.0,
                "({x}, {y}) channel {channel}: want {want:?}, got {got:?}"
            );
        }
    }

    // And the CPU reference agrees, alone, cropped, and made first for an
    // effect to run over.
    assert_parity("stabilized", &plan(w, h, vec![turned.clone()]), 0.99);
    let mut cropped = turned.clone();
    cropped.crop = Crop::of([0.1, 0.0, 0.2, 0.1]);
    cropped.flip_h = true;
    assert_parity(
        "stabilized and cropped",
        &plan(w, h, vec![cropped.clone()]),
        0.99,
    );
    let mut prepared = cropped;
    prepared.effects = vec![package("test.invert", INVERT, "", &[], 1.0)];
    let geometry = prepared.geometry(&source, w, h);
    assert!(prepared.needs_preparing(&geometry));
    let inverted = gpu.render(&plan(w, h, vec![prepared]));
    let mut plain = turned;
    plain.crop = Crop::of([0.1, 0.0, 0.2, 0.1]);
    plain.flip_h = true;
    let straight = gpu.render(&plan(w, h, vec![plain]));
    // The invert ran over the warped picture: inside the fitted picture,
    // each pixel is the other's inverse.
    let middle = (w / 2, h / 2);
    let (a, b) = (
        inverted.pixel(middle.0, middle.1).expect("inside"),
        straight.pixel(middle.0, middle.1).expect("inside"),
    );
    for channel in 0..3 {
        assert!(
            (i32::from(a[channel]) + i32::from(b[channel]) - 255).abs() <= 2,
            "{a:?} vs {b:?}"
        );
    }
}

/// A pass runs over the layer before it is placed: an invert shader
/// over a red frame composites cyan, and at half intensity the mix, in
/// light - half of each channel, which BT.1886's 2.4 gamma stores at 191.
#[test]
fn a_pass_treats_the_layer_before_it_is_placed() {
    let Some(mut gpu) = gpu() else { return };
    let red = solid(4, 4, [255, 0, 0, 255]);
    let mut full = layer(red.clone());
    full.effects = vec![package("test.invert", INVERT, "", &[], 1.0)];
    let out = gpu.render(&plan(4, 4, vec![full]));
    assert_eq!(&out.pixels()[..3], &[0, 255, 255]);
    let mut half = layer(red);
    half.effects = vec![package("test.invert", INVERT, "", &[], 0.5)];
    let out = gpu.render(&plan(4, 4, vec![half]));
    let p = &out.pixels()[..3];
    assert!(
        p.iter().all(|channel| (189..=193).contains(channel)),
        "{p:?}"
    );
}

/// A pass reads its table through `lut()`: a table that answers green
/// to every colour turns a red frame green, and a pass without one is
/// handed the identity and changes nothing.
#[test]
fn a_pass_samples_its_table_and_the_identity_without_one() {
    let Some(mut gpu) = gpu() else { return };
    let body = "fn effect(uv: vec2<f32>) -> vec4<f32> { let c = sample(uv); return vec4<f32>(lut(c.rgb), c.a); }";
    let green = Lut::from_rgb(2, &[0.0, 1.0, 0.0].repeat(8)).expect("a table");
    let mut tabled = layer(solid(4, 4, [255, 0, 0, 255]));
    let mut pass = package("test.table", body, "", &[], 1.0);
    pass.lut = Some(Arc::new(green));
    tabled.effects = vec![pass];
    let out = gpu.render(&plan(4, 4, vec![tabled]));
    assert_eq!(&out.pixels()[..3], &[0, 255, 0]);
    let mut plain = layer(solid(4, 4, [255, 0, 0, 255]));
    plain.effects = vec![package("test.table", body, "", &[], 1.0)];
    let out = gpu.render(&plan(4, 4, vec![plain]));
    assert_eq!(&out.pixels()[..3], &[255, 0, 0]);
}

/// A treatment runs its passes over the stack beneath its track and
/// nothing above it, blended back by its strength, without the frame
/// leaving the GPU: an invert over a red ground under a blue quarter
/// turns the ground cyan and leaves the blue alone.
#[test]
fn a_treatment_treats_the_stack_beneath_its_track_only() {
    let Some(mut gpu) = gpu() else { return };
    let ground = layer(solid(8, 8, [255, 0, 0, 255]));
    let mut blue = layer(solid(4, 4, [0, 0, 255, 255]));
    blue.track = 2;
    blue.transform = Transform {
        offset_x: -2.0 / 8.0,
        offset_y: -2.0 / 8.0,
        ..Transform::default()
    };
    let treated = |strength: f32| FramePlan {
        treatments: vec![PlannedTreatment {
            track: 1,
            effects: vec![package("concat.invert", INVERT, "", &[], 1.0)],
            strength,
            start: 0.0,
        }],
        ..plan(8, 8, vec![ground.clone(), blue.clone()])
    };
    let out = gpu.render(&treated(1.0));
    // Top-left is under the blue quarter; bottom-right is treated ground.
    assert_eq!(&out.pixels()[..3], &[0, 0, 255]);
    let last = out.pixels().len() - 4;
    assert_eq!(&out.pixels()[last..last + 3], &[0, 255, 255]);
    // At half strength the ground is halfway between red and cyan in light:
    // a half of each channel, which BT.1886's 2.4 gamma stores at 191.
    let out = gpu.render(&treated(0.5));
    let p = &out.pixels()[last..last + 3];
    assert!(
        p.iter().all(|channel| (189..=193).contains(channel)),
        "{p:?}"
    );
}

/// The parity suite: one plan per thing a frame is made of besides its
/// effects, drawn by both compositors, alike by SSIM.
#[test]
fn every_kind_of_layer_matches_the_cpu_reference() {
    assert_parity("plain", &plan(64, 48, vec![layer(gradient(64, 48))]), 0.999);

    // Fitted: a wide picture inside a square, letterboxed.
    assert_parity("fitted", &plan(64, 64, vec![layer(gradient(48, 16))]), 0.99);

    let mut placed = layer(gradient(32, 24));
    placed.transform = Transform {
        scale: 1.4,
        rotation: 30.0,
        offset_x: 0.1,
        offset_y: -0.05,
        stretch_x: 1.2,
        ..Transform::default()
    };
    assert_parity(
        "placed",
        &plan(
            64,
            64,
            vec![layer(solid(64, 64, [40, 40, 40, 255])), placed],
        ),
        0.98,
    );

    let mut cropped = layer(gradient(64, 48));
    cropped.crop = Crop::of([0.25, 0.1, 0.2, 0.3]);
    assert_parity("cropped", &plan(64, 48, vec![cropped]), 0.99);

    let mut flipped = layer(gradient(64, 48));
    flipped.flip_h = true;
    flipped.flip_v = true;
    assert_parity("flipped", &plan(64, 48, vec![flipped]), 0.999);

    let mut blended = layer(gradient(64, 48));
    blended.opacity = 0.5;
    blended.blend = Blend::Multiply;
    assert_parity(
        "blended",
        &plan(64, 48, vec![layer(gradient(64, 48)), blended]),
        0.99,
    );

    // Lighten and Darken at partial opacity: the two blends the GPU draws
    // over a copy of the ground, held to the CPU's own line.
    for (name, blend) in [("lightened", Blend::Lighten), ("darkened", Blend::Darken)] {
        let mut over = layer(solid(64, 48, [200, 60, 140, 255]));
        over.opacity = 0.3;
        over.blend = blend;
        assert_parity(
            name,
            &plan(64, 48, vec![layer(gradient(64, 48)), over]),
            0.99,
        );
    }

    let mut masked = layer(gradient(64, 64));
    let mut mask = Frame::transparent(32, 32);
    for y in 0..32u32 {
        for x in 0..32u32 {
            let d = ((x as f32 - 16.0).powi(2) + (y as f32 - 16.0).powi(2)).sqrt();
            let a = ((16.0 - d) / 8.0).clamp(0.0, 1.0);
            mask.set_pixel(x, y, [255, 255, 255, (a * 255.0) as u8]);
        }
    }
    masked.mask = Some(Arc::new(mask));
    assert_parity(
        "masked",
        &plan(64, 64, vec![layer(solid(64, 64, [0, 60, 0, 255])), masked]),
        0.99,
    );

    let mut cut = layer(gradient(64, 48));
    cut.transitions = vec![
        Transition::FadeTo {
            colour: [0.0, 0.0, 0.0],
            amount: 0.5,
        },
        Transition::Wipe {
            uncovered: 0.6,
            from_right: false,
        },
    ];
    assert_parity("faded and wiped", &plan(64, 48, vec![cut]), 0.99);
}

/// A feathered circle on a white picture over black, read in the working
/// space where white is one: the light is the coverage. Whole in the
/// middle, half on the edge, nothing past the band - and the same number
/// the CPU's definition gives at each pixel's centre.
#[test]
fn a_feathered_circle_keeps_its_middle_and_fades_across_its_edge() {
    use concat_core::mask::{MaskShape, MaskStack, ShapeMask, StackedMask};
    let Some(mut gpu) = gpu() else { return };
    let mut circle = layer(solid(100, 100, [255, 255, 255, 255]));
    let shape = ShapeMask {
        shape: MaskShape::Circle,
        width: 0.6,
        height: 0.6,
        feather: 0.4,
        ..ShapeMask::default()
    };
    circle.masks = MaskStack {
        masks: vec![StackedMask::adding(shape)],
    };
    let drawn = working(&mut gpu, &plan(100, 100, vec![circle]));
    let at = |x: usize, y: usize| drawn[y * 100 + x][0];
    let expected = |x: usize, y: usize| {
        shape.coverage(
            (x as f32 + 0.5) / 100.0,
            (y as f32 + 0.5) / 100.0,
            100.0,
            100.0,
            0.01,
        )
    };
    // The middle, a band inside the edge, the edge, and past the band.
    assert!((at(50, 50) - 1.0).abs() < 0.01, "middle {}", at(50, 50));
    assert!(
        (at(50 + 19, 50) - 1.0).abs() < 0.01,
        "inside {}",
        at(69, 50)
    );
    assert!((at(80, 50) - 0.5).abs() < 0.06, "edge {}", at(80, 50));
    assert!((at(50, 80) - 0.5).abs() < 0.06, "edge {}", at(50, 80));
    assert!(at(50 + 41, 50) < 0.01, "outside {}", at(91, 50));
    assert!(at(2, 2) < 0.001, "corner {}", at(2, 2));
    for (x, y) in [(75, 50), (80, 50), (85, 50), (50, 72), (64, 64), (71, 71)] {
        let (got, want) = (at(x, y), expected(x, y));
        assert!(
            (got - want).abs() < 0.01,
            "({x}, {y}): gpu {got}, cpu {want}"
        );
    }
}

/// Every shape against the CPU reference: turned, moved, feathered and
/// inverted, on a picture that is itself placed, cropped and carrying a
/// cutout's matte - the masks multiply.
#[test]
fn shape_masks_match_the_cpu_reference() {
    use concat_core::mask::{MaskShape, MaskStack, ShapeMask, StackedMask};
    for shape in MaskShape::ALL {
        for invert in [false, true] {
            let mut masked = layer(gradient(64, 48));
            masked.transform = Transform {
                scale: 0.9,
                rotation: 12.0,
                offset_x: 0.05,
                ..Transform::default()
            };
            masked.crop = Crop::of([0.1, 0.0, 0.05, 0.1]);
            // A stabilized clip's correction: the mask is on the picture
            // as corrected, so it holds still with it.
            masked.warp = Warp {
                a: 1.06,
                b: 0.03,
                tx: 0.02,
                ty: -0.01,
            };
            masked.masks = MaskStack {
                masks: vec![StackedMask::adding(ShapeMask {
                    shape,
                    x: 0.05,
                    y: -0.04,
                    width: 0.7,
                    height: 0.5,
                    rotation: 20.0,
                    roundness: 0.5,
                    feather: 0.15,
                    invert,
                })],
            };
            let mut matte = Frame::transparent(16, 16);
            for y in 0..16u32 {
                for x in 0..16u32 {
                    let a = if x < 3 { 0 } else { 255 };
                    matte.set_pixel(x, y, [255, 255, 255, a]);
                }
            }
            masked.mask = Some(Arc::new(matte));
            assert_parity(
                &format!("{shape:?} mask, inverted {invert}"),
                &plan(64, 48, vec![layer(solid(64, 48, [0, 60, 0, 255])), masked]),
                0.98,
            );
        }
    }
}

/// A stack - a ring cut from a circle, a band intersected with it, a
/// half-strength subtraction and a grown edge - drawn by the mask pass
/// matches the CPU's per-pixel definition, over a placed picture carrying
/// a cutout's matte.
#[test]
fn a_mask_stack_matches_the_cpu_reference() {
    use concat_core::mask::{MaskMode, MaskShape, MaskStack, ShapeMask, StackedMask};
    let circle = |width: f64, feather: f64| ShapeMask {
        width,
        height: width,
        feather,
        ..ShapeMask::default()
    };
    let stacks = [
        (
            "ring",
            vec![
                StackedMask::adding(circle(0.8, 0.1)),
                StackedMask {
                    mode: MaskMode::Subtract,
                    ..StackedMask::adding(circle(0.4, 0.05))
                },
            ],
        ),
        (
            "band through a circle",
            vec![
                StackedMask::adding(circle(0.8, 0.0)),
                StackedMask {
                    mode: MaskMode::Intersect,
                    ..StackedMask::adding(ShapeMask {
                        shape: MaskShape::Mirror,
                        rotation: 30.0,
                        height: 0.3,
                        feather: 0.2,
                        ..ShapeMask::default()
                    })
                },
            ],
        ),
        (
            "half a hole, grown",
            vec![
                StackedMask {
                    expand: 0.08,
                    ..StackedMask::adding(circle(0.5, 0.2))
                },
                StackedMask {
                    mode: MaskMode::Subtract,
                    opacity: 0.5,
                    ..StackedMask::adding(ShapeMask {
                        x: 0.1,
                        ..circle(0.3, 0.0)
                    })
                },
            ],
        ),
    ];
    for (name, masks) in stacks {
        let mut masked = layer(gradient(64, 48));
        masked.transform = Transform {
            scale: 0.9,
            rotation: 12.0,
            ..Transform::default()
        };
        masked.masks = MaskStack { masks };
        let mut matte = Frame::transparent(16, 16);
        for y in 0..16u32 {
            for x in 0..16u32 {
                matte.set_pixel(x, y, [255, 255, 255, if x < 3 { 0 } else { 255 }]);
            }
        }
        masked.mask = Some(Arc::new(matte));
        assert_parity(
            name,
            &plan(64, 48, vec![layer(solid(64, 48, [0, 60, 0, 255])), masked]),
            0.98,
        );
    }
}

/// A masked picture never counts as covering the frame, and its canvas
/// background is drawn whole behind it - the mask cuts the picture, not
/// what stands behind it.
#[test]
fn a_masked_pictures_background_is_whole() {
    use concat_core::mask::{MaskStack, ShapeMask, StackedMask};
    let mut masked = layer(solid(64, 48, [200, 0, 0, 255]));
    assert!(masked.covers(64, 48, true));
    masked.masks = MaskStack {
        masks: vec![StackedMask::adding(ShapeMask::default())],
    };
    assert!(!masked.covers(64, 48, true));
    let behind = masked
        .backdrop(&Backdrop::Colour([0, 0, 255]), 64, 48, |_| None)
        .expect("a colour always draws");
    assert!(!behind.masks.cuts());
    let Some(mut gpu) = gpu() else { return };
    let frame = gpu.render(&plan(64, 48, vec![behind, masked]));
    let corner = frame.pixel(1, 1).expect("a pixel");
    let middle = frame.pixel(32, 24).expect("a pixel");
    assert!(corner[2] > 200 && corner[0] < 30, "blue behind: {corner:?}");
    assert!(middle[0] > 180 && middle[2] < 30, "red kept: {middle:?}");
}

/// What cannot be drawn is not drawn, the same way on both sides: a
/// layer with a NaN opacity, one far outside the frame, one with no
/// picture, and an opacity past one is one.
#[test]
fn what_cannot_be_drawn_is_skipped_alike() {
    let Some(mut gpu) = gpu() else { return };
    let mut nan = layer(solid(8, 8, [255, 0, 0, 255]));
    nan.opacity = f32::NAN;
    let mut away = layer(solid(8, 8, [255, 0, 0, 255]));
    away.transform = Transform {
        offset_x: 40.0,
        ..Transform::default()
    };
    let mut none = layer(solid(8, 8, [255, 0, 0, 255]));
    none.source = None;
    let plan = plan(8, 8, vec![nan, away, none]);
    assert_eq!(gpu.render(&plan).pixel(4, 4), Some([0, 0, 0, 255]));
    assert_eq!(
        CpuCompositor.render(&plan).pixel(4, 4),
        Some([0, 0, 0, 255])
    );
    let mut over = layer(solid(8, 8, [0, 200, 0, 255]));
    over.opacity = 7.0;
    let plan = FramePlan {
        layers: vec![over],
        ..FramePlan::empty(8, 8)
    };
    assert_eq!(gpu.render(&plan).pixel(1, 1), Some([0, 200, 0, 255]));
}

/// A package that runs within the budget passes its trial; a device that
/// answers in time is kept.
#[test]
fn a_benign_package_survives_its_trial() {
    let Some(mut gpu) = gpu() else { return };
    let pass = package("test.trial", INVERT, "", &[], 1.0);
    gpu.trial(&pass, std::time::Duration::from_secs(5))
        .expect("an invert is quick");
    assert!(!gpu.is_dead());
    // The compositor is still good for a frame afterwards.
    let frame = gpu.render(&plan(4, 4, vec![layer(solid(4, 4, [0, 0, 255, 255]))]));
    assert_eq!(&frame.pixels()[..3], &[0, 0, 255]);
}

/// A module the driver refuses - here, one that is not WGSL at all, which
/// only reaches the device because the pass was built by hand rather than
/// by the catalogue - is caught in its error scope: the layer draws
/// untreated, the device is not dead, and the trial says no.
#[test]
fn a_pass_the_driver_refuses_is_skipped_and_fails_its_trial() {
    let Some(mut gpu) = gpu() else { return };
    let mut broken = package("test.broken", INVERT, "", &[], 1.0);
    broken.key = "test.broken@1#garbage".to_owned();
    broken.source = Arc::from("this is not a shader");
    let mut over = layer(solid(4, 4, [0, 200, 0, 255]));
    over.effects = vec![broken.clone()];
    let frame = gpu.render(&plan(4, 4, vec![over]));
    assert_eq!(frame.pixel(1, 1), Some([0, 200, 0, 255]), "drawn untreated");
    assert!(!gpu.is_dead());
    assert!(
        gpu.trial_at(&broken, 64, std::time::Duration::from_secs(5))
            .is_err()
    );
    // And a good pass still runs on the same compositor.
    let mut over = layer(solid(4, 4, [0, 200, 0, 255]));
    over.effects = vec![package("test.trial", INVERT, "", &[], 1.0)];
    let frame = gpu.render(&plan(4, 4, vec![over]));
    assert_eq!(frame.pixel(1, 1), Some([255, 55, 255, 255]));
}

#[test]
fn output_size_changes_are_handled() {
    let Some(mut gpu) = gpu() else { return };
    let small = gpu.render(&plan(4, 4, vec![layer(solid(4, 4, [255, 255, 255, 255]))]));
    assert_eq!((small.width(), small.height()), (4, 4));
    let large = gpu.render(&plan(
        16,
        8,
        vec![layer(solid(16, 8, [255, 255, 255, 255]))],
    ));
    assert_eq!((large.width(), large.height()), (16, 8));
    assert_eq!(large.pixel(15, 7), Some([255, 255, 255, 255]));
}

/// A pass reads its title's reveal map through `reveal_order()`: the
/// first word's half of the canvas reads 0, the second word's half
/// reads 1, and a pass without one - the common case, any pass over
/// anything that is not a title - reads the identity, 0 everywhere.
#[test]
fn a_pass_reads_its_reveal_map_and_the_identity_everywhere() {
    let Some(mut gpu) = gpu() else { return };
    let body = "fn effect(uv: vec2<f32>) -> vec4<f32> { let r = reveal_order(uv); return vec4<f32>(r, r, r, 1.0); }";
    let map = RevealMap::from_rects(4, 4, &[(0, 0, 2, 4), (2, 0, 2, 4)]);
    let mut revealed = layer(solid(4, 4, [0, 0, 0, 255]));
    let mut pass = package("test.reveal", body, "", &[], 1.0);
    pass.reveal_map = Some(Arc::new(map));
    revealed.effects = vec![pass];
    let out = gpu.render(&plan(4, 4, vec![revealed]));
    let pixels = out.pixels();
    assert_eq!(pixels[0], 0, "{:?}", &pixels[..4]);
    assert_eq!(pixels[2 * 4], 255, "{:?}", &pixels[8..12]);

    let mut plain = layer(solid(4, 4, [0, 0, 0, 255]));
    plain.effects = vec![package("test.reveal", body, "", &[], 1.0)];
    let out = gpu.render(&plan(4, 4, vec![plain]));
    assert_eq!(&out.pixels()[..4], &[0, 0, 0, 255]);
}

/// A transition combines its two inputs through its shader: a trivial
/// dissolve over two solid colours must equal `from` at progress 0, `to`
/// at progress 1, and the exact half-and-half mix at progress 0.5. The
/// golden every packaged transition's own shader is measured against.
#[test]
fn a_transition_combines_its_two_inputs_by_progress() {
    let Some(mut gpu) = gpu() else { return };
    let manifest = concat_effects::Manifest::parse(
        "format = 2\n[effect]\nid = \"test.dissolve\"\nname = \"Dissolve\"\nkind = \"transition\"\n[transition]\nentry = \"effect.wgsl\"\n",
    )
    .expect("a manifest");
    let shader = concat_effects::TransitionShader::compile(
        &manifest,
        "fn transition(uv: vec2<f32>, progress: f32) -> vec4<f32> { return mix(from_at(uv), to_at(uv), progress); }",
    )
    .expect("compiles");
    let red = solid(4, 4, [255, 0, 0, 255]);
    let blue = solid(4, 4, [0, 0, 255, 255]);

    let mut at = |progress: f32| {
        let pass = shader.pass(&Default::default(), &[], progress, None);
        gpu.combine(4, 4, 0.0, &red, &blue, &pass)
            .expect("a GPU combine")
    };
    assert_eq!(&at(0.0).pixels()[..3], &[255, 0, 0], "all outgoing at 0");
    assert_eq!(&at(1.0).pixels()[..3], &[0, 0, 255], "all incoming at 1");
    // The package mixes in light, so its half is half of each light,
    // which BT.1886's 2.4 gamma stores at 191.
    let half = at(0.5);
    assert!(
        half.pixels()[..3]
            .iter()
            .zip([191u8, 0, 191])
            .all(|(got, want)| got.abs_diff(want) <= 2),
        "the half mix: {:?}",
        &half.pixels()[..3]
    );
}

/// Every packaged effect and filter with a shader actually renders on
/// the GPU at its default settings - naga's validation at load catches
/// a broken shader's syntax and types, but only a real pipeline creation
/// and draw catches a binding or layout mistake.
#[test]
fn every_shader_package_renders_at_its_defaults() {
    let Some(mut gpu) = heavy_gpu() else { return };
    let source = solid(4, 4, [200, 120, 60, 255]);
    let catalogue = concat_effects::Catalogue::builtin();
    for package in catalogue.packages() {
        let Some(shader) = package.shader() else {
            continue;
        };
        let values = package.resolve(&Default::default());
        let pass = shader.pass(
            &values,
            &package.manifest.params,
            1.0,
            package.lut().cloned(),
            None,
        );
        let mut treated = layer(source.clone());
        treated.effects = vec![pass];
        let out = gpu.render(&plan(4, 4, vec![treated]));
        assert_eq!(out.pixels().len(), 4 * 4 * 4, "{}", package.id());
    }
}

/// Every built-in effect's pipeline is one the driver takes - on whatever
/// adapter there is, software included. The test above is skipped on a
/// software adapter, which left Windows CI's WARP, the one runner whose
/// Direct3D 12 compiles with FXC, never building a package: halation
/// shipped in 0.2.9 refused by FXC, and its Library card took the
/// preview down with it (#673). A sixteen-pixel trial is cheap anywhere.
#[test]
fn every_shader_package_builds_on_this_adapter() {
    // wgpu's own words - an uncaught error, a lost device's reason - go to
    // the log; without a logger the failure said only "Validation Error".
    struct Stderr;
    impl log::Log for Stderr {
        fn enabled(&self, metadata: &log::Metadata) -> bool {
            metadata.level() <= log::Level::Warn
        }
        fn log(&self, record: &log::Record) {
            if self.enabled(record.metadata()) {
                eprintln!("{} {}: {}", record.level(), record.target(), record.args());
            }
        }
        fn flush(&self) {}
    }
    let _ = log::set_logger(&Stderr).map(|()| log::set_max_level(log::LevelFilter::Warn));

    let Some(mut gpu) = gpu() else { return };
    let canary = package("test.canary", INVERT, "", &[], 1.0);
    let catalogue = concat_effects::Catalogue::builtin();
    let mut refused = Vec::new();
    for package in catalogue.packages() {
        let Some(shader) = package.shader() else {
            continue;
        };
        let values = package.resolve(&Default::default());
        let pass = shader.pass(
            &values,
            &package.manifest.params,
            1.0,
            package.lut().cloned(),
            None,
        );
        if let Err(error) = gpu.trial(&pass, std::time::Duration::from_secs(60)) {
            refused.push(format!("{}: {error}", package.id()));
        }
        // A pass that leaves the device unusable fails every one after it,
        // each with an error that is not its own: name the one it was, and
        // go on with a fresh device so the rest are judged for themselves.
        if let Err(error) = gpu.trial(&canary, std::time::Duration::from_secs(60)) {
            refused.push(format!(
                "{}: the device was unusable after it ({error})",
                package.id()
            ));
            let Some(fresh) = WgpuCompositor::new() else {
                break;
            };
            gpu = fresh;
        }
    }
    assert!(
        refused.is_empty(),
        "refused on {:?}:\n{}",
        gpu.adapter_info().backend,
        refused.join("\n")
    );
}

/// The most one built-in effect may cost, as many times an invert's 4K frame
/// on the same adapter, so the rule means the same on a GTX 980, an RTX and
/// a runner: an effect over it on one card is over it on every card. Motion
/// Blur at its widest, the dearest that ships, is about 14; Halation 2,
/// whose cost took small cards' devices (#673), was 31.
const EFFECT_COST: u32 = 20;

/// Below this an effect is within its budget however many inverts it is:
/// on a fast card an invert takes a fraction of a millisecond, and timing
/// noise is not a cost.
const EFFECT_FLOOR: std::time::Duration = std::time::Duration::from_millis(5);

/// What one built-in effect's 4K frame may never take, on any hardware
/// adapter. Windows resets a GPU whose work does not yield within two
/// seconds (TDR), and a frame stacks several effects on several layers.
const EFFECT_BUDGET: std::time::Duration = std::time::Duration::from_millis(250);

/// Which value of a knob a corner of the budget test sets it to.
type Pick = fn(&concat_effects::Param) -> f64;

/// Every built-in effect draws a 4K frame within [`EFFECT_COST`] inverts and
/// [`EFFECT_BUDGET`], with
/// its knobs all at their minimum, their default and their maximum. A
/// sixteen-pixel trial says a shader builds and nothing of what it costs:
/// Halation 2 passed it and took up to 1,800 fetches a pixel at 4K, enough
/// on a small card for Windows to reset the GPU and take the preview with
/// it (#673). What is timed is the device's work alone: each frame is drawn
/// once to build its pipelines and upload its picture, which then stays in
/// the pool, and timed the second time. Skipped on a software adapter,
/// where every effect is slow and none of it is a driver's reset.
#[test]
fn every_shader_package_draws_a_4k_frame_within_its_budget() {
    let Some(mut gpu) = gpu() else { return };
    if gpu.on_software_adapter() {
        eprintln!("a software adapter; the budget is a hardware one, skipped");
        return;
    }
    const WIDTH: u32 = 3840;
    const HEIGHT: u32 = 2160;
    // One picture for every frame, so after the first drawing it is the
    // pool's and no upload is timed.
    let picture = layer(gradient(WIDTH, HEIGHT));
    let frame_of = |pass: ShaderPass| {
        let mut layer = picture.clone();
        layer.effects = vec![pass];
        plan(WIDTH, HEIGHT, vec![layer])
    };
    // The device's time for one drawing of `plan`, already drawn once; or
    // why it did not draw.
    let timed = |gpu: &mut WgpuCompositor, plan: &FramePlan| {
        if gpu.render_texture(plan).is_none() || !gpu.finish() {
            return Err("it did not draw".to_owned());
        }
        let began = std::time::Instant::now();
        if gpu.render_texture(plan).is_none() || !gpu.finish() {
            return Err(format!(
                "the device did not finish it: {:?}",
                gpu.post_mortem()
            ));
        }
        Ok(began.elapsed())
    };
    let canary = frame_of(package("test.canary", INVERT, "", &[], 1.0));
    let floor = timed(&mut gpu, &canary).expect("an invert draws");
    eprintln!("an invert at {WIDTH}x{HEIGHT}: {floor:?}");
    let limit = (floor * EFFECT_COST).max(EFFECT_FLOOR).min(EFFECT_BUDGET);
    let catalogue = concat_effects::Catalogue::builtin();
    let mut over = Vec::new();
    let mut timings = Vec::new();
    for package in catalogue.packages() {
        let Some(shader) = package.shader() else {
            continue;
        };
        let corners: [(&str, Pick); 3] = [
            ("minimum", |param| param.min),
            ("default", |param| param.default),
            ("maximum", |param| param.max),
        ];
        for (at, pick) in corners {
            let set: std::collections::BTreeMap<String, f64> = package
                .manifest
                .params
                .iter()
                .filter(|param| !param.kind.is_compound())
                .map(|param| (param.key.clone(), pick(param)))
                .collect();
            let values = package.resolve(&set);
            let pass = shader.pass(
                &values,
                &package.manifest.params,
                1.0,
                package.lut().cloned(),
                None,
            );
            match timed(&mut gpu, &frame_of(pass)) {
                Ok(took) => {
                    timings.push((took, format!("{} at its {at}", package.id())));
                    if took > limit {
                        over.push(format!(
                            "{} at its {at}: {took:?}, over {limit:?} ({EFFECT_COST} inverts,                              at most {EFFECT_BUDGET:?})",
                            package.id()
                        ));
                    }
                }
                Err(error) => {
                    over.push(format!("{} at its {at}: {error}", package.id()));
                    let Some(fresh) = WgpuCompositor::new() else {
                        panic!("no device opened after {}", package.id());
                    };
                    gpu = fresh;
                }
            }
        }
    }
    timings.sort_by_key(|t| std::cmp::Reverse(t.0));
    for (took, what) in timings.iter().take(15) {
        eprintln!("{took:>12.1?}  {what}");
    }
    assert!(
        over.is_empty(),
        "over budget on {}:\n{}",
        gpu.adapter_info().name,
        over.join("\n")
    );
}

/// A pass reads how long its own clip has been on screen through
/// `frame.clip_time` - the gap between the frame's own time and where the
/// clip begins on the timeline, not the timeline's absolute clock. A
/// clip starting at 2s, five seconds into the timeline, has been on
/// screen for exactly three.
#[test]
fn a_pass_reads_its_layers_clip_relative_time() {
    let Some(mut gpu) = gpu() else { return };
    let body = "fn effect(uv: vec2<f32>) -> vec4<f32> { if (abs(frame.clip_time - 3.0) < 0.001) { return vec4<f32>(0.0, 1.0, 0.0, 1.0); } return vec4<f32>(1.0, 0.0, 0.0, 1.0); }";
    let mut timed = layer(solid(4, 4, [0, 0, 0, 255]));
    timed.clip_start = concat_core::time::Rational::approximate(2.0).expect("a rational");
    timed.effects = vec![package("test.cliptime", body, "", &[], 1.0)];
    let mut p = plan(4, 4, vec![timed]);
    p.time = concat_core::time::Rational::approximate(5.0).expect("a rational");
    let out = gpu.render(&p);
    assert_eq!(
        &out.pixels()[..3],
        &[0, 255, 0],
        "clip_time should read 3.0"
    );
}

/// An effect layer is a clip too: what it runs reads `clip_time` from the
/// layer's own start, so a one-shot effect dropped on a beat fires there.
/// A layer from 2s, at 5s, has run for three.
#[test]
fn an_effect_layer_times_its_effects_from_its_own_start() {
    let Some(mut gpu) = gpu() else { return };
    let body = "fn effect(uv: vec2<f32>) -> vec4<f32> { return vec4<f32>(0.0, select(0.0, 1.0, abs(frame.clip_time - 3.0) < 0.001), select(1.0, 0.0, abs(frame.clip_time - 3.0) < 0.001), 1.0); }";
    let ground = layer(solid(4, 4, [0, 0, 0, 255]));
    let mut p = FramePlan {
        treatments: vec![PlannedTreatment {
            track: 1,
            effects: vec![package("test.layertime", body, "", &[], 1.0)],
            strength: 1.0,
            start: 2.0,
        }],
        ..plan(4, 4, vec![ground])
    };
    p.time = concat_core::time::Rational::approximate(5.0).expect("a rational");
    let out = gpu.render(&p);
    assert_eq!(
        &out.pixels()[..3],
        &[0, 255, 0],
        "the layer's clip_time should read 3.0"
    );
}

/// Every packaged transition's pipeline actually creates and runs on the
/// GPU, across its whole progress range - naga's validation at load
/// catches a broken shader's syntax and types, but only a real pipeline
/// creation catches a binding or layout mistake.
#[test]
fn every_packaged_transition_combines_across_its_progress_range() {
    let Some(mut gpu) = gpu() else { return };
    let red = solid(4, 4, [255, 0, 0, 255]);
    let blue = solid(4, 4, [0, 0, 255, 255]);
    let catalogue = concat_effects::Catalogue::builtin();
    for package in catalogue.packages() {
        if package.kind() != concat_effects::Kind::Transition {
            continue;
        }
        for progress in [0.0, 0.25, 0.5, 0.75, 1.0] {
            let pass = catalogue
                .transition_pass(package.id(), &Default::default(), progress)
                .unwrap_or_else(|| panic!("{} has no transition pass", package.id()));
            gpu.combine(4, 4, 0.0, &red, &blue, &pass)
                .unwrap_or_else(|| {
                    panic!("{} failed to combine at progress {progress}", package.id())
                });
        }
    }
}

/// Halfway through, every packaged transition but the plain dissolves draws
/// something a dissolve does not: "all the transitions look the same, just
/// a fade" (#448) is a shader that compiled and ran and drew the mix
/// anyway. Over two busy pictures, so a slide or a zoom moves something.
#[test]
fn halfway_through_a_packaged_transition_is_not_a_dissolve() {
    let Some(mut gpu) = gpu() else { return };
    let (width, height) = (64, 36);
    let from = gradient(width, height);
    let mut to = Frame::transparent(width, height);
    for y in 0..height {
        for x in 0..width {
            let on = (x / 8 + y / 8) % 2 == 0;
            to.set_pixel(
                x,
                y,
                if on {
                    [240, 240, 40, 255]
                } else {
                    [20, 90, 200, 255]
                },
            );
        }
    }
    let mix = crate::reference::mix_frames(&from, &to, 0.5);
    let catalogue = concat_effects::Catalogue::builtin();
    let mut report = Vec::new();
    for package in catalogue.packages() {
        if package.kind() != concat_effects::Kind::Transition {
            continue;
        }
        let pass = catalogue
            .transition_pass(package.id(), &Default::default(), 0.5)
            .expect("a pass");
        let out = gpu
            .combine(width, height, 0.0, &from, &to, &pass)
            .expect("combines");
        let differs = out
            .pixels()
            .iter()
            .zip(mix.pixels())
            .map(|(a, b)| u32::from(a.abs_diff(*b)))
            .sum::<u32>() as f64
            / out.pixels().len() as f64;
        report.push(format!("{} {differs:.2}", package.id()));
        if !package.id().contains("dissolve") {
            assert!(
                differs > 2.0,
                "{} is a dissolve halfway: {differs:.2}",
                package.id()
            );
        }
    }
    eprintln!("{}", report.join("\n"));
}

/// A transition's knob, set on the cut, changes what the shader draws:
/// Push to the right is not Push to the left.
#[test]
fn a_transitions_knob_changes_what_it_draws() {
    let Some(mut gpu) = gpu() else { return };
    let (width, height) = (64, 36);
    let (from, to) = (
        gradient(width, height),
        solid(width, height, [30, 200, 60, 255]),
    );
    let catalogue = concat_effects::Catalogue::builtin();
    let draw = |gpu: &mut WgpuCompositor, direction: f64| {
        let params = BTreeMap::from([("direction".to_owned(), direction)]);
        let pass = catalogue
            .transition_pass("concat.push", &params, 0.5)
            .expect("push has a pass");
        gpu.combine(width, height, 0.0, &from, &to, &pass)
            .expect("combines")
    };
    let left = draw(&mut gpu, 0.0);
    let right = draw(&mut gpu, 1.0);
    assert_ne!(
        left.pixels(),
        right.pixels(),
        "the direction knob reached the shader"
    );
}

/// A texture read back into a frame, for comparing a picture that stayed
/// on the device with one that was read back on the way.
fn read_texture(gpu: &WgpuCompositor, texture: &wgpu::Texture) -> Frame {
    let (width, height) = (texture.width(), texture.height());
    let padded = (width as usize * 4).div_ceil(256) * 256;
    let buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("test readback"),
        size: (padded * height as usize) as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = gpu
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded as u32),
                rows_per_image: Some(height),
            },
        },
        wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
    gpu.queue.submit([encoder.finish()]);
    let slice = buffer.slice(..);
    slice.map_async(wgpu::MapMode::Read, |_| {});
    gpu.device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("the device answers");
    let data = slice.get_mapped_range().expect("mapped");
    let mut frame = Frame::transparent(width, height);
    let row = width as usize * 4;
    for y in 0..height as usize {
        frame.pixels_mut()[y * row..(y + 1) * row]
            .copy_from_slice(&data[y * padded..y * padded + row]);
    }
    frame
}

/// A packaged transition drawn whole on the device is the picture the
/// read-back path makes: the same stacks, the same shader, only without
/// the round trips through memory.
#[test]
fn a_transition_kept_on_the_device_matches_the_read_back_one() {
    let Some(mut gpu) = gpu() else { return };
    let (width, height) = (32, 18);
    let plan = |colour: [u8; 4]| FramePlan {
        time: concat_core::time::Rational::new(1, 2),
        width,
        height,
        canvas: [0, 0, 0, 255],
        layers: vec![PlannedLayer::picture(
            detached_clip(),
            Arc::new(solid(width, height, colour)),
        )],
        treatments: Vec::new(),
        output: concat_core::frame::Signal::Sdr,
    };
    let (from, to) = (plan([220, 30, 30, 255]), plan([30, 30, 220, 255]));
    let catalogue = concat_effects::Catalogue::builtin();
    let package = catalogue
        .packages()
        .find(|package| package.kind() == concat_effects::Kind::Transition)
        .expect("a transition package");
    let pass = catalogue
        .transition_pass(package.id(), &Default::default(), 0.5)
        .expect("a pass");

    let from_frame = gpu.render(&from);
    let to_frame = gpu.render(&to);
    let read_back = gpu
        .combine(width, height, from.seconds(), &from_frame, &to_frame, &pass)
        .expect("combines");
    let texture = gpu
        .render_transition_texture(&from, &to, &pass)
        .expect("combines on the device");
    let kept = read_texture(&gpu, &texture);
    let worst = kept
        .pixels()
        .iter()
        .zip(read_back.pixels())
        .enumerate()
        .filter(|(index, _)| index % 4 != 3)
        .map(|(_, (a, b))| a.abs_diff(*b))
        .max()
        .unwrap_or(0);
    assert!(
        worst <= 1,
        "{}: the two paths differ by {worst} a channel",
        package.id()
    );
}

/// A frame the device has drawn is found on it again when a later
/// composite asks for it - a scrub back over ground the monitor showed -
/// rather than uploaded again: the layer pool keeps what it uploaded until
/// its budget is spent.
#[test]
fn a_frame_drawn_before_is_not_uploaded_again() {
    let Some(mut gpu) = gpu() else { return };
    let frames: Vec<Arc<Frame>> = (0..10u8)
        .map(|shade| Arc::new(solid(64, 36, [shade * 20, 40, 90, 255])))
        .collect();
    let draw = |gpu: &mut WgpuCompositor, frame: &Arc<Frame>| {
        let plan = FramePlan {
            time: concat_core::time::Rational::new(0, 1),
            width: 64,
            height: 36,
            canvas: [0, 0, 0, 255],
            layers: vec![PlannedLayer::picture(detached_clip(), Arc::clone(frame))],
            treatments: Vec::new(),
            output: concat_core::frame::Signal::Sdr,
        };
        gpu.render_texture(&plan).expect("draws");
    };
    for frame in &frames {
        draw(&mut gpu, frame);
    }
    let first_pass = gpu.uploads;
    assert!(first_pass >= 10, "each new frame is uploaded once");
    for frame in frames.iter().rev() {
        draw(&mut gpu, frame);
    }
    assert_eq!(gpu.uploads, first_pass, "the way back is all cache hits");
}

/// The pool keeps what it uploaded only up to its limits: a long run of
/// distinct frames - here more small ones than the texture cap - leaves it
/// holding no more than the cap and the byte budget allow.
/// The pool costs system memory unless the card has its own, and its
/// budget says so.
#[test]
fn the_pool_budget_follows_what_the_textures_cost() {
    const MB: u64 = 1024 * 1024;
    let discrete = pool_budget_for(wgpu::DeviceType::DiscreteGpu, None);
    let integrated = pool_budget_for(wgpu::DeviceType::IntegratedGpu, None);
    let software = pool_budget_for(wgpu::DeviceType::Cpu, None);
    assert_eq!(discrete, 512 * MB);
    assert!(discrete > integrated && integrated > software);
    // A card of its own gives the pool a fifth of its budget, 512 MB at
    // most: #873's 2 GB card (1.63 GB budget) a third of what it had, an
    // 8 GB card the same 512 MB, and a tiny one no less than the floor.
    let small = pool_budget_for(wgpu::DeviceType::DiscreteGpu, Some(1669 * MB));
    assert_eq!(small, 1669 * MB / 5);
    let large = pool_budget_for(wgpu::DeviceType::DiscreteGpu, Some(7400 * MB));
    assert_eq!(large, 512 * MB);
    let tiny = pool_budget_for(wgpu::DeviceType::DiscreteGpu, Some(100 * MB));
    assert_eq!(tiny, POOL_FLOOR);
    // Integrated graphics too, 256 MB at most: #1104's Intel chip in a
    // 4 GB machine, and one in a machine with memory to spare.
    let shared = pool_budget_for(wgpu::DeviceType::IntegratedGpu, Some(609 * MB));
    assert_eq!(shared, 609 * MB / 5);
    let roomy = pool_budget_for(wgpu::DeviceType::IntegratedGpu, Some(8000 * MB));
    assert_eq!(roomy, integrated);
}

/// A device of the process that runs out of memory halves the layer pool
/// at the next composite, and the pool lets go of what is over it.
#[test]
fn running_out_of_memory_halves_the_pool() {
    let Some(mut gpu) = gpu() else { return };
    let before = gpu.pool_budget();
    crate::memory::ran_out(
        &std::sync::atomic::AtomicBool::new(true),
        "a test's device",
        || unreachable!("said already"),
    );
    let plan = FramePlan {
        time: concat_core::time::Rational::new(0, 1),
        width: 4,
        height: 4,
        canvas: [0, 0, 0, 255],
        layers: vec![PlannedLayer::picture(
            detached_clip(),
            Arc::new(solid(4, 4, [1, 2, 3, 255])),
        )],
        treatments: Vec::new(),
        output: concat_core::frame::Signal::Sdr,
    };
    gpu.render_texture(&plan).expect("draws");
    assert!(gpu.pool_budget() <= (before / 2).max(POOL_FLOOR));
    assert!(gpu.pool_bytes <= gpu.pool_budget());
}

#[test]
fn the_pool_stays_within_its_limits() {
    let Some(mut gpu) = gpu() else { return };
    for index in 0..(POOL_TEXTURES as u32 + 76) {
        let frame = Arc::new(solid(4, 4, [(index % 251) as u8, 7, 9, 255]));
        let plan = FramePlan {
            time: concat_core::time::Rational::new(0, 1),
            width: 4,
            height: 4,
            canvas: [0, 0, 0, 255],
            layers: vec![PlannedLayer::picture(detached_clip(), frame)],
            treatments: Vec::new(),
            output: concat_core::frame::Signal::Sdr,
        };
        gpu.render_texture(&plan).expect("draws");
    }
    assert!(
        gpu.pool_textures <= POOL_TEXTURES,
        "{} textures",
        gpu.pool_textures
    );
    assert!(gpu.pool_bytes <= gpu.pool_budget);
    // Shrunk when playback stops: down to the share asked for, oldest
    // first, and back to nothing on zero.
    gpu.shrink_pool(0.25);
    assert!(gpu.pool_bytes <= gpu.pool_budget / 4);
    gpu.shrink_pool(0.0);
    assert_eq!((gpu.pool_bytes, gpu.pool_textures), (0, 0));
    let counted: usize = gpu.pool.values().map(Vec::len).sum();
    assert_eq!(counted, gpu.pool_textures, "the count is the pool's");
}

/// A stack of passes takes turns between two textures and still applies
/// every pass in order: invert, turn the channels, invert again is the
/// turn alone, and five inverts are one. The stack claims two textures of
/// the layer's size whatever its length, beside the frame it reads and
/// the canvas.
#[test]
fn a_stack_of_passes_takes_turns_between_two_textures() {
    let Some(mut gpu) = gpu() else { return };
    const TURN: &str = "fn effect(uv: vec2<f32>) -> vec4<f32> { let c = sample(uv); return vec4<f32>(c.g, c.b, c.r, c.a); }";
    let invert = || package("concat.invert", INVERT, "", &[], 1.0);
    let turn = || package("concat.turn", TURN, "", &[], 1.0);
    let colour = [200, 90, 30, 255];
    let stacked = |effects: Vec<ShaderPass>| {
        let mut picture = layer(solid(8, 8, colour));
        picture.effects = effects;
        plan(8, 8, vec![picture])
    };

    let out = gpu.render(&stacked(vec![invert(), turn(), invert()]));
    let got = &out.pixels()[..3];
    assert!(
        got.iter()
            .zip([90, 30, 200])
            .all(|(got, want)| got.abs_diff(want) <= 1),
        "invert, turn, invert gave {got:?}"
    );
    // The frame, the two turns, and the canvas the frame is drawn on in
    // the working format before it is resolved.
    let after_three = gpu.pool[&(8, 8)].len();
    assert!(after_three <= 4, "{after_three} textures for three passes");

    let out = gpu.render(&stacked((0..5).map(|_| invert()).collect()));
    let got = &out.pixels()[..3];
    assert!(
        got.iter()
            .zip([55, 165, 225])
            .all(|(got, want)| got.abs_diff(want) <= 1),
        "five inverts gave {got:?}"
    );
    // One more: the new frame, the first still cached; the turns are reused.
    let after_five = gpu.pool[&(8, 8)].len();
    assert!(
        after_five <= after_three + 1,
        "{after_five} textures after five passes, {after_three} after three"
    );
}

/// The LUTs kept on the device are bounded: a run of more distinct looks
/// than the cache holds leaves it at its cap, the one just drawn among
/// them.
#[test]
fn the_lut_cache_keeps_the_recent_looks_only() {
    let Some(mut gpu) = gpu() else { return };
    let body = "fn effect(uv: vec2<f32>) -> vec4<f32> { let c = sample(uv); return vec4<f32>(lut(c.rgb), c.a); }";
    let mut last = 0;
    for index in 0..(LUT_CACHE as u32 + 8) {
        let shade = index as f32 / 64.0;
        let table = Arc::new(Lut::from_rgb(2, &[shade, 0.5, 0.25].repeat(8)).expect("a table"));
        last = table.id;
        let mut looked = layer(solid(4, 4, [255, 0, 0, 255]));
        let mut pass = package("test.table", body, "", &[], 1.0);
        pass.lut = Some(table);
        looked.effects = vec![pass];
        gpu.render(&plan(4, 4, vec![looked]));
    }
    assert!(
        gpu.luts.len() <= LUT_CACHE,
        "{} looks cached",
        gpu.luts.len()
    );
    assert!(gpu.luts.contains_key(&last), "the look just drawn is kept");
    assert_eq!(gpu.luts.len(), gpu.luts_drawn.len());
}

/// The stack is drawn in half floats, so a pass that darkens a picture to
/// a tenth and one that brings it back up leave it as it was: in eight
/// bits the tenth rounds to a whole level and the way back multiplies the
/// rounding by ten.
#[test]
fn a_stack_keeps_its_precision_between_passes() {
    let Some(mut gpu) = gpu() else { return };
    const DOWN: &str = "fn effect(uv: vec2<f32>) -> vec4<f32> { let c = sample(uv); return vec4<f32>(c.rgb * 0.1, c.a); }";
    const UP: &str = "fn effect(uv: vec2<f32>) -> vec4<f32> { let c = sample(uv); return vec4<f32>(c.rgb * 10.0, c.a); }";
    let mut picture = layer(solid(8, 8, [203, 157, 97, 255]));
    picture.effects = vec![
        package("test.down", DOWN, "", &[], 1.0),
        package("test.up", UP, "", &[], 1.0),
    ];
    let out = gpu.render(&plan(8, 8, vec![picture]));
    let got = &out.pixels()[..3];
    assert!(
        got.iter()
            .zip([203, 157, 97])
            .all(|(got, want)| got.abs_diff(want) <= 1),
        "down and up again gave {got:?}"
    );
}

/// A deep frame of `level` a channel, sixteen bits, in `signal`.
fn deep(width: u32, height: u32, level: f32, signal: concat_core::frame::Signal) -> Frame {
    let value = (level.clamp(0.0, 1.0) * 65535.0).round() as u16;
    let pixel: Vec<u8> = [value, value, value, u16::MAX]
        .iter()
        .flat_map(|channel| channel.to_le_bytes())
        .collect();
    Frame::from_rgba64(
        width,
        height,
        pixel.repeat((width * height) as usize),
        signal,
    )
    .expect("a deep frame")
}

/// An HDR clip is converted into the working space on the GPU as it
/// uploads, and conformed to the SDR timeline there: HLG's reference white
/// (75 % of the signal, 203 nits) lands a little under SDR white, where
/// BT.2390's roll-off leaves room for the highlights above it, grey still;
/// the master's peak - all of HLG's signal, or 1000 nits of PQ - is SDR
/// white; black is black.
#[test]
fn an_hdr_frame_is_conformed_to_sdr_on_the_way_in() {
    use concat_core::frame::Signal;
    let Some(mut gpu) = gpu() else { return };
    let mut drawn = |frame: Frame| {
        let out = gpu.render(&plan(4, 4, vec![layer(frame)]));
        let p = out.pixel(1, 1).expect("in the frame");
        [p[0], p[1], p[2]]
    };
    let white = drawn(deep(4, 4, 0.75, Signal::Hlg));
    assert!(
        white.iter().all(|channel| (205..=245).contains(channel))
            && white[0].abs_diff(white[1]) <= 2
            && white[1].abs_diff(white[2]) <= 2,
        "HLG reference white came out {white:?}"
    );
    let peak = drawn(deep(4, 4, 1.0, Signal::Hlg));
    assert!(
        peak.iter().all(|channel| *channel >= 252),
        "HLG peak came out {peak:?}"
    );
    let black = drawn(deep(4, 4, 0.0, Signal::Hlg));
    assert!(
        black.iter().all(|channel| *channel <= 2),
        "HLG black came out {black:?}"
    );
    // 1000 nits in PQ is 0.7518 of the signal.
    let pq_peak = drawn(deep(4, 4, 0.7518, Signal::Pq));
    assert!(
        pq_peak.iter().all(|channel| *channel >= 250),
        "PQ 1000 nits came out {pq_peak:?}"
    );
}

/// `plan` drawn into the working space and read back as it stands there,
/// before the resolve: light, 1.0 SDR white, nothing clipped.
fn working(gpu: &mut WgpuCompositor, plan: &FramePlan) -> Vec<[f32; 4]> {
    let (draws, vertices) = gpu.prepare(plan);
    gpu.write_vertices(&vertices);
    let (canvas, texture, view) = gpu.canvas(plan.width, plan.height);
    let encoder = gpu.encode(&view, &texture, &draws, wgpu::Color::BLACK);
    gpu.queue.submit([encoder.finish()]);
    let out = read_floats(gpu, (plan.width, plan.height), canvas);
    gpu.retire();
    out
}

/// On an HDR timeline an HDR clip keeps its light above white: HLG's peak
/// is 1000 nits, 4.93 times SDR white, and its reference white SDR white
/// itself - where on an SDR timeline the peak is conformed down to white.
/// The same frame drawn for both is two pictures, kept apart. For the SDR
/// screen the resolve rolls the HDR timeline off with the maths the SDR
/// timeline's upload uses, so a lone clip looks the same on either; an SDR
/// clip's white goes a little under white there, leaving room above it.
#[test]
fn an_hdr_timeline_keeps_the_light_above_white() {
    use concat_core::frame::Signal;
    let Some(mut gpu) = gpu() else { return };
    let peak = deep(4, 4, 1.0, Signal::Hlg);
    let hdr = |layers| FramePlan {
        output: Signal::Hlg,
        ..plan(4, 4, layers)
    };
    let level = |pixels: Vec<[f32; 4]>| pixels[5];
    let sdr_light = level(working(&mut gpu, &plan(4, 4, vec![layer(peak.clone())])));
    assert!(
        (sdr_light[1] - 1.0).abs() < 0.01,
        "conformed: {sdr_light:?}"
    );
    let hdr_light = level(working(&mut gpu, &hdr(vec![layer(peak.clone())])));
    assert!(
        hdr_light[..3]
            .iter()
            .all(|channel| (channel - 1000.0 / 203.0).abs() < 0.05),
        "kept: {hdr_light:?}"
    );
    let white = level(working(
        &mut gpu,
        &hdr(vec![layer(deep(4, 4, 0.75, Signal::Hlg))]),
    ));
    assert!(
        (white[1] - 1.0).abs() < 0.01,
        "HLG reference white: {white:?}"
    );

    let shown = |gpu: &mut WgpuCompositor, plan: &FramePlan| {
        let out = gpu.render(plan);
        let p = out.pixel(1, 1).expect("in the frame");
        [p[0], p[1], p[2]]
    };
    for signal_level in [0.75, 1.0, 0.5] {
        let frame = deep(4, 4, signal_level, Signal::Hlg);
        let on_sdr = shown(&mut gpu, &plan(4, 4, vec![layer(frame.clone())]));
        let on_hdr = shown(&mut gpu, &hdr(vec![layer(frame)]));
        assert!(
            on_sdr.iter().zip(on_hdr).all(|(a, b)| a.abs_diff(b) <= 1),
            "HLG {signal_level}: {on_sdr:?} on SDR, {on_hdr:?} on HDR"
        );
    }
    let sdr_white = shown(
        &mut gpu,
        &hdr(vec![layer(solid(4, 4, [255, 255, 255, 255]))]),
    );
    assert!(
        sdr_white
            .iter()
            .all(|channel| (225..=240).contains(channel)),
        "SDR white on an HDR timeline: {sdr_white:?}"
    );
}

/// Delivered for an HDR file, an HDR timeline's frame comes back as the
/// signal it was made from: an HLG clip's levels through the working space
/// and out again, SDR white at HLG's reference white (75 %, 203 nits), and
/// the same for PQ, whose 203 nits are 58 % of its signal. Sixteen bits a
/// channel, opaque; an SDR timeline's frames stay eight-bit SDR.
#[test]
fn an_hdr_timeline_is_delivered_as_its_signal() {
    use concat_core::frame::{Depth, Signal};
    let Some(mut gpu) = gpu() else { return };
    gpu.deliver_hdr(true);
    let level = |frame: &Frame| {
        assert_eq!(frame.depth(), Depth::Sixteen);
        let at = (4 + 1) * 8;
        let channel = |offset: usize| {
            f64::from(u16::from_le_bytes([
                frame.pixels()[at + offset],
                frame.pixels()[at + offset + 1],
            ])) / 65_535.0
        };
        assert_eq!(channel(6), 1.0, "opaque");
        [channel(0), channel(2), channel(4)]
    };
    for signal in [Signal::Hlg, Signal::Pq] {
        let delivered = |gpu: &mut WgpuCompositor, frame: Frame| {
            gpu.render(&FramePlan {
                output: signal,
                ..plan(4, 4, vec![layer(frame)])
            })
        };
        for going in [0.25, 0.5, 0.75, 0.9] {
            let out = delivered(&mut gpu, deep(4, 4, going as f32, signal));
            assert_eq!(out.signal(), signal);
            let got = level(&out);
            assert!(
                got.iter().all(|channel| (channel - going).abs() < 0.003),
                "{signal:?} {going} came back {got:?}"
            );
        }
        let white = level(&delivered(&mut gpu, solid(4, 4, [255, 255, 255, 255])));
        let want = if signal == Signal::Hlg { 0.75 } else { 0.5807 };
        assert!(
            white.iter().all(|channel| (channel - want).abs() < 0.003),
            "{signal:?}: SDR white came out {white:?}"
        );
    }
    let sdr = gpu.render(&plan(4, 4, vec![layer(solid(4, 4, [255, 255, 255, 255]))]));
    assert_eq!(sdr.depth(), Depth::Eight, "an SDR timeline stays SDR");
}

/// A ten-bit SDR export is fed sixteen bits a channel, SDR as it is: a
/// level between two of eight bits' steps comes back between them, where
/// an eight-bit frame would round it onto one - the banding a ten-bit file
/// is asked for to be rid of. Eight-bit footage comes back as it went in,
/// white is the top of the range, and the frames say SDR.
#[test]
fn a_ten_bit_sdr_export_is_delivered_in_sixteen_bits() {
    use concat_core::frame::{Depth, Signal};
    let Some(mut gpu) = gpu() else { return };
    gpu.deliver_deep_sdr(true);
    let level = |frame: &Frame| {
        assert_eq!(frame.depth(), Depth::Sixteen);
        assert_eq!(frame.signal(), Signal::Sdr);
        let at = (4 + 1) * 8;
        let channel = |offset: usize| {
            f64::from(u16::from_le_bytes([
                frame.pixels()[at + offset],
                frame.pixels()[at + offset + 1],
            ])) / 65_535.0
        };
        assert_eq!(channel(6), 1.0, "opaque");
        [channel(0), channel(2), channel(4)]
    };
    // Half an eight-bit step past 100 of 255: no eight-bit level.
    let between = (100.5 / 255.0) as f32;
    let got = level(&gpu.render(&plan(4, 4, vec![layer(deep(4, 4, between, Signal::Sdr))])));
    assert!(
        got.iter()
            .all(|channel| (channel - f64::from(between)).abs() < 0.0005),
        "a level between eight bits' steps came back {got:?}, not {between}"
    );
    let grey = level(&gpu.render(&plan(4, 4, vec![layer(solid(4, 4, [100, 100, 100, 255]))])));
    assert!(
        grey.iter()
            .all(|channel| (channel - 100.0 / 255.0).abs() < 0.0005),
        "eight-bit grey came back {grey:?}"
    );
    let white = level(&gpu.render(&plan(4, 4, vec![layer(solid(4, 4, [255, 255, 255, 255]))])));
    assert_eq!(white, [1.0, 1.0, 1.0], "white is the top of the range");
    gpu.deliver_deep_sdr(false);
    let eight = gpu.render(&plan(4, 4, vec![layer(solid(4, 4, [255, 255, 255, 255]))]));
    assert_eq!(
        eight.depth(),
        Depth::Eight,
        "an eight-bit export stays eight bits"
    );
}

/// A pass of a format 2 package - the scene-linear contract - with `body`
/// as its shader and no knobs, at `intensity`.
fn scene_linear(id: &str, body: &str, intensity: f32) -> ShaderPass {
    let manifest = concat_effects::Manifest::parse(&format!(
        "format = 2\n[effect]\nid = \"{id}\"\nname = \"Test\"\nkind = \"effect\"\n[wgsl]\nentry = \"effect.wgsl\"\n"
    ))
    .expect("a manifest");
    let shader = concat_effects::Shader::compile(&manifest, body).expect("compiles");
    shader.pass(&BTreeMap::new(), &manifest.params, intensity, None, None)
}

/// Within `tolerance` of `want` a channel, relative, for the colour and
/// alpha alike.
fn near(got: [f32; 4], want: [f32; 4], tolerance: f32) -> bool {
    got.iter()
        .zip(want)
        .all(|(got, want)| (got - want).abs() <= tolerance * want.abs().max(0.01))
}

/// Every built-in package's probes: a picture of one working-space colour
/// through its shader comes out as the probe pins, in floats.
#[test]
fn every_package_probe_holds() {
    let Some(mut gpu) = heavy_gpu() else { return };
    let mut failures = Vec::new();
    let mut probed = 0;
    for package in concat_effects::Catalogue::builtin().packages() {
        for (n, probe) in package.probes.iter().enumerate() {
            let got = match (package.probe_pass(probe), package.probe_transition(probe)) {
                (Some(pass), _) => gpu.probe(&[pass], probe.input, 8, 0.0),
                (None, Some(cut)) => {
                    gpu.probe_transition(&cut, probe.input, probe.to.unwrap_or_default(), 8, 0.0)
                }
                (None, None) => panic!("{}: a probe with no shader", package.id()),
            }
            .expect("reads back");
            probed += 1;
            if let Err(error) = probe.check(got) {
                failures.push(format!("{}: {}\n  {error}", package.id(), probe.label(n)));
            }
        }
    }
    eprintln!("{probed} probes");
    assert!(probed > 0, "no package has a probe");
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
}

/// The prelude's hue turn leaves a colour as it was when it turns it by
/// nothing - the identity every HSL band rests on.
#[test]
fn a_hue_turn_of_nothing_is_the_colour_it_was() {
    let Some(mut gpu) = gpu() else { return };
    const TURN: &str = "fn effect(uv: vec2<f32>) -> vec4<f32> { let c = sample(uv); return vec4<f32>(hue_rotate(c.rgb, 0.0), c.a); }";
    let pass = package("test.turn", TURN, "", &[], 1.0);
    for colour in [
        [0.8, 0.05, 0.05, 1.0],
        [0.05, 0.6, 0.1, 1.0],
        [0.1, 0.2, 0.9, 1.0],
    ] {
        let got = gpu
            .probe(std::slice::from_ref(&pass), colour, 8, 0.0)
            .expect("reads back");
        // Half floats through the display encoding and back: a hundredth
        // of a channel, where the turn that was wrong moved one by 0.09.
        assert!(near(got, colour, 0.01), "{colour:?} came back {got:?}");
    }
}

/// Halation's glow is not held at white: a brighter highlight lights the
/// picture around it more.
#[test]
fn halation_glows_brighter_from_light_past_white() {
    let Some(mut gpu) = gpu() else { return };
    const GLOW: &str = "fn effect(uv: vec2<f32>) -> vec4<f32> { let c = sample(uv); return vec4<f32>(halation(uv, vec3<f32>(0.0), 0.5, 4.0, vec3<f32>(1.0), 1.0), c.a); }";
    let pass = package("test.glow", GLOW, "", &[], 1.0);
    let white = gpu
        .probe(std::slice::from_ref(&pass), [1.0, 1.0, 1.0, 1.0], 8, 0.0)
        .expect("reads back");
    let past = gpu
        .probe(&[pass], [4.0, 4.0, 4.0, 1.0], 8, 0.0)
        .expect("reads back");
    assert!(
        past[0] > white[0] * 1.5,
        "white glows {white:?}, four times white {past:?}"
    );
}

/// A format 2 stack hands its light on unclipped: four times the light and
/// a quarter of it again is the picture it was, a highlight far above
/// white in between.
#[test]
fn a_scene_linear_stack_keeps_the_light_above_white() {
    let Some(mut gpu) = gpu() else { return };
    const UP: &str = "fn effect(uv: vec2<f32>) -> vec4<f32> { let c = sample(uv); return vec4<f32>(c.rgb * 4.0, c.a); }";
    const DOWN: &str = "fn effect(uv: vec2<f32>) -> vec4<f32> { let c = sample(uv); return vec4<f32>(c.rgb * 0.25, c.a); }";
    let colour = [0.7, 0.35, 0.1, 1.0];
    let linear = [
        scene_linear("test.up", UP, 1.0),
        scene_linear("test.down", DOWN, 1.0),
    ];
    let between = gpu.probe(&linear[..1], colour, 8, 0.0).expect("reads back");
    assert!(near(between, [2.8, 1.4, 0.4, 1.0], 0.004), "{between:?}");
    let got = gpu.probe(&linear, colour, 8, 0.0).expect("reads back");
    assert!(near(got, colour, 0.004), "there and back gave {got:?}");
}

/// `to_log` puts middle grey, SDR white and black where ACEScct does, and
/// `from_log` brings any level back - a highlight, the toe, a negative
/// channel - as it went in.
#[test]
fn the_log_space_goes_there_and_back() {
    let Some(mut gpu) = gpu() else { return };
    let to_log = scene_linear(
        "test.log",
        "fn effect(uv: vec2<f32>) -> vec4<f32> { let c = sample(uv); return vec4<f32>(to_log(c.rgb), c.a); }",
        1.0,
    );
    let got = gpu
        .probe(std::slice::from_ref(&to_log), [0.18, 1.0, 0.0, 1.0], 4, 0.0)
        .expect("reads back");
    assert!(near(got, [0.4136, 0.5548, 0.0729, 1.0], 0.002), "{got:?}");

    let round = scene_linear(
        "test.round",
        "fn effect(uv: vec2<f32>) -> vec4<f32> { let c = sample(uv); return vec4<f32>(from_log(to_log(c.rgb)), c.a); }",
        1.0,
    );
    for colour in [[6.0, 0.18, -0.02, 1.0], [0.001, 0.0, 1.0, 1.0]] {
        let got = gpu
            .probe(std::slice::from_ref(&round), colour, 4, 0.0)
            .expect("reads back");
        assert!(near(got, colour, 0.004), "{colour:?} came back {got:?}");
    }
}

/// A format 2 pass is mixed over the untouched layer in light: a quarter
/// of the way from 0.2 to white is 0.4.
#[test]
fn a_scene_linear_pass_mixes_by_intensity_in_light() {
    let Some(mut gpu) = gpu() else { return };
    let white = scene_linear(
        "test.white",
        "fn effect(uv: vec2<f32>) -> vec4<f32> { return vec4<f32>(1.0, 1.0, 1.0, sample(uv).a); }",
        0.25,
    );
    let got = gpu
        .probe(&[white], [0.2, 0.2, 0.2, 1.0], 4, 0.0)
        .expect("reads back");
    assert!(near(got, [0.4, 0.4, 0.4, 1.0], 0.004), "{got:?}");
}

/// No look clips: a highlight four times SDR white comes out of every
/// built-in look drawn in the display space brighter than white does, as
/// light that went in brighter should.
#[test]
fn every_look_carries_a_highlight_past_white() {
    let Some(mut gpu) = gpu() else { return };
    let luma = |c: [f32; 4]| 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
    let mut clipped = Vec::new();
    for package in concat_effects::Catalogue::builtin().packages() {
        let display = package
            .manifest
            .wgsl
            .as_ref()
            .is_some_and(|wgsl| wgsl.space == concat_effects::Space::Display);
        if !display {
            continue;
        }
        let pass = package.trial_pass().expect("a shader");
        let white = gpu
            .probe(std::slice::from_ref(&pass), [1.0, 1.0, 1.0, 1.0], 8, 0.0)
            .expect("reads back");
        let bright = gpu
            .probe(&[pass], [4.0, 4.0, 4.0, 1.0], 8, 0.0)
            .expect("reads back");
        if luma(bright) <= luma(white) * 1.5 {
            clipped.push(format!(
                "{}: white {white:?}, 4x white {bright:?}",
                package.id()
            ));
        }
    }
    assert!(clipped.is_empty(), "\n{}", clipped.join("\n"));
}

/// `pixels`, straight RGBA in the working space and row by row, written
/// into a pooled texture `width` by `height` as half floats: a picture
/// with the light past white and the alpha an eight-bit frame cannot hold.
fn written(gpu: &mut WgpuCompositor, (width, height): (u32, u32), pixels: &[[f32; 4]]) -> usize {
    let index = gpu.claim(width, height);
    let texels: Vec<u8> = pixels
        .iter()
        .flatten()
        .flat_map(|channel| half::f16::from_f32(*channel).to_le_bytes())
        .collect();
    gpu.queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &gpu.pool[&(width, height)][index].texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        &texels,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(width * WORK_BYTES as u32),
            rows_per_image: Some(height),
        },
        wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
    index
}

/// The pooled texture at `index`, `width` by `height`, read back whole in
/// the half floats it holds.
fn read_floats(gpu: &WgpuCompositor, (width, height): (u32, u32), index: usize) -> Vec<[f32; 4]> {
    let row = width as usize * WORK_BYTES as usize;
    let padded = row.div_ceil(ROW_ALIGN) * ROW_ALIGN;
    let buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("test float readback"),
        size: (padded * height as usize) as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = gpu
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    encoder.copy_texture_to_buffer(
        gpu.pool[&(width, height)][index].texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded as u32),
                rows_per_image: Some(height),
            },
        },
        wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
    gpu.queue.submit([encoder.finish()]);
    let slice = buffer.slice(..);
    slice.map_async(wgpu::MapMode::Read, |_| {});
    gpu.device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("the device answers");
    let data = slice.get_mapped_range().expect("mapped");
    (0..height as usize)
        .flat_map(|y| data[y * padded..y * padded + row].chunks_exact(8))
        .map(|texel| {
            let channel = |at: usize| half::f16::from_le_bytes([texel[at], texel[at + 1]]).to_f32();
            [channel(0), channel(2), channel(4), channel(6)]
        })
        .collect()
}

/// `passes` over `picture`, `size` pixels, as a layer's effects run: the
/// last picture drawn, read back in floats.
fn treated(
    gpu: &mut WgpuCompositor,
    size: (u32, u32),
    picture: &[[f32; 4]],
    passes: &[ShaderPass],
) -> Vec<[f32; 4]> {
    gpu.used.values_mut().for_each(|used| *used = 0);
    gpu.composites += 1;
    let source = written(gpu, size, picture);
    let drawn = gpu.run_passes(size.0, size.1, source, passes, 0.0, 0.0);
    let out = read_floats(gpu, size, drawn);
    gpu.retire();
    out
}

/// A pass of a format 2 package drawn in several passes: `body` as its
/// shader, `passes` its `[[wgsl.pass]]` tables, `params` its knobs, at
/// `intensity`.
fn in_passes(body: &str, passes: &str, params: &str, intensity: f32) -> ShaderPass {
    let manifest = concat_effects::Manifest::parse(&format!(
        "format = 2\n[effect]\nid = \"test.passes\"\nname = \"Test\"\nkind = \"effect\"\n{params}\n[wgsl]\nentry = \"effect.wgsl\"\n{passes}"
    ))
    .expect("a manifest");
    let shader = concat_effects::Shader::compile(&manifest, body).expect("compiles");
    shader.pass(&BTreeMap::new(), &manifest.params, intensity, None, None)
}

/// The picture `picture`, `size` pixels, blurred by a Gaussian of `sigma`
/// pixels summed directly over both axes at `(x, y)`, out to five sigmas,
/// the edge clamped as the GPU's sampler clamps it: premultiplied colour,
/// then alpha, in doubles.
fn gaussian_at(
    picture: &[[f32; 4]],
    (width, height): (u32, u32),
    (x, y): (i64, i64),
    sigma: f64,
) -> [f64; 4] {
    let reach = (5.0 * sigma).ceil() as i64;
    let (mut sum, mut total) = ([0.0f64; 4], 0.0f64);
    for dy in -reach..=reach {
        let row = (y + dy).clamp(0, i64::from(height) - 1);
        for dx in -reach..=reach {
            let column = (x + dx).clamp(0, i64::from(width) - 1);
            let weight = (-((dx * dx + dy * dy) as f64) / (2.0 * sigma * sigma)).exp();
            let [r, g, b, a] = picture[(row * i64::from(width) + column) as usize].map(f64::from);
            for (into, value) in sum.iter_mut().zip([r * a, g * a, b * a, a]) {
                *into += weight * value;
            }
            total += weight;
        }
    }
    sum.map(|value| value / total)
}

/// A picture `size` pixels with everything a blur can get wrong in it: a
/// gradient, a checkerboard, dots of light `peak` times white, a hard edge
/// past white, a half-transparent strip down the left, and a transparent
/// band whose colour must not bleed into anything.
fn busy(size: (u32, u32), peak: f32) -> Vec<[f32; 4]> {
    (0..size.1)
        .flat_map(|y| (0..size.0).map(move |x| (x, y)))
        .map(|(x, y)| {
            let checker = if (x / 6 + y / 6) % 2 == 0 { 0.1 } else { 0.6 };
            let mut rgb = [
                0.02 + 0.9 * x as f32 / size.0 as f32,
                checker,
                0.05 + 0.5 * y as f32 / size.1 as f32,
            ];
            if x >= 150 {
                rgb = [1.5, 0.05, 0.05];
            }
            if x % 40 / 2 == 10 && y % 30 / 2 == 7 {
                rgb = [peak; 3];
            }
            match y {
                80..90 => [5.0, 5.0, 5.0, 0.0],
                _ if x < 20 => [rgb[0], rgb[1], rgb[2], 0.5],
                _ => [rgb[0], rgb[1], rgb[2], 1.0],
            }
        })
        .collect()
}

/// `picture`, `size` pixels, at `(x, y)` in pixels - a pixel's centre at
/// its whole number - read between its pixels as `sample_premultiplied`
/// reads it: the four about it premultiplied and mixed bilinearly, the edge
/// clamped as the GPU's sampler clamps it; in doubles.
fn premultiplied_at(
    picture: &[[f32; 4]],
    (width, height): (u32, u32),
    (x, y): (f64, f64),
) -> [f64; 4] {
    let x = x.clamp(0.0, f64::from(width - 1));
    let y = y.clamp(0.0, f64::from(height - 1));
    let (left, top) = (x.floor(), y.floor());
    let (fx, fy) = (x - left, y - top);
    let mut mixed = [0.0f64; 4];
    for (down, wy) in [(0, 1.0 - fy), (1, fy)] {
        for (across, wx) in [(0, 1.0 - fx), (1, fx)] {
            let column = (left as i64 + across).min(i64::from(width) - 1);
            let row = (top as i64 + down).min(i64::from(height) - 1);
            let [r, g, b, a] = picture[(row * i64::from(width) + column) as usize].map(f64::from);
            for (into, value) in mixed.iter_mut().zip([r * a, g * a, b * a, a]) {
                *into += wx * wy * value;
            }
        }
    }
    mixed
}

/// How far `got` is from `want` at a grid of pixels - every `stride`th of
/// each row and column, and the last, where `want` has an answer -
/// premultiplied: the worst, where, and the root mean square.
fn measured(
    got: &[[f32; 4]],
    (width, height): (u32, u32),
    stride: usize,
    want: impl Fn(i64, i64) -> Option<[f64; 4]>,
) -> (f64, (i64, i64), f64) {
    let along = |length: u32| {
        (0..i64::from(length))
            .step_by(stride)
            .chain([i64::from(length) - 1])
            .collect::<Vec<_>>()
    };
    let (mut worst, mut at, mut squares, mut count) = (0.0f64, (0, 0), 0.0f64, 0);
    for &y in &along(height) {
        for &x in &along(width) {
            let Some(want) = want(x, y) else { continue };
            let [r, g, b, a] = got[(y * i64::from(width) + x) as usize].map(f64::from);
            for (got, want) in [r * a, g * a, b * a, a].into_iter().zip(want) {
                let error = (got - want).abs();
                squares += error * error;
                count += 1;
                if error > worst {
                    (worst, at) = (error, (x, y));
                }
            }
        }
    }
    (worst, at, (squares / f64::from(count)).sqrt())
}

/// The Gaussian blur - across and then down, at a power of two fewer
/// pixels where its radius is wide, and read back over the layer - is the
/// 2-D Gaussian summed directly, at every radius from its least to its
/// most: over a picture with a gradient, a checkerboard, dots of light six
/// times white, a hard edge past white, a half-transparent strip, and a
/// transparent band whose colour must not bleed into anything.
#[test]
fn the_gaussian_blur_is_a_direct_gaussian() {
    const PEAK: f64 = 6.0;
    let Some(mut gpu) = heavy_gpu() else { return };
    let blur = concat_effects::Catalogue::builtin()
        .get("concat.gaussian-blur")
        .expect("a built-in");
    let size = (192, 108);
    let picture = busy(size, PEAK as f32);
    // Below a radius of six the last pass blurs down `across` itself, and
    // `down` is a sliver nothing reads.
    for (radius, across, down) in [
        (1.0, 1, 64),
        (4.0, 1, 64),
        (10.0, 2, 2),
        (24.0, 8, 8),
        (50.0, 16, 16),
    ] {
        let pass = blur
            .pass(&BTreeMap::from([("radius".to_owned(), radius)]), None)
            .expect("a shader");
        assert_eq!(
            pass.stages
                .iter()
                .map(|stage| stage.shrink)
                .collect::<Vec<_>>(),
            [[across, 1], [down, down]],
            "radius {radius}"
        );
        let got = treated(&mut gpu, size, &picture, &[pass]);
        // Every pixel where the sum is quick, a grid of them - the edges
        // among them - where it is not.
        let stride = (radius / 4.0).max(1.0) as usize;
        let (worst, at, rms) = measured(&got, size, stride, |x, y| {
            Some(gaussian_at(&picture, size, (x, y), radius))
        });
        eprintln!("radius {radius}: worst {worst:.5} at {at:?}, rms {rms:.6}");
        // Half floats, the fetch between two pixels, and the sum cut at
        // three sigmas each leave a trace; together they come to a quarter
        // of a percent of the brightest light at worst.
        assert!(
            worst < 0.0025 * PEAK,
            "radius {radius}: {worst} off at {at:?}"
        );
        assert!(rms < 0.0005 * PEAK, "radius {radius}: rms {rms}");
    }
}

/// A pass's picture is the layer's size divided by its shrink, rounded
/// up, and a later pass measures it through `<target>_texel`.
#[test]
fn a_pass_draws_its_picture_at_its_shrunk_size() {
    let Some(mut gpu) = gpu() else { return };
    let pass = in_passes(
        "fn small(uv: vec2<f32>) -> vec4<f32> { return sample(uv); }\n\
         fn effect(uv: vec2<f32>) -> vec4<f32> { let seen = small_at(uv); return vec4<f32>(1.0 / small_texel(), seen.b, 1.0); }",
        "[[wgsl.pass]]\ntarget = \"small\"\nshrink = [\"4\", \"2\"]\n",
        "",
        1.0,
    );
    for (side, want) in [(8, [2.0, 4.0]), (10, [3.0, 5.0])] {
        let got = gpu
            .probe(std::slice::from_ref(&pass), [0.1, 0.2, 0.3, 1.0], side, 0.0)
            .expect("reads back");
        assert!(
            near(got, [want[0], want[1], 0.3, 1.0], 0.004),
            "{side}: {got:?}"
        );
    }
}

/// A pass's picture holds what its function returned - past white and
/// below zero, nothing clipped or mixed - and only the last pass mixes
/// by intensity: a quarter of the way from 0.2 to the picture, once.
#[test]
fn only_the_last_pass_mixes_by_intensity() {
    let Some(mut gpu) = gpu() else { return };
    let at = |intensity: f32| {
        in_passes(
            "fn light(uv: vec2<f32>) -> vec4<f32> { return vec4<f32>(6.0, -0.5, 1.0, 1.0); }\n\
             fn effect(uv: vec2<f32>) -> vec4<f32> { return light_at(uv); }",
            "[[wgsl.pass]]\ntarget = \"light\"\nshrink = [\"2\", \"2\"]\n",
            "",
            intensity,
        )
    };
    let whole = gpu
        .probe(&[at(1.0)], [0.2, 0.2, 0.2, 1.0], 8, 0.0)
        .expect("reads back");
    assert!(near(whole, [6.0, -0.5, 1.0, 1.0], 0.004), "{whole:?}");
    let quarter = gpu
        .probe(&[at(0.25)], [0.2, 0.2, 0.2, 1.0], 8, 0.0)
        .expect("reads back");
    assert!(near(quarter, [1.65, 0.025, 0.4, 1.0], 0.004), "{quarter:?}");
}

/// A stack of packages drawn in passes hands its pictures from one package
/// to the next: five blurs claim no more textures than two, and draw a
/// flat picture as it was.
#[test]
fn a_stack_of_blurs_shares_its_pictures() {
    let Some(mut gpu) = gpu() else { return };
    let blur = concat_effects::Catalogue::builtin()
        .get("concat.gaussian-blur")
        .expect("a built-in")
        .trial_pass()
        .expect("a shader");
    let colour = [0.3, 2.0, 0.05, 1.0];
    let two = gpu
        .probe(&vec![blur.clone(); 2], colour, 64, 0.0)
        .expect("reads back");
    let after_two = gpu.pool_textures;
    let five = gpu
        .probe(&vec![blur; 5], colour, 64, 0.0)
        .expect("reads back");
    assert_eq!(gpu.pool_textures, after_two, "five blurs claimed more");
    for got in [two, five] {
        assert!(near(got, colour, 0.004), "{got:?}");
    }
    // At the default radius, ten: across at half the width, then down at
    // half of both.
    assert!(gpu.pool.contains_key(&(32, 64)) && gpu.pool.contains_key(&(32, 32)));
}

/// A look made from a table reads it in the space it was made for and
/// carries a level past the table's ends on past them: through the
/// identity, a highlight four times white comes out as it went in, read in
/// the display encoding or in log. And a table's values come through finer
/// than eight bits.
#[test]
fn a_table_is_read_in_its_space_and_carried_past_its_ends() {
    let Some(mut gpu) = gpu() else { return };
    let look = |space: &str, lut: Lut| {
        let manifest = concat_effects::Manifest::parse(&format!(
            "format = 2\n[effect]\nid = \"test.look\"\nname = \"Look\"\nkind = \"filter\"\n\
             [wgsl]\nentry = \"effect.wgsl\"\nspace = \"{space}\"\n"
        ))
        .expect("a manifest");
        concat_effects::Shader::compile(&manifest, concat_effects::looks::SHADER)
            .expect("compiles")
            .pass(&BTreeMap::new(), &[], 1.0, Some(Arc::new(lut)), None)
    };
    for space in ["display", "log"] {
        let identity = look(space, Lut::identity(33));
        for colour in [[4.0, 0.5, 0.02, 1.0], [0.18, 0.18, 0.18, 1.0]] {
            let got = gpu
                .probe(std::slice::from_ref(&identity), colour, 8, 0.0)
                .expect("reads back");
            assert!(
                near(got, colour, 0.01),
                "{space}: {colour:?} came out {got:?}"
            );
        }
    }
    // One colour everywhere, a value eight bits would round to 31/255.
    let flat = Lut::from_rgb(2, &[0.123_456, 0.5, 0.25].repeat(8)).expect("a table");
    let got = gpu
        .probe(&[look("display", flat)], [0.3, 0.3, 0.3, 1.0], 8, 0.0)
        .expect("reads back");
    let want = [0.123_456f32, 0.5, 0.25].map(|level| level.powf(2.4));
    assert!(
        near(got, [want[0], want[1], want[2], 1.0], 0.004),
        "{got:?} against {want:?}"
    );
}

/// The motion blur - a coarse Gaussian along its line, then straight lines
/// drawn between its samples - is the Gaussian of sigma `length` along the
/// line summed directly, over the busy picture: along the rows, down the
/// columns and at a slant, from its shortest streak to its longest.
#[test]
fn a_motion_blur_is_a_gaussian_along_its_line() {
    const PEAK: f64 = 6.0;
    let Some(mut gpu) = gpu() else { return };
    let blur = concat_effects::Catalogue::builtin()
        .get("concat.motion-blur")
        .expect("a built-in");
    let size = (192, 108);
    let picture = busy(size, PEAK as f32);
    for (length, angle) in [
        (2.0, 0.0),
        (5.0, 0.0),
        (18.0, 0.0),
        (60.0, 0.0),
        (18.0, 90.0),
        (12.0, 30.0),
    ] {
        let pass = blur
            .pass(
                &BTreeMap::from([("length".to_owned(), length), ("angle".to_owned(), angle)]),
                None,
            )
            .expect("a shader");
        let got = treated(&mut gpu, size, &picture, &[pass]);
        let (sin, cos) = f64::to_radians(angle).sin_cos();
        let step = (length / 16.0).min(0.25);
        let reach = (5.0 * length / step).ceil() as i64;
        let streak = |x: i64, y: i64| {
            let (mut sum, mut total) = ([0.0f64; 4], 0.0f64);
            for k in -reach..=reach {
                let t = k as f64 * step;
                let weight = (-t * t / (2.0 * length * length)).exp();
                let seen =
                    premultiplied_at(&picture, size, (x as f64 + t * cos, y as f64 - t * sin));
                for (into, value) in sum.iter_mut().zip(seen) {
                    *into += weight * value;
                }
                total += weight;
            }
            sum.map(|value| value / total)
        };
        let (worst, at, rms) = measured(&got, size, 3, |x, y| Some(streak(x, y)));
        eprintln!("length {length} at {angle}°: worst {worst:.5} at {at:?}, rms {rms:.6}");
        assert!(
            worst < 0.01 * PEAK,
            "length {length} at {angle}°: {worst} off at {at:?}"
        );
        assert!(
            rms < 0.0015 * PEAK,
            "length {length} at {angle}°: rms {rms}"
        );
    }
}

/// The zoom blur - three passes of sixteen scales - is the four thousand
/// and ninety-six scales of the picture about its centre summed directly,
/// about the middle and about a corner: to the half float over a ramp,
/// where the passes compose exactly, and over the busy picture as near as
/// passes that read each other between pixels come - they soften a streak
/// across its line by about half a pixel, which shows only where a streak
/// grazes a dot six times white.
#[test]
fn a_zoom_blur_is_its_scales_summed() {
    const PEAK: f64 = 6.0;
    let Some(mut gpu) = gpu() else { return };
    let zoom = concat_effects::Catalogue::builtin()
        .get("concat.zoom-blur")
        .expect("a built-in");
    let size = (192, 108);
    let ramp: Vec<[f32; 4]> = (0..size.1)
        .flat_map(|y| {
            (0..size.0).map(move |x| [x as f32 / size.0 as f32, 0.5, y as f32 / size.1 as f32, 1.0])
        })
        .collect();
    for (picture, worst_of, rms_of) in [
        (ramp, 0.002, 0.0005),
        (busy(size, PEAK as f32), 0.025 * PEAK, 0.002 * PEAK),
    ] {
        for (amount, centre) in [
            (25.0, (50.0, 50.0)),
            (100.0, (50.0, 50.0)),
            (60.0, (10.0, 90.0)),
        ] {
            let pass = zoom
                .pass(
                    &BTreeMap::from([
                        ("amount".to_owned(), amount),
                        ("x".to_owned(), centre.0),
                        ("y".to_owned(), centre.1),
                    ]),
                    None,
                )
                .expect("a shader");
            let got = treated(&mut gpu, size, &picture, &[pass]);
            let span = -(1.0 - f64::min(amount / 100.0, 0.99)).ln();
            let (cx, cy) = (centre.0 / 100.0, centre.1 / 100.0);
            let (width, height) = (f64::from(size.0), f64::from(size.1));
            let (worst, at, rms) = measured(&got, size, 4, |x, y| {
                let (u, v) = ((x as f64 + 0.5) / width, (y as f64 + 0.5) / height);
                let mut sum = [0.0f64; 4];
                for k in 0..4096 {
                    let scale = (-span * f64::from(k) / 4096.0).exp();
                    let (su, sv) = (cx + (u - cx) * scale, cy + (v - cy) * scale);
                    let seen =
                        premultiplied_at(&picture, size, (su * width - 0.5, sv * height - 0.5));
                    for (into, value) in sum.iter_mut().zip(seen) {
                        *into += value / 4096.0;
                    }
                }
                Some(sum)
            });
            eprintln!("zoom {amount} about {centre:?}: worst {worst:.5} at {at:?}, rms {rms:.6}");
            assert!(worst < worst_of, "zoom {amount}: {worst} off at {at:?}");
            assert!(rms < rms_of, "zoom {amount}: rms {rms}");
        }
    }
}

/// The fisheye draws every pixel of the frame from somewhere inside it, at
/// full strength and at any shape of frame - no black holes, as earlier
/// builds drew - and pulls the picture in towards the middle without ever
/// folding it back: a ramp across the frame still climbs from left to
/// right along the middle row, the middle and the corners where they were.
#[test]
fn the_fisheye_fills_the_frame() {
    let Some(mut gpu) = gpu() else { return };
    let fisheye = concat_effects::Catalogue::builtin()
        .get("concat.fisheye")
        .expect("a built-in");
    let pass = fisheye
        .pass(&BTreeMap::from([("strength".to_owned(), 100.0)]), None)
        .expect("a shader");
    for size in [(96, 54), (54, 96), (64, 64)] {
        let flat = vec![[0.3f32, 0.5, 0.7, 1.0]; (size.0 * size.1) as usize];
        let got = treated(&mut gpu, size, &flat, std::slice::from_ref(&pass));
        for (n, pixel) in got.iter().enumerate() {
            assert!(
                near(*pixel, [0.3, 0.5, 0.7, 1.0], 0.004),
                "{size:?}: pixel {n} is {pixel:?}"
            );
        }
        let ramp: Vec<[f32; 4]> = (0..size.1)
            .flat_map(|_| (0..size.0).map(|x| [(x as f32 + 0.5) / size.0 as f32, 0.0, 0.0, 1.0]))
            .collect();
        let got = treated(&mut gpu, size, &ramp, std::slice::from_ref(&pass));
        let row = &got[(size.1 / 2 * size.0) as usize..][..size.0 as usize];
        assert!(
            row.windows(2).all(|pair| pair[1][0] >= pair[0][0]),
            "{size:?}: the middle row folds back"
        );
        let quarter = row[(size.0 / 4) as usize][0];
        assert!(
            quarter > 0.3 && quarter < 0.5,
            "{size:?}: a quarter of the way across reads {quarter}, not pulled towards the middle"
        );
        let corner = got[0][0];
        assert!(
            (corner - ramp[0][0]).abs() < 0.01,
            "{size:?}: the corner moved to {corner}"
        );
    }
}

/// The software-only constructor opens the software adapter and nothing
/// else; a machine without one - a Mac - gets None rather than a GPU.
#[test]
fn the_software_compositor_draws_on_a_software_adapter_or_not_at_all() {
    if let Some(gpu) = WgpuCompositor::software() {
        assert_eq!(gpu.adapter_info().device_type, wgpu::DeviceType::Cpu);
    }
}

/// No wait on the device is without an end: an export whose card stopped
/// answering sat in one for good (#297). Each goes through `wait`, which
/// gives up after `DEVICE_WAIT`.
#[test]
fn no_wait_on_the_device_is_unbounded() {
    let source = include_str!("../gpu.rs");
    assert!(
        !source.contains(concat!("wait_", "indefinitely")),
        "every poll is bounded by DEVICE_WAIT"
    );
    assert!(DEVICE_WAIT >= std::time::Duration::from_secs(10));
    assert!(DEVICE_WAIT <= std::time::Duration::from_secs(60));
}

/// A wait that runs out of its time while another thread takes up the last
/// of the device's work comes back as a wait that ran out. As published,
/// wgpu 30 ended the process there: it read how far the device had got, the
/// other thread emptied the queue, and it took the two for a contradiction.
/// Every wait here is made in short looks (see `wait_for`), and the monitor,
/// the cards and an export share a device, so that was one slow frame from
/// happening at any time (patches/wgpu-core).
#[test]
fn a_wait_that_runs_out_beside_another_thread_does_not_end_the_process() {
    let Some(gpu) = gpu() else { return };
    let (device, queue) = (gpu.device.clone(), gpu.queue.clone());
    let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    // Each both waits too short a time and takes up what is done.
    let others: Vec<_> = (0..4)
        .map(|_| {
            let (device, done) = (device.clone(), std::sync::Arc::clone(&done));
            std::thread::spawn(move || {
                while !done.load(std::sync::atomic::Ordering::Relaxed) {
                    let _ = device.poll(wgpu::PollType::Wait {
                        submission_index: None,
                        timeout: Some(std::time::Duration::ZERO),
                    });
                }
            })
        })
        .collect();
    let buffer = || {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 1 << 12,
            usage: wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    };
    let (from, to) = (buffer(), buffer());
    let began = std::time::Instant::now();
    while began.elapsed() < std::time::Duration::from_secs(3) {
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.copy_buffer_to_buffer(&from, 0, &to, 0, 1 << 12);
        let submission = queue.submit([encoder.finish()]);
        while let Err(error) = device.poll(wgpu::PollType::Wait {
            submission_index: Some(submission.clone()),
            timeout: Some(std::time::Duration::ZERO),
        }) {
            assert!(matches!(error, wgpu::PollError::Timeout), "{error}");
        }
    }
    done.store(true, std::sync::atomic::Ordering::Relaxed);
    for other in others {
        other.join().expect("polled to the end");
    }
}

/// Every wait on the device is made in short looks, by `wait_for`: one
/// long wait holds the device's lock, which presenting the window's frame
/// needs, and a card frame that never finished froze the window with it
/// for thirty seconds at a time (#994).
#[test]
fn no_wait_holds_the_device_for_long() {
    let source = include_str!("../gpu.rs");
    assert_eq!(
        source.matches(concat!("PollType::", "Wait {")).count(),
        1,
        "the one wait is wait_for's"
    );
    assert!(WAIT_SLICE <= std::time::Duration::from_millis(10));
    assert!(OVERDUE < DEVICE_WAIT);
}

/// A frame one compositor never finished gives the device up for every
/// compositor on it: the cards' and an export's are siblings of the
/// monitor's, and each went on waiting thirty seconds a frame on a card
/// that had stopped (#994).
#[test]
fn a_frame_that_never_finished_gives_up_the_device_for_its_siblings() {
    let Some(first) = gpu() else { return };
    let mut second = first.sibling();
    assert!(!second.hung());
    first.mark_hung();
    assert!(first.hung() && second.hung());
    let plan = plan(16, 16, vec![layer(solid(16, 16, [255, 0, 0, 255]))]);
    let frame = second.render(&plan);
    assert!(second.lost(), "the sibling says it is lost");
    assert_eq!(frame.pixel(8, 8), Some([0, 0, 0, 255]));
}

/// Compositors that share a device draw at once, each on its own thread,
/// as an export, the monitor and the effect cards do. A frame's pixels are
/// handed back by whichever thread polls the device next, so one thread
/// could find its own not yet there, and took that for a dead device: the
/// corpus, run as one process, lost its device to it about one run in
/// four. None is lost, and every frame is the one drawn.
#[test]
fn compositors_sharing_a_device_draw_at_once_and_none_is_lost() {
    let Some(first) = gpu() else { return };
    let workers: Vec<_> = (0..6u8)
        .map(|worker| {
            let mut gpu = first.sibling();
            std::thread::spawn(move || {
                let colour = [40 * worker + 15, 255 - 40 * worker, 90, 255];
                let plan = plan(64, 36, vec![layer(solid(64, 36, colour))]);
                for frame in 0..300 {
                    let drawn = gpu.render(&plan);
                    assert!(
                        !gpu.lost(),
                        "worker {worker} lost the device at frame {frame}"
                    );
                    assert_eq!(
                        drawn.pixel(32, 18),
                        Some(colour),
                        "worker {worker}, frame {frame}"
                    );
                }
            })
        })
        .collect();
    for worker in workers {
        worker.join().expect("a worker drew every frame");
    }
    assert!(!first.lost());
}

/// A frame the device refuses part of - here a layer wider than any
/// texture it can make - is a failed frame, not a wrong one handed on:
/// the compositor says it is lost, and the export draws the frame again
/// on another device or stops with the reason.
#[test]
fn a_frame_the_device_refuses_is_a_failed_frame() {
    let Some(mut gpu) = gpu() else { return };
    let past = gpu.device.limits().max_texture_dimension_2d + 16;
    let plan = plan(16, 16, vec![layer(solid(past, 2, [255, 0, 0, 255]))]);
    let frame = gpu.render(&plan);
    assert!(gpu.lost(), "the refused frame is reported");
    assert_eq!(frame.pixel(8, 8), Some([0, 0, 0, 255]));
}

/// The device is asked for no more than its adapter has: an OpenGL ES
/// phone's limits are under WebGPU's defaults, and asking for those opened
/// nothing there (#312). A desktop adapter still gets WebGPU's defaults
/// and its own texture size.
#[test]
fn the_device_asks_for_what_the_adapter_has() {
    let phone = wgpu::Limits {
        max_texture_dimension_2d: 4096,
        ..wgpu::Limits::downlevel_webgl2_defaults()
    };
    let asked = limits_for(&phone);
    assert!(asked.check_limits(&phone), "the phone opens a device");
    assert_eq!(asked.max_texture_dimension_2d, 4096);

    let desktop = wgpu::Limits {
        max_texture_dimension_2d: 16384,
        ..wgpu::Limits::default()
    };
    let asked = limits_for(&desktop);
    assert!(asked.check_limits(&desktop));
    assert!(wgpu::Limits::default().check_limits(&asked));
    assert_eq!(asked.max_texture_dimension_2d, 16384);
}

/// On a device that cannot draw in half floats the eight-bit fallback
/// draws the same picture, to within its rounding: an opaque gradient
/// with a translucent layer blended over it.
#[test]
fn the_eight_bit_working_format_draws_the_same_picture() {
    let Some(mut gpu) = gpu() else { return };
    let mut fallback =
        WgpuCompositor::drawing_in(gpu.device.clone(), gpu.queue.clone(), WORK_FALLBACK);
    let mut top = layer(solid(16, 16, [20, 200, 90, 140]));
    top.transform = Transform {
        offset_x: 0.25,
        ..Transform::default()
    };
    let plan = plan(32, 32, vec![layer(gradient(32, 32)), top]);
    let expected = gpu.render(&plan);
    let actual = fallback.render(&plan);
    assert!(!fallback.lost());
    for (want, got) in expected.pixels().iter().zip(actual.pixels()) {
        assert!(
            (i32::from(*want) - i32::from(*got)).abs() <= 2,
            "half floats {want} vs eight bits {got}"
        );
    }
    assert_eq!(fallback.probe(&[], [0.5; 4], 4, 0.0), None);
}

/// A frame bigger than the device's textures is refused up front, at the
/// document's ceiling or the device's, whichever is lower.
#[test]
fn the_largest_frame_is_what_the_device_holds() {
    let Some(gpu) = gpu() else { return };
    assert_eq!(
        gpu.max_side(),
        concat_core::frame::MAX_SIDE.min(gpu.device.limits().max_texture_dimension_2d)
    );
}

// ── backgrounds ──

/// A wide picture, red on its left half and blue on its right, the way a
/// landscape shot sits in a vertical frame.
fn halves(width: u32, height: u32) -> Frame {
    let mut frame = Frame::transparent(width, height);
    for y in 0..height {
        for x in 0..width {
            let colour = if x < width / 2 {
                [255, 0, 0, 255]
            } else {
                [0, 0, 255, 255]
            };
            frame.set_pixel(x, y, colour);
        }
    }
    frame
}

/// The standard normal's distribution function, by Abramowitz and
/// Stegun's 7.1.26: to a few parts in ten million, far finer than a
/// frame's eight bits.
fn normal_cdf(x: f64) -> f64 {
    let z = x.abs() / std::f64::consts::SQRT_2;
    let t = 1.0 / (1.0 + 0.327_591_1 * z);
    let poly = t
        * (0.254_829_592
            + t * (-0.284_496_736
                + t * (1.421_413_741 + t * (-1.453_152_027 + t * 1.061_405_429))));
    let erf = 1.0 - poly * (-z * z).exp();
    if x >= 0.0 {
        0.5 * (1.0 + erf)
    } else {
        0.5 * (1.0 - erf)
    }
}

/// An output level back to light, the inverse of the resolve's 1/2.4.
fn light(level: u8) -> f64 {
    (f64::from(level) / 255.0).powf(2.4)
}

/// A blurred background is the picture enlarged to cover the frame and
/// blurred by the spread asked for, beneath the picture and nowhere over
/// it: in the bars of a wide red-and-blue picture in a tall frame, the
/// light along a row is the step from red to blue at the frame's middle,
/// blurred by a Gaussian of `sigma` output pixels, while the picture
/// itself comes out exactly as it does over black.
#[test]
fn a_blurred_background_is_the_picture_covering_the_frame_blurred() {
    let Some(mut gpu) = heavy_gpu() else { return };
    let blur = concat_effects::Catalogue::builtin()
        .get("concat.gaussian-blur")
        .expect("a built-in");
    let (width, height) = (90, 160);
    let sigma = 12.0;
    let picture = layer(halves(64, 36));
    let backdrop = picture
        .backdrop(&Backdrop::Blur { sigma }, width, height, |radius| {
            blur.pass(
                &BTreeMap::from([("radius".to_owned(), f64::from(radius))]),
                None,
            )
        })
        .expect("a picture to blur");
    assert_eq!(backdrop.effects.len(), 1, "the blur, and only the blur");

    let alone = gpu.render(&plan(width, height, vec![picture.clone()]));
    let over = gpu.render(&plan(width, height, vec![backdrop, picture]));

    // 64x36 fitted into 90 across is 90x51, from row 54: the picture.
    for y in 58..100 {
        for x in 0..width {
            assert_eq!(
                over.pixel(x, y),
                alone.pixel(x, y),
                "the picture at {x},{y}"
            );
        }
    }
    // Above and below it, the bars: black alone, the blurred step over it.
    let mut worst = 0.0f64;
    for y in [10, 30, 130, 150] {
        assert_eq!(alone.pixel(45, y), Some([0, 0, 0, 255]), "a bar alone");
        for x in 0..width {
            let blue = normal_cdf((f64::from(x) + 0.5 - f64::from(width) / 2.0) / f64::from(sigma));
            let [r, g, b, a] = over.pixel(x, y).expect("in the frame");
            assert_eq!((g, a), (0, 255), "at {x},{y}");
            for (got, want) in [(light(r), 1.0 - blue), (light(b), blue)] {
                worst = worst.max((got - want).abs());
                assert!(
                    (got - want).abs() < 0.02,
                    "at {x},{y}: light {got:.4} where the blurred step is {want:.4}"
                );
            }
        }
    }
    eprintln!("blurred background: worst {worst:.4} of light off the Gaussian step");
}

/// A colour background fills the bars with the colour, exactly, and a
/// still covers the frame in its own shape: a tall still behind a wide
/// picture in a wide frame fills the bars from its middle band.
#[test]
fn a_colour_or_a_still_fills_the_bars() {
    let Some(mut gpu) = gpu() else { return };
    let (width, height) = (90, 160);
    let picture = layer(halves(64, 36));
    let none = |_| None;
    let colour = picture
        .backdrop(&Backdrop::Colour([10, 200, 90]), width, height, none)
        .expect("a colour");
    let frame = gpu.render(&plan(width, height, vec![colour, picture.clone()]));
    for (x, y) in [(0, 0), (89, 0), (45, 20), (0, 159), (89, 159), (45, 140)] {
        assert_eq!(frame.pixel(x, y), Some([10, 200, 90, 255]), "at {x},{y}");
    }
    assert_eq!(frame.pixel(20, 80), Some([255, 0, 0, 255]));
    assert_eq!(frame.pixel(70, 80), Some([0, 0, 255, 255]));

    // A still of three bands, top to bottom, twice as tall as it is wide:
    // covering the 90x160 frame it is 90 across and 180 down, so the frame
    // shows the middle band whole and the outer two cut short.
    let mut still = Frame::transparent(20, 40);
    for y in 0..40 {
        for x in 0..20 {
            let band = match y {
                0..10 => [255, 255, 0, 255],
                10..30 => [0, 255, 255, 255],
                _ => [255, 0, 255, 255],
            };
            still.set_pixel(x, y, band);
        }
    }
    let image = picture
        .backdrop(&Backdrop::Image(Arc::new(still)), width, height, none)
        .expect("a still");
    let frame = gpu.render(&plan(width, height, vec![image, picture]));
    assert_eq!(frame.pixel(45, 40), Some([0, 255, 255, 255]));
    assert_eq!(frame.pixel(45, 120), Some([0, 255, 255, 255]));
    assert_eq!(frame.pixel(45, 2), Some([255, 255, 0, 255]));
    assert_eq!(frame.pixel(45, 157), Some([255, 0, 255, 255]));
}

/// The background goes with its picture through a wipe: halfway, the half
/// of the frame the picture has gone from is black, bars and all, and the
/// edge crosses the bars where it crosses the picture.
#[test]
fn a_background_is_wiped_with_its_picture() {
    let Some(mut gpu) = gpu() else { return };
    let (width, height) = (90, 160);
    let mut picture = layer(halves(64, 36));
    picture.transitions = vec![Transition::Wipe {
        uncovered: 0.5,
        from_right: false,
    }];
    let colour = picture
        .backdrop(&Backdrop::Colour([0, 255, 0]), width, height, |_| None)
        .expect("a colour");
    let frame = gpu.render(&plan(width, height, vec![colour, picture]));
    assert_eq!(
        frame.pixel(20, 80),
        Some([255, 0, 0, 255]),
        "the picture's kept half"
    );
    assert_eq!(
        frame.pixel(70, 80),
        Some([0, 0, 0, 255]),
        "the picture's wiped half"
    );
    assert_eq!(
        frame.pixel(20, 20),
        Some([0, 255, 0, 255]),
        "the bar's kept half"
    );
    assert_eq!(
        frame.pixel(70, 20),
        Some([0, 0, 0, 255]),
        "the bar's wiped half"
    );
    assert_eq!(
        frame.pixel(43, 20),
        Some([0, 255, 0, 255]),
        "the edge is the picture's"
    );
    assert_eq!(
        frame.pixel(47, 20),
        Some([0, 0, 0, 255]),
        "the edge is the picture's"
    );
}

/// `CONCAT_GPU_BUDGET` lifts the gates for a driver that misreads its
/// budget, moves them to a percent, and leaves anything else alone.
#[test]
fn the_budget_override_reads_off_and_a_percent_and_refuses_the_rest() {
    let off = super::parse_budget(" OFF ").expect("off");
    assert_eq!(
        (off.for_resource_creation, off.for_device_loss),
        (None, None)
    );
    let at = super::parse_budget("90").expect("90");
    assert_eq!(
        (at.for_resource_creation, at.for_device_loss),
        (Some(90), Some(94))
    );
    let top = super::parse_budget("98%").expect("98%");
    assert_eq!(
        (top.for_resource_creation, top.for_device_loss),
        (Some(98), Some(99))
    );
    assert!(super::parse_budget("100").is_none());
    assert!(super::parse_budget("lots").is_none());
}

/// Chroma Key, drawn: a green screen goes and the red subject on it stays,
/// and a picture with no screen in it is left whole - the matte's two
/// answers, both worked out in every pixel since #673. Run on any adapter,
/// WARP included, small enough for FXC and the CPU.
#[test]
fn chroma_key_takes_the_screen_and_leaves_the_rest() {
    let Some(mut gpu) = gpu() else { return };
    let catalogue = concat_effects::Catalogue::builtin();
    let key = catalogue
        .packages()
        .find(|package| package.id() == "concat.chroma-key")
        .expect("Chroma Key is built in");
    let pass = key.shader().expect("a shader").pass(
        &key.resolve(&Default::default()),
        &key.manifest.params,
        1.0,
        None,
        None,
    );
    let (width, height) = (96, 96);
    let mut screen = solid(width, height, [20, 200, 30, 255]);
    for y in 32..64 {
        for x in 32..64 {
            screen.set_pixel(x, y, [220, 40, 40, 255]);
        }
    }
    let mut keyed = layer(screen);
    keyed.effects = vec![pass.clone()];
    let frame = gpu.render(&plan(width, height, vec![keyed]));
    let corner = frame.pixel(6, 6).expect("a pixel");
    assert!(
        corner[..3].iter().all(|&c| c < 24),
        "the screen goes, to the black behind it: {corner:?}"
    );
    let middle = frame.pixel(48, 48).expect("a pixel");
    assert!(
        middle[0] > 190 && middle[1] < 70 && middle[2] < 70,
        "the subject stays: {middle:?}"
    );

    let mut grey = layer(solid(width, height, [128, 128, 128, 255]));
    grey.effects = vec![pass];
    let frame = gpu.render(&plan(width, height, vec![grey]));
    for (x, y) in [(6, 6), (48, 48), (90, 90)] {
        let pixel = frame.pixel(x, y).expect("a pixel");
        assert!(
            pixel[..3].iter().all(|&c| c.abs_diff(128) <= 3),
            "no screen, nothing keyed at ({x}, {y}): {pixel:?}"
        );
    }
}

/// A device that is lost says why, once, and what it was drawing: the
/// adapter, what wgpu said, and the frame's layers and effects by kind -
/// never a file's name. "Unknown" was all a loss ever said (#709).
#[test]
fn a_lost_device_says_why_and_what_it_was_drawing() {
    let Some(mut gpu) = gpu() else { return };
    let mut video = layer(gradient(64, 36));
    video.media = std::path::PathBuf::from("holiday-with-grandma.mp4");
    let mut caption = layer(solid(64, 12, [255, 255, 255, 255]));
    caption.transform.offset_y = 0.3;
    caption.effects = vec![package("test.invert", INVERT, "", &[], 1.0)];
    let plan = plan(32, 18, vec![video, caption.clone(), caption]);
    assert!(gpu.post_mortem().is_none(), "nothing to say while it draws");
    gpu.render(&plan);
    assert!(!gpu.lost());

    gpu.lose_device();
    let frame = gpu.render(&plan);
    assert!(gpu.lost(), "the lost device is reported");
    assert_eq!(frame.pixel(16, 9), Some([0, 0, 0, 255]));
    let said = gpu.post_mortem().expect("the loss is said").to_owned();
    let name = gpu.adapter_info().name;
    assert!(said.contains(&name), "{said}");
    assert!(said.contains("destroyed by a test"), "{said}");
    assert!(
        said.contains("a 32x18 frame of 3 layers: 64x36, 64x12 placed +test.invert x2"),
        "{said}"
    );
    assert!(!said.contains("grandma"), "no file names: {said}");
    gpu.render(&plan);
    assert_eq!(gpu.post_mortem(), Some(said.as_str()), "said once");
}

/// Direct3D 12's reasons for removing a device are named as Microsoft
/// writes them, so a report can be searched for.
#[test]
fn a_removed_reason_is_named() {
    assert!(removal_name(0x887A_0006).is_some_and(|name| name.contains("DEVICE_HUNG")));
    assert!(removal_name(0x887A_0007).is_some_and(|name| name.contains("DEVICE_RESET")));
    assert_eq!(removal_name(0), None);
}

/// The frame #709 lost its device on, a second into playback on Windows
/// 10's software renderer: one H.264 clip of 1280x720 and six captions, no
/// effects, drawn at the monitor's half size for three hundred frames -
/// twelve seconds at 25 fps, each with a new picture of the clip and the
/// captions' pictures held, as playback has them. The device must live and
/// the frames must not be black. Meant for Windows CI, whose WARP is the
/// software renderer the reports run on; it runs on any software adapter
/// and is skipped where there is none.
#[test]
fn the_709_frame_survives_hundreds_of_frames_on_the_software_adapter() {
    let Some(mut gpu) = WgpuCompositor::software() else {
        eprintln!("no software adapter here; skipped");
        return;
    };
    let captions: Vec<PlannedLayer> = (0..6)
        .map(|index| {
            let mut words = Frame::transparent(1280, 720);
            for y in 560..620 {
                for x in 200 + index * 20..1080 - index * 20 {
                    words.set_pixel(x, y, [255, 255, 255, 255]);
                }
            }
            let mut caption = layer(words);
            caption.track = 1 + index as usize;
            caption.opacity = if index % 2 == 0 { 1.0 } else { 0.5 };
            caption.transitions = vec![Transition::FadeTo {
                colour: [0.0; 3],
                amount: 0.1 * index as f32,
            }];
            caption
        })
        .collect();
    for index in 0..300u32 {
        let mut clip = gradient(1280, 720);
        // A new picture each frame, as a playing clip is.
        clip.set_pixel(index % 1280, 0, [index as u8, 0, 0, 255]);
        let mut frame_plan = plan(640, 360, vec![layer(clip)]);
        frame_plan.layers.extend(captions.iter().cloned());
        frame_plan.time = concat_core::time::Rational::new(i64::from(index), 25);
        let frame = gpu.render(&frame_plan);
        assert!(
            !gpu.lost(),
            "#709 reproduced: the software adapter lost its device at frame {index}: {:?}",
            gpu.post_mortem()
        );
        let lit = frame
            .pixels()
            .chunks_exact(4)
            .filter(|pixel| pixel[..3].iter().any(|&c| c > 16))
            .count();
        assert!(
            lit > 640 * 360 / 2,
            "frame {index} is black: {lit} pixels lit"
        );
    }
}

/// Frames of a clip at `width` x `height`, as the export (full size) and
/// the monitor (half size) each draw them while an export runs.
fn draw_frames(gpu: &mut WgpuCompositor, width: u32, height: u32, frames: u32, who: &str) {
    for index in 0..frames {
        let mut clip = gradient(1920, 1080);
        clip.set_pixel(index % 1920, 0, [index as u8, 0, 0, 255]);
        let mut frame_plan = plan(width, height, vec![layer(clip)]);
        frame_plan.time = concat_core::time::Rational::new(i64::from(index), 24);
        gpu.render(&frame_plan);
        assert!(
            !gpu.lost(),
            "{who} lost its device at frame {index} on {}: {:?}",
            gpu.adapter_info().name,
            gpu.post_mortem()
        );
    }
}

/// The export and the monitor each open a device on the software adapter
/// and draw at the same time, as the app does while an export runs. On
/// Windows both devices are one Direct3D 12 device underneath (it keeps one
/// per adapter in a process), and the export smoke run lost it at frame 0
/// (#824). Each test runs in a process of its own, so nothing else ever
/// had two devices open there.
#[test]
fn two_compositors_draw_at_once_on_the_software_adapter() {
    let (Some(mut export), Some(mut monitor)) =
        (WgpuCompositor::software(), WgpuCompositor::software())
    else {
        eprintln!("no software adapter here; skipped");
        return;
    };
    std::thread::scope(|scope| {
        scope.spawn(|| draw_frames(&mut export, 1920, 1080, 48, "the export"));
        scope.spawn(|| draw_frames(&mut monitor, 960, 540, 48, "the monitor"));
    });
}

/// A device opened beside a drawing one and dropped at once, as the cards
/// do when they find only a software adapter, leaves the drawing one able
/// to draw (#824).
#[test]
fn a_device_opened_and_dropped_beside_another_leaves_it_drawing() {
    let Some(mut export) = WgpuCompositor::software() else {
        eprintln!("no software adapter here; skipped");
        return;
    };
    draw_frames(&mut export, 1920, 1080, 1, "the export");
    drop(WgpuCompositor::software().expect("a second device on the same adapter"));
    draw_frames(&mut export, 1920, 1080, 48, "the export");
}

/// A picture smaller than the frame, drawn up to it on the software
/// adapter: the monitor's 960x540 of a 32x32 picture, as the app drew when
/// its device on WARP was lost at the first frame, every device it opened
/// (#824). Every software-adapter test before this drew a picture the
/// frame's size or larger.
#[test]
fn a_small_picture_drawn_up_survives_on_the_software_adapter() {
    let Some(mut gpu) = WgpuCompositor::software() else {
        eprintln!("no software adapter here; skipped");
        return;
    };
    for index in 0..24u32 {
        let mut frame_plan = plan(960, 540, vec![layer(gradient(32, 32))]);
        frame_plan.time = concat_core::time::Rational::new(i64::from(index), 24);
        let frame = gpu.render(&frame_plan);
        assert!(
            !gpu.lost(),
            "a 32x32 picture drawn up to 960x540 lost the device at frame {index}: {:?}",
            gpu.post_mortem()
        );
        assert!(frame.pixel(480, 270).is_some_and(|p| p[3] == 255));
    }
}

/// The export's frames on the software adapter: a square clip drawn up
/// into a 1920x1080 frame and handed back as the encoder takes it, YUV
/// planes in each chroma layout. The export smoke run lost its device at
/// frame 0 on every device it opened, so (#824).
#[test]
fn an_exports_planar_frames_survive_on_the_software_adapter() {
    use concat_core::frame::{Chroma, YuvLayout};
    let Some(mut gpu) = WgpuCompositor::software() else {
        eprintln!("no software adapter here; skipped");
        return;
    };
    for chroma in [Chroma::Nv12, Chroma::I420] {
        gpu.planar(Some(YuvLayout {
            chroma,
            full_range: false,
        }));
        for index in 0..12u32 {
            let mut frame_plan = plan(1920, 1080, vec![layer(gradient(1080, 1080))]);
            frame_plan.time = concat_core::time::Rational::new(i64::from(index), 24);
            assert!(
                gpu.submit(&frame_plan),
                "a GPU compositor takes frames in flight"
            );
            let drawn = gpu.collect();
            assert!(
                !gpu.lost(),
                "{chroma:?} frame {index} lost the device: {:?}",
                gpu.post_mortem()
            );
            assert!(
                matches!(drawn, Some(crate::Drawn::Yuv(_))),
                "{chroma:?} frame {index} came back as planes"
            );
        }
    }
}

/// `CONCAT_GPU_BUDGET` still reads as it did: off lifts both gates, a
/// percentage moves the creation gate there and the loss gate four points
/// above, and anything else is no choice at all.
#[test]
fn the_person_s_budget_reads_as_it_did() {
    for off in ["off", "None", "0"] {
        let budget = parse_budget(off).expect("a choice");
        assert_eq!(budget.for_resource_creation, None, "{off}");
        assert_eq!(budget.for_device_loss, None, "{off}");
    }
    let ninety = parse_budget(" 90% ").expect("a choice");
    assert_eq!(ninety.for_resource_creation, Some(90));
    assert_eq!(ninety.for_device_loss, Some(94));
    let high = parse_budget("98").expect("a choice");
    assert_eq!(high.for_device_loss, Some(99));
    for nothing in ["lots", "100", "-5", ""] {
        assert!(parse_budget(nothing).is_none(), "{nothing}");
    }
}

/// The adapter's memory reads on whatever this machine draws with: a
/// device here says at least one heap with a figure in it, or none where
/// its API reports none; never a panic.
#[test]
fn the_memory_of_a_real_device_reads() {
    let Some(gpu) = gpu() else { return };
    let memory = crate::memory::Memory::of_device(&gpu.device);
    let lines = memory.lines("in a test");
    eprintln!("{}", lines.join("\n"));
    assert!(!lines.is_empty());
    if matches!(
        memory.backend,
        wgpu::Backend::Metal | wgpu::Backend::Dx12 | wgpu::Backend::Vulkan
    ) {
        assert!(!memory.heaps.is_empty(), "{lines:?}");
        assert!(
            memory
                .heaps
                .iter()
                .any(|heap| heap.size.is_some() || heap.budget.is_some()),
            "{lines:?}"
        );
    }
}

/// #875: on Windows the compositor asks DX12 alone, its GPU and then WARP,
/// and below them the CPU draws. A rung of every API wgpu was built with
/// added OpenGL, and an MCP preview whose DX12 rungs failed stepped onto
/// NVIDIA's GL driver and died in it with the whole process.
#[cfg(windows)]
#[test]
fn windows_rungs_ask_dx12_alone() {
    for software_only in [false, true] {
        let rungs = WgpuCompositor::rungs_for(software_only);
        assert!(!rungs.is_empty());
        for rung in &rungs {
            assert_eq!(rung.backends, wgpu::Backends::DX12, "{rungs:?}");
        }
    }
    assert_eq!(
        WgpuCompositor::rungs_for(false),
        [
            Rung {
                backends: wgpu::Backends::DX12,
                software: false
            },
            Rung {
                backends: wgpu::Backends::DX12,
                software: true
            },
        ]
    );
}

#[test]
fn wgpu_dimension_guards_stage_layout_and_readback_recovery() {
    let Some(mut compositor) = gpu() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };

    // 1. render_texture rejects zero and oversized dimensions cleanly.
    assert!(compositor.render_texture(&FramePlan::empty(0, 0)).is_none());
    let over = compositor.max_side().saturating_add(1);
    assert!(
        compositor
            .render_texture(&FramePlan::empty(over, 16))
            .is_none()
    );

    // 2. run_stages creates missing picture layouts on demand instead of panicking.
    let pass = ShaderPass {
        package: "pack_c.repro".into(),
        key: "pack_c_repro_stage".into(),
        source: Arc::from(
            "@group(0) @binding(0) var src: texture_2d<f32>;\n\
             @group(0) @binding(1) var samp: sampler;\n\
             struct Frame { size: vec2<f32>, time: f32, intensity: f32, clip_time: f32, _pad: f32 };\n\
             @group(1) @binding(0) var<uniform> frame: Frame;\n\
             @group(1) @binding(1) var<uniform> params: vec4<f32>;\n\
             @group(2) @binding(0) var lut: texture_3d<f32>;\n\
             @group(2) @binding(1) var lut_samp: sampler;\n\
             @group(3) @binding(0) var reveal: texture_2d<f32>;\n\
             @group(3) @binding(1) var reveal_samp: sampler;\n\
             @vertex fn vs_main(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {\n\
                 let p = array<vec2<f32>, 3>(vec2(-1.0, -1.0), vec2(3.0, -1.0), vec2(-1.0, 3.0));\n\
                 return vec4(p[i], 0.0, 1.0);\n\
             }\n\
             @fragment fn fs_main() -> @location(0) vec4<f32> { return vec4(1.0); }",
        ),
        params: vec![0u8; ShaderPass::MIN_PARAMS],
        values: BTreeMap::new(),
        intensity: 1.0,
        lut: None,
        reveal_map: None,
        stages: Vec::new(),
    };
    compositor.shader(&pass);
    if compositor.shaders.contains_key(&pass.key) {
        compositor.pictures_layouts.clear();
        let layer = compositor.claim(4, 4);
        let into = compositor.claim(4, 4);
        let lut_id = compositor.lut_group(None);
        let reveal_id = compositor.reveal_group(None);
        let mut spare = HashMap::new();
        compositor.run_stages(
            (4, 4),
            (layer, into),
            &pass,
            [0.0, 0.0],
            (lut_id, reveal_id),
            &mut spare,
        );
    }

    // 3. After a read_back failure, the staging target is cleared and subsequent renders recover.
    let frame = solid(8, 8, [100, 150, 200, 255]);
    let plan = FramePlan {
        layers: vec![PlannedLayer::picture(detached_clip(), Arc::new(frame))],
        ..FramePlan::empty(8, 8)
    };
    assert!(compositor.render_once(&plan).is_some());
    if let Some(target) = compositor.target.as_ref() {
        let (tx, rx) = std::sync::mpsc::channel();
        target
            .staging
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |r| {
                let _ = tx.send(r);
            });
        let _ = compositor.device.poll(wgpu::PollType::wait_indefinitely());
        let _ = rx.recv();
    }
    assert!(compositor.read_back().is_none());
    assert!(compositor.target.is_none());
    assert!(compositor.render_once(&plan).is_some());
    assert_eq!(
        compositor
            .uncaught
            .load(std::sync::atomic::Ordering::Relaxed),
        0
    );
}
