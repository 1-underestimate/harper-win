use std::time::{Duration, Instant};

use winit::application::ApplicationHandler;
use winit::dpi::{PhysicalPosition, PhysicalSize};
use winit::event::{ElementState, MouseButton, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::monitor::MonitorHandle;
#[cfg(target_os = "macos")]
use winit::platform::macos::{ActivationPolicy, EventLoopBuilderExtMacOS};
use winit::window::WindowId;

use super::AddToDictionary;
use super::DisableRule;
use super::Error;
use super::IgnoreLint;
use super::RefreshConfig;
use super::render_state::{HitTarget, RenderState};
use super::window::{Window, WindowKind};
use crate::os_broker::{LintText, OsBroker};
use crate::rect::{ActionableLint, Rect};
#[cfg(windows)]
use global_hotkey::hotkey::{Code, HotKey, Modifiers};
#[cfg(windows)]
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};

const DEFAULT_READ_INTERVAL: Duration = Duration::from_nanos(16_666_667);
const CONFIG_POLL_INTERVAL: Duration = Duration::from_secs(1);
/// Physical width of the docked problems panel before the user resizes it.
const PANEL_WIDTH: u32 = 360;
/// Physical gap kept between the panel and the monitor edges it docks to.
const PANEL_MARGIN: i32 = 12;

/// Shortest the auto-sized panel is ever allowed to be, regardless of how few lints there are.
const PANEL_MIN_HEIGHT: u32 = 180;
/// Largest fraction of the monitor's height the auto-sized panel may take up, so a long lint list
/// can't grow it to fill the screen -- the original complaint this feature replaced.
const PANEL_MAX_HEIGHT_FRACTION: f64 = 0.55;
/// Rough physical height of one panel row (message plus its suggestion buttons), used to size the
/// panel before egui has actually laid the rows out.
const PANEL_ROW_HEIGHT_ESTIMATE: u32 = 92;
/// Physical height reserved for the panel's header and footer combined.
const PANEL_HEADER_FOOTER_HEIGHT: u32 = 90;

/// Bounds applied when the user drags one of the panel's resize grips.
const PANEL_RESIZE_MIN_WIDTH: u32 = 260;
const PANEL_RESIZE_MAX_WIDTH: u32 = 640;
const PANEL_RESIZE_MIN_HEIGHT: u32 = 160;

/// Computes the panel's auto-sized height in physical pixels from its lint count: a fixed
/// header/footer allowance plus one row-height estimate per lint, clamped between a usable minimum
/// and a fraction of the monitor's height.
///
/// The row estimate is only approximate -- egui hasn't laid the rows out yet when this runs -- so
/// the panel can end up slightly taller or shorter than its actual content until the lint count next
/// changes. That's an acceptable trade-off against reflowing (and resizing the native window) every
/// frame.
fn desired_panel_height(row_count: usize, monitor_height: u32) -> u32 {
    let content_height = PANEL_HEADER_FOOTER_HEIGHT + row_count as u32 * PANEL_ROW_HEIGHT_ESTIMATE;
    // `.max(PANEL_MIN_HEIGHT)` keeps `max_height >= PANEL_MIN_HEIGHT` so the clamp below can never
    // be given a max smaller than its min, even on a very short monitor.
    let max_height = ((monitor_height as f64) * PANEL_MAX_HEIGHT_FRACTION) as u32;

    content_height.clamp(PANEL_MIN_HEIGHT, max_height.max(PANEL_MIN_HEIGHT))
}

/// Owns the winit event loop and the overlay windows created for each monitor.
///
/// `WindowManager` is intentionally separate from `Highlighter` because winit event-loop ownership
/// is a process-level concern. It also keeps monitor enumeration, native window lifecycle, and event
/// dispatch out of the public highlighter API.
pub struct WindowManager {
    event_loop: EventLoop<()>,
    context: egui::Context,
    rects: Vec<ActionableLint>,
    os_broker: Box<dyn OsBroker>,
    lint_text: LintText,
    ignore_lint: IgnoreLint,
    add_to_dictionary: AddToDictionary,
    disable_rule: DisableRule,
    refresh_config: RefreshConfig,
}

