//! Windows-only render path: drives `egui_wgpu::Renderer` (the low-level API that
//! `egui_wgpu::winit::Painter` wraps) against a `wgpu::Surface` created from a DirectComposition
//! visual, instead of from the window directly.
//!
//! `Painter` always builds its surface with `instance.create_surface(window)`. On Windows that
//! surface only ever negotiates `wgpu::CompositeAlphaMode::Opaque` — measured for Vulkan, DX12,
//! and GL alike — so the overlay renders as an opaque rectangle no matter which backend is
//! picked. A surface created from an `IDCompositionVisual` instead negotiates `PreMultiplied` /
//! `PostMultiplied`, which is what per-pixel transparency needs. `Painter` has no hook to hand it
//! that kind of surface, so this module owns the composition device/target/visual and the render
//! loop itself, mirroring `Painter`'s decisions (adapter/device selection via
//! `egui_wgpu::RenderState::create`, `RendererOptions`, resize and lost-surface handling) rather
//! than inventing new ones.

use std::cell::RefCell;
use std::num::NonZeroU32;
use std::sync::Arc;

use egui_wgpu::{
    RenderState, RendererOptions, ScreenDescriptor, WgpuConfiguration, WgpuSetup, wgpu,
};
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::DirectComposition::{
    DCompositionCreateDevice, IDCompositionDevice, IDCompositionTarget, IDCompositionVisual,
};
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::core::Interface;
use winit::event_loop::ActiveEventLoop;
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::Window as WinitWindow;

use super::Error;

thread_local! {
    /// One wgpu instance and egui render state shared by every overlay window on this thread.
    ///
    /// egui emits each texture delta once per context, not once per consumer. With a renderer per
    /// window, only whichever window painted first ever received the font atlas: the other skipped
    /// every mesh ("Missing texture" -- solid fills sample the atlas too, so nothing drew at all)
    /// and then panicked the moment a partial glyph update arrived for a texture it had never
    /// allocated. Sharing the render state (its inner renderer is reference-counted) gives all
    /// windows one texture store -- the same structure `egui_wgpu::winit::Painter` uses for
    /// multiple viewports.
    static SHARED_GPU: RefCell<Option<(wgpu::Instance, RenderState)>> = const { RefCell::new(None) };
}

/// Drives egui/wgpu rendering for one overlay window through a DirectComposition visual.
///
/// Owns every piece of that pipeline itself (wgpu instance/adapter/device, the surface, and the
/// composition device/target/visual the surface is attached to) because `Painter` has nowhere to
/// plug a composition-visual surface in. See the module doc for why a plain-HWND surface (what
/// `Painter` would create) can't do per-pixel alpha on Windows.
pub struct Renderer {
    window: Arc<WinitWindow>,
    instance: wgpu::Instance,
    render_state: RenderState,
    surface: wgpu::Surface<'static>,
    width: u32,
    height: u32,
    // Set when `get_current_texture` returns `Suboptimal`: the frame is still usable, but the
    // surface should be reconfigured before the next one is acquired.
    needs_reconfigure: bool,

    // The composition device, target, and visual the surface presents through. They must outlive
    // `surface` — dropping any of them tears down the visual tree it is attached to — so they are
    // owned here rather than leaked (as the probe that proved this approach did with `mem::forget`).
    //
    // ponytail: one composition device per overlay window rather than one shared across the
    // monitors an N-monitor setup creates a window for. Simpler ownership (each `Renderer` is
    // fully self-contained) for a handful of extra COM objects; share one across windows if that
    // ever shows up in a profile.
    device: IDCompositionDevice,
    _target: IDCompositionTarget,
    visual: IDCompositionVisual,
}

