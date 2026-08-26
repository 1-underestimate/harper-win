//! Windows implementation of the OS data the highlighter needs.
//!
//! The macOS broker keeps accessibility handles in its own fields, but windows-rs COM interfaces are
//! neither `Send` nor `Sync`, and Tauri requires managed state to be both. Splitting the two roles
//! keeps that honest: [`WindowsBroker`] holds only plain data and is safe to manage, while all UI
//! Automation handles live in a thread-local [`UiaReader`] owned by whichever thread runs the
//! highlighter event loop. That also matches COM's own rule that apartment state is per-thread.

mod app_catalog;
mod app_icons;
mod apply_suggestion;
mod debug_log;
mod dpi;
mod text_range;
mod uia;

use harper_core::linting::Lint;
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tracing::error;
use windows::Win32::UI::Accessibility::{IUIAutomation, IUIAutomationElement};

use crate::config::Integration;
use crate::os_broker::{AccessibilityPermissionStatus, AppSearchResult, OsBroker};
use crate::rect::{ActionableLint, Rect};

use self::app_catalog::AppSearchIndex;

/// How long a UI Automation read stays usable before the reader talks to the target app again.
///
/// The highlighter polls at monitor refresh rate, but every UIA call is a cross-process COM
/// round-trip, so answering each frame from the target app would cost far more than it renders.
const SNAPSHOT_TTL: Duration = Duration::from_millis(100);

/// How long a focused PID keeps being trusted after the highlighter itself takes focus.
const FOCUS_MEMORY: Duration = Duration::from_secs(3);

/// How long a window must hold still before highlights are drawn over it again.
const WINDOW_MOVEMENT_SETTLE: Duration = Duration::from_millis(150);

/// Pixel slack below which a bounding-rect difference is treated as measurement noise.
const WINDOW_FRAME_TOLERANCE: f64 = 0.5;

thread_local! {
    /// UI Automation state for the current thread.
    ///
    /// COM interfaces cannot cross threads without marshalling, so the reader is created lazily on
    /// whichever thread first asks for lint boxes and never leaves it.
    static READER: RefCell<Option<UiaReader>> = const { RefCell::new(None) };
}

/// Windows platform broker.
///
/// Everything here is plain data: the Tauri-managed copy of this broker only answers app catalog,
/// icon, and permission questions, none of which need UI Automation.
pub struct WindowsBroker {
    integrations: Arc<Mutex<Vec<Integration>>>,
    app_search_index: Mutex<AppSearchIndex>,
    icon_cache: Mutex<HashMap<String, Vec<u8>>>,
}

impl WindowsBroker {
    pub fn new(integrations: Arc<Mutex<Vec<Integration>>>) -> Self {
        Self {
            integrations,
            app_search_index: Mutex::new(AppSearchIndex::new()),
            icon_cache: Mutex::new(HashMap::new()),
        }
    }
}

impl Default for WindowsBroker {
    fn default() -> Self {
        Self::new(Arc::new(Mutex::new(Integration::curated_integrations())))
    }
}

impl OsBroker for WindowsBroker {
    fn get_boxes(
        &mut self,
        lint_text: &mut dyn FnMut(&str) -> BTreeMap<String, Vec<Lint>>,
    ) -> Vec<ActionableLint> {
        let integrations = self.integrations.clone();

        READER.with_borrow_mut(|reader| {
            let reader = reader.get_or_insert_with(UiaReader::new);
            reader.read(&integrations, lint_text)
        })
    }

    fn cursor_position(&self) -> Option<egui::Pos2> {
        dpi::logical_cursor_position()
    }

    /// Windows exposes UI Automation to any desktop process, so there is no permission to request.
    ///
    /// ponytail: processes running elevated stay unreadable from a non-elevated Harper. Fixing that
    /// needs a signed `uiAccess` manifest, which is a distribution problem rather than a code one.
    fn accessibility_permission_status(&self) -> AccessibilityPermissionStatus {
        AccessibilityPermissionStatus::Granted
    }