pub struct WindowManagerCallbacks {
    pub lint_text: LintText,
    pub ignore_lint: IgnoreLint,
    pub add_to_dictionary: AddToDictionary,
    pub disable_rule: DisableRule,
    pub refresh_config: RefreshConfig,
}

impl WindowManager {
    /// Creates the event loop before windows exist because winit requires window creation to happen
    /// from inside that loop's lifecycle callbacks.
    pub fn new(
        context: egui::Context,
        os_broker: Box<dyn OsBroker>,
        callbacks: WindowManagerCallbacks,
    ) -> Result<Self, Error> {
        let mut event_loop_builder = EventLoop::builder();

        #[cfg(target_os = "macos")]
        event_loop_builder
            .with_activation_policy(ActivationPolicy::Accessory)
            .with_default_menu(false);

        Ok(Self {
            event_loop: event_loop_builder.build()?,
            context,
            rects: Vec::new(),
            os_broker,
            lint_text: callbacks.lint_text,
            ignore_lint: callbacks.ignore_lint,
            add_to_dictionary: callbacks.add_to_dictionary,
            disable_rule: callbacks.disable_rule,
            refresh_config: callbacks.refresh_config,
        })
    }

    /// Seeds externally supplied lint rectangles before the event loop takes ownership of rendering.
    pub fn set_rects(&mut self, rects: Vec<ActionableLint>) {
        self.rects = rects;
    }

    /// Transfers ownership into winit's application handler because `run_app` owns the process-level
    /// event loop until the overlay exits.
    pub fn run_window_for_each_monitor(self) -> Result<(), Error> {
        let mut app = WindowManagerApp::new(
            self.context,
            self.rects,
            self.os_broker,
            WindowManagerCallbacks {
                lint_text: self.lint_text,
                ignore_lint: self.ignore_lint,
                add_to_dictionary: self.add_to_dictionary,
                disable_rule: self.disable_rule,
                refresh_config: self.refresh_config,
            },
        );

        self.event_loop.set_control_flow(ControlFlow::WaitUntil(
            Instant::now() + DEFAULT_READ_INTERVAL,
        ));
        let result = self.event_loop.run_app(&mut app);

        if let Some(error) = app.error {
            return Err(error);
        }

        result.map_err(Error::from)
    }
}

struct WindowManagerApp {
    context: egui::Context,
    windows: Vec<Window>,
    render_state: RenderState,
    os_broker: Box<dyn OsBroker>,
    lint_text: LintText,
    read_interval: Duration,
    last_read: Instant,
    last_config_poll: Instant,
    refresh_config: RefreshConfig,
    hovered_lint: Option<usize>,
    cursor_hittest_enabled: bool,
    error: Option<Error>,

    /// Physical position, size, and scale factor of every monitor, cached at startup so the panel
    /// can be redocked without re-querying winit on every rect update.
    panel_monitors: Vec<(PhysicalPosition<i32>, PhysicalSize<u32>, f64)>,
    /// Index into `panel_monitors` the panel is currently docked to. `None` before it has ever
    /// been placed. Repositioning is skipped once the target monitor stops changing, so a visible
    /// panel isn't moved every frame.
    panel_monitor: Option<usize>,
    /// Top-left of the most recent frame's first lint rect, in global logical coordinates. Cached
    /// so the panel can be redocked the instant it's shown, without waiting for the next read.
    last_first_lint_rect: Option<Rect>,
    panel_visible: bool,

    /// Physical position/size the panel window is currently placed at. Tracked so a resize can grow
    /// the panel from a fixed edge (width grows leftward, height grows downward) instead of moving
    /// the window's top-left corner, and so redocking can skip `set_placement` when nothing changed.
    panel_position: PhysicalPosition<i32>,
    panel_size: PhysicalSize<u32>,
    /// Set once the user drags the panel's bottom resize grip. After that, lint-count changes stop
    /// auto-sizing the panel's height -- only auto-redocking (moving it to a different monitor)
    /// still happens.
    panel_height_pinned: bool,

