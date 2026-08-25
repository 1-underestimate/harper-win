//! Writes an accepted suggestion back into the target application.

use harper_core::linting::{Lint, Suggestion};
use tracing::error;
use windows::Win32::UI::Accessibility::{
    IUIAutomationElement, SupportedTextSelection_None, TextPatternRangeEndpoint_End,
    TextPatternRangeEndpoint_Start,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_KEYUP,
    KEYEVENTF_UNICODE, SendInput, VIRTUAL_KEY, VK_BACK,
};
use windows::core::BSTR;

use super::{text_range, uia};

/// Writes `suggestion` for `lint` back into `element`.
///
/// UIA's `TextPattern` is read-only by design, and `ValuePattern::SetValue` is missing from most
/// of Harper's targets (Chromium/Electron apps expose only `TextPattern`). So the primary path
/// selects the offending range and types over it with `SendInput`, which also preserves the app's
/// own undo history and caret position. `ValuePattern::SetValue` is a fallback for controls (plain
/// Win32 Edit boxes) that support it but not text selection.
pub fn apply(
    element: &IUIAutomationElement,
    source_text: &str,
    lint: &Lint,
    suggestion: &Suggestion,
) {
    if try_select_and_type(element, source_text, lint, suggestion) {
        return;
    }

    if try_set_value(element, source_text, lint, suggestion) {
        return;
    }

    error!("Unable to apply suggestion: no selectable text range and no writable ValuePattern.");
}

/// Selects the lint's range and types the suggestion's effect over it via `SendInput`.
///
/// Returns `false` only when nothing was attempted (so the caller can try the `ValuePattern`
/// fallback); once the target range has actually been selected on screen, this always returns
/// `true` -- falling back to `SetValue` after that point could double-apply the edit, since
/// `SetValue` would overwrite whatever `SendInput` already typed.
fn try_select_and_type(
    element: &IUIAutomationElement,
    source_text: &str,
    lint: &Lint,
    suggestion: &Suggestion,
) -> bool {
    let Some(text_pattern) = uia::text_pattern(element) else {
        return false;
    };

    let selection = match unsafe { text_pattern.SupportedTextSelection() } {
        Ok(selection) => selection,
        Err(error) => {
            error!("Unable to read SupportedTextSelection: {error}");
            return false;
        }
    };

    if selection == SupportedTextSelection_None {
        return false;
    }

    let Some(document_range) = uia::document_range(&text_pattern) else {
        return false;
    };

    let Some(range) = text_range::range_for_span(&document_range, source_text, lint.span) else {
        return false;
    };

    // An insertion must not overwrite the word it follows, so collapse to the range's end first.
    if matches!(suggestion, Suggestion::InsertAfter(_))
        && let Err(error) = unsafe {
            range.MoveEndpointByRange(
                TextPatternRangeEndpoint_Start,
                &range,
                TextPatternRangeEndpoint_End,
            )
        }
    {
        error!("Unable to collapse insertion point: {error}");
        return false;
    }

    if let Err(error) = unsafe { range.Select() } {
        error!("Unable to select suggestion range: {error}");
        return false;
    }

    // The user just clicked Harper's own UI (the card or the problems panel), so keyboard focus is
    // on Harper -- and `SendInput` types into whatever has focus. Hand focus back to the target
    // element first, or the replacement keystrokes silently vanish into the overlay.
    if let Err(error) = unsafe { element.SetFocus() } {
        error!("Unable to refocus the target element before typing: {error}");
    }

    // ponytail: no re-check that focus is still on `element` between Select() and SendInput below
    // -- there is no automation handle here to re-query the focused element with. range_for_span
    // already re-reads the text immediately before Select() to catch a stale span; a focus change
    // in this narrow window would just mistype into whatever grabbed focus. Upgrade path: thread a
    // focus check through from the caller if this proves to matter in practice.
    let Some(inputs) = input_events(suggestion) else {
        error!(
            "Skipping suggestion whose replacement contains a newline; SendInput cannot type one \
             into a single-line control."
        );
        return true;
    };

    send_all(&inputs);
    true
}

/// Falls back to replacing the whole field's text through `ValuePattern`, for controls (plain
/// Win32 Edit boxes) that support it but not text selection.
fn try_set_value(
    element: &IUIAutomationElement,
    source_text: &str,
    lint: &Lint,
    suggestion: &Suggestion,
) -> bool {
    let Some(value_pattern) = uia::value_pattern(element) else {
        return false;
    };

    match unsafe { value_pattern.CurrentIsReadOnly() } {
        Ok(read_only) if !read_only.as_bool() => {}
        _ => return false,
    }

    let mut chars: Vec<char> = source_text.chars().collect();
    suggestion.apply(lint.span, &mut chars);
    let updated: String = chars.into_iter().collect();

    if let Err(error) = unsafe { value_pattern.SetValue(&BSTR::from(updated)) } {
        error!("Unable to apply suggestion via ValuePattern: {error}");
        return false;
    }

    true
}

