use std::num::NonZeroU32;
use std::sync::Arc;

#[cfg(not(target_os = "windows"))]
use egui_wgpu::winit::Painter;
#[cfg(not(target_os = "windows"))]
use egui_wgpu::{RendererOptions, WgpuConfiguration, WgpuSetup};
use winit::dpi::{PhysicalPosition, PhysicalSize};
use winit::event::WindowEvent;
use winit::event_loop::ActiveEventLoop;
use winit::monitor::MonitorHandle;
#[cfg(target_os = "windows")]
use winit::platform::windows::WindowAttributesExtWindows;
use winit::window::{Window as WinitWindow, WindowButtons, WindowId, WindowLevel};

use super::Error;
#[cfg(target_os = "windows")]
use super::dcomp;
use super::render_state::RenderState;

/// What a highlighter window is for, which decides how it is created and what it draws.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowKind {
    /// The per-monitor transparent click-through overlay that draws highlights and the card.
    Overlay,
    /// The dockable problems panel: a normal interactive window listing every current lint.
    Panel,
}

/// A transparent click-through overlay window for one monitor.
///
/// `Window` owns the native winit window plus egui/wgpu integration required to render into it. It
/// deliberately does not own highlighter drawing decisions; those are supplied by `RenderState`
/// during each redraw.
///
/// Windows renders through [`dcomp::Renderer`] instead of `egui_wgpu`'s `Painter`, because a
/// surface created from a plain HWND cannot do per-pixel alpha there; see the `dcomp` module docs.
pub struct Window {
    inner: Arc<WinitWindow>,
    egui_state: egui_winit::State,
    kind: WindowKind,
    /// This window's top-left corner in global logical coordinates, handed to `RenderState` so
    /// global-space lint rectangles paint in the right place on non-primary monitors.
    view_origin: egui::Vec2,
    #[cfg(target_os = "windows")]
    renderer: dcomp::Renderer,
    #[cfg(not(target_os = "windows"))]
    painter: Painter,
    #[cfg(not(target_os = "windows"))]
    viewport_id: egui::ViewportId,
}

impl Window {
    pub async fn new(
        event_loop: &ActiveEventLoop,
        monitor: MonitorHandle,
        context: egui::Context,
    ) -> Result<Self, Error> {
        Self::new_with_kind(event_loop, monitor, context, WindowKind::Overlay).await
    }

    pub async fn new_with_kind(
        event_loop: &ActiveEventLoop,
        monitor: MonitorHandle,
        context: egui::Context,
        kind: WindowKind,
    ) -> Result<Self, Error> {
        let position = monitor.position();
        let size = monitor.size();
        #[allow(unused_mut)]
        let mut attributes = WinitWindow::default_attributes()
            .with_title("Harper")
            .with_inner_size(size)
            .with_position(position)
            .with_resizable(false)
            .with_enabled_buttons(WindowButtons::empty())
            .with_decorations(false)
            .with_transparent(true)
            .with_window_level(WindowLevel::AlwaysOnTop)
            .with_active(false);

        #[cfg(target_os = "windows")]
        {
            // Without a taskbar opt-out, Windows gives each per-monitor overlay its own taskbar
            // button, so an N-monitor setup clutters the taskbar with N buttons for windows the
            // user never interacts with directly.
            attributes = attributes.with_skip_taskbar(true);

            // `WS_EX_NOREDIRECTIONBITMAP`. The overlay's pixels reach the screen through a
            // DirectComposition visual composed over this window, so the window's own redirection
            // surface is never drawn into — and if it exists, its uninitialised contents show
            // through as an opaque rectangle underneath the composed output.
            attributes = attributes.with_no_redirection_bitmap(true);
        }

        let window = Arc::new(event_loop.create_window(attributes)?);

        let logical_position = position.to_logical::<f64>(window.scale_factor());
        let view_origin = egui::vec2(logical_position.x as f32, logical_position.y as f32);

        window.set_outer_position(PhysicalPosition::new(position.x, position.y));
        let _ = window.request_inner_size(PhysicalSize::new(size.width, size.height));

        // Only the click-through overlay wants hit-testing disabled; the panel is a normal
        // interactive window and must keep receiving pointer input.
        if kind == WindowKind::Overlay {
            window.set_cursor_hittest(false)?;
        }

        let viewport_id = egui::ViewportId::from_hash_of(window.id());

        let egui_state = egui_winit::State::new(
            context.clone(),
            viewport_id,
            event_loop,
            Some(window.scale_factor() as f32),
            window.theme(),
            None,
        );

        #[cfg(target_os = "windows")]
        let renderer = {
            // `context` is unused on this path: `dcomp::Renderer` is handed tessellated output
            // each frame rather than owning an egui context the way `Painter` does.
            let _ = context;
            dcomp::Renderer::new(event_loop, &window).await?
        };

        #[cfg(not(target_os = "windows"))]
        let painter = {
            let mut painter = Painter::new(
                context,
                WgpuConfiguration {
                    wgpu_setup: WgpuSetup::from_display_handle(event_loop.owned_display_handle()),
                    ..Default::default()
                },
                true,
                RendererOptions::default(),
            )
            .await;
            painter
                .set_window(viewport_id, Some(window.clone()))
                .await?;
            painter
        };

        window.request_redraw();

        Ok(Self {
            inner: window,
            egui_state,
            kind,
            view_origin,
            #[cfg(target_os = "windows")]
            renderer,
            #[cfg(not(target_os = "windows"))]
            painter,
            #[cfg(not(target_os = "windows"))]
            viewport_id,
        })
    }