    // ponytail: Windows-only toggle for now; macOS/Linux get no shortcut until someone asks for
    // one, since the highlighter here has no menu-bar/tray surface to hang a toggle off instead.
    /// Kept alive for the app's lifetime: `GlobalHotKeyManager` unregisters its hotkeys on drop.
    /// Never read otherwise, hence the allow.
    #[cfg(windows)]
    #[allow(dead_code)]
    hotkey_manager: Option<GlobalHotKeyManager>,
    #[cfg(windows)]
    panel_hotkey_id: Option<u32>,

    /// Alt+Up / Alt+Down / Alt+Enter, registered only while the panel is visible so they cannot
    /// shadow other applications' shortcuts the rest of the time. The user asked for exactly this:
    /// plain keys collide with whatever app is focused, a modifier chord does not.
    #[cfg(windows)]
    nav_hotkeys: Option<[HotKey; 3]>,
    #[cfg(windows)]
    nav_hotkey_ids: Option<[u32; 3]>,
}

impl WindowManagerApp {
    /// Builds the mutable application state consumed by winit callbacks after `WindowManager` gives
    /// up direct control of the event loop.
    fn new(
        context: egui::Context,
        rects: Vec<ActionableLint>,
        os_broker: Box<dyn OsBroker>,
        callbacks: WindowManagerCallbacks,
    ) -> Self {
        let read_interval = DEFAULT_READ_INTERVAL;

        // Registration must happen on the thread that will run the win32 event loop (see the
        // `global_hotkey` crate docs); `WindowManagerApp::new` runs synchronously on that thread
        // just before `run_app` takes over, so this satisfies that requirement.
        #[cfg(windows)]
        let (hotkey_manager, panel_hotkey_id) = match GlobalHotKeyManager::new() {
            Ok(manager) => {
                let hotkey = HotKey::new(Some(Modifiers::CONTROL | Modifiers::SHIFT), Code::KeyH);
                match manager.register(hotkey) {
                    Ok(()) => (Some(manager), Some(hotkey.id())),
                    Err(error) => {
                        // Another app may already own Ctrl+Shift+H; the panel just has no
                        // keyboard toggle in that case instead of failing to start.
                        tracing::error!("failed to register problems-panel hotkey: {error}");
                        (None, None)
                    }
                }
            }
            Err(error) => {
                tracing::error!("failed to create global hotkey manager: {error}");
                (None, None)
            }
        };

        Self {
            context,
            windows: Vec::new(),
            render_state: RenderState::new(
                rects,
                callbacks.ignore_lint,
                callbacks.add_to_dictionary,
                callbacks.disable_rule,
            ),
            os_broker,
            lint_text: callbacks.lint_text,
            read_interval,
            last_read: Instant::now() - read_interval,
            last_config_poll: Instant::now(),
            refresh_config: callbacks.refresh_config,
            hovered_lint: None,
            cursor_hittest_enabled: false,
            error: None,
            panel_monitors: Vec::new(),
            panel_monitor: None,
            last_first_lint_rect: None,
            panel_visible: false,
            panel_position: PhysicalPosition::new(0, 0),
            panel_size: PhysicalSize::new(PANEL_WIDTH, PANEL_MIN_HEIGHT),
            panel_height_pinned: false,
            #[cfg(windows)]
            hotkey_manager,
            #[cfg(windows)]
            panel_hotkey_id,
            nav_hotkeys: None,
            nav_hotkey_ids: None,
        }
    }

    /// Refreshes lint geometry from the OS broker inside the event loop so repaint requests happen on
    /// the same thread that owns the overlay windows.
    fn read_rect_updates(&mut self) {
        let rects = self.os_broker.get_boxes(self.lint_text.as_mut());

        self.last_first_lint_rect = rects.first().map(|lint| lint.rect);
        // `set_rects` runs before any redocking so the panel's auto-height calculation below sees
        // this frame's lint count instead of lagging one read behind.
        self.render_state.set_rects(rects);

        if self.panel_visible {
            self.redock_panel_to_first_lint();
            // `redock_panel_to_first_lint` only re-docks when the panel's target monitor changes, so
            // a lint-count change on the same monitor still needs its own height recompute here.
            // `dock_panel_to_monitor` no-ops when nothing actually changed, so this is cheap.
            if let Some(monitor_index) = self.panel_monitor {
                self.dock_panel_to_monitor(monitor_index);
            }
        }

        for window in &self.windows {
            window.request_redraw();
        }
    }

