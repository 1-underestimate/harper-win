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
/// Physical width of the docked problems panel.
const PANEL_WIDTH: u32 = 360;
/// Physical gap kept between the panel and the monitor edges it docks to.
const PANEL_MARGIN: i32 = 12;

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

    // ponytail: Windows-only toggle for now; macOS/Linux get no shortcut until someone asks for
    // one, since the highlighter here has no menu-bar/tray surface to hang a toggle off instead.
    /// Kept alive for the app's lifetime: `GlobalHotKeyManager` unregisters its hotkeys on drop.
    /// Never read otherwise, hence the allow.
    #[cfg(windows)]
    #[allow(dead_code)]
    hotkey_manager: Option<GlobalHotKeyManager>,
    #[cfg(windows)]
    panel_hotkey_id: Option<u32>,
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
            #[cfg(windows)]
            hotkey_manager,
            #[cfg(windows)]
            panel_hotkey_id,
        }
    }

    /// Refreshes lint geometry from the OS broker inside the event loop so repaint requests happen on
    /// the same thread that owns the overlay windows.
    fn read_rect_updates(&mut self) {
        let rects = self.os_broker.get_boxes(self.lint_text.as_mut());

        self.last_first_lint_rect = rects.first().map(|lint| lint.rect);
        if self.panel_visible {
            self.redock_panel_to_first_lint();
        }

        self.render_state.set_rects(rects);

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

    /// Docks the panel window to the right edge of `panel_monitors[index]`, leaving `PANEL_MARGIN`
    /// of space on every side.
    fn dock_panel_to_monitor(&self, index: usize) {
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

        let x = position.x + size.width as i32 - PANEL_WIDTH as i32 - PANEL_MARGIN;
        let y = position.y + PANEL_MARGIN;
        let height = size.height.saturating_sub(2 * PANEL_MARGIN as u32);

        panel.set_placement(
            PhysicalPosition::new(x, y),
            PhysicalSize::new(PANEL_WIDTH, height),
        );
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
    }

    /// Drains pending global-hotkey events and toggles the panel on a matching key-down.
    #[cfg(windows)]
    fn poll_hotkey(&mut self) {
        let Some(hotkey_id) = self.panel_hotkey_id else {
            return;
        };

        while let Ok(event) = GlobalHotKeyEvent::receiver().try_recv() {
            if event.id == hotkey_id && event.state == HotKeyState::Pressed {
                self.toggle_panel();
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