impl Renderer {
    pub async fn new(
        event_loop: &ActiveEventLoop,
        window: &Arc<WinitWindow>,
    ) -> Result<Self, Error> {
        let RawWindowHandle::Win32(handle) = window.window_handle()?.as_raw() else {
            return Err(Error::UnsupportedSurface);
        };
        let hwnd = HWND(handle.hwnd.get() as *mut core::ffi::c_void);

        // Building the visual tree (device -> target -> visual) is independent of wgpu; it just
        // needs an HWND to attach to. `topmost = true` mirrors the window's own
        // `WindowLevel::AlwaysOnTop`.
        let device: IDCompositionDevice =
            unsafe { DCompositionCreateDevice(None::<&IDXGIDevice>) }?;
        let target = unsafe { device.CreateTargetForHwnd(hwnd, true) }?;
        let visual = unsafe { device.CreateVisual() }?;
        unsafe { target.SetRoot(&visual) }?;
        unsafe { device.Commit() }?;

        let cached_gpu = SHARED_GPU.with_borrow(Clone::clone);

        let (instance, surface, render_state) = match cached_gpu {
            Some((instance, render_state)) => {
                // SAFETY: `visual` outlives the surface — both are owned by the `Renderer` this
                // constructs, and `surface` is dropped no later than `visual` (see the struct doc).
                let surface = unsafe {
                    instance.create_surface_unsafe(wgpu::SurfaceTargetUnsafe::CompositionVisual(
                        visual.as_raw(),
                    ))
                }
                .map_err(egui_wgpu::WgpuError::from)?;

                (instance, surface, render_state)
            }
            None => {
                let configuration = WgpuConfiguration {
                    wgpu_setup: WgpuSetup::from_display_handle(event_loop.owned_display_handle()),
                    ..Default::default()
                };
                let instance = configuration.wgpu_setup.new_instance().await;

                // SAFETY: as above.
                let surface = unsafe {
                    instance.create_surface_unsafe(wgpu::SurfaceTargetUnsafe::CompositionVisual(
                        visual.as_raw(),
                    ))
                }
                .map_err(egui_wgpu::WgpuError::from)?;

                let render_state = RenderState::create(
                    &configuration,
                    &instance,
                    Some(&surface),
                    RendererOptions::default(),
                )
                .await?;

                SHARED_GPU.with_borrow_mut(|shared| {
                    *shared = Some((instance.clone(), render_state.clone()));
                });

                (instance, surface, render_state)
            }
        };

        let size = window.inner_size();
        let renderer = Self {
            window: Arc::clone(window),
            instance,
            render_state,
            surface,
            width: size.width.max(1),
            height: size.height.max(1),
            needs_reconfigure: false,
            device,
            _target: target,
            visual,
        };
        renderer.configure_surface()?;
        Ok(renderer)
    }

    /// (Re)configures `surface` for the current size and commits that to the composition device.
    ///
    /// The first call is also what attaches the swap chain to the visual: wgpu-hal's DX12 backend
    /// calls `IDCompositionVisual::SetContent` the first time a composition-visual surface is
    /// configured. Unlike the plain-HWND path, it does *not* also call
    /// `IDCompositionDevice::Commit()` for that — DirectComposition batches visual-tree changes
    /// and only applies them on `Commit()`, so without the explicit commit below the swap chain
    /// would sit attached but never actually shown.
    fn configure_surface(&self) -> Result<(), Error> {
        let default_config = self
            .surface
            .get_default_config(&self.render_state.adapter, self.width, self.height)
            .ok_or(Error::UnsupportedSurface)?;

        self.surface.configure(
            &self.render_state.device,
            &wgpu::SurfaceConfiguration {
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                format: self.render_state.target_format,
                present_mode: wgpu::PresentMode::AutoVsync,
                alpha_mode: wgpu::CompositeAlphaMode::PreMultiplied,
                view_formats: vec![self.render_state.target_format],
                ..default_config
            },
        );

        unsafe { self.device.Commit() }?;
        Ok(())
    }

    /// Drops the old surface and creates a fresh one from the same visual, then reconfigures it.
    ///
    /// Used to recover from `wgpu::CurrentSurfaceTexture::Lost`, where reconfiguring the existing
    /// surface object cannot recover (mirrors what `Painter` does for the same case).
    fn recreate_surface(&mut self) {
        // SAFETY: same as in `new` — `visual` outlives `surface`.
        let target = wgpu::SurfaceTargetUnsafe::CompositionVisual(self.visual.as_raw());
        match unsafe { self.instance.create_surface_unsafe(target) } {
            Ok(surface) => {
                self.surface = surface;
                if let Err(err) = self.configure_surface() {
                    tracing::error!("Failed to configure recreated highlighter surface: {err}");
                }
            }
            Err(err) => tracing::error!("Failed to recreate highlighter overlay surface: {err}"),
        }
    }