/// The `SendInput` events for `suggestion`, or `None` if its replacement text contains a newline.
fn input_events(suggestion: &Suggestion) -> Option<Vec<INPUT>> {
    // A rule that wants text deleted can spell it either way: `Remove`, or `ReplaceWith` nothing
    // (which is how `AskNoPreposition` drops a superfluous "to"). Both need a backspace over the
    // already-selected range, because typing an empty string would leave the text untouched while
    // still reporting success. `InsertAfter` is deliberately excluded: its range was collapsed to a
    // zero-width caret, so a backspace there would eat the character in front of it.
    let deletes_selection = match suggestion {
        Suggestion::Remove => true,
        Suggestion::ReplaceWith(chars) => chars.is_empty(),
        Suggestion::InsertAfter(_) => false,
    };

    if deletes_selection {
        return Some(vec![vk_input(VK_BACK, false), vk_input(VK_BACK, true)]);
    }

    let replacement = replacement_text(suggestion)?;

    if contains_newline(&replacement) {
        return None;
    }

    Some(unicode_inputs(&replacement))
}

/// The text `SendInput` should type for `suggestion`; `None` for `Suggestion::Remove`, which only
/// needs a backspace over the already-selected range.
fn replacement_text(suggestion: &Suggestion) -> Option<String> {
    match suggestion {
        Suggestion::ReplaceWith(chars) | Suggestion::InsertAfter(chars) => {
            Some(chars.iter().collect())
        }
        Suggestion::Remove => None,
    }
}

/// Whether `text` would require a literal newline keystroke, which `SendInput` cannot deliver
/// safely into a single-line control. Harper's suggestions are word-level, so this is a guard
/// against the unexpected rather than a path any current rule takes.
fn contains_newline(text: &str) -> bool {
    text.contains(['\n', '\r'])
}

/// One key-down/key-up `KEYBDINPUT` pair per UTF-16 code unit, in order -- a surrogate pair is
/// sent as two separate units, which is exactly what `SendInput` expects.
fn unicode_inputs(text: &str) -> Vec<INPUT> {
    text.encode_utf16()
        .flat_map(|unit| {
            [
                unicode_key_input(unit, false),
                unicode_key_input(unit, true),
            ]
        })
        .collect()
}

fn unicode_key_input(code_unit: u16, key_up: bool) -> INPUT {
    let mut flags = KEYEVENTF_UNICODE;

    if key_up {
        flags |= KEYEVENTF_KEYUP;
    }

    keybd_input(VIRTUAL_KEY(0), code_unit, flags)
}

fn vk_input(vk: VIRTUAL_KEY, key_up: bool) -> INPUT {
    let flags = if key_up {
        KEYEVENTF_KEYUP
    } else {
        KEYBD_EVENT_FLAGS(0)
    };

    keybd_input(vk, 0, flags)
}

fn keybd_input(vk: VIRTUAL_KEY, scan: u16, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: scan,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

/// Sends `inputs` in one batch and logs if the OS did not accept all of them.
fn send_all(inputs: &[INPUT]) {
    if inputs.is_empty() {
        return;
    }

    let sent = unsafe { SendInput(inputs, std::mem::size_of::<INPUT>() as i32) };

    if sent as usize != inputs.len() {
        error!(
            "SendInput accepted {sent} of {} key events; the target app may be out of sync.",
            inputs.len()
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replacement_text_covers_all_suggestion_variants() {
        assert_eq!(replacement_text(&Suggestion::Remove), None);
        assert_eq!(
            replacement_text(&Suggestion::ReplaceWith("cat".chars().collect())),
            Some("cat".to_string())
        );
        assert_eq!(
            replacement_text(&Suggestion::InsertAfter(" dog".chars().collect())),
            Some(" dog".to_string())
        );
    }

    #[test]
    fn deletions_backspace_over_the_selection() {
        let backspaces = 2;

        // `Remove` and an empty `ReplaceWith` both mean "delete the selected text".
        assert_eq!(
            input_events(&Suggestion::Remove).map(|events| events.len()),
            Some(backspaces)
        );
        assert_eq!(
            input_events(&Suggestion::ReplaceWith(Vec::new())).map(|events| events.len()),
            Some(backspaces)
        );

        // An empty `InsertAfter` inserts nothing rather than deleting the preceding character.
        assert_eq!(
            input_events(&Suggestion::InsertAfter(Vec::new())).map(|events| events.len()),
            Some(0)
        );

        // A real replacement still types one key-down/key-up pair per UTF-16 code unit.
        assert_eq!(
            input_events(&Suggestion::ReplaceWith("cat".chars().collect()))
                .map(|events| events.len()),
            Some(6)
        );
    }

    #[test]
    fn newline_replacements_are_rejected() {
        assert!(!contains_newline("hello"));
        assert!(contains_newline("hello\nworld"));
        assert!(contains_newline("hello\rworld"));
    }
}