    fn refresh_config(&mut self) {
        (self.refresh_config)();
    }

    /// Toggles native click-through behavior based on the cursor's current interactive Harper target,
    /// keeping editor clicks from being swallowed when the pointer is outside highlights and popups.
    fn update_cursor_hittest(&mut self, event_loop: &ActiveEventLoop) {
        let Some(cursor_pos) = self.os_broker.cursor_position() else {
            return;
        };

        let hit_target = self.render_state.hit_target_at_pos(cursor_pos);
        self.hovered_lint = match hit_target {
            HitTarget::Lint(index) => Some(index),
            HitTarget::Popup | HitTarget::None => None,
        };

        let should_enable_hittest = !matches!(hit_target, HitTarget::None);

        if self.cursor_hittest_enabled == should_enable_hittest {
            return;
        }

        for window in &self.windows {
            // The panel is a normal interactive window, not a click-through overlay; its
            // hit-testing must stay permanently on.
            if window.kind() == WindowKind::Panel {
                continue;
            }

            if let Err(error) = window.set_cursor_hittest(should_enable_hittest) {
                self.error = Some(error);
                event_loop.exit();
                return;
            }
        }

        self.cursor_hittest_enabled = should_enable_hittest;
    }

    /// Opens or replaces the popup only when the actual click target is a lint, leaving popup clicks
    /// for egui controls such as the close button.
    fn select_hit_lint(&mut self) {
        let Some(cursor_pos) = self.os_broker.cursor_position() else {
            return;
        };

        let HitTarget::Lint(index) = self.render_state.hit_target_at_pos(cursor_pos) else {
            return;
        };

        self.render_state.set_highlighted_lint(Some(index));

        for window in &self.windows {
            window.request_redraw();
        }
    }

    /// Finds which cached monitor contains a global logical point.
    ///
    /// Lint rects are logical, `panel_monitors` is physical, so the point is converted with that
    /// monitor's own scale factor before the bounds check (correct even across monitors with
    /// different DPI scales, though on this machine every scale factor is 1.0).
    fn monitor_index_for_logical_point(&self, x: f64, y: f64) -> Option<usize> {
        self.panel_monitors
            .iter()
            .position(|&(position, size, scale)| {
                let physical_x = x * scale;
                let physical_y = y * scale;
                physical_x >= f64::from(position.x)
                    && physical_x < f64::from(position.x) + f64::from(size.width)
                    && physical_y >= f64::from(position.y)
                    && physical_y < f64::from(position.y) + f64::from(size.height)
            })
    }

    /// Docks the panel window to the right edge of `panel_monitors[index]`, vertically centered
    /// (not the full monitor height -- an oversized panel was the original complaint this replaced).
    ///
    /// The height is content-driven (see `desired_panel_height`) unless the user has resized the
    /// panel themselves, in which case `panel_height_pinned` keeps their choice. Width only ever
    /// comes from the user's own resize (or the `PANEL_WIDTH` default), since nothing here needs to
    /// auto-size it. `set_placement` is skipped when the computed placement matches what's already
    /// there, so lint-count changes that don't move the needle don't spam window resizes.
    fn dock_panel_to_monitor(&mut self, index: usize) {
        let Some((position, size, _scale)) = self.panel_monitors.get(index).copied() else {
            return;
        };
        let Some(panel) = self
            .windows
            .iter()
            .find(|window| window.kind() == WindowKind::Panel)
        else {
            return;
        };

        let height = if self.panel_height_pinned {
            self.panel_size.height
        } else {
            desired_panel_height(self.render_state.lint_count(), size.height)
        };
        let width = self.panel_size.width;

        let x = position.x + size.width as i32 - width as i32 - PANEL_MARGIN;
        let y = position.y + (size.height as i32 - height as i32) / 2;

        let placement_position = PhysicalPosition::new(x, y);
        let placement_size = PhysicalSize::new(width, height);

        if placement_position == self.panel_position && placement_size == self.panel_size {
            return;
        }

        panel.set_placement(placement_position, placement_size);
        self.panel_position = placement_position;
        self.panel_size = placement_size;
    }