    fn system_integration_display_name(&self, executable_name: &str) -> String {
        self.app_search_index
            .lock()
            .ok()
            .and_then(|index| index.display_name(executable_name))
            .unwrap_or_else(|| app_catalog::display_name_from_executable(executable_name))
    }

    fn installed_application_bundle_ids(&self) -> Result<Vec<String>, String> {
        Ok(self
            .search_apps("")?
            .into_iter()
            .map(|result| result.bundle_id)
            .collect())
    }

    fn application_icon_png(&self, executable_name: &str) -> Result<Vec<u8>, String> {
        let executable_name = executable_name.trim().to_lowercase();

        if executable_name.is_empty() {
            return Err("Executable name cannot be empty.".to_string());
        }

        if let Some(icon_png) = self
            .icon_cache
            .lock()
            .map_err(|error| format!("Failed to read application icon cache: {error}"))?
            .get(&executable_name)
            .cloned()
        {
            return Ok(icon_png);
        }

        let path = self.executable_path(&executable_name).ok_or_else(|| {
            format!("No installed application found for executable {executable_name}.")
        })?;
        let icon_png = app_icons::icon_png(&path)?;

        self.icon_cache
            .lock()
            .map_err(|error| format!("Failed to update application icon cache: {error}"))?
            .insert(executable_name, icon_png.clone());

        Ok(icon_png)
    }

    fn launch_app_bundle(&self, executable_name: &str) -> Result<(), String> {
        let executable_name = executable_name.trim().to_lowercase();

        if executable_name.is_empty() {
            return Err("Executable name cannot be empty.".to_string());
        }

        // Fall back to the bare name so `PATH` and Windows app execution aliases still resolve
        // Store-delivered apps such as Notepad, which have no Start Menu shortcut target.
        let command = self
            .executable_path(&executable_name)
            .unwrap_or_else(|| executable_name.clone().into());

        std::process::Command::new(&command)
            .spawn()
            .map(|_| ())
            .map_err(|error| format!("Failed to launch {executable_name}: {error}"))
    }

    fn search_apps(&self, query: &str) -> Result<Vec<AppSearchResult>, String> {
        let mut index = self
            .app_search_index
            .lock()
            .map_err(|_| "Could not lock search index.".to_owned())?;

        if index.is_empty() {
            index.populate()?;
        }

        Ok(index.search(query))
    }
}

impl WindowsBroker {
    /// Resolves an executable name to a full path, preferring the Start Menu index.
    fn executable_path(&self, executable_name: &str) -> Option<std::path::PathBuf> {
        let mut index = self.app_search_index.lock().ok()?;

        if index.is_empty() {
            let _ = index.populate();
        }

        index
            .path(executable_name)
            .or_else(|| app_catalog::path_from_environment(executable_name))
    }
}

/// A UI Automation read of the focused text element, reused between refreshes.
///
/// [`ActionableLint`] owns a one-shot callback and therefore cannot be cloned, so a cached read
/// stores the plain lint data and rebuilds the callbacks on every request instead.
struct Snapshot {
    taken_at: Instant,
    element: IUIAutomationElement,
    text: String,
    lints: Vec<SnapshotLint>,
}

struct SnapshotLint {
    rect: Rect,
    rule_name: String,
    lint: Lint,
}

/// Last observed bounds of the focused element, used to hide highlights while a window is dragged.
struct WindowMovement {
    process_id: u32,
    frame: Rect,
    last_changed_at: Instant,
}

/// Thread-local owner of every UI Automation handle.
struct UiaReader {
    automation: Option<IUIAutomation>,
    last_focused: Option<(u32, IUIAutomationElement, Instant)>,
    snapshot: Option<Snapshot>,
    window_movement: Option<WindowMovement>,

