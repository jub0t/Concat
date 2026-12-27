// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah and Concat contributors

//! What the window asks of the platform it runs on: how the backend is
//! chosen, how a file or folder is picked, whether the window has a title
//! strip of its own to drag, and how a file dragged in from outside the
//! window arrives. Everything else in the crate is the same tree, the same
//! state and the same callbacks, so the differences live here and nowhere
//! else.
//!
//! Every desktop draws through the winit backend, and its file dialogs are
//! the platform's own. winit reports a file dragged in as `DroppedFile` on
//! macOS, Windows and X11, and not on Wayland, where the window listens for
//! the drop itself; see [`crate::wayland_drop`].

use std::path::{Path, PathBuf};

use slint::PlatformError;
use slint::winit_030::winit::event::{ElementState, MouseButton, WindowEvent};
use slint::winit_030::winit::event_loop::ActiveEventLoop;
use slint::winit_030::winit::window::{Window as WinitWindow, WindowId};
use slint::winit_030::{CustomApplicationHandler, EventResult};

use crate::gpu::Gpu;

/// The interface scale the person chose, as a percent of the display's
/// own; 0 follows the display. See [`apply_ui_scale`].
static UI_SCALE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// What [`apply_ui_scale`] last drew the window at, when the guard brought
/// the chosen size down to it: a percent, 0 for the display's own, or
/// [`FITS`] when the chosen size is what the window has.
static UI_SCALE_DRAWN: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(FITS);

/// [`UI_SCALE_DRAWN`] for a chosen size that fitted.
const FITS: u32 = u32::MAX;

/// The least of the screen, in the window's units, a size leaves the
/// window: its own smallest, 900 by 560, and a taskbar's or a menu bar's
/// height on top. A size that leaves less is too big for the screen.
const LEAST_ROOM: (f64, f64) = (900.0, 600.0);

/// Remembers the interface scale [`apply_ui_scale`] applies: a percent of
/// the display's own scale, or `None` for the display's.
pub fn set_ui_scale(percent: Option<u32>) {
    UI_SCALE.store(percent.unwrap_or(0), std::sync::atomic::Ordering::Relaxed);
}

/// The size the window was last drawn at in place of the chosen one, which
/// did not fit its screen: `Some(None)` for the display's own. None when
/// the chosen size is what the window has.
pub fn ui_scale_brought_down() -> Option<Option<u32>> {
    match UI_SCALE_DRAWN.load(std::sync::atomic::Ordering::Relaxed) {
        FITS => None,
        0 => Some(None),
        percent => Some(Some(percent)),
    }
}

/// Whether a `SLINT_SCALE_FACTOR` set by hand in the environment decides
/// the window's scale, which no choice in Settings then changes.
pub fn ui_scale_by_environment() -> bool {
    std::env::var_os("SLINT_SCALE_FACTOR").is_some()
}

/// Scales `window` to the display's own scale times the chosen percent.
///
/// Not through SLINT_SCALE_FACTOR, as it was: Slint takes that as the
/// whole factor, not a multiplier, and ignores the display's scale while
/// it is set, so "100 %" made the interface smaller on a Windows laptop at
/// 150 % and halved it on a Retina Mac, and moving the window to another
/// monitor no longer rescaled it. The display's scale is winit's, which no
/// dispatch here changes; this runs when the window first shows, when the
/// choice changes, and after every move to a monitor of another scale. A
/// SLINT_SCALE_FACTOR set by hand still wins, and then nothing is done.
///
/// A size that would leave the window less of its screen than it needs
/// (see [`LEAST_ROOM`]) is drawn at the largest on the list that does not,
/// and the Scale row shows that one; the choice itself stays remembered,
/// for a larger screen. See [`ui_scale_brought_down`].
/// https://github.com/jub0t/Concat/issues/320
pub fn apply_ui_scale(window: &slint::Window) {
    use slint::winit_030::WinitWindowAccessor;
    if ui_scale_by_environment() {
        return;
    }
    let Some((native, screen)) = window.with_winit_window(|winit| {
        let screen = winit.current_monitor().map(|monitor| {
            let size = monitor.size();
            (f64::from(size.width), f64::from(size.height))
        });
        (winit.scale_factor(), screen)
    }) else {
        // Not up yet, as at startup: try again shortly, a few times over,
        // or the chosen scale waits for the next pick in Settings (#462).
        static TRIES: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        if TRIES.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 40 {
            reapply_ui_scale(std::time::Duration::from_millis(50));
        } else {
            log::warn!(
                "display: wanted the chosen interface scale applied, but the window never came up to take it; it waits for the next pick in Settings"
            );
        }
        return;
    };
    let wanted = UI_SCALE.load(std::sync::atomic::Ordering::Relaxed);
    // The screen at the display's own scale, in the window's units; not
    // known on every system (a Wayland compositor may not say), and then
    // the choice is taken as it is.
    let room = screen.map(|(width, height)| (width / native, height / native));
    let (percent, drawn) = match room {
        Some(room) if wanted != 0 => {
            let fits = crate::prefs::Preferences::scale_that_fits(wanted, room, LEAST_ROOM);
            let drawn = fits.unwrap_or(0);
            (drawn, if drawn == wanted { FITS } else { drawn })
        }
        _ => (wanted, FITS),
    };
    let before = UI_SCALE_DRAWN.swap(drawn, std::sync::atomic::Ordering::Relaxed);
    if drawn != FITS && drawn != before {
        log::info!(
            "display: {wanted}% leaves the window {:.0}x{:.0} of this screen, less than it needs; drawn at {}",
            room.map_or(0.0, |room| room.0 * 100.0 / f64::from(wanted)),
            room.map_or(0.0, |room| room.1 * 100.0 / f64::from(wanted)),
            if drawn == 0 {
                "the display's own".to_owned()
            } else {
                format!("{drawn}%")
            }
        );
    }
    // The Scale row shows the size the window is drawn at.
    let row = crate::prefs::Preferences::scale_row((percent != 0).then_some(percent));
    crate::host::Shell::with(|_, app| {
        use slint::ComponentHandle as _;
        app.global::<crate::ui::Theme>().set_size_row(row as i32);
    });
    let chosen = if percent == 0 {
        1.0
    } else {
        crate::prefs::Preferences::size_multiplier(percent)
    };
    let factor = (native * chosen) as f32;
    if (window.scale_factor() - factor).abs() < 1e-3 {
        return;
    }
    log::info!(
        "display: interface scale {factor:.2} · the display's {native:.2} times the chosen {chosen:.2}"
    );
    let physical = window.size();
    window.dispatch_event(slint::platform::WindowEvent::ScaleFactorChanged {
        scale_factor: factor,
    });
    window.dispatch_event(slint::platform::WindowEvent::Resized {
        size: physical.to_logical(factor),
    });
}

