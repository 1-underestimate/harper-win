//! Maps Harper lint spans onto UI Automation text ranges and screen rectangles.
//!
//! Harper's [`Span<char>`] counts Unicode scalars in a Rust `String`. UI Automation's
//! `TextUnit_Character` counts whatever the text provider decides -- usually UTF-16 code units
//! (Win32 Edit, RichEdit, Chromium), but some providers collapse a `\r\n` pair into a single unit,
//! and a few really do count scalars. Rather than guess and risk underlining the wrong words, this
//! builds every plausible offset and only trusts the one whose text reads back exactly what Harper
//! expects.

use std::ffi::c_void;
use std::ptr;

use harper_core::Span;
use windows::Win32::System::Com::SAFEARRAY;
use windows::Win32::System::Ole::{
    SafeArrayAccessData, SafeArrayDestroy, SafeArrayGetLBound, SafeArrayGetUBound,
    SafeArrayUnaccessData,
};
use windows::Win32::UI::Accessibility::{
    IUIAutomationTextRange, TextPatternRangeEndpoint_End, TextPatternRangeEndpoint_Start,
    TextUnit_Character,
};

use crate::rect::Rect;

use super::dpi;

/// The range covering `span`, verified by reading its text back.
pub fn range_for_span(
    document_range: &IUIAutomationTextRange,
    text: &str,
    span: Span<char>,
) -> Option<IUIAutomationTextRange> {
    let expected: String = text.chars().skip(span.start).take(span.len()).collect();
    if expected.is_empty() {
        return None;
    }

    for (start, len) in candidate_offsets(text, span) {
        let Some(range) = range_at_units(document_range, start, len) else {
            continue;
        };

        let Ok(actual) = (unsafe { range.GetText(-1) }) else {
            continue;
        };

        if actual == expected {
            return Some(range);
        }
    }

    None
}

/// Builds a range at the given `TextUnit_Character` offsets, collapsed from `document_range`.
fn range_at_units(
    document_range: &IUIAutomationTextRange,
    start: usize,
    len: usize,
) -> Option<IUIAutomationTextRange> {
    unsafe {
        let range = document_range.Clone().ok()?;
        // Move End to Start first -- doing it in the other order can leave End behind Start and
        // collapse the range to the wrong point.
        range
            .MoveEndpointByRange(
                TextPatternRangeEndpoint_End,
                &range,
                TextPatternRangeEndpoint_Start,
            )
            .ok()?;
        range
            .MoveEndpointByUnit(
                TextPatternRangeEndpoint_End,
                TextUnit_Character,
                (start + len) as i32,
            )
            .ok()?;
        range
            .MoveEndpointByUnit(
                TextPatternRangeEndpoint_Start,
                TextUnit_Character,
                start as i32,
            )
            .ok()?;
        Some(range)
    }
}

/// The screen rectangle of `span` in logical points.
pub fn rect_for_span(
    document_range: &IUIAutomationTextRange,
    text: &str,
    span: Span<char>,
) -> Option<Rect> {
    let range = range_for_span(document_range, text, span)?;
    let safearray = unsafe { range.GetBoundingRectangles() }.ok()?;
    first_rect_from_safearray(safearray)
}

/// Reads the first `(left, top, width, height)` group out of a `GetBoundingRectangles` result.
///
/// UIA reports one group of four `f64`s per rendered line, in physical pixels. A wrapped lint
/// spans multiple groups; unioning them would cover the blank gutter between lines, so only the
/// first line is used.
// ponytail: wrapped lints only underline their first line, not the full wrap. Upgrade to a
// union-of-rects (or one rect per line) if that turns out to matter for real text.
fn first_rect_from_safearray(safearray: *mut SAFEARRAY) -> Option<Rect> {
    // SAFEARRAY handling: Access/Unaccess must pair, and Destroy must run on every path.
    let physical = (|| -> Option<Rect> {
        let lower = unsafe { SafeArrayGetLBound(safearray, 1) }.ok()?;
        let upper = unsafe { SafeArrayGetUBound(safearray, 1) }.ok()?;
        if upper - lower + 1 < 4 {
            return None;
        }

        let mut data: *mut c_void = ptr::null_mut();
        unsafe { SafeArrayAccessData(safearray, &mut data) }.ok()?;
        let values =
            unsafe { std::slice::from_raw_parts(data as *const f64, (upper - lower + 1) as usize) };
        let rect = Rect::new(values[0], values[1], values[2], values[3]);
        let _ = unsafe { SafeArrayUnaccessData(safearray) };

        Some(rect)
    })();

    let _ = unsafe { SafeArrayDestroy(safearray) };

    let rect = physical?;
    if rect.width <= 0.0 || rect.height <= 0.0 {
        return None;
    }

    Some(dpi::physical_to_logical_rect(
        rect.x,
        rect.y,
        rect.width,
        rect.height,
    ))
}