    /// The last status line written to the debug log; a new line is only written when the status
    /// changes, so the log records transitions instead of 10 identical lines per second.
    last_logged_status: Option<String>,
}

impl UiaReader {
    fn new() -> Self {
        let automation = uia::create_automation();

        if automation.is_none() {
            error!("Unable to create the UI Automation client; highlighting is disabled.");
        }

        debug_log::init();

        Self {
            automation,
            last_focused: None,
            snapshot: None,
            window_movement: None,
            last_logged_status: None,
        }
    }

    /// Writes `status` to the debug log if it differs from the previous one.
    fn log_status(&mut self, status: String) {
        if self.last_logged_status.as_deref() != Some(status.as_str()) {
            debug_log::log(&status);
            self.last_logged_status = Some(status);
        }
    }

    fn read(
        &mut self,
        integrations: &Arc<Mutex<Vec<Integration>>>,
        lint_text: &mut dyn FnMut(&str) -> BTreeMap<String, Vec<Lint>>,
    ) -> Vec<ActionableLint> {
        // A full-screen game, video, or presentation is not a writing surface. Skip both the
        // highlights and the cross-process UIA polling entirely so Harper never costs frames or
        // draws over full-screen content.
        if session_is_fullscreen_or_busy() {
            self.log_status("paused: full-screen game or presentation".to_string());
            return self.clear();
        }

        if self
            .snapshot
            .as_ref()
            .is_some_and(|snapshot| snapshot.taken_at.elapsed() < SNAPSHOT_TTL)
        {
            return self.rebuild_actionable_lints();
        }

        let Some(automation) = self.automation.clone() else {
            return Vec::new();
        };

        let Some((process_id, element)) = self.target_element(&automation) else {
            self.log_status("no focused element (and no remembered target)".to_string());
            return self.clear();
        };

        let Some(executable_name) = uia::executable_name_for_process(process_id) else {
            self.log_status(format!(
                "cannot resolve exe name for pid {process_id} (elevated process?)"
            ));
            return self.clear();
        };

        let integration_enabled = match integrations.lock() {
            Ok(integrations) => {
                Integration::is_integration_enabled_in(&integrations, &executable_name)
            }
            Err(error) => {
                error!("Unable to read integrations: {error}");
                false
            }
        };

        if !integration_enabled {
            self.log_status(format!(
                "focused: {executable_name} -> integration disabled"
            ));
            return self.clear();
        }

        // Hide highlights while the window is moving to avoid "sliding" behavior.
        if self.window_is_moving(process_id, &element) {
            return Vec::new();
        }

        if !uia::is_supported_text_element(&element) {
            self.log_status(format!(
                "focused: {executable_name} -> element has no usable text (control type {:?}, \
                 text pattern {})",
                uia::control_type_id(&element),
                if uia::text_pattern(&element).is_some() {
                    "present but read-only"
                } else {
                    "missing"
                }
            ));
            return self.clear();
        }

        let Some(document_range) = uia::text_pattern(&element)
            .as_ref()
            .and_then(uia::document_range)
        else {
            return self.clear();
        };

        let Some(text) = uia::range_text(&document_range) else {
            self.log_status(format!(
                "focused: {executable_name} -> reading the document text failed"
            ));
            return self.clear();
        };

        let mut lints = Vec::new();
        // Counts, not per-lint spam: a page with many drops for the same reason should still log
        // one line, not one line per lint.
        let mut drop_reasons: BTreeMap<&'static str, usize> = BTreeMap::new();

        for (rule_name, rule_lints) in lint_text(&text) {
            for lint in rule_lints {
                match text_range::rect_for_span(&document_range, &text, lint.span) {
                    Some(rect) => lints.push(SnapshotLint {
                        rect,
                        rule_name: rule_name.clone(),
                        lint,
                    }),
                    None => {
                        let reason = text_range::take_last_failure().unwrap_or("unknown");
                        *drop_reasons.entry(reason).or_insert(0) += 1;
                    }
                }
            }
        }

        self.log_status(status_line(&executable_name, &text, &lints, &drop_reasons));

        self.snapshot = Some(Snapshot {
            taken_at: Instant::now(),
            element,
            text,
            lints,
        });

        self.rebuild_actionable_lints()
    }