    /// Reconfigures the surface for a new size. Ignores zero-sized resizes, same as the caller.
    pub fn resize(&mut self, width: NonZeroU32, height: NonZeroU32) {
        self.width = width.get();
        self.height = height.get();
        if let Err(err) = self.configure_surface() {
            tracing::error!("Failed to resize highlighter overlay surface: {err}");
        }
    }

    pub fn render(
        &mut self,
        pixels_per_point: f32,
        clipped_primitives: &[egui::ClippedPrimitive],
        textures_delta: &egui::TexturesDelta,
    ) {
        if self.needs_reconfigure {
            self.needs_reconfigure = false;
            if let Err(err) = self.configure_surface() {
                tracing::error!("Failed to reconfigure highlighter overlay surface: {err}");
            }
        }

        // Cloned rather than borrowed: both are `Arc` handles, and holding a borrow of
        // `self.render_state` across the frame would stop the `Lost` arm below from taking
        // `&mut self` to rebuild the surface.
        let device = self.render_state.device.clone();
        let queue = self.render_state.queue.clone();
        let (device, queue) = (&device, &queue);

        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("harper_highlighter_encoder"),
        });

        // Ensures any `queue.write_buffer` calls made by `update_texture`/`update_buffers` below
        // are flushed even on a path that returns before `queue.submit` further down (an empty
        // submit still flushes them) — otherwise a run of skipped frames (the window occluded,
        // say) would grow wgpu's internal staging buffers unbounded. Mirrors the same guard in
        // `Painter::paint_and_update_textures`.
        struct QueueSubmitGuard<'q> {
            queue: &'q wgpu::Queue,
            submitted: bool,
        }
        impl Drop for QueueSubmitGuard<'_> {
            fn drop(&mut self) {
                if !self.submitted {
                    self.queue.submit([]);
                }
            }
        }
        let mut submit_guard = QueueSubmitGuard {
            queue,
            submitted: false,
        };

        let screen_descriptor = ScreenDescriptor {
            size_in_pixels: [self.width, self.height],
            pixels_per_point,
        };

        {
            let mut egui_renderer = self.render_state.renderer.write();
            for (id, image_delta) in &textures_delta.set {
                egui_renderer.update_texture(device, queue, *id, image_delta);
            }
            egui_renderer.update_buffers(
                device,
                queue,
                &mut encoder,
                clipped_primitives,
                &screen_descriptor,
            );
        }

        let output_frame = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(frame) => frame,
            wgpu::CurrentSurfaceTexture::Suboptimal(frame) => {
                self.needs_reconfigure = true;
                frame
            }
            wgpu::CurrentSurfaceTexture::Outdated => {
                tracing::trace!("Highlighter overlay surface outdated; reconfiguring");
                if let Err(err) = self.configure_surface() {
                    tracing::error!("Failed to reconfigure outdated highlighter surface: {err}");
                }
                self.window.request_redraw();
                return;
            }
            wgpu::CurrentSurfaceTexture::Lost => {
                tracing::debug!("Highlighter overlay surface lost; recreating");
                self.recreate_surface();
                self.window.request_redraw();
                return;
            }
            // The window is occluded (minimized, or fully behind another always-on-top window);
            // nothing to draw until it isn't.
            wgpu::CurrentSurfaceTexture::Occluded => return,
            other => {
                tracing::error!("Skipping highlighter overlay frame: {other:?}");
                return;
            }
        };

        let view = output_frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());

        {
            let render_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("harper_highlighter_render_pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        // Fully transparent: this is the click-through overlay's backbuffer, not
                        // a background the highlights should sit on top of.
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: 0.0,
                            g: 0.0,
                            b: 0.0,
                            a: 0.0,
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });

            let egui_renderer = self.render_state.renderer.read();
            egui_renderer.render(
                &mut render_pass.forget_lifetime(),
                clipped_primitives,
                &screen_descriptor,
            );
        }

        {
            let mut egui_renderer = self.render_state.renderer.write();
            for id in &textures_delta.free {
                egui_renderer.free_texture(id);
            }
        }

        queue.submit([encoder.finish()]);
        submit_guard.submitted = true;

        output_frame.present();
    }
}
