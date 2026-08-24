use thiserror::Error;
use winit::error::{EventLoopError, ExternalError, OsError};

#[derive(Debug, Error)]
pub enum Error {
    #[error("highlighter event loop failed: {0}")]
    EventLoop(#[from] EventLoopError),
    #[error("highlighter window operation failed: {0}")]
    External(#[from] ExternalError),
    #[error("highlighter window creation failed: {0}")]
    Window(#[from] OsError),
    #[error("highlighter renderer failed: {0}")]
    Renderer(#[from] egui_wgpu::WgpuError),

    /// A `windows` API call while setting up the DirectComposition device/target/visual that the
    /// overlay renders through (or committing a change to it) failed.
    #[cfg(target_os = "windows")]
    #[error("highlighter DirectComposition setup failed: {0}")]
    DirectComposition(#[from] windows::core::Error),

    /// Reading the native handle of a just-created window, needed to attach a DirectComposition
    /// target to it, failed.
    #[cfg(target_os = "windows")]
    #[error("highlighter window handle unavailable: {0}")]
    WindowHandle(#[from] winit::raw_window_handle::HandleError),

    /// Either the window's handle wasn't a Win32 handle, or the adapter has no default surface
    /// configuration for it — either way the overlay can't render through DirectComposition.
    #[cfg(target_os = "windows")]
    #[error("highlighter overlay window is not compatible with DirectComposition rendering")]
    UnsupportedSurface,
}