    /// Drops cached state and reports that there is nothing to highlight.
    fn clear(&mut self) -> Vec<ActionableLint> {
        self.snapshot = None;
        self.window_movement = None;

        Vec::new()
    }

    /// Rebuilds the one-shot suggestion callbacks around the cached lint data.
    fn rebuild_actionable_lints(&self) -> Vec<ActionableLint> {
        let Some(snapshot) = &self.snapshot else {
            return Vec::new();
        };

        snapshot
            .lints
            .iter()
            .map(|snapshot_lint| {
                let element = snapshot.element.clone();
                let source_text = snapshot.text.clone();
                let lint = snapshot_lint.lint.clone();

                ActionableLint::new(
                    snapshot_lint.rect,
                    snapshot_lint.rule_name.clone(),
                    snapshot_lint.lint.clone(),
                    snapshot.text.clone(),
                    move |suggestion| {
                        apply_suggestion::apply(&element, &source_text, &lint, &suggestion);
                    },
                )
            })
            .collect()
    }

    /// The element the user is actually editing, and the process that owns it.
    ///
    /// The overlay does not carry `WS_EX_NOACTIVATE`, so clicking a highlight activates it and makes
    /// the highlighter itself the focused application. Remembering the whole element — not just its
    /// PID — is what lets the next read keep targeting the app the user was writing in. Remembering
    /// only the PID would leave every later call still inspecting the overlay's own focused element,
    /// which is not a text control, so the lints would be dropped and the open suggestion card would
    /// vanish the instant it was clicked.
    fn target_element(
        &mut self,
        automation: &IUIAutomation,
    ) -> Option<(u32, IUIAutomationElement)> {
        if let Some(element) = uia::focused_element(automation)
            && let Some(process_id) = uia::element_process_id(&element)
        {
            if process_id != std::process::id() {
                self.last_focused = Some((process_id, element.clone(), Instant::now()));

                return Some((process_id, element));
            }

            // Focus is genuinely on a Harper window (the user is interacting with the overlay's
            // suggestion card), so keep serving the remembered target and push its deadline out
            // for as long as that interaction lasts.
            let (process_id, element, _) = self
                .last_focused
                .as_ref()
                .filter(|(_, _, seen_at)| seen_at.elapsed() < FOCUS_MEMORY)
                .cloned()?;

            self.last_focused = Some((process_id, element.clone(), Instant::now()));

            return Some((process_id, element));
        }

        // Focus is unreadable (a game, the lock screen, an app UIA can't see). Keep using the
        // remembered target but let its deadline run out: refreshing it here would re-arm the
        // window every ~16ms poll and pin a stale element forever.
        self.last_focused
            .as_ref()
            .filter(|(_, _, seen_at)| seen_at.elapsed() < FOCUS_MEMORY)
            .map(|(process_id, element, _)| (*process_id, element.clone()))
    }

    /// Reports whether the focused element has settled since it last changed position.
    fn window_is_moving(&mut self, process_id: u32, element: &IUIAutomationElement) -> bool {
        let Some(frame) = uia::element_bounding_rect(element) else {
            self.window_movement = None;
            return true;
        };

        let now = Instant::now();
        let Some(state) = &mut self.window_movement else {
            self.window_movement = Some(WindowMovement {
                process_id,
                frame,
                last_changed_at: now.checked_sub(WINDOW_MOVEMENT_SETTLE).unwrap_or(now),
            });
            return false;
        };

        if state.process_id != process_id {
            state.process_id = process_id;
            state.frame = frame;
            state.last_changed_at = now.checked_sub(WINDOW_MOVEMENT_SETTLE).unwrap_or(now);
            return false;
        }

        if frame_changed(state.frame, frame) {
            state.frame = frame;
            state.last_changed_at = now;
            return true;
        }

        now.duration_since(state.last_changed_at) < WINDOW_MOVEMENT_SETTLE
    }
}