/// [`apply_ui_scale`] on the open window, once the event in hand is done:
/// Slint applies a display's own scale as it handles the event, and the
/// chosen percent goes on top of that afterwards.
fn reapply_ui_scale(delay: std::time::Duration) {
    slint::Timer::single_shot(delay, || {
        crate::host::Shell::with(|_, app| {
            apply_ui_scale(slint::ComponentHandle::window(&app));
        });
    });
}
/// The window's raw events, seen before Slint routes them. Two jobs:
///
/// Dropped files. winit reports one path per event, in a burst, and the
/// burst is over when the loop is about to wait, so the paths are held
/// and handed over together: one probe, one notice, however many files.
/// On Wayland winit reports nothing, and the window's own listener puts
/// the paths of a drop in `arrived` from its thread and wakes the loop,
/// which hands them over the same way.
///
/// A press away from the field being typed into. Slint keeps the focus
/// where it is until something else takes it, so a number field stayed in
/// its editing state - ring and all - through a click on a clip, a knob or
/// the monitor. Every press now passes through here first: if a text input
/// has the focus and the press is not on it, the window is asked to take
/// the focus back (App.blur) before Slint routes the press, and whatever
/// was pressed then takes the focus itself if it wants it - another input
/// does, so a click from one field into the next still lands a caret.
///
/// And on Linux and Windows, the window's edges. X11 and Wayland take the
/// resize borders away with the decorations, and so, in effect, does
/// Windows: winit keeps WS_THICKFRAME on an undecorated window but makes
/// its client area the whole window, so Windows finds client area at
/// every edge and corner and nothing a pixel outside, and the window could
/// be maximised but not resized (#878). A press within a few pixels of the
/// frame is handed to the window manager as a resize (winit's
/// `drag_resize_window`) before Slint sees it, and the pointer wears the
/// matching arrow while it is there.
///
/// And the window gaining the keyboard focus, which is handed on as it
/// comes: the person is back, and what the project uses is looked for
/// again (see `focus_event`).
struct DropHandler {
    pending: Vec<PathBuf>,
    on_dropped: Box<dyn Fn(Vec<PathBuf>)>,
    /// Paths a Wayland drop delivered, from the listener's thread.
    arrived: std::sync::Arc<std::sync::Mutex<Vec<PathBuf>>>,
    /// The Wayland listener, once the window is up and is a Wayland one;
    /// `wayland_tried` says the question has been asked, whatever the
    /// answer, so it is asked once.
    wayland: Option<crate::wayland_drop::Listener>,
    wayland_tried: bool,
    /// Whether the window has been held to its screen yet: once, at its
    /// first event.
    fitted: bool,
    /// Where the pointer last was, in logical pixels of the window: winit
    /// says where it moved, and a press says only that it happened.
    cursor: Option<(f32, f32)>,
    on_pressed_away: Box<dyn Fn()>,
    /// The window has the keyboard focus again: the person is back from
    /// another program, or from one of the app's own file dialogs, and may
    /// have moved a file the project uses while away.
    on_focus_gained: Box<dyn Fn()>,
    /// The event loop is ending, by any road: see `start` in lib.rs.
    on_exiting: Box<dyn Fn()>,
    /// Whether this window draws its own resize edges: Linux and Windows,
    /// undecorated.
    edges: bool,
    /// The edge the pointer is on, while it is on one.
    edge: Option<ResizeDirection>,
}

use slint::winit_030::winit::window::{CursorIcon, ResizeDirection};

/// How far in from the frame a press still resizes, in logical pixels.
/// Wide enough to find without aiming, narrow enough to leave the strip's
/// buttons and the panes' own edges theirs.
const EDGE: f64 = 6.0;

/// The edge of a `width` × `height` window that (`x`, `y`) is on, all in
/// physical pixels, with `band` the depth of an edge. Corners first, so the
/// diagonal wins where two edges meet.
fn edge_at(x: f64, y: f64, width: f64, height: f64, band: f64) -> Option<ResizeDirection> {
    let (west, east) = (x < band, x >= width - band);
    let (north, south) = (y < band, y >= height - band);
    Some(match (north, south, west, east) {
        (true, _, true, _) => ResizeDirection::NorthWest,
        (true, _, _, true) => ResizeDirection::NorthEast,
        (_, true, true, _) => ResizeDirection::SouthWest,
        (_, true, _, true) => ResizeDirection::SouthEast,
        (true, ..) => ResizeDirection::North,
        (_, true, ..) => ResizeDirection::South,
        (_, _, true, _) => ResizeDirection::West,
        (_, _, _, true) => ResizeDirection::East,
        _ => return None,
    })
}