    pub fn id(&self) -> WindowId {
        self.inner.id()
    }

    pub fn kind(&self) -> WindowKind {
        self.kind
    }

    pub fn request_redraw(&self) {
        self.inner.request_redraw();
    }

    /// Controls whether the transparent overlay can receive pointer events.
    ///
    /// Highlight windows are click-through by default so the underlying app remains usable. The
    /// window manager temporarily enables hit-testing when global cursor polling shows the pointer
    /// is over an interactive highlight or popup.
    pub fn set_cursor_hittest(&self, enabled: bool) -> Result<(), Error> {
        self.inner.set_cursor_hittest(enabled)?;

        Ok(())
    }

    /// Shows or hides the native window, used to open/close the problems panel without tearing
    /// down its GPU resources.
    pub fn set_visible(&self, visible: bool) {
        self.inner.set_visible(visible);
    }

    /// Repositions and resizes the window in one call, used to dock the problems panel to a
    /// monitor edge.
    pub fn set_placement(&self, position: PhysicalPosition<i32>, size: PhysicalSize<u32>) {
        self.inner.set_outer_position(position);
        let _ = self.inner.request_inner_size(size);
    }

    pub fn handle_event(&mut self, event: &WindowEvent) {
        let response = self.egui_state.on_window_event(&self.inner, event);

        if response.repaint {
            self.inner.request_redraw();
        }

        if let WindowEvent::Resized(size) = event
            && let (Some(width), Some(height)) =
                (NonZeroU32::new(size.width), NonZeroU32::new(size.height))
        {
            #[cfg(target_os = "windows")]
            self.renderer.resize(width, height);

            #[cfg(not(target_os = "windows"))]
            self.painter
                .on_window_resized(self.viewport_id, width, height);

            self.inner.request_redraw();
        }
    }

    pub fn render(&mut self, render_state: &mut RenderState) {
        render_state.set_view_origin(self.view_origin);

        let context = self.egui_state.egui_ctx().clone();
        let input = self.egui_state.take_egui_input(&self.inner);
        let kind = self.kind;
        let output = context.run_ui(input, |ui| match kind {
            WindowKind::Overlay => render_state.render(ui),
            // Distinct id namespace: the panel shares one egui context with the overlays, and
            // without this its auto-generated widget ids would collide with the card's.
            WindowKind::Panel => {
                ui.push_id("problems-panel", |ui| render_state.render_problems(ui));
            }
        });

        self.egui_state
            .handle_platform_output(&self.inner, output.platform_output);

        let clipped_primitives = context.tessellate(output.shapes, output.pixels_per_point);

        #[cfg(target_os = "windows")]
        self.renderer.render(
            output.pixels_per_point,
            &clipped_primitives,
            &output.textures_delta,
        );

        #[cfg(not(target_os = "windows"))]
        self.painter.paint_and_update_textures(
            self.viewport_id,
            output.pixels_per_point,
            [0.0, 0.0, 0.0, 0.0],
            &clipped_primitives,
            &output.textures_delta,
            Vec::new(),
        );
    }
}