/// Plausible `(start, len)` offsets in `TextUnit_Character` units for `span`, most-likely first.
///
/// Deduplicated so plain ASCII -- where every scheme agrees -- probes UIA exactly once.
fn candidate_offsets(text: &str, span: Span<char>) -> Vec<(usize, usize)> {
    let mut candidates = Vec::with_capacity(3);

    for candidate in [
        utf16_offsets(text, span),
        (span.start, span.len()),
        crlf_collapsed_utf16_offsets(text, span),
    ] {
        if !candidates.contains(&candidate) {
            candidates.push(candidate);
        }
    }

    candidates
}

/// UTF-16 code-unit start/length for `span`, matching how most providers count characters.
fn utf16_offsets(text: &str, span: Span<char>) -> (usize, usize) {
    let mut chars = text.chars();
    let start: usize = chars.by_ref().take(span.start).map(char::len_utf16).sum();
    let len: usize = chars.take(span.len()).map(char::len_utf16).sum();
    (start, len)
}

/// UTF-16 code-unit offsets, but each `\r\n` pair counts as one unit instead of two.
///
/// Some providers report a single caret position for a CRLF line break rather than one per code
/// unit. `\r\n` pairs that straddle the prefix/span boundary are not collapsed -- a rare case,
/// and getting it wrong just costs one extra failed candidate.
fn crlf_collapsed_utf16_offsets(text: &str, span: Span<char>) -> (usize, usize) {
    let chars: Vec<char> = text.chars().collect();
    let span_start = span.start.min(chars.len());
    let span_end = (span.start + span.len()).min(chars.len());

    (
        crlf_collapsed_units(&chars[..span_start]),
        crlf_collapsed_units(&chars[span_start..span_end]),
    )
}

/// Counts `TextUnit_Character` units for `chars`, collapsing each `\r\n` pair to one unit.
fn crlf_collapsed_units(chars: &[char]) -> usize {
    let mut units = 0;
    let mut i = 0;

    while i < chars.len() {
        if chars[i] == '\r' && chars.get(i + 1) == Some(&'\n') {
            units += 1;
            i += 2;
        } else {
            units += chars[i].len_utf16();
            i += 1;
        }
    }

    units
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ascii_offsets_equal_char_offsets() {
        let text = "The quick brown fox";
        let span = Span::new_with_len(4, 5); // "quick"

        assert_eq!(utf16_offsets(text, span), (span.start, span.len()));
        assert_eq!(
            crlf_collapsed_utf16_offsets(text, span),
            (span.start, span.len())
        );
    }

    #[test]
    fn bmp_japanese_utf16_offsets_equal_char_offsets() {
        let text = "日本語テスト hello";
        let span = Span::new_with_len(7, 5); // "hello" (6 kana/kanji chars + 1 space precede it)

        assert_eq!(utf16_offsets(text, span), (span.start, span.len()));
    }

    #[test]
    fn astral_utf16_offsets_exceed_char_offsets_by_surrogate_count() {
        // "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}" is a family emoji: three astral scalars
        // (man, woman, girl) joined by two BMP zero-width joiners -- 5 chars, then a space, then
        // "hello".
        let text = "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467} hello";
        let span = Span::new_with_len(6, 5); // "hello"

        let (utf16_start, utf16_len) = utf16_offsets(text, span);

        // Each of the 3 astral scalars occupies 2 UTF-16 units instead of 1.
        assert_eq!(utf16_start, span.start + 3);
        assert_eq!(utf16_len, span.len());
    }

    #[test]
    fn crlf_collapsing_shrinks_offsets_by_pair_count_before_and_inside_span() {
        let text = "one\r\ntwo\r\nthree";
        let span = Span::new_with_len(10, 5); // "three", after two CRLF pairs

        let (utf16_start, utf16_len) = utf16_offsets(text, span);
        let (collapsed_start, collapsed_len) = crlf_collapsed_utf16_offsets(text, span);

        assert_eq!(utf16_start - collapsed_start, 2);
        assert_eq!(utf16_len, collapsed_len); // no CRLF inside the span itself

        let span_with_break = Span::new_with_len(3, 2); // "\r\n"
        assert_eq!(utf16_offsets(text, span_with_break).1, 2);
        assert_eq!(crlf_collapsed_utf16_offsets(text, span_with_break).1, 1);
    }

    #[test]
    fn pure_ascii_yields_exactly_one_candidate() {
        let text = "The quick brown fox";
        let span = Span::new_with_len(4, 5);

        assert_eq!(candidate_offsets(text, span).len(), 1);
    }

    #[test]
    fn astral_text_yields_two_candidates() {
        let text = "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467} hello";
        let span = Span::new_with_len(6, 5);

        // utf16 == crlf-collapsed (no CRLF present), so only 2 distinct candidates survive.
        assert_eq!(candidate_offsets(text, span).len(), 2);
    }
}