fn edge_cursor(edge: ResizeDirection) -> CursorIcon {
    match edge {
        ResizeDirection::North => CursorIcon::NResize,
        ResizeDirection::South => CursorIcon::SResize,
        ResizeDirection::West => CursorIcon::WResize,
        ResizeDirection::East => CursorIcon::EResize,
        ResizeDirection::NorthWest => CursorIcon::NwResize,
        ResizeDirection::NorthEast => CursorIcon::NeResize,
        ResizeDirection::SouthWest => CursorIcon::SwResize,
        ResizeDirection::SouthEast => CursorIcon::SeResize,
    }
}

impl DropHandler {
    fn new(
        on_dropped: impl Fn(Vec<PathBuf>) + 'static,
        on_pressed_away: impl Fn() + 'static,
        on_focus_gained: impl Fn() + 'static,
        on_exiting: impl Fn() + 'static,
    ) -> Self {
        Self {
            pending: Vec::new(),
            on_dropped: Box::new(on_dropped),
            arrived: Default::default(),
            wayland: None,
            wayland_tried: false,
            fitted: false,
            cursor: None,
            on_pressed_away: Box::new(on_pressed_away),
            on_focus_gained: Box::new(on_focus_gained),
            on_exiting: Box::new(on_exiting),
            edges: cfg!(not(target_os = "macos")),
            edge: None,
        }
    }

    /// Hands a focus change on: the window gaining the focus calls the
    /// callback, once per event; losing it asks for nothing. Kept apart
    /// from `window_event`, which needs a live event loop, so it can be
    /// tried without one.
    fn focus_event(&self, event: &WindowEvent) {
        if matches!(event, WindowEvent::Focused(true)) {
            (self.on_focus_gained)();
        }
    }
}

/// Whether a press at (`x`, `y`), in logical pixels of `window`, lands
/// away from the text input that has the focus. False when nothing has
/// it, when what has it is not a text input - a button keeps its focus
/// for the keyboard's sake - and when the press is on the input itself,
/// give or take a few pixels of its padding, which is where a caret is
/// placed rather than where a field is left.
fn press_misses_focused_input(window: &slint::Window, x: f32, y: f32) -> bool {
    use slint::private_unstable_api::re_exports::{TextInput, WindowInner};

    let focused = WindowInner::from_pub(window).focus_item.borrow().upgrade();
    let Some(item) = focused else {
        return false;
    };
    if item.downcast::<TextInput>().is_none() {
        return false;
    }
    // The widest padding round typed words: `ResizeBox`'s at its sides.
    const SLACK: f32 = 10.0;
    // From the input's own place in its parent: mapping a point leaves the
    // item's x and y out, and in a text box the words start a padding down,
    // so a press under their last line missed the box it was in, and what
    // was typed next ran as shortcuts (#1141).
    let geometry = item.geometry();
    let origin = item.map_to_window(geometry.origin);
    let size = geometry.size;
    let inside = x >= origin.x - SLACK
        && x <= origin.x + size.width + SLACK
        && y >= origin.y - SLACK
        && y <= origin.y + size.height + SLACK;
    !inside
}

#[cfg(test)]
mod focus_tests {
    use super::press_misses_focused_input;
    use slint::ComponentHandle;
    use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
    use slint::platform::{Platform, WindowAdapter};
    use std::rc::Rc;

    // A text box as the panels have them: words 10 px in and 8 px down.
    slint::slint! {
        #[edition = "1.19"]
        export component Box inherits Window {
            width: 200px;
            height: 200px;
            forward-focus: words;
            Rectangle {
                x: 50px;
                y: 50px;
                width: 100px;
                height: 56px;
                words := TextInput {
                    x: 10px;
                    y: 8px;
                    width: 80px;
                    height: 40px;
                }
            }
        }
    }

    struct InMemory(Rc<MinimalSoftwareWindow>);

    impl Platform for InMemory {
        fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
            Ok(self.0.clone())
        }
    }

    /// A press anywhere in the box keeps the typing in it, its padding on
    /// every side included; one outside leaves it (#1141).
    #[test]
    fn a_press_in_a_text_boxs_padding_is_on_its_words() {
        let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        slint::platform::set_platform(std::boxed::Box::new(InMemory(window.clone())))
            .expect("a platform");
        let shown = self::Box::new().expect("a window");
        shown.show().expect("shown");
        window.dispatch_event(slint::platform::WindowEvent::WindowActiveChanged(true));
        let misses = |x, y| press_misses_focused_input(shown.window(), x, y);
        for (x, y) in [(100.0, 51.0), (100.0, 105.0), (51.0, 78.0), (149.0, 78.0)] {
            assert!(!misses(x, y), "{x}, {y} is in the box");
        }
        for (x, y) in [(100.0, 40.0), (100.0, 120.0), (20.0, 78.0), (180.0, 78.0)] {
            assert!(misses(x, y), "{x}, {y} is outside it");
        }
    }
}

