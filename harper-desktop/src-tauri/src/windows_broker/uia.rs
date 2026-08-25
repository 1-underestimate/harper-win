//! Thin wrappers over the UI Automation client API.
//!
//! Every function here is a cross-process COM round-trip into whatever application currently owns
//! keyboard focus, and COM ties an apartment (and everything created within it, like
//! `IUIAutomation` and the elements/patterns/ranges derived from it) to the thread that
//! initialized it. Callers must keep every handle this module returns on the thread that created
//! it — `windows_broker::UiaReader` enforces that by living in a `thread_local`.

use std::path::Path;

use cached::cached;
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationElement, IUIAutomationTextPattern,
    IUIAutomationTextRange, IUIAutomationValuePattern, UIA_TextPatternId, UIA_ValuePatternId,
};
use windows::core::PWSTR;

use crate::rect::Rect;

/// Creates the UI Automation client, initializing COM on the calling thread if needed.
///
/// `CoInitializeEx`'s result is ignored on purpose: winit may already have put this thread into
/// the STA apartment before this ever runs, in which case it returns `RPC_E_CHANGED_MODE` or
/// `S_FALSE` instead of `S_OK`. Both mean the thread is already STA, which is all
/// `CoCreateInstance` needs, so treating them as failures would wrongly disable highlighting.
pub fn create_automation() -> Option<IUIAutomation> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);

        match CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) {
            Ok(automation) => Some(automation),
            Err(error) => {
                tracing::error!("Failed to create UI Automation client: {error}");
                None
            }
        }
    }
}

pub fn focused_element(automation: &IUIAutomation) -> Option<IUIAutomationElement> {
    unsafe { automation.GetFocusedElement() }.ok()
}

pub fn element_process_id(element: &IUIAutomationElement) -> Option<u32> {
    let process_id = unsafe { element.CurrentProcessId() }.ok()?;

    if process_id <= 0 {
        return None;
    }

    Some(process_id as u32)
}

/// The element's bounds in physical screen pixels.
pub fn element_bounding_rect(element: &IUIAutomationElement) -> Option<Rect> {
    let rect = unsafe { element.CurrentBoundingRectangle() }.ok()?;

    let width = (rect.right - rect.left) as f64;
    let height = (rect.bottom - rect.top) as f64;

    if width <= 0.0 || height <= 0.0 {
        return None;
    }

    Some(Rect::new(rect.left as f64, rect.top as f64, width, height))
}

/// The lowercase file name of a process's executable, for example `notepad.exe`.
///
/// Memoized because the highlighter re-resolves the focused process's name on every poll, and
/// that means opening a handle to another process — far more expensive than a cache hit. Only
/// successful lookups are cached (the `cached` macro default), so a process Harper cannot open
/// (for example one running elevated) is retried rather than permanently remembered as unreadable.
#[cached(max_size = 1_000)]
pub fn executable_name_for_process(process_id: u32) -> Option<String> {
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, process_id).ok()?;

        let mut buffer = [0u16; 32768];
        let mut size = buffer.len() as u32;

        let image_path = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            PWSTR(buffer.as_mut_ptr()),
            &mut size,
        )
        .ok()
        .map(|_| String::from_utf16_lossy(&buffer[..size as usize]));

        let _ = CloseHandle(handle);

        image_path.and_then(|path| {
            Path::new(&path)
                .file_name()
                .map(|name| name.to_string_lossy().to_lowercase())
        })
    }
}

/// Whether the element is a text control Harper should lint.
///
/// A missing `ValuePattern` is not treated as read-only: Chromium- and Electron-based editors
/// expose `TextPattern` but no `ValuePattern` at all, and Harper still needs to lint those.
pub fn is_supported_text_element(element: &IUIAutomationElement) -> bool {
    // Capability, not control type: Word (and other Office surfaces) focus elements whose control
    // type is neither Edit nor Document, but whatever actually carries the text still exposes
    // `TextPattern`. The old Edit/Document allowlist silently ignored those apps entirely; the
    // pattern itself is the real signal that there is lintable text here.
    if text_pattern(element).is_none() {
        return false;
    }

    let Some(value_pattern) = value_pattern(element) else {
        return true;
    };

    let is_read_only = unsafe { value_pattern.CurrentIsReadOnly() }
        .map(|read_only| read_only.as_bool())
        .unwrap_or(false);

    !is_read_only
}

/// The element's raw control type id, for the diagnostic log only.
pub fn control_type_id(element: &IUIAutomationElement) -> Option<i32> {
    unsafe { element.CurrentControlType() }.ok().map(|id| id.0)
}

pub fn text_pattern(element: &IUIAutomationElement) -> Option<IUIAutomationTextPattern> {
    unsafe { element.GetCurrentPatternAs(UIA_TextPatternId) }.ok()
}

pub fn value_pattern(element: &IUIAutomationElement) -> Option<IUIAutomationValuePattern> {
    unsafe { element.GetCurrentPatternAs(UIA_ValuePatternId) }.ok()
}

pub fn document_range(pattern: &IUIAutomationTextPattern) -> Option<IUIAutomationTextRange> {
    unsafe { pattern.DocumentRange() }.ok()
}

/// UTF-16 units read per poll. Unbounded `GetText(-1)` on a book-sized Word document costs whole
/// seconds of cross-process marshalling every refresh; lints past the cap simply are not produced.
const MAX_TEXT_READ_UTF16: i32 = 100_000;

pub fn range_text(range: &IUIAutomationTextRange) -> Option<String> {
    unsafe { range.GetText(MAX_TEXT_READ_UTF16) }
        .ok()
        .map(|text| text.to_string())
}