    /// Applies an accumulated panel resize-grip drag (in logical px, from `RenderState`) to the
    /// panel's physical placement.
    ///
    /// Growing the width keeps the right edge fixed (the panel stays docked there); growing the
    /// height keeps the top edge fixed (dragging the bottom grip down grows the panel downward).
    /// Marks the height pinned so subsequent lint-count changes stop overriding the user's choice.
    fn apply_panel_resize(&mut self, delta_logical: egui::Vec2) {
        let Some(monitor_index) = self.panel_monitor else {
            return;
        };
        let Some(&(_monitor_position, monitor_size, scale)) =
            self.panel_monitors.get(monitor_index)
        else {
            return;
        };
        let Some(panel) = self
            .windows
            .iter()
            .find(|window| window.kind() == WindowKind::Panel)
        else {
            return;
        };

        let max_height = monitor_size
            .height
            .saturating_sub(2 * PANEL_MARGIN as u32)
            .max(PANEL_RESIZE_MIN_HEIGHT);

        let new_width = (f64::from(self.panel_size.width) + f64::from(delta_logical.x) * scale)
            .clamp(
                f64::from(PANEL_RESIZE_MIN_WIDTH),
                f64::from(PANEL_RESIZE_MAX_WIDTH),
            ) as u32;
        let new_height = (f64::from(self.panel_size.height) + f64::from(delta_logical.y) * scale)
            .clamp(f64::from(PANEL_RESIZE_MIN_HEIGHT), f64::from(max_height))
            as u32;

        let x = self.panel_position.x + self.panel_size.width as i32 - new_width as i32;
        let y = self.panel_position.y;

        let placement_position = PhysicalPosition::new(x, y);
        let placement_size = PhysicalSize::new(new_width, new_height);

        panel.set_placement(placement_position, placement_size);
        self.panel_position = placement_position;
        self.panel_size = placement_size;
        self.panel_height_pinned = true;
    }

    /// Moves the panel to whichever monitor holds the first current lint rect.
    ///
    /// A no-op when there is no lint, no matching monitor, or the panel is already docked to that
    /// monitor -- the last case keeps a visible panel from being repositioned every frame.
    fn redock_panel_to_first_lint(&mut self) {
        let Some(rect) = self.last_first_lint_rect else {
            return;
        };
        let Some(index) = self.monitor_index_for_logical_point(rect.x, rect.y) else {
            return;
        };
        if self.panel_monitor == Some(index) {
            return;
        }

        self.panel_monitor = Some(index);
        self.dock_panel_to_monitor(index);
    }

    /// Shows or hides the panel window, keeping `panel_visible` in sync with what's on screen.
    fn set_panel_visible(&mut self, visible: bool) {
        let Some(panel) = self
            .windows
            .iter()
            .find(|window| window.kind() == WindowKind::Panel)
        else {
            return;
        };

        panel.set_visible(visible);
        if visible {
            panel.request_redraw();
        }
        self.panel_visible = visible;

        #[cfg(windows)]
        self.set_nav_hotkeys_registered(visible);
    }

    /// Registers or unregisters the panel-navigation chords alongside panel visibility.
    #[cfg(windows)]
    fn set_nav_hotkeys_registered(&mut self, registered: bool) {
        let Some(manager) = self.hotkey_manager.as_ref() else {
            return;
        };

        if registered && self.nav_hotkeys.is_none() {
            let hotkeys = [
                HotKey::new(Some(Modifiers::ALT), Code::ArrowUp),
                HotKey::new(Some(Modifiers::ALT), Code::ArrowDown),
                HotKey::new(Some(Modifiers::ALT), Code::Enter),
            ];

            match manager.register_all(&hotkeys) {
                Ok(()) => {
                    self.nav_hotkey_ids = Some([hotkeys[0].id(), hotkeys[1].id(), hotkeys[2].id()]);
                    self.nav_hotkeys = Some(hotkeys);
                }
                Err(error) => {
                    tracing::error!("failed to register panel navigation hotkeys: {error}");
                }
            }
        } else if !registered && let Some(hotkeys) = self.nav_hotkeys.take() {
            if let Err(error) = manager.unregister_all(&hotkeys) {
                tracing::error!("failed to unregister panel navigation hotkeys: {error}");
            }
            self.nav_hotkey_ids = None;
        }
    }