impl CustomApplicationHandler for DropHandler {
    fn window_event(
        &mut self,
        _event_loop: &ActiveEventLoop,
        _window_id: WindowId,
        winit_window: Option<&WinitWindow>,
        slint_window: Option<&slint::Window>,
        event: &WindowEvent,
    ) -> EventResult {
        if !self.fitted
            && let Some(window) = winit_window
        {
            self.fitted = true;
            fit_to_screen(window);
        }
        if !self.wayland_tried
            && let Some(window) = winit_window
        {
            self.wayland_tried = true;
            self.wayland = listen_for_wayland_drops(window, &self.arrived);
        }
        // Safe start's two signs that the launch got its window: Slint
        // draws the frame as it handles this redraw, and a person presses
        // only what they can see. Before the match, whose arms may return.
        match event {
            WindowEvent::RedrawRequested => crate::window_drew(),
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                ..
            }
            | WindowEvent::MouseWheel { .. }
            | WindowEvent::Touch(..)
            | WindowEvent::KeyboardInput {
                is_synthetic: false,
                ..
            } => crate::window_touched(),
            _ => {}
        }
        // Coming back to the window is when a file moved or deleted in
        // another program is noticed. The event goes on to Slint after,
        // whichever way the focus went.
        self.focus_event(event);
        match event {
            WindowEvent::ScaleFactorChanged { .. } => reapply_ui_scale(std::time::Duration::ZERO),
            WindowEvent::DroppedFile(path) => self.pending.push(path.clone()),
            WindowEvent::CursorMoved { position, .. } => {
                let scale = slint_window
                    .map(|window| f64::from(window.scale_factor()))
                    .or_else(|| winit_window.map(|window| window.scale_factor()))
                    .unwrap_or(1.0);
                self.cursor = Some(((position.x / scale) as f32, (position.y / scale) as f32));
                if let Some(window) = winit_window.filter(|_| self.edges) {
                    let size = window.inner_size();
                    let edge = (window.is_resizable()
                        && !window.is_maximized()
                        && window.fullscreen().is_none())
                    .then(|| {
                        edge_at(
                            position.x,
                            position.y,
                            f64::from(size.width),
                            f64::from(size.height),
                            EDGE * scale,
                        )
                    })
                    .flatten();
                    if edge != self.edge {
                        // Off an edge the arrow goes back to the default and
                        // Slint puts its own on at the next change of hover.
                        window.set_cursor(edge.map_or(CursorIcon::Default, edge_cursor));
                        self.edge = edge;
                    }
                    if edge.is_some() {
                        return EventResult::PreventDefault;
                    }
                }
            }
            WindowEvent::CursorLeft { .. } => self.edge = None,
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Left,
                ..
            } if self.edge.is_some() => {
                if let (Some(window), Some(edge)) = (winit_window, self.edge) {
                    let _ = window.drag_resize_window(edge);
                }
                return EventResult::PreventDefault;
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                ..
            } => {
                if let (Some(window), Some((x, y))) = (slint_window, self.cursor)
                    && press_misses_focused_input(window, x, y)
                {
                    (self.on_pressed_away)();
                }
            }
            _ => {}
        }
        EventResult::Propagate
    }

    fn about_to_wait(&mut self, _event_loop: &ActiveEventLoop) -> EventResult {
        if let Ok(mut arrived) = self.arrived.lock() {
            self.pending.append(&mut arrived);
        }
        if !self.pending.is_empty() {
            (self.on_dropped)(std::mem::take(&mut self.pending));
        }
        EventResult::Propagate
    }

    fn exiting(&mut self, _event_loop: &ActiveEventLoop) -> EventResult {
        // Before winit closes its display, which the listener reads.
        self.wayland = None;
        (self.on_exiting)();
        EventResult::Propagate
    }
}

/// The Wayland drop listener for `window`, when the window is a Wayland
/// one: it puts each drop's paths in `arrived` and wakes the event loop,
/// whose next `about_to_wait` hands them over. None on any other display.
fn listen_for_wayland_drops(
    window: &WinitWindow,
    arrived: &std::sync::Arc<std::sync::Mutex<Vec<PathBuf>>>,
) -> Option<crate::wayland_drop::Listener> {
    use slint::winit_030::winit::raw_window_handle::{
        HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle,
    };
    let display = window.display_handle().ok()?.as_raw();
    let surface = window.window_handle().ok()?.as_raw();
    let (RawDisplayHandle::Wayland(display), RawWindowHandle::Wayland(surface)) =
        (display, surface)
    else {
        return None;
    };
    let arrived = std::sync::Arc::clone(arrived);
    let sink = move |paths: Vec<PathBuf>| {
        if let Ok(mut held) = arrived.lock() {
            held.extend(paths);
        }
        // An empty errand, run on the loop's thread: what wakes it.
        let _ = slint::invoke_from_event_loop(|| {});
    };
    // SAFETY: winit keeps the display for the life of the event loop, and
    // the listener is dropped in `exiting`, before the loop is.
    unsafe { crate::wayland_drop::Listener::start(display.display, surface.surface, sink) }
}

/// Whether the window draws the macOS traffic lights over its own strip.
pub const MACOS: bool = cfg!(target_os = "macos");

/// Set when the start found only a software adapter (Microsoft Basic
/// Render Driver, llvmpipe) though nothing asked for one: the machine has
/// no graphics driver Concat can draw with. A safe start's or the
/// person's own CONCAT_GPU=software is not this; those have notices of
/// their own.
static NO_DRIVER: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether this machine has no graphics driver Concat can use, so
/// everything draws on the processor (see [`select_backend`]): the window
/// says so once at the start, with what fixes it, rather than leaving a
/// slow editor unexplained.
pub fn no_graphics_driver() -> bool {
    NO_DRIVER.load(std::sync::atomic::Ordering::Relaxed)
}