/// Whether Windows reports an exclusive full-screen game or a presentation running.
///
/// Deliberately narrow: `QUNS_BUSY` is NOT treated as a pause state, because it is a global
/// signal that also fires for focus assist / do-not-disturb and for an F11 video playing on a
/// *different* monitor -- both situations where the user may well be writing in another window
/// and expects checking to keep working. That false positive silently disabled all highlighting
/// for anyone watching a full-screen video on a second monitor.
fn session_is_fullscreen_or_busy() -> bool {
    use windows::Win32::UI::Shell::{
        QUNS_PRESENTATION_MODE, QUNS_RUNNING_D3D_FULL_SCREEN, SHQueryUserNotificationState,
    };

    match unsafe { SHQueryUserNotificationState() } {
        Ok(state) => state == QUNS_PRESENTATION_MODE || state == QUNS_RUNNING_D3D_FULL_SCREEN,
        Err(_) => false,
    }
}

/// The transition-log line for a successful document read.
///
/// Zero-drop reads keep the original wording exactly, so a document that has always resolved
/// cleanly never adds a transition to the (change-only) debug log.
fn status_line(
    executable_name: &str,
    text: &str,
    lints: &[SnapshotLint],
    drop_reasons: &BTreeMap<&'static str, usize>,
) -> String {
    let chars = text.chars().count();
    let lint_count = lints.len();
    let dropped: usize = drop_reasons.values().sum();

    if dropped == 0 {
        return format!(
            "focused: {executable_name} -> reading OK ({chars} chars, {lint_count} lints)"
        );
    }

    let reasons = drop_reasons
        .iter()
        .map(|(reason, count)| format!("{reason} x{count}"))
        .collect::<Vec<_>>()
        .join(", ");

    format!(
        "focused: {executable_name} -> reading OK ({chars} chars, {lint_count} lints, \
         {dropped} without screen rects: {reasons})"
    )
}

fn frame_changed(previous: Rect, current: Rect) -> bool {
    !nearly_equal(previous.x, current.x)
        || !nearly_equal(previous.y, current.y)
        || !nearly_equal(previous.width, current.width)
        || !nearly_equal(previous.height, current.height)
}

fn nearly_equal(left: f64, right: f64) -> bool {
    (left - right).abs() <= WINDOW_FRAME_TOLERANCE
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_changes_ignore_sub_pixel_jitter() {
        let base = Rect::new(10.0, 20.0, 100.0, 40.0);

        assert!(!frame_changed(base, Rect::new(10.4, 20.0, 100.0, 40.0)));
        assert!(frame_changed(base, Rect::new(12.0, 20.0, 100.0, 40.0)));
        assert!(frame_changed(base, Rect::new(10.0, 20.0, 100.0, 48.0)));
    }

    #[test]
    fn status_line_keeps_original_wording_when_nothing_dropped() {
        let line = status_line("notepad.exe", "hello", &[], &BTreeMap::new());

        assert_eq!(
            line,
            "focused: notepad.exe -> reading OK (5 chars, 0 lints)"
        );
    }

    #[test]
    fn status_line_folds_drop_counts_by_reason() {
        let mut drop_reasons = BTreeMap::new();
        drop_reasons.insert("no candidate offsets verified", 2);
        drop_reasons.insert("rect empty/offscreen", 1);

        let line = status_line("notepad.exe", "hello", &[], &drop_reasons);

        assert_eq!(
            line,
            "focused: notepad.exe -> reading OK (5 chars, 0 lints, 3 without screen rects: \
             no candidate offsets verified x2, rect empty/offscreen x1)"
        );
    }
}