    /// Drains pending global-hotkey events and toggles the panel on a matching key-down.
    #[cfg(windows)]
    fn poll_hotkey(&mut self) {
        while let Ok(event) = GlobalHotKeyEvent::receiver().try_recv() {
            if event.state != HotKeyState::Pressed {
                continue;
            }

            if self.panel_hotkey_id == Some(event.id) {
                self.toggle_panel();
                continue;
            }

            let Some([up_id, down_id, enter_id]) = self.nav_hotkey_ids else {
                continue;
            };

            if event.id == up_id {
                self.render_state.panel_step_selection(false);
            } else if event.id == down_id {
                self.render_state.panel_step_selection(true);
            } else if event.id == enter_id {
                self.render_state.apply_panel_selection();
            } else {
                continue;
            }

            // The selection drives both the panel rows and the overlay card, so everything
            // repaints.
            for window in &self.windows {
                window.request_redraw();
            }
        }
    }

    #[cfg(windows)]
    fn toggle_panel(&mut self) {
        if self.panel_visible {
            self.set_panel_visible(false);
            return;
        }

        self.redock_panel_to_first_lint();
        // The lint count (and thus the panel's auto-sized height) may have changed while the panel
        // was hidden -- `read_rect_updates` skips recomputing it for an invisible panel, so catch up
        // here. A no-op when nothing actually changed.
        if let Some(monitor_index) = self.panel_monitor {
            self.dock_panel_to_monitor(monitor_index);
        }
        self.set_panel_visible(true);
    }
}

fn monitor_refresh_interval(monitor: &MonitorHandle) -> Option<Duration> {
    monitor
        .refresh_rate_millihertz()
        .filter(|refresh_rate| *refresh_rate > 0)
        .map(|refresh_rate| Duration::from_nanos(1_000_000_000_000 / u64::from(refresh_rate)))
}

impl ApplicationHandler for WindowManagerApp {
    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        let now = Instant::now();

        if now.duration_since(self.last_read) >= self.read_interval {
            self.read_rect_updates();
            self.last_read = now;
        }

        if self.render_state.take_panel_close_request() {
            self.set_panel_visible(false);
        }

        if let Some(delta) = self.render_state.take_panel_resize() {
            self.apply_panel_resize(delta);
        }

        if now.duration_since(self.last_config_poll) >= CONFIG_POLL_INTERVAL {
            self.refresh_config();
            self.last_config_poll = now;
        }

        self.update_cursor_hittest(event_loop);

        #[cfg(windows)]
        self.poll_hotkey();