/// Chooses and installs the backend, and hands back the device the
/// renderer and the engine's compositor share, when there is one.
///
/// `on_files_dropped` fires on the event-loop thread with the paths of a
/// file (or several) dragged in from outside the window - Finder, Explorer,
/// a file manager - batched into one call per drag. It is taken here,
/// before the window exists, because the backend - and the hook into its
/// event loop that OS drops arrive through - has to be selected before
/// any window is built on top of it; see the handler.
///
/// `on_focus_gained` fires on the event-loop thread each time the window
/// gains the keyboard focus - the person back from another program, or
/// from a file dialog of the app's own - and never as it loses it: the
/// moment to look again for media moved or deleted while they were away.
pub fn select_backend(
    on_files_dropped: impl Fn(Vec<PathBuf>) + 'static,
    on_pressed_away: impl Fn() + 'static,
    on_focus_gained: impl Fn() + 'static,
    on_exiting: impl Fn() + 'static,
) -> Result<Option<Gpu>, PlatformError> {
    // Software asked for before anything was found - a safe start, or the
    // person - rather than the only adapter there is.
    let chosen = std::env::var("CONCAT_GPU")
        .is_ok_and(|value| value.trim().eq_ignore_ascii_case("software"));
    // The device the renderer and the monitor share. Taken first, because
    // the backend is selected with it.
    let mut gpu = Gpu::acquire();
    // A software adapter is not shared. Skia drew the window through
    // Direct3D 12 on WARP, and the monitor composited on the same device:
    // when WARP removed it (0x887A0005, as a clip went onto the timeline),
    // wgpu panicked in its own queue and took the window, the project and
    // the export with it (#480, #503). Skia's own CPU rasteriser draws the
    // window instead - with no device to lose, and faster than Skia's GPU
    // path run on a CPU - and the monitor composites on a device of its
    // own, on the software adapter too (CONCAT_GPU, which the compositor
    // reads), handing the window pixels as it does with no GPU at all.
    // A Mac asked to draw in software has no software adapter to find
    // (`Gpu::acquire` comes back empty), and Slint's own choice would be
    // Skia on Metal again - the device that would not open (#600). Skia's
    // own rasteriser draws the window instead, as on WARP, and the
    // compositor opens no device either: the CPU draws (#994).
    let asked = cfg!(target_vendor = "apple")
        && std::env::var("CONCAT_GPU")
            .is_ok_and(|value| value.trim().eq_ignore_ascii_case("software"));
    let software = asked || gpu.as_ref().is_some_and(Gpu::is_software);
    if asked {
        log::warn!(
            "gpu: the window and the monitor draw on the CPU, as asked at start, with no Metal device"
        );
    } else if software {
        log::warn!(
            "gpu: wanted a GPU and the adapter is a software rasteriser; the window draws on the CPU and the monitor on a device of its own"
        );
        if !chosen {
            NO_DRIVER.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    }
    if software {
        // SAFETY: the process is single-threaded at this point - the
        // backend, the engine's threads and the window all come after
        // this function - so nothing reads the environment concurrently.
        unsafe { concat_host::updates::draw_in_software() };
        gpu = None;
    } else if gpu.is_none() {
        log::warn!("gpu: wanted a GPU and found no adapter; the monitor composites on the CPU");
    }

    let mut selector = slint::BackendSelector::new()
        .backend_name("winit".into())
        .with_winit_custom_application_handler(DropHandler::new(
            on_files_dropped,
            on_pressed_away,
            on_focus_gained,
            on_exiting,
        ));
    selector = match &gpu {
        Some(gpu) => selector.require_wgpu_30(gpu.configuration()),
        None if software => selector.renderer_name("skia-software".into()),
        None => {
            // Without a shared device, ask for the platform's own API by
            // name: Skia picks its surface from a cfg chain, and requiring
            // one turns a silent fall back to the CPU rasteriser into a
            // refusal to start, which is a fault you can see.
            #[cfg(target_vendor = "apple")]
            {
                selector.require_metal()
            }
            #[cfg(target_family = "windows")]
            {
                selector.require_d3d()
            }
            #[cfg(not(any(target_vendor = "apple", target_family = "windows")))]
            {
                selector
            }
        }
    };

    // The custom title bar. The window draws its own strip, so the
    // platform's is not wanted - but each platform is asked in its own way.
    //
    // macOS keeps the real title bar and makes it invisible: transparent,
    // untitled, with the content view under it. That is what keeps the
    // traffic lights, which are the window's and not ours to draw, and the
    // strip leaves 80px for them (title-bar.slint).
    //
    // Everywhere else the decorations go entirely and the strip carries its
    // own minimise, maximise and close. On Windows winit keeps WS_SIZEBOX
    // when the caption goes, but no border of the window is left outside
    // its client area for it to act on, so the window resizes from its own
    // edges as on Linux (see `DropHandler`, #878); the undecorated shadow
    // keeps the DWM drop shadow the caption would otherwise have taken
    // with it.
    //
    // The attributes below are the window's first state; what keeps the
    // decorations off is the Slint window's `no-frame` (app.slint), which
    // the winit backend re-applies after the window is made. On Wayland
    // without it GNOME's bar came back above the strip:
    // https://github.com/jub0t/Concat/issues/97
    // https://github.com/jub0t/Concat/issues/145
    #[cfg(target_os = "macos")]
    {
        use slint::winit_030::winit::platform::macos::WindowAttributesExtMacOS;
        selector = selector.with_winit_window_attributes_hook(|attributes| {
            attributes
                .with_titlebar_transparent(true)
                .with_title_hidden(true)
                .with_fullsize_content_view(true)
        });
    }
    #[cfg(target_os = "windows")]
    {
        use slint::winit_030::winit::platform::windows::WindowAttributesExtWindows;
        selector = selector.with_winit_window_attributes_hook(|attributes| {
            attributes
                .with_decorations(false)
                .with_undecorated_shadow(true)
        });
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        selector = selector
            .with_winit_window_attributes_hook(|attributes| attributes.with_decorations(false));
    }
    selector.select()?;
    // The desktop entry's name (concat.desktop, in every Linux package and
    // the flake), as the window's Wayland app_id and X11 class, so a dock
    // or a task switcher files the running window under the launcher it
    // came from - its icon, its pin - rather than as an unknown app. Slint
    // ignores it off Linux and the BSDs.
    let _ = slint::set_xdg_app_id("concat");
    Ok(gpu)
}

/// Has macOS ask `decide` before the app is terminated: ⌘Q and the app
/// menu's Quit, the Dock's Quit, a log-out, a restart or a shut-down. True
/// lets it go ahead; false keeps Concat running, and a log-out or a
/// shut-down is called off with it, which macOS says.
///
/// Those all reach `-[NSApplication terminate:]`, and the window's close
/// roads are not on its way. It asks the app's delegate
/// `applicationShouldTerminate:` and, with no answer, ends the process:
/// the delegate is the event loop's (winit), which answers nothing, so the
/// project was saved at the last moment or not at all, and a save that
/// failed quit anyway. The answer is put on that delegate's class here, once
/// the backend - and with it the delegate - exists. Nothing off a Mac.
pub fn ask_before_quitting(decide: impl Fn() -> bool + 'static) {
    #[cfg(target_os = "macos")]
    terminate::install(Box::new(decide));
    #[cfg(not(target_os = "macos"))]
    drop(decide);
}

/// The Objective-C side of [`ask_before_quitting`]: four functions of the
/// runtime every Mac app links, rather than a binding crate for them.
#[cfg(target_os = "macos")]
mod terminate {
    use std::cell::RefCell;
    use std::ffi::{c_char, c_void};

    type Object = *mut c_void;
    type Selector = *const c_void;

    /// `NSApplicationTerminateReply`'s two answers used here.
    const CANCEL: usize = 0;
    const NOW: usize = 1;

    #[link(name = "objc", kind = "dylib")]
    unsafe extern "C" {
        fn objc_getClass(name: *const c_char) -> Object;
        fn sel_registerName(name: *const c_char) -> Selector;
        fn object_getClass(object: Object) -> Object;
        fn class_addMethod(
            class: Object,
            name: Selector,
            implementation: *const c_void,
            types: *const c_char,
        ) -> i8;
        fn objc_msgSend();
    }

    thread_local! {
        /// The question, asked on the main thread, where AppKit asks.
        static DECIDE: RefCell<Option<Box<dyn Fn() -> bool>>> = const { RefCell::new(None) };
    }

    /// `[receiver selector]` for a message with no arguments that returns
    /// an object.
    unsafe fn send(receiver: Object, selector: &std::ffi::CStr) -> Object {
        // SAFETY: `objc_msgSend` is called with the signature of the
        // method it dispatches to; every caller names such a method.
        unsafe {
            let send: unsafe extern "C" fn(Object, Selector) -> Object =
                std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
            send(receiver, sel_registerName(selector.as_ptr()))
        }
    }

    /// `[receiver selector:argument]` for a message that returns nothing.
    unsafe fn send_with(receiver: Object, selector: &std::ffi::CStr, argument: Object) {
        // SAFETY: as in `send`.
        unsafe {
            let send: unsafe extern "C" fn(Object, Selector, Object) =
                std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
            send(receiver, sel_registerName(selector.as_ptr()), argument)
        }
    }

    pub(super) fn install(decide: Box<dyn Fn() -> bool>) {
        DECIDE.with(|slot| *slot.borrow_mut() = Some(decide));
        // SAFETY: on the main thread, after the event loop set its
        // delegate; every pointer is checked before it is used.
        let added = unsafe {
            let application = objc_getClass(c"NSApplication".as_ptr());
            let shared = if application.is_null() {
                std::ptr::null_mut()
            } else {
                send(application, c"sharedApplication")
            };
            let delegate = if shared.is_null() {
                std::ptr::null_mut()
            } else {
                send(shared, c"delegate")
            };
            let added = !delegate.is_null()
                && class_addMethod(
                    object_getClass(delegate),
                    sel_registerName(c"applicationShouldTerminate:".as_ptr()),
                    should_terminate as *const c_void,
                    // NSApplicationTerminateReply (an NSUInteger), self,
                    // _cmd, the sender.
                    c"Q@:@".as_ptr(),
                ) != 0;
            // Handed over again, so an application that notes what its
            // delegate answers when it is set sees the new answer. The
            // event loop keeps its own hold on the delegate meanwhile.
            if added {
                send_with(shared, c"setDelegate:", std::ptr::null_mut());
                send_with(shared, c"setDelegate:", delegate);
            }
            added
        };
        if added {
            log::debug!("close: macOS asks before quitting");
        } else {
            log::warn!(
                "close: could not have macOS ask before quitting; Quit saves on the way out instead"
            );
        }
    }

    extern "C" fn should_terminate(_this: Object, _cmd: Selector, _sender: Object) -> usize {
        // Nothing may unwind out of here into AppKit: with the slot
        // somehow taken, the answer is the safe one.
        let quit = DECIDE.with(|slot| match slot.try_borrow() {
            Ok(decide) => decide.as_ref().is_none_or(|decide| decide()),
            Err(_) => false,
        });
        if quit { NOW } else { CANCEL }
    }
}

/// Tells the user the window could not start, in a dialog of the platform's
/// own, because the console the error would otherwise go to is not one a
/// double-clicked build has: on Windows a GUI subsystem binary has no
/// standard error, and the app was exiting with the reason written to
/// nowhere. The log file is named so the reader has something to attach.
/// https://github.com/jub0t/Concat/issues/135
pub fn report_startup_failure(error: &str) {
    let mut description = format!("Concat could not start.\n\n{error}");
    if let Some(path) = concat_host::logs::current() {
        description.push_str(&format!("\n\nLog: {}", path.display()));
    }
    rfd::MessageDialog::new()
        .set_level(rfd::MessageLevel::Error)
        .set_title("Concat")
        .set_description(description)
        .set_buttons(rfd::MessageButtons::Ok)
        .show();
}

/// Whether the strip should draw its own window buttons: everywhere the
/// platform's decorations were taken off, which is everywhere but macOS,
/// where the traffic lights stay the window's.
pub const OWN_WINDOW_BUTTONS: bool = !MACOS;

/// A shortcut as this platform writes it, from the parts a `@keys` takes:
/// `["Control", "Shift", "Z"]` reads ⇧⌘Z on a Mac and Ctrl+Shift+Z on
/// Windows and Linux, because Slint takes `Control` for ⌘ there. The same
/// parts as the binding in app.slint, so a menu row names the keys that
/// work on the machine it is shown on.
pub fn keys(parts: &[&str]) -> String {
    slint::Keys::from_parts(parts.iter().copied())
        .map(|keys| keys.to_string())
        .unwrap_or_default()
}

/// The delete key as this platform writes it: ⌫ on a Mac, Del elsewhere,
/// with Shift in front for the ripple delete. Either key deletes
/// (app.slint); these are the names each platform's own menus use.
pub fn delete_key(shift: bool) -> String {
    match (MACOS, shift) {
        (true, false) => "⌫".into(),
        (true, true) => "⇧⌫".into(),
        (false, false) => "Del".into(),
        (false, true) => "Shift+Del".into(),
    }
}

/// Minimises the window: the strip's first button.
pub fn minimize(window: &slint::Window) {
    use slint::winit_030::WinitWindowAccessor;
    window.with_winit_window(|window| {
        window.set_minimized(true);
    });
}

/// Maximises a window that opened larger than its screen. The window asks
/// for 1400 by 900 and may not shrink past 900 by 560, both in logical
/// pixels, and a 1920 by 1080 laptop at 150 % has 1280 by 720 of them less
/// its taskbar: the window opened past the screen's edges, with its corner
/// handles out of reach, and could not be moved back or made smaller
/// (#347). Maximised it fills the work area, taskbar and all, and the
/// title strip's double-click restores it.
/// macOS shrinks a window to its screen by itself, so there it is left be.
fn fit_to_screen(window: &WinitWindow) {
    if cfg!(target_os = "macos") {
        return;
    }
    let Some(monitor) = window.current_monitor() else {
        return;
    };
    let (screen, size) = (monitor.size(), window.outer_size());
    // A taskbar or a dock takes up to about a tenth of the height; winit
    // knows the monitor and not its work area.
    let room = f64::from(screen.height) * 0.9;
    if size.width > screen.width || f64::from(size.height) > room {
        log::info!(
            "display: the window's {}x{} does not fit the screen's {}x{} · maximised",
            size.width,
            size.height,
            screen.width,
            screen.height
        );
        window.set_maximized(true);
    }
}

/// Whether the window is currently maximised, for the strip to pick the
/// maximise or the restore glyph. False where there is no such state.
pub fn is_maximized(window: &slint::Window) -> bool {
    use slint::winit_030::WinitWindowAccessor;
    window
        .with_winit_window(|window| window.is_maximized())
        .unwrap_or(false)
}

/// Starts a window drag from the title strip.
pub fn begin_drag(window: &slint::Window) {
    use slint::winit_030::WinitWindowAccessor;
    window.with_winit_window(|window| {
        let _ = window.drag_window();
    });
}

/// Maximises the window, or restores it: the title strip's double-click.
pub fn toggle_maximize(window: &slint::Window) {
    use slint::winit_030::WinitWindowAccessor;
    window.with_winit_window(|window| {
        window.set_maximized(!window.is_maximized());
    });
}

/// Asks for a folder, starting at `start` when there is one.
pub fn pick_folder(title: &str, start: &str) -> Option<PathBuf> {
    let mut dialog = rfd::FileDialog::new().set_title(title);
    if let Some(folder) = dialog_start(Path::new(start.trim())) {
        dialog = dialog.set_directory(folder);
    }
    dialog.pick_folder()
}

/// Where a dialog asked to open at `wanted` opens: there when it is a
/// folder, else the nearest folder above it, else nowhere in particular,
/// and the system chooses. A folder that is not there yet is common: the
/// first run's Concat folder on the desktop, made with the first project,
/// or a project's frames folder before its first saved frame. GNOME's
/// portal answers one with an "Unable to find" error and the window waited
/// on it until GNOME called it unresponsive; other systems open somewhere
/// unrelated. A path walked up to nothing - empty, relative to a folder
/// that is not there, on a drive not plugged in - gives none.
/// https://github.com/jub0t/Concat/issues/331
fn dialog_start(wanted: &Path) -> Option<&Path> {
    wanted
        .ancestors()
        .filter(|folder| !folder.as_os_str().is_empty())
        .find(|folder| folder.is_dir())
}

/// Opens a web address in the system's browser: the launch screen's
/// guides, the repository, the release notes, through the platform's
/// opener. An address that goes nowhere says why. Web addresses only: the
/// system's opener runs a program as readily as it opens a page, and some
/// of these come from outside.
pub fn open_link(url: &str) -> Result<(), String> {
    let plain = ["http://127.0.0.1:", "http://localhost:"];
    if !url.starts_with("https://") && !plain.iter().any(|local| url.starts_with(local)) {
        return Err("not a web address".to_owned());
    }
    opener::open(url).map_err(|error| error.to_string())
}

/// Asks where to write a file, starting in `directory` - or the nearest
/// folder above it, when it is not made yet; see [`dialog_start`] - with
/// `name` filled in, limited to the family `filter` names. None when the
/// dialog was dismissed.
pub fn save_file(
    title: &str,
    directory: &std::path::Path,
    name: &str,
    filter: (&str, &[&str]),
) -> Option<PathBuf> {
    let (family, extensions) = filter;
    let mut dialog = rfd::FileDialog::new()
        .set_title(title)
        .set_file_name(name)
        .add_filter(family, extensions);
    if let Some(folder) = dialog_start(directory) {
        dialog = dialog.set_directory(folder);
    }
    dialog.save_file()
}

/// Asks for files. `filter` names a family and its extensions, and limits
/// the dialog to them.
pub fn pick_files(title: &str, filter: Option<(&str, &[&str])>) -> Option<Vec<PathBuf>> {
    let mut dialog = rfd::FileDialog::new().set_title(title);
    if let Some((name, extensions)) = filter {
        dialog = dialog.add_filter(name, extensions);
    }
    dialog.pick_files()
}

/// Shows a written file in the platform's file manager, which is another
/// program and may know the file by another path; see
/// [`concat_host::dirs::seen_from_outside`].
pub fn reveal(path: &str) -> Result<(), String> {
    let path = concat_host::dirs::seen_from_outside(std::path::Path::new(path));
    opener::reveal(path).map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A menu row names the keys the way the platform it runs on does:
    /// the Mac's glyphs there, Ctrl and Shift spelled out everywhere else.
    #[test]
    fn shortcuts_read_the_way_the_platform_writes_them() {
        if cfg!(target_os = "macos") {
            assert_eq!(keys(&["Control", "Shift", "Z"]), "⇧⌘Z");
            assert_eq!(keys(&["Control", ","]), "⌘,");
            assert_eq!(delete_key(true), "⇧⌫");
        } else {
            assert_eq!(keys(&["Control", "Shift", "Z"]), "Ctrl+Shift+Z");
            assert_eq!(keys(&["Control", ","]), "Ctrl+,");
            assert_eq!(delete_key(true), "Shift+Del");
        }
    }

    /// The frame's edges resize, corners diagonally, and the middle of the
    /// window is nobody's edge.
    #[test]
    fn a_press_near_the_frame_finds_its_edge() {
        let at = |x, y| edge_at(x, y, 1000.0, 800.0, 6.0);
        assert_eq!(at(500.0, 400.0), None);
        assert_eq!(at(2.0, 400.0), Some(ResizeDirection::West));
        assert_eq!(at(997.0, 400.0), Some(ResizeDirection::East));
        assert_eq!(at(500.0, 0.0), Some(ResizeDirection::North));
        assert_eq!(at(500.0, 799.0), Some(ResizeDirection::South));
        assert_eq!(at(1.0, 1.0), Some(ResizeDirection::NorthWest));
        assert_eq!(at(999.0, 799.0), Some(ResizeDirection::SouthEast));
        assert_eq!(at(6.0, 400.0), None);
    }

    /// The handler's focus callback runs once for each time the window
    /// gains the focus, never as it loses it, and not for other events.
    #[test]
    fn coming_back_to_the_window_is_reported_and_leaving_it_is_not() {
        let gained = std::rc::Rc::new(std::cell::Cell::new(0));
        let counter = std::rc::Rc::clone(&gained);
        let handler =
            DropHandler::new(|_| {}, || {}, move || counter.set(counter.get() + 1), || {});
        handler.focus_event(&WindowEvent::Focused(false));
        handler.focus_event(&WindowEvent::RedrawRequested);
        assert_eq!(gained.get(), 0);
        handler.focus_event(&WindowEvent::Focused(true));
        assert_eq!(gained.get(), 1);
        handler.focus_event(&WindowEvent::Focused(false));
        handler.focus_event(&WindowEvent::CloseRequested);
        handler.focus_event(&WindowEvent::Focused(true));
        assert_eq!(gained.get(), 2);
    }

    /// A dialog opens in the folder it was asked for, or the nearest one
    /// above it that is there, or, with nothing there, where the system
    /// likes.
    #[test]
    fn a_dialog_starts_in_the_nearest_folder_that_exists() {
        let root = std::env::temp_dir().join(format!("concat-dialog-start-{}", std::process::id()));
        let made = root.join("made");
        std::fs::create_dir_all(&made).unwrap();
        let file = made.join("clip.mov");
        std::fs::write(&file, b"x").unwrap();

        assert_eq!(dialog_start(&made), Some(made.as_path()));
        assert_eq!(dialog_start(&made.join("Concat")), Some(made.as_path()));
        assert_eq!(
            dialog_start(&made.join("not").join("yet").join("made")),
            Some(made.as_path())
        );
        assert_eq!(dialog_start(&file), Some(made.as_path()));
        assert_eq!(dialog_start(Path::new("")), None);
        let nowhere = format!("concat-nowhere-{}", std::process::id());
        assert_eq!(dialog_start(&Path::new(&nowhere).join("inner")), None);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A save dialog for a folder a project makes only at its first save
    /// - Save Frame's frames folder - opens in the project's folder.
    #[test]
    fn a_save_dialog_for_a_folder_not_made_yet_opens_in_the_project() {
        let project =
            std::env::temp_dir().join(format!("concat-save-start-{}", std::process::id()));
        std::fs::create_dir_all(&project).unwrap();
        let frames = project.join("frames");
        assert!(!frames.exists());
        assert_eq!(dialog_start(&frames), Some(project.as_path()));
        std::fs::create_dir_all(&frames).unwrap();
        assert_eq!(dialog_start(&frames), Some(frames.as_path()));
        let _ = std::fs::remove_dir_all(&project);
    }
}
