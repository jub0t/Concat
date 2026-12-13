// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! Where a line on the stage lands: the brush stroke in flight and the
//! mask's outline both arrive in thousandths of the frame, and are drawn by
//! `ui/primitives/frame-path.slint`. Drawn here for real, into memory, and
//! the middle of what was drawn measured (#1001).

use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{Platform, WindowAdapter};
use slint::{ComponentHandle, PhysicalSize, PlatformError, Rgb8Pixel};
use std::rc::Rc;

slint::slint! {
    #[edition = "1.19"]
    import { FramePath } from "ui/primitives/frame-path.slint";
    export component Probe inherits Window {
        in property <string> commands;
        in property <length> line;
        background: black;
        FramePath {
            x: 0;
            y: 0;
            width: root.width;
            height: root.height;
            commands: root.commands;
            stroke: white;
            stroke-width: root.line;
        }
    }
}

struct InMemory(Rc<MinimalSoftwareWindow>);

impl Platform for InMemory {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        Ok(self.0.clone())
    }
}

#[test]
fn a_line_on_the_stage_lands_where_it_was_asked_for() {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(InMemory(window.clone()))).expect("a platform");
    let probe = Probe::new().expect("a window");
    probe.show().expect("shown");

    for (width, height) in [(960u32, 540u32), (540, 960), (600, 600)] {
        window.set_size(PhysicalSize::new(width, height));
        for line in [3.0f32, 58.0] {
            probe.set_line(line);
            for (across, down) in [(0.5f64, 0.5f64), (0.1, 0.5), (0.9, 0.5), (0.5, 0.9)] {
                // A press that has not moved: a line to where it already is,
                // as `stroke_overlay` writes it, a hair longer so it is drawn.
                let (x, y) = (across * 1000.0, down * 1000.0);
                probe.set_commands(format!("M {x:.1} {y:.1} L {:.1} {y:.1}", x + 0.1).into());
                window.request_redraw();
                let mut pixels = vec![Rgb8Pixel::default(); (width * height) as usize];
                window.draw_if_needed(|renderer| {
                    renderer.render(&mut pixels, width as usize);
                });
                let (mut sum_x, mut sum_y, mut lit) = (0.0, 0.0, 0.0);
                for (index, pixel) in pixels.iter().enumerate() {
                    if pixel.r > 127 {
                        sum_x += (index as u32 % width) as f64;
                        sum_y += (index as u32 / width) as f64;
                        lit += 1.0;
                    }
                }
                assert!(lit > 0.0, "nothing drawn at {across}, {down}");
                let off_x = sum_x / lit - across * f64::from(width);
                let off_y = sum_y / lit - down * f64::from(height);
                assert!(
                    off_x.abs() <= 1.0 && off_y.abs() <= 1.0,
                    "{width}x{height}, a {line}px line at {across}, {down}: \
                     off by {off_x:.1}, {off_y:.1}"
                );
            }
        }
    }
}