        let next_read = self.last_read + self.read_interval;
        let next_config_poll = self.last_config_poll + CONFIG_POLL_INTERVAL;
        event_loop.set_control_flow(ControlFlow::WaitUntil(next_read.min(next_config_poll)));
    }

    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if !self.windows.is_empty() {
            return;
        }

        let monitors = event_loop.available_monitors().collect::<Vec<_>>();

        if let Some(refresh_interval) = monitors.iter().filter_map(monitor_refresh_interval).min() {
            self.read_interval = refresh_interval;
        }

        self.panel_monitors = monitors
            .iter()
            .map(|monitor| (monitor.position(), monitor.size(), monitor.scale_factor()))
            .collect();

        for monitor in monitors.iter().cloned() {
            match pollster::block_on(Window::new(event_loop, monitor, self.context.clone())) {
                Ok(window) => self.windows.push(window),
                Err(error) => {
                    self.error = Some(error);
                    event_loop.exit();
                    return;
                }
            }
        }

        // The panel isn't tied to any one overlay monitor: start it on the primary monitor (or
        // the first available one on setups with no designated primary) and let
        // `redock_panel_to_first_lint` move it once lints exist elsewhere.
        let primary_index = event_loop
            .primary_monitor()
            .and_then(|primary| monitors.iter().position(|monitor| *monitor == primary));
        let Some(panel_monitor_index) =
            primary_index.or(if monitors.is_empty() { None } else { Some(0) })
        else {
            return;
        };

        match pollster::block_on(Window::new_with_kind(
            event_loop,
            monitors[panel_monitor_index].clone(),
            self.context.clone(),
            WindowKind::Panel,
        )) {
            Ok(panel) => {
                self.windows.push(panel);
                self.panel_monitor = Some(panel_monitor_index);
                self.dock_panel_to_monitor(panel_monitor_index);
                // The panel starts closed; the user opens it with the hotkey or its own toggle.
                self.set_panel_visible(false);
            }
            Err(error) => {
                self.error = Some(error);
                event_loop.exit();
            }
        }
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        window_id: WindowId,
        event: WindowEvent,
    ) {
        // Only overlay clicks select lints: the panel is an ordinary interactive window, and a
        // click on one of its buttons must not also hit-test the global cursor position against
        // lint rects that may happen to sit underneath the docked panel.
        let event_window_kind = self
            .windows
            .iter()
            .find(|window| window.id() == window_id)
            .map(Window::kind);

        let should_select_hit_lint = event_window_kind == Some(WindowKind::Overlay)
            && matches!(
                &event,
                WindowEvent::MouseInput {
                    state: ElementState::Pressed,
                    button: MouseButton::Left,
                    ..
                }
            );
        let should_render = matches!(&event, WindowEvent::RedrawRequested);

        if let Some(window) = self
            .windows
            .iter_mut()
            .find(|window| window.id() == window_id)
        {
            window.handle_event(&event);

            if should_render {
                window.render(&mut self.render_state);
            }
        }

        if should_select_hit_lint {
            self.select_hit_lint();
        }

        if matches!(&event, WindowEvent::CloseRequested) {
            // A close on the panel (its own X button, or Alt+F4 while it's focused) should just
            // hide the panel; only an overlay window closing means the whole highlighter exits.
            let is_panel = self
                .windows
                .iter()
                .find(|window| window.id() == window_id)
                .is_some_and(|window| window.kind() == WindowKind::Panel);

            if is_panel {
                self.set_panel_visible(false);
            } else {
                event_loop.exit();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desired_panel_height_with_no_rows_is_just_the_minimum() {
        // Header/footer alone (90) is below PANEL_MIN_HEIGHT (180), so the floor wins.
        assert_eq!(desired_panel_height(0, 2000), PANEL_MIN_HEIGHT);
    }

    #[test]
    fn desired_panel_height_with_one_row_fits_its_content() {
        let expected = PANEL_HEADER_FOOTER_HEIGHT + PANEL_ROW_HEIGHT_ESTIMATE;
        assert!(
            expected > PANEL_MIN_HEIGHT,
            "test assumes one row clears the floor"
        );
        assert_eq!(desired_panel_height(1, 2000), expected);
    }

    #[test]
    fn desired_panel_height_grows_with_row_count_until_clamped() {
        let three_rows = desired_panel_height(3, 2000);
        let six_rows = desired_panel_height(6, 2000);
        assert!(six_rows > three_rows);
    }

    #[test]
    fn desired_panel_height_clamps_at_the_monitor_fraction() {
        // A huge lint count on a modest monitor should hit the 0.55 ceiling, not keep growing.
        let monitor_height = 1000;
        let max_height = (monitor_height as f64 * PANEL_MAX_HEIGHT_FRACTION) as u32;

        assert_eq!(desired_panel_height(500, monitor_height), max_height);
    }

    #[test]
    fn desired_panel_height_never_drops_below_the_minimum_on_a_tiny_monitor() {
        // Even a monitor short enough that 55% of it is under PANEL_MIN_HEIGHT must not make the
        // clamp panic (min > max) or return something smaller than the floor.
        assert_eq!(desired_panel_height(0, 100), PANEL_MIN_HEIGHT);
    }
}
