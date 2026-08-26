use egui_commonmark::{CommonMarkCache, CommonMarkViewer};
use harper_core::{
    Document,
    linting::{Lint, LintKind, Suggestion},
};

use super::{AddToDictionary, DisableRule, IgnoreLint};
use crate::{
    lint_kind_color::lint_kind_color,
    rect::{ActionableLint, Rect},
};

const CARD_WIDTH: f32 = 440.0;
const CARD_HEIGHT: f32 = 178.0;
const CARD_OFFSET_Y: f32 = 8.0;
const HEADER_HEIGHT: f32 = 46.0;
const FOOTER_HEIGHT: f32 = 43.0;

/// Corner-radius system shared by the card and the problems panel: outer surfaces (the card, the
/// panel, and their header/footer bands) round to 10px; buttons and other inner controls round to
/// 6px. Two values, reused everywhere, is what keeps the chrome reading as one designed system
/// instead of whatever radius each prototype element happened to get. Pill-shaped badges are exempt
/// -- they need a radius at least half their height to read as a capsule, not a rounded rectangle.
const RADIUS_OUTER: u8 = 10;
const RADIUS_INNER: u8 = 6;

/// Padding scale shared by the card and the panel: 12px between chrome bands and around a section's
/// content, 8px between related elements within a section, 4px within a tight cluster (e.g. a small
/// button's own vertical padding).
const PAD_LG: i8 = 12;
const PAD_MD: i8 = 8;
const PAD_SM: i8 = 4;

/// Card chrome (light theme): one hairline weight for both the card's outer border and the divider
/// between its header/body/footer bands, at a low enough contrast to read as a seam rather than a
/// drawn line. Header and footer render with no border of their own (see `render_popover_header`) --
/// they used to carry a full `Frame::stroke`, which doubled up with the outer card border on the
/// three edges they share, drawing a visibly thicker "boxed" line exactly where a clean edge should
/// have been.
const CARD_BACKGROUND: egui::Color32 = egui::Color32::from_rgb(0xff, 0xfd, 0xfa);
const CARD_BORDER: egui::Color32 =
    egui::Color32::from_rgba_unmultiplied_const(0x00, 0x00, 0x00, 26);
const CARD_DIVIDER: egui::Color32 =
    egui::Color32::from_rgba_unmultiplied_const(0x00, 0x00, 0x00, 15);

/// Longest a suggestion button label is allowed to get before panel rows are truncated.
const SUGGESTION_LABEL_MAX_CHARS: usize = 40;

/// Most suggestion buttons a single panel row shows; extra suggestions are still reachable from the
/// card, which has room for the full list.
const PANEL_MAX_SUGGESTIONS: usize = 3;

/// Dark palette for the problems panel. The panel sits in its own always-visible window (unlike the
/// card, which only appears over whatever the user is looking at), so it uses a dark theme instead
/// of the card's light one, while keeping the same corner radii, spacing, and per-lint-kind accent
/// colors documented on `render_lint_card`.
const PANEL_BACKGROUND: egui::Color32 = egui::Color32::from_rgb(0x1c, 0x1e, 0x24);
const PANEL_HEADER_BACKGROUND: egui::Color32 = egui::Color32::from_rgb(0x15, 0x16, 0x1b);
const PANEL_BORDER: egui::Color32 =
    egui::Color32::from_rgba_unmultiplied_const(0xff, 0xff, 0xff, 24);
const PANEL_ROW_DIVIDER: egui::Color32 =
    egui::Color32::from_rgba_unmultiplied_const(0xff, 0xff, 0xff, 14);
const PANEL_TEXT_PRIMARY: egui::Color32 = egui::Color32::from_rgb(0xf3, 0xf4, 0xf6);
const PANEL_TEXT_MUTED: egui::Color32 = egui::Color32::from_rgb(0x9c, 0xa3, 0xaf);

/// Width of the accent bar drawn on the left of an unselected panel row.
const PANEL_ROW_ACCENT_WIDTH: f32 = 3.0;
/// Wider accent bar used for the keyboard-selected row so the selection reads clearly even for
/// lint kinds whose accent color is muted.
const PANEL_SELECTED_ACCENT_WIDTH: f32 = 4.0;
/// Background wash painted behind the keyboard-selected panel row.
const PANEL_SELECTED_BACKGROUND: egui::Color32 =
    egui::Color32::from_rgba_unmultiplied_const(0xff, 0xff, 0xff, 16);
/// Width, in logical px, of the drag-to-resize hot zone along the panel's free edges (bottom and
/// left -- the two edges not pinned to the monitor's right edge).
const PANEL_RESIZE_GRIP: f32 = 6.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HitTarget {
    Lint(usize),
    Popup,
    None,
}

enum LintCardAction {
    Close,
    ApplySuggestion(Suggestion),
    IgnoreLint,
    AddToDictionary,
    DisableRule,
}

/// What makes one lint the "same lint" across accessibility refreshes.
///
/// The lint list is rebuilt from scratch every read, so a position in it is not a stable handle:
/// applying a fix removes one entry and shifts every later one down. Tracking the selected lint by
/// identity instead of by position is what keeps the card pinned to the lint the user actually
/// clicked -- and, just as importantly, lets it close when that lint is gone.
#[derive(Debug, Clone, PartialEq, Eq)]
struct LintIdentity {
    rule_name: String,
    span_start: usize,
    span_end: usize,
    message: String,
}

impl LintIdentity {
    fn of(actionable_lint: &ActionableLint) -> Self {
        Self {
            rule_name: actionable_lint.rule_name.clone(),
            span_start: actionable_lint.lint.span.start,
            span_end: actionable_lint.lint.span.end,
            message: actionable_lint.lint.message.clone(),
        }
    }
}

/// Re-finds `identity` in a freshly read lint list, returning its new position.
fn reindex(rects: &[ActionableLint], identity: Option<&LintIdentity>) -> Option<usize> {
    let identity = identity?;

    rects
        .iter()
        .position(|actionable_lint| &LintIdentity::of(actionable_lint) == identity)
}

/// A snapshot of one lint's display data for a single problems-panel frame.
///
/// The panel gathers these from `self.rects` before drawing so the row-rendering closures never
/// need to borrow `RenderState` -- see `render_problems`.
struct PanelRow {
    index: usize,
    rule_name: String,
    lint: Lint,
}

#[derive(Debug, Clone, Copy)]
struct PopupStyle {
    color: egui::Color32,
    background: egui::Color32,
    foreground: egui::Color32,
}

#[derive(Debug, Clone, Copy)]
enum Glyph {
    Close,
    Settings,
    Disable,
    Plus,
}

/// Stores highlighter-specific drawing state and renders it into an egui frame.
///
/// `Window` owns the native window and GPU plumbing; `RenderState` owns the content we want to draw
/// into that plumbing. This keeps future highlight rectangles, styling, and animation state out of
/// the platform/rendering infrastructure.
pub struct RenderState {
    /// Lints with their screen-space bounds, used to draw all highlights and resolve hit tests.
    rects: Vec<ActionableLint>,

    /// Index of the lint whose suggestion popup is currently visible.
    ///
    /// `None` means no popup should be rendered.
    highlighted_lint: Option<usize>,

    /// Identity of the lint `highlighted_lint` points at, so the card survives a refresh that
    /// merely renumbers the list and closes when its lint is actually gone.
    highlighted_identity: Option<LintIdentity>,

    /// Identity of the panel's selected row, kept for the same reason.
    panel_selected_identity: Option<LintIdentity>,

    /// Cache for markdown-rendered lint messages so popup redraws do not repeatedly rebuild markdown
    /// resources from scratch.
    markdown_cache: CommonMarkCache,

    /// Called when the user dismisses a lint so app-level ignored-lint state can be updated.
    ignore_lint: IgnoreLint,

    /// Called when the user adds a spelling lint's source text to the local dictionary.
    add_to_dictionary: AddToDictionary,

    /// Called when the user disables the rule that produced the selected lint.
    disable_rule: DisableRule,

    /// Top-left corner of the window currently being rendered, in global logical coordinates.
    ///
    /// Lint rectangles and the cursor are in global screen space, but each per-monitor overlay
    /// window paints in its own window-local space. Hit-testing stays global; only painting
    /// subtracts this origin. Without it, a secondary monitor's window draws every highlight
    /// shifted by its own position -- onto the wrong monitor.
    view_origin: egui::Vec2,

    /// Set when the problems panel's own close button is clicked.
    ///
    /// The panel is a plain egui window with no native chrome; it has no other way to ask the
    /// window manager to hide it, so it raises this flag and lets `take_panel_close_request` poll
    /// it instead of reaching into window plumbing it doesn't own.
    panel_close_requested: bool,

    /// Index into `rects` of the row keyboard navigation has selected in the problems panel.
    ///
    /// `None` means nothing is selected; the next Down/Tab press selects the first row. Kept valid
    /// the same way `highlighted_lint` is -- see `set_rects`.
    panel_selected: Option<usize>,

    /// Logical-px drag accumulated from the panel's resize grips since the last
    /// `take_panel_resize` call.
    ///
    /// The window manager applies this to the panel's physical placement and clears it once per
    /// frame; accumulating here (instead of applying immediately) keeps `RenderState` from needing
    /// to know about window placement at all.
    panel_resize_delta: egui::Vec2,
}

impl RenderState {
    /// Creates render state through `set_rects` so initial lint data gets the same stale-popup guard
    /// used by later accessibility refreshes.
    pub fn new(
        rects: Vec<ActionableLint>,
        ignore_lint: IgnoreLint,
        add_to_dictionary: AddToDictionary,
        disable_rule: DisableRule,
    ) -> Self {
        let mut state = Self {
            rects: Vec::new(),
            highlighted_lint: None,
            highlighted_identity: None,
            panel_selected_identity: None,
            markdown_cache: CommonMarkCache::default(),
            ignore_lint,
            add_to_dictionary,
            disable_rule,
            view_origin: egui::Vec2::ZERO,
            panel_close_requested: false,
            panel_selected: None,
            panel_resize_delta: egui::Vec2::ZERO,
        };
        state.set_rects(rects);
        state
    }

    /// Replaces the accessibility-derived lint geometry while preventing a popup from pointing at a
    /// lint index that no longer exists after the latest read.
    pub fn set_rects(&mut self, rects: Vec<ActionableLint>) {
        self.rects = rects;

        // Re-find both selections by identity rather than trusting their old positions. Keeping an
        // index alive across a refresh used to leave the card open on whatever lint had shifted
        // into that slot -- and because `hit_target_at_pos` reports anything inside the card as
        // `HitTarget::Popup`, that stale card then swallowed every click on the underlines beneath
        // it, so the next problem appeared unresponsive.
        self.highlighted_lint = reindex(&self.rects, self.highlighted_identity.as_ref());
        if self.highlighted_lint.is_none() {
            self.highlighted_identity = None;
        }

        self.panel_selected = reindex(&self.rects, self.panel_selected_identity.as_ref());
        if self.panel_selected.is_none() {
            self.panel_selected_identity = None;
        }
    }

    /// Number of lints currently tracked, used by the window manager to size the problems panel
    /// without reaching into `RenderState` internals.
    pub fn lint_count(&self) -> usize {
        self.rects.len()
    }

    /// Updates which lint owns the suggestion popup without exposing render-state internals.
    ///
    /// Window/input code decides what the user interacted with, while `RenderState` owns the popup
    /// selection. Filtering invalid indexes here keeps stale cursor state from selecting a lint that
    /// disappeared after the latest accessibility read.
    pub fn set_highlighted_lint(&mut self, highlighted_lint: Option<usize>) {
        self.highlighted_lint = highlighted_lint.filter(|index| *index < self.rects.len());
        self.highlighted_identity = self
            .highlighted_lint
            .and_then(|index| self.rects.get(index))
            .map(LintIdentity::of);
    }

    /// Returns whether the panel's close button was clicked since the last call, clearing the flag.
    ///
    /// The panel has no native window chrome of its own; the window manager polls this each frame
    /// to decide whether to hide the panel window.
    pub fn take_panel_close_request(&mut self) -> bool {
        std::mem::take(&mut self.panel_close_requested)
    }

    /// Returns the panel's accumulated resize-grip drag since the last call, in logical px, clearing
    /// it. `None` when the user hasn't dragged a grip since the last poll.
    ///
    /// The window manager owns window placement, so it applies this delta to the panel's physical
    /// size/position and re-anchors the edges the drag didn't touch; `RenderState` only tracks the
    /// raw input.
    pub fn take_panel_resize(&mut self) -> Option<egui::Vec2> {
        let delta = std::mem::replace(&mut self.panel_resize_delta, egui::Vec2::ZERO);

        (delta != egui::Vec2::ZERO).then_some(delta)
    }

    /// The panel's display order: every lint index, sorted by document position.
    fn document_order(&self) -> Vec<usize> {
        let mut order: Vec<usize> = (0..self.rects.len()).collect();
        order.sort_by_key(|&index| self.rects[index].lint.span.start);
        order
    }

    /// Moves the panel selection one row without needing panel focus.
    ///
    /// Backs the global Alt+Up/Down hotkeys: the user stays typing in the target app while the
    /// selection (and the overlay card that follows it) walks the problem list.
    pub fn panel_step_selection(&mut self, forward: bool) {
        let order = self.document_order();
        self.move_panel_selection(&order, forward);
    }

    /// Applies the first suggestion of the selected row; backs the global Alt+Enter hotkey.
    pub fn apply_panel_selection(&mut self) {
        if let Some(index) = self.panel_selected
            && let Some(suggestion) = self
                .rects
                .get(index)
                .and_then(|actionable_lint| actionable_lint.lint.suggestions.first())
                .cloned()
        {
            self.execute_action(index, LintCardAction::ApplySuggestion(suggestion));
        }
    }

    /// Renders the problems panel: every current lint as an actionable list.
    ///
    /// The panel window calls this instead of [`Self::render`]; both views share the same lint
    /// data and the same action callbacks. All rows are gathered from `self.rects` up front so the
    /// closures that draw them never need to borrow `self` -- clicks are recorded into locals and
    /// applied through `execute_action` only after layout finishes.
    pub fn render_problems(&mut self, ui: &mut egui::Ui) {
        let order = self.document_order();

        // Keyboard input is handled before rows are gathered: Enter/Delete can mutate `self.rects`
        // (through the same `execute_action` path the buttons use), and rows must reflect that
        // mutation. Selection movement doesn't touch `self.rects`, so reusing `order` here (computed
        // from the pre-mutation state) is still correct -- it's just a list of indices, and applying
        // a suggestion or ignoring a lint doesn't change how many rows there are.
        let scroll_to_selection = self.handle_panel_keyboard_input(ui, &order);

        let rows: Vec<PanelRow> = order
            .into_iter()
            .map(|index| {
                let actionable_lint = &self.rects[index];
                PanelRow {
                    index,
                    rule_name: actionable_lint.rule_name.clone(),
                    lint: actionable_lint.lint.clone(),
                }
            })
            .collect();
        let selected = self.panel_selected;

        let mut jump = None;
        let mut pending_action = None;
        let mut close_clicked = false;

        let panel_response = egui::Frame::new()
            .fill(PANEL_BACKGROUND)
            .stroke(egui::Stroke::new(1.0_f32, PANEL_BORDER))
            .corner_radius(RADIUS_OUTER)
            .inner_margin(egui::Margin::same(0))
            // Soft elevation instead of a hard edge. The panel's native window (sized in
            // window_manager.rs, outside this module) currently fits this frame exactly, so any
            // blur that would bleed past the frame edge is clipped by the window bounds until that
            // window reserves margin for it.
            .shadow(egui::Shadow {
                offset: [0, 10],
                blur: 24,
                spread: 0,
                color: egui::Color32::from_rgba_unmultiplied(0, 0, 0, 80),
            })
            .show(ui, |ui| {
                ui.set_min_size(ui.available_size());
                ui.set_max_width(ui.available_width());

                render_panel_header(ui, rows.len(), &mut close_clicked);

                if rows.is_empty() {
                    ui.vertical_centered(|ui| {
                        ui.add_space(32.0);
                        ui.label(
                            egui::RichText::new("No problems — nice writing.")
                                .size(13.0)
                                .color(PANEL_TEXT_MUTED),
                        );
                    });
                } else {
                    egui::ScrollArea::vertical()
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            for row in &rows {
                                render_panel_row(
                                    ui,
                                    row,
                                    selected == Some(row.index),
                                    scroll_to_selection,
                                    &mut jump,
                                    &mut pending_action,
                                );
                            }
                        });
                }

                render_panel_footer(ui);
            });

        self.handle_panel_resize_grips(ui, panel_response.response.rect);

        if close_clicked {
            self.panel_close_requested = true;
        }
        if jump.is_some() {
            self.set_highlighted_lint(jump);
        }
        if let Some((index, action)) = pending_action {
            self.execute_action(index, action);
        }
    }

    /// Reads and applies problems-panel keyboard shortcuts, returning whether the selection moved
    /// this frame (so the caller knows to scroll the new selection into view).
    ///
    /// `order` is the panel's display order (a list of `rects`-indices, document order). Movement
    /// and the pure wrap-around math live in the free function `move_selection` so they're testable
    /// without egui; this method just wires that to input reading and to `self`.
    fn handle_panel_keyboard_input(&mut self, ui: &egui::Ui, order: &[usize]) -> bool {
        enum KeyAction {
            None,
            MoveNext,
            MovePrev,
            Apply,
            Ignore,
            Close,
        }

        let action = ui.input(|input| {
            // Plain Enter applies the top suggestion for the selected row ("Enter for the next
            // one" from the user's own framing, but applying first is what makes the panel useful
            // for fixing lints quickly). Shift+Enter, or 'n', instead just moves on without
            // applying -- that covers "I don't want to fix this one, show me the next."
            if input.key_pressed(egui::Key::Enter) && input.modifiers.shift {
                KeyAction::MoveNext
            } else if input.key_pressed(egui::Key::Enter) {
                KeyAction::Apply
            } else if input.key_pressed(egui::Key::N)
                && !input.modifiers.ctrl
                && !input.modifiers.command
                && !input.modifiers.alt
            {
                KeyAction::MoveNext
            } else if input.key_pressed(egui::Key::Tab) {
                if input.modifiers.shift {
                    KeyAction::MovePrev
                } else {
                    KeyAction::MoveNext
                }
            } else if input.key_pressed(egui::Key::ArrowDown) {
                KeyAction::MoveNext
            } else if input.key_pressed(egui::Key::ArrowUp) {
                KeyAction::MovePrev
            } else if input.key_pressed(egui::Key::Delete)
                || input.key_pressed(egui::Key::Backspace)
            {
                KeyAction::Ignore
            } else if input.key_pressed(egui::Key::Escape) {
                KeyAction::Close
            } else {
                KeyAction::None
            }
        });

        match action {
            KeyAction::None => false,
            KeyAction::MoveNext => {
                self.move_panel_selection(order, true);
                true
            }
            KeyAction::MovePrev => {
                self.move_panel_selection(order, false);
                true
            }
            KeyAction::Apply => {
                if let Some(index) = self.panel_selected
                    && let Some(suggestion) = self
                        .rects
                        .get(index)
                        .and_then(|actionable_lint| actionable_lint.lint.suggestions.first())
                        .cloned()
                {
                    self.execute_action(index, LintCardAction::ApplySuggestion(suggestion));
                }
                false
            }
            KeyAction::Ignore => {
                if let Some(index) = self.panel_selected {
                    self.execute_action(index, LintCardAction::IgnoreLint);
                }
                false
            }
            KeyAction::Close => {
                self.panel_close_requested = true;
                false
            }
        }
    }

    /// Moves `panel_selected` to the next/previous row in `order` and keeps the overlay card in
    /// sync so it follows the keyboard selection the same way it follows the mouse.
    fn move_panel_selection(&mut self, order: &[usize], forward: bool) {
        self.panel_selected = move_selection(order, self.panel_selected, forward);
        self.panel_selected_identity = self
            .panel_selected
            .and_then(|index| self.rects.get(index))
            .map(LintIdentity::of);
        self.set_highlighted_lint(self.panel_selected);
    }

    /// Senses drag input on the panel's bottom and left edges (the two edges not pinned to the
    /// monitor's right edge) and accumulates it into `panel_resize_delta`.
    ///
    /// This only records the drag and shows the resize cursor; the window manager applies it to the
    /// actual window placement once per frame via `take_panel_resize`.
    fn handle_panel_resize_grips(&mut self, ui: &mut egui::Ui, panel_rect: egui::Rect) {
        let bottom_rect = egui::Rect::from_min_max(
            egui::pos2(panel_rect.left(), panel_rect.bottom() - PANEL_RESIZE_GRIP),
            panel_rect.right_bottom(),
        );
        let bottom_response = ui.interact(
            bottom_rect,
            ui.id().with("problems-panel-resize-bottom"),
            egui::Sense::drag(),
        );
        if bottom_response.hovered() || bottom_response.dragged() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
        }
        self.panel_resize_delta.y += bottom_response.drag_delta().y;

        let left_rect = egui::Rect::from_min_max(
            panel_rect.left_top(),
            egui::pos2(panel_rect.left() + PANEL_RESIZE_GRIP, panel_rect.bottom()),
        );
        let left_response = ui.interact(
            left_rect,
            ui.id().with("problems-panel-resize-left"),
            egui::Sense::drag(),
        );
        if left_response.hovered() || left_response.dragged() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
        }
        // The panel is docked to the right edge, so the left edge is the only side that can move to
        // grow width: dragging it further left (negative x) should grow the panel.
        self.panel_resize_delta.x -= left_response.drag_delta().x;
    }

    /// Sets the global position of the window about to be rendered; see `view_origin`.
    pub fn set_view_origin(&mut self, view_origin: egui::Vec2) {
        self.view_origin = view_origin;
    }

    /// Centralizes the close behavior so the popup close button only has to clear the selected lint.
    pub fn close_popup(&mut self) {
        self.highlighted_lint = None;
        self.highlighted_identity = None;
    }

    /// Finds the interactive highlighter region under a screen-space cursor position.
    ///
    /// Cursor polling lives outside the renderer, but hit-testing belongs next to the rectangles and
    /// popup geometry being rendered so both paths use the same layout contract.
    pub fn hit_target_at_pos(&self, pos: egui::Pos2) -> HitTarget {
        if self.popup_rect().is_some_and(|rect| rect.contains(pos)) {
            return HitTarget::Popup;
        }

        self.rects
            .iter()
            .position(|positioned_lint| rect_bounds(&positioned_lint.rect).contains(pos))
            .map_or(HitTarget::None, HitTarget::Lint)
    }

    /// Computes popup hit-test bounds from our layout contract instead of waiting for egui to report
    /// rendered bounds, which keeps hit-testing available before the next render pass completes.
    pub fn popup_rect(&self) -> Option<egui::Rect> {
        self.highlighted_lint
            .and_then(|index| self.rects.get(index))
            .map(|positioned_lint| popup_rect_for_lint(&positioned_lint.rect))
    }

    /// Draws highlights and the active popup from the same state used by hit-testing so visible
    /// regions and clickable regions do not drift apart.
    pub fn render(&mut self, ui: &mut egui::Ui) {
        for positioned_lint in &self.rects {
            let rect = translate_rect(&positioned_lint.rect, self.view_origin);
            draw_highlight(ui, &rect, &positioned_lint.lint);
        }

        if let Some(index) = self.highlighted_lint
            && let Some(positioned_lint) = self.rects.get(index)
        {
            let rect = translate_rect(&positioned_lint.rect, self.view_origin);
            let lint = positioned_lint.lint.clone();
            let source_text = positioned_lint.source_text.clone();

            if let Some(action) =
                render_lint_card(ui, &rect, &lint, &source_text, &mut self.markdown_cache)
            {
                self.execute_action(index, action);
            }
        }
    }

    /// Runs one lint action against `self.rects[index]`, then closes whichever popup is open.
    ///
    /// Both the card and the problems panel resolve their button clicks to a `LintCardAction` and
    /// call this, so a fix applied from either view goes through the exact same code path.
    fn execute_action(&mut self, index: usize, action: LintCardAction) {
        match action {
            LintCardAction::Close => {}
            LintCardAction::ApplySuggestion(suggestion) => {
                if let Some(actionable_lint) = self.rects.get_mut(index) {
                    actionable_lint.apply_suggestion(suggestion);
                }
            }
            LintCardAction::IgnoreLint => {
                if let Some((lint, source_text)) = self.rects.get(index).map(|actionable_lint| {
                    (
                        actionable_lint.lint.clone(),
                        actionable_lint.source_text.clone(),
                    )
                }) {
                    let document = Document::new_markdown_default_curated(&source_text);
                    (self.ignore_lint)(&lint, &document);
                }
            }
            LintCardAction::AddToDictionary => {
                if let Some((lint, source_text)) = self.rects.get(index).map(|actionable_lint| {
                    (
                        actionable_lint.lint.clone(),
                        actionable_lint.source_text.clone(),
                    )
                }) {
                    let document = Document::new_markdown_default_curated(&source_text);
                    let word = lint.get_str(document.get_source());
                    (self.add_to_dictionary)(&word);
                }
            }
            LintCardAction::DisableRule => {
                if let Some(rule_name) = self
                    .rects
                    .get(index)
                    .map(|actionable_lint| actionable_lint.rule_name.clone())
                {
                    (self.disable_rule)(&rule_name);
                }
            }
        }

        // Close the card only when the action targeted the lint it is showing: the panel can act
        // on any row, and acting on lint B must not dismiss an open card for lint A.
        if self.highlighted_lint == Some(index) {
            self.close_popup();
        }
    }
}

/// Computes the panel row selected after a Down/Up (or Tab/Shift+Tab) keypress.
///
/// `order` is the panel's display order: a list of `rects`-indices in document order. `current` is
/// the currently selected `rects`-index; it may be stale (pointing at a row that no longer exists in
/// `order` after the lint list changed), which is treated the same as no selection. Movement wraps
/// around in both directions; an empty `order` has nothing to select.
fn move_selection(order: &[usize], current: Option<usize>, forward: bool) -> Option<usize> {
    if order.is_empty() {
        return None;
    }

    let current_position = current.and_then(|index| order.iter().position(|&i| i == index));

    let next_position = match current_position {
        // Nothing (valid) is selected: Down/Tab starts at the first row, Up/Shift+Tab at the last,
        // so either direction lands somewhere sensible instead of always jumping to the top.
        None if forward => 0,
        None => order.len() - 1,
        Some(position) if forward => (position + 1) % order.len(),
        Some(position) => (position + order.len() - 1) % order.len(),
    };

    Some(order[next_position])
}

/// Shifts a global-space rectangle into the current window's local space.
fn translate_rect(rect: &Rect, view_origin: egui::Vec2) -> Rect {
    Rect {
        x: rect.x - view_origin.x as f64,
        y: rect.y - view_origin.y as f64,
        width: rect.width,
        height: rect.height,
    }
}

/// Draws the always-visible lint marker without making the renderer responsible for popup state.
fn draw_highlight(ui: &mut egui::Ui, rect: &Rect, lint: &Lint) {
    let rect_bounds = rect_bounds(rect);
    let color = lint_color(lint);
    let [r, g, b, _] = color.to_array();
    let fill_color = egui::Color32::from_rgba_unmultiplied(r, g, b, 24);
    let underline_color = egui::Color32::from_rgba_unmultiplied(r, g, b, 255);
    let underline_height = rect_bounds.height().min(2.0);

    ui.painter().rect_filled(rect_bounds, 0.0, fill_color);
    ui.painter().rect_filled(
        egui::Rect::from_min_max(
            egui::pos2(rect_bounds.left(), rect_bounds.bottom() - underline_height),
            rect_bounds.right_bottom(),
        ),
        0.0,
        underline_color,
    );
}

/// Renders the suggestion popup and returns whether the explicit close control was clicked.
fn render_lint_card(
    ui: &mut egui::Ui,
    rect: &Rect,
    lint: &Lint,
    source_text: &str,
    markdown_cache: &mut CommonMarkCache,
) -> Option<LintCardAction> {
    let popup_rect = popup_rect_for_lint(rect);

    egui::Area::new(egui::Id::new("harper-lint-card"))
        .order(egui::Order::Foreground)
        .fixed_pos(popup_rect.min)
        .show(ui.ctx(), |ui| {
            let mut action = None;

            egui::Frame::new()
                .fill(CARD_BACKGROUND)
                .stroke(egui::Stroke::new(1.0_f32, CARD_BORDER))
                .corner_radius(RADIUS_OUTER)
                .inner_margin(egui::Margin::same(0))
                .shadow(egui::Shadow {
                    offset: [0, 14],
                    blur: 34,
                    spread: 0,
                    color: egui::Color32::from_rgba_unmultiplied(20, 12, 2, 42),
                })
                .show(ui, |ui| {
                    ui.set_width(CARD_WIDTH);
                    ui.set_min_height(CARD_HEIGHT);
                    ui.set_max_height(CARD_HEIGHT);

                    render_popover_header(ui, lint, &mut action);
                    render_popover_body(ui, lint, markdown_cache, &mut action);
                    render_popover_footer(ui, lint, source_text, &mut action);
                });
            action
        })
        .inner
}

/// Renders the panel's title bar: "Problems", a lint-count badge, and a close button.
fn render_panel_header(ui: &mut egui::Ui, count: usize, close_clicked: &mut bool) {
    // No border of its own -- see the `CARD_BORDER` doc comment for why a full `Frame::stroke` on a
    // band nested inside an already-stroked outer frame doubles up the shared edges. A single
    // hairline divider is painted below instead.
    let header = egui::Frame::new()
        .fill(PANEL_HEADER_BACKGROUND)
        .corner_radius(top_rounded(RADIUS_OUTER))
        .inner_margin(egui::Margin::symmetric(PAD_LG, PAD_MD))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new("Problems")
                        .strong()
                        .size(14.0)
                        .family(avara())
                        .color(PANEL_TEXT_PRIMARY),
                );

                egui::Frame::new()
                    .fill(egui::Color32::from_rgba_unmultiplied(0xff, 0xff, 0xff, 20))
                    .corner_radius(egui::CornerRadius::same(20)) // capsule pill, not the outer/inner scale
                    .inner_margin(egui::Margin::symmetric(7, 2))
                    .show(ui, |ui| {
                        ui.label(
                            egui::RichText::new(count.to_string())
                                .size(11.0)
                                .color(PANEL_TEXT_MUTED),
                        );
                    });

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if icon_button(ui, Glyph::Close, "Close the problems panel.", true).clicked() {
                        *close_clicked = true;
                    }
                });
            });
        });

    ui.painter().hline(
        header.response.rect.x_range(),
        header.response.rect.bottom(),
        egui::Stroke::new(1.0_f32, PANEL_BORDER),
    );
}

/// Renders the keyboard-shortcut cheat sheet pinned to the bottom of the panel.
fn render_panel_footer(ui: &mut egui::Ui) {
    let footer = egui::Frame::new()
        .corner_radius(bottom_rounded(RADIUS_OUTER))
        .inner_margin(egui::Margin::symmetric(PAD_LG, PAD_MD))
        .show(ui, |ui| {
            ui.label(
                // Plain ASCII: egui's default font has no arrow glyphs, so U+2191/U+2193 rendered
                // as tofu boxes in the footer.
                egui::RichText::new(
                    "Alt+Up/Down move, Alt+Enter fix (from anywhere)  |  in panel: Enter fix, \
                     Del ignore, Esc close",
                )
                .size(10.5)
                .color(PANEL_TEXT_MUTED),
            );
        });

    ui.painter().hline(
        footer.response.rect.x_range(),
        footer.response.rect.top(),
        egui::Stroke::new(1.0_f32, PANEL_BORDER),
    );
}

/// Renders one lint as a panel row: a colored accent bar, the rule name, the message, and buttons
/// for its suggestions plus ignore/add-to-dictionary.
///
/// Clicks are written into `jump`/`action` instead of executed here so the caller can run them
/// after the whole row list has been laid out, matching the borrow discipline `render()` uses for
/// the card. `is_selected` draws the keyboard-selection styling; when `scroll_to_selection` is also
/// set (the selection just moved this frame) the selected row scrolls itself into view.
fn render_panel_row(
    ui: &mut egui::Ui,
    row: &PanelRow,
    is_selected: bool,
    scroll_to_selection: bool,
    jump: &mut Option<usize>,
    action: &mut Option<(usize, LintCardAction)>,
) {
    let accent = lint_kind_color32(row.lint.lint_kind);

    let frame_response = egui::Frame::new()
        .fill(if is_selected {
            PANEL_SELECTED_BACKGROUND
        } else {
            egui::Color32::TRANSPARENT
        })
        .inner_margin(egui::Margin::same(PAD_LG))
        .show(ui, |ui| {
            ui.set_max_width(ui.available_width());
            ui.spacing_mut().item_spacing = egui::vec2(6.0, 6.0);

            let header_response = ui
                .horizontal(|ui| {
                    let (dot_rect, _) =
                        ui.allocate_exact_size(egui::vec2(7.0, 7.0), egui::Sense::hover());
                    ui.painter().circle_filled(dot_rect.center(), 3.5, accent);
                    ui.label(
                        egui::RichText::new(row.rule_name.to_uppercase())
                            .strong()
                            .size(10.0)
                            .family(avara())
                            .color(PANEL_TEXT_MUTED),
                    );
                })
                .response;

            let message_response = ui.label(
                egui::RichText::new(row.lint.message.replace('`', ""))
                    .size(13.0)
                    .color(PANEL_TEXT_PRIMARY),
            );

            // A dedicated interact region under the text (not the buttons below) so clicking the
            // row jumps to the lint on screen without stealing clicks meant for the buttons.
            let body_rect = header_response.rect.union(message_response.rect);
            let body_id = ui.id().with(("problems-panel-row", row.index));
            let body_response = ui
                .interact(body_rect, body_id, egui::Sense::click())
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            if body_response.clicked() {
                *jump = Some(row.index);
            }

            let show_dictionary = is_spelling_kind(row.lint.lint_kind);
            if !row.lint.suggestions.is_empty() || show_dictionary {
                ui.add_space(2.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(6.0, 6.0);

                    for (index, suggestion) in row
                        .lint
                        .suggestions
                        .iter()
                        .take(PANEL_MAX_SUGGESTIONS)
                        .enumerate()
                    {
                        if panel_suggestion_button(ui, suggestion, accent, index == 0).clicked() {
                            *action = Some((
                                row.index,
                                LintCardAction::ApplySuggestion(suggestion.clone()),
                            ));
                        }
                    }

                    if show_dictionary && panel_ghost_button(ui, "Add to dictionary").clicked() {
                        *action = Some((row.index, LintCardAction::AddToDictionary));
                    }

                    if panel_ghost_button(ui, "Ignore").clicked() {
                        *action = Some((row.index, LintCardAction::IgnoreLint));
                    }
                });
            }
        });

    let row_rect = frame_response.response.rect;
    let accent_width = if is_selected {
        PANEL_SELECTED_ACCENT_WIDTH
    } else {
        PANEL_ROW_ACCENT_WIDTH
    };
    ui.painter().rect_filled(
        egui::Rect::from_min_size(row_rect.min, egui::vec2(accent_width, row_rect.height())),
        0.0,
        accent,
    );
    ui.painter().hline(
        row_rect.x_range(),
        row_rect.bottom(),
        egui::Stroke::new(1.0_f32, PANEL_ROW_DIVIDER),
    );

    if is_selected && scroll_to_selection {
        frame_response
            .response
            .scroll_to_me(Some(egui::Align::Center));
    }
}

/// Renders a suggestion as a small panel button, reusing the card's per-suggestion label logic. The
/// first (default) suggestion is `primary`: filled with a muted version of the lint's accent color
/// and light text, so the one-click fix reads as the obvious action. Any further suggestions render
/// as ghost buttons with a neutral hairline border -- not one tinted by the lint's accent -- so they
/// read as alternatives rather than equally-weighted choices. `suggestion_option` makes the same
/// primary/secondary distinction for the card.
fn panel_suggestion_button(
    ui: &mut egui::Ui,
    suggestion: &Suggestion,
    accent: egui::Color32,
    primary: bool,
) -> egui::Response {
    let (fill, text_color, stroke) = if primary {
        (muted_accent(accent), PANEL_TEXT_PRIMARY, egui::Stroke::NONE)
    } else {
        (
            egui::Color32::TRANSPARENT,
            PANEL_TEXT_MUTED,
            egui::Stroke::new(1.0_f32, PANEL_BORDER),
        )
    };

    ui.scope(|ui| {
        ui.spacing_mut().button_padding = egui::vec2(10.0, 6.0);
        ui.add(
            egui::Button::new(
                egui::RichText::new(suggestion_label(suggestion))
                    .size(12.0)
                    .color(text_color),
            )
            .fill(fill)
            .stroke(stroke)
            .corner_radius(RADIUS_INNER),
        )
    })
    .inner
}

/// Renders the panel's compact secondary actions (ignore, add to dictionary).
fn panel_ghost_button(ui: &mut egui::Ui, label: &str) -> egui::Response {
    ui.scope(|ui| {
        ui.spacing_mut().button_padding = egui::vec2(8.0, 6.0);
        ui.add(
            egui::Button::new(
                egui::RichText::new(label)
                    .size(12.0)
                    .color(PANEL_TEXT_MUTED),
            )
            .fill(egui::Color32::TRANSPARENT)
            .stroke(egui::Stroke::new(1.0_f32, PANEL_BORDER))
            .corner_radius(RADIUS_INNER),
        )
    })
    .inner
}

/// Builds a short button label for a suggestion, truncating long replacements so panel rows stay a
/// predictable width regardless of how much text a rule suggests inserting.
fn suggestion_label(suggestion: &Suggestion) -> String {
    truncate_label(&suggestion_text(suggestion), SUGGESTION_LABEL_MAX_CHARS)
}

/// Truncates `text` to at most `max_chars` characters, appending an ellipsis when it had to cut.
fn truncate_label(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }

    let truncated: String = text.chars().take(max_chars.saturating_sub(1)).collect();
    format!("{truncated}\u{2026}")
}

/// Renders the top bar from the prototype, including no-op utility icons and the real close action.
fn render_popover_header(ui: &mut egui::Ui, lint: &Lint, action: &mut Option<LintCardAction>) {
    let style = popup_style_for_lint_kind(lint.lint_kind);

    // No border of its own -- see the `CARD_BORDER` doc comment. A single hairline divider is
    // painted below instead of stroking this band's full perimeter, which would double up with the
    // outer card border on the top/left/right edges they share.
    let header = egui::Frame::new()
        .fill(blend(style.background, CARD_BACKGROUND, 0.42))
        .corner_radius(top_rounded(RADIUS_OUTER))
        .inner_margin(egui::Margin::symmetric(PAD_LG, PAD_MD))
        .show(ui, |ui| {
            ui.set_width(CARD_WIDTH - 24.0);
            ui.set_height(HEADER_HEIGHT - 16.0);
            ui.horizontal(|ui| {
                lint_kind_badge(ui, lint, style);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if icon_button(ui, Glyph::Close, "Close this suggestion popup.", false)
                        .clicked()
                    {
                        *action = Some(LintCardAction::Close);
                    }
                    icon_button(ui, Glyph::Settings, "Open Harper settings.", false);
                    if icon_button(ui, Glyph::Disable, "Disable this rule.", false).clicked() {
                        *action = Some(LintCardAction::DisableRule);
                    }
                });
            });
        });

    ui.painter().hline(
        header.response.rect.x_range(),
        header.response.rect.bottom(),
        egui::Stroke::new(1.0_f32, CARD_DIVIDER),
    );
}

/// Renders the markdown explanation and horizontal suggestion chip row from the prototype body.
fn render_popover_body(
    ui: &mut egui::Ui,
    lint: &Lint,
    markdown_cache: &mut CommonMarkCache,
    action: &mut Option<LintCardAction>,
) {
    egui::Frame::new()
        .fill(CARD_BACKGROUND)
        .inner_margin(egui::Margin::same(PAD_LG))
        .show(ui, |ui| {
            ui.set_width(CARD_WIDTH - 24.0);
            ui.set_min_height(CARD_HEIGHT - HEADER_HEIGHT - FOOTER_HEIGHT - 24.0);
            ui.spacing_mut().item_spacing = egui::vec2(8.0, 8.0);

            render_lint_message(ui, markdown_cache, &lint.message);

            if !lint.suggestions.is_empty() {
                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(8.0, 8.0);

                    for (index, suggestion) in lint.suggestions.iter().enumerate() {
                        if suggestion_option(ui, lint.lint_kind, suggestion, index == 0).clicked() {
                            *action = Some(LintCardAction::ApplySuggestion(suggestion.clone()));
                        }
                    }
                });
            }
        });
}

/// Renders the footer controls as visual stubs so the popup matches the target component before those
/// actions have real behavior.
fn render_popover_footer(
    ui: &mut egui::Ui,
    lint: &Lint,
    source_text: &str,
    action: &mut Option<LintCardAction>,
) {
    // No border of its own -- see the `CARD_BORDER` doc comment. A single hairline divider is
    // painted above instead of stroking this band's full perimeter, which would double up with the
    // outer card border on the bottom/left/right edges they share.
    let footer = egui::Frame::new()
        .fill(egui::Color32::from_rgba_unmultiplied(0, 0, 0, 5))
        .corner_radius(bottom_rounded(RADIUS_OUTER))
        .inner_margin(egui::Margin::symmetric(PAD_LG, PAD_MD))
        .show(ui, |ui| {
            ui.set_width(CARD_WIDTH - 24.0);
            ui.set_height(FOOTER_HEIGHT - 16.0);
            ui.horizontal(|ui| {
                if is_spelling_kind(lint.lint_kind) {
                    let source_chars = source_text.chars().collect::<Vec<_>>();
                    let word = lint.get_str(&source_chars);
                    if ghost_button(
                        ui,
                        Some(Glyph::Plus),
                        "Add to dictionary",
                        format!("Add \"{word}\" to your personal dictionary."),
                    )
                    .clicked()
                    {
                        *action = Some(LintCardAction::AddToDictionary);
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ghost_button(ui, None, "Dismiss", "Ignore this suggestion").clicked() {
                        *action = Some(LintCardAction::IgnoreLint);
                    }
                });
            });
        });

    ui.painter().hline(
        footer.response.rect.x_range(),
        footer.response.rect.top(),
        egui::Stroke::new(1.0_f32, CARD_DIVIDER),
    );
}

/// Renders Harper's markdown-formatted lint message in the popup instead of showing raw markdown
/// markers to the user.
fn render_lint_message(ui: &mut egui::Ui, cache: &mut CommonMarkCache, message: &str) {
    ui.scope(|ui| {
        ui.visuals_mut().code_bg_color = hex(0xf3, 0xf4, 0xf6);
        ui.visuals_mut().extreme_bg_color = hex(0xf8, 0xfa, 0xfc);
        ui.visuals_mut().override_text_color = Some(hex(0x37, 0x41, 0x51));
        ui.visuals_mut().text_edit_bg_color = Some(hex(0xf8, 0xfa, 0xfc));
        CommonMarkViewer::new()
            .default_width(Some(ui.available_width() as usize))
            .show(ui, cache, message);
    });
}

/// Keeps the lint type visually attached to the popup without duplicating lint-kind formatting in
/// the window manager.
fn lint_kind_badge(ui: &mut egui::Ui, lint: &Lint, style: PopupStyle) {
    egui::Frame::new()
        .fill(style.background)
        .corner_radius(egui::CornerRadius::same(20)) // capsule pill, not the outer/inner scale
        .inner_margin(egui::Margin::symmetric(PAD_MD, PAD_SM))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing = egui::vec2(6.0, 0.0);
                let (dot_rect, _) =
                    ui.allocate_exact_size(egui::vec2(6.0, 6.0), egui::Sense::hover());
                ui.painter()
                    .circle_filled(dot_rect.center(), 3.0, style.color);
                ui.label(
                    egui::RichText::new(lint.lint_kind.to_string().to_uppercase())
                        .strong()
                        .size(11.0_f32)
                        .family(avara())
                        .color(style.foreground),
                );
            });
        });
}

/// Renders a suggestion as a compact button so later replacement behavior can attach to one place.
///
/// The first (default) suggestion is `primary`: filled with a muted, desaturated version of the
/// lint's accent color and light text, so it reads as the obvious one-click fix. Any other
/// suggestions render as ghost buttons -- a neutral hairline border instead of one tinted by the
/// lint's accent color -- so a handful of alternatives don't compete with the primary suggestion for
/// attention. `panel_suggestion_button` makes the same distinction for the problems panel.
fn suggestion_option(
    ui: &mut egui::Ui,
    lint_kind: LintKind,
    suggestion: &Suggestion,
    primary: bool,
) -> egui::Response {
    let (fill, text_color, stroke) = if primary {
        (
            muted_accent(lint_kind_color32(lint_kind)),
            CARD_BACKGROUND,
            egui::Stroke::NONE,
        )
    } else {
        (
            egui::Color32::TRANSPARENT,
            hex(0x37, 0x41, 0x51),
            egui::Stroke::new(1.0_f32, CARD_BORDER),
        )
    };

    ui.scope(|ui| {
        ui.spacing_mut().button_padding = egui::vec2(16.0, 8.0);
        let stroke_width = stroke.width;
        ui.visuals_mut().widgets.inactive.expansion = 0.0;
        ui.visuals_mut().widgets.hovered.expansion = 0.0;
        ui.visuals_mut().widgets.active.expansion = 0.0;
        ui.visuals_mut().widgets.inactive.bg_stroke.width = stroke_width;
        ui.visuals_mut().widgets.hovered.bg_stroke.width = stroke_width;
        ui.visuals_mut().widgets.active.bg_stroke.width = stroke_width;

        let button = egui::Button::new(
            egui::RichText::new(suggestion_text(suggestion))
                .size(13.5)
                .color(text_color),
        )
        .fill(fill)
        .stroke(stroke)
        .corner_radius(RADIUS_INNER)
        .min_size(egui::vec2(0.0, 38.0));

        hover_text(ui.add(button), suggestion_hover_text(suggestion))
    })
    .inner
}

/// Renders the prototype's square icon-only controls without coupling their visual treatment to any
/// behavior beyond the response returned to the caller.
///
/// `on_dark` swaps in the panel's light-on-dark colors. The card's light-theme colors (a dark icon
/// that darkens further on hover) rendered the problems panel's only header icon nearly invisible
/// against its near-black background -- both idle and hovered.
fn icon_button(ui: &mut egui::Ui, glyph: Glyph, text: &str, on_dark: bool) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(26.0, 26.0), egui::Sense::click());

    let (idle_color, hover_color, hover_background) = if on_dark {
        (
            PANEL_TEXT_MUTED,
            PANEL_TEXT_PRIMARY,
            egui::Color32::from_rgba_unmultiplied(0xff, 0xff, 0xff, 20),
        )
    } else {
        (
            hex(0x6b, 0x72, 0x80),
            hex(0x00, 0x00, 0x00),
            egui::Color32::from_rgba_unmultiplied(0, 0, 0, 15),
        )
    };
    let background = if response.hovered() {
        hover_background
    } else {
        egui::Color32::TRANSPARENT
    };
    let color = if response.hovered() {
        hover_color
    } else {
        idle_color
    };

    ui.painter()
        .rect_filled(rect, f32::from(RADIUS_INNER), background);
    draw_glyph(ui, rect.shrink(6.0), glyph, color);

    hover_text(response, text)
}

/// Renders footer controls as no-op buttons so future actions can be wired without changing layout.
fn ghost_button(
    ui: &mut egui::Ui,
    glyph: Option<Glyph>,
    label: &str,
    text: impl Into<String>,
) -> egui::Response {
    let label = if glyph.is_some() {
        format!("+ {label}")
    } else {
        label.to_string()
    };

    ui.scope(|ui| {
        ui.spacing_mut().button_padding = egui::vec2(8.0, 4.0);
        let response = ui.add(
            egui::Button::new(
                egui::RichText::new(label)
                    .size(12.0)
                    .color(hex(0x4b, 0x55, 0x63)),
            )
            .fill(egui::Color32::TRANSPARENT)
            .stroke(egui::Stroke::NONE)
            .corner_radius(RADIUS_INNER),
        );

        hover_text(response, text)
    })
    .inner
}

/// Applies tooltip styling that visually belongs with the suggestion popup instead of egui defaults.
fn hover_text(response: egui::Response, hover_text: impl Into<String>) -> egui::Response {
    let hover_text = hover_text.into();

    let mut tooltip = egui::Tooltip::for_enabled(&response);
    tooltip.popup = tooltip.popup.frame(
        egui::Frame::new()
            .fill(CARD_BACKGROUND)
            .stroke(egui::Stroke::new(1.0_f32, CARD_BORDER))
            .corner_radius(RADIUS_OUTER)
            .inner_margin(egui::Margin::symmetric(PAD_MD, PAD_SM))
            .shadow(egui::Shadow {
                offset: [0, 8],
                blur: 18,
                spread: 0,
                color: egui::Color32::from_rgba_unmultiplied(20, 12, 2, 36),
            }),
    );
    tooltip.show(|ui| {
        ui.set_max_width(260.0);
        ui.label(
            egui::RichText::new(hover_text)
                .size(12.0)
                .color(hex(0x4b, 0x55, 0x63)),
        );
    });

    response
}

/// Draws the small SVG-inspired line icons from the prototype using egui painter primitives.
fn draw_glyph(ui: &egui::Ui, rect: egui::Rect, glyph: Glyph, color: egui::Color32) {
    match glyph {
        Glyph::Close => draw_close_icon(ui, rect, color),
        Glyph::Settings => draw_settings_icon(ui, rect, color),
        Glyph::Disable => draw_disable_icon(ui, rect, color),
        Glyph::Plus => draw_plus_icon(ui, rect, color),
    }
}

/// Draws the close glyph separately from button behavior so icon styling can change without touching
/// the popup's interaction contract.
fn draw_close_icon(ui: &egui::Ui, rect: egui::Rect, color: egui::Color32) {
    let stroke = egui::Stroke::new(1.6_f32, color);

    ui.painter()
        .line_segment([rect.left_top(), rect.right_bottom()], stroke);
    ui.painter()
        .line_segment([rect.right_top(), rect.left_bottom()], stroke);
}

fn draw_settings_icon(ui: &egui::Ui, rect: egui::Rect, color: egui::Color32) {
    let stroke = egui::Stroke::new(1.5_f32, color);
    let center = rect.center();
    let radius = rect.width().min(rect.height()) * 0.32;

    ui.painter().circle_stroke(center, radius, stroke);
    ui.painter().circle_stroke(center, radius * 0.38, stroke);

    for angle in [0.0_f32, 60.0, 120.0, 180.0, 240.0, 300.0] {
        let radians = angle.to_radians();
        let dir = egui::vec2(radians.cos(), radians.sin());
        ui.painter().line_segment(
            [center + dir * radius, center + dir * (radius + 2.8)],
            stroke,
        );
    }
}

fn draw_disable_icon(ui: &egui::Ui, rect: egui::Rect, color: egui::Color32) {
    let stroke = egui::Stroke::new(1.5_f32, color);

    ui.painter().circle_stroke(
        rect.center(),
        rect.width().min(rect.height()) * 0.45,
        stroke,
    );
    ui.painter()
        .line_segment([rect.left_bottom(), rect.right_top()], stroke);
}

fn draw_plus_icon(ui: &egui::Ui, rect: egui::Rect, color: egui::Color32) {
    let stroke = egui::Stroke::new(1.6_f32, color);

    ui.painter().line_segment(
        [
            egui::pos2(rect.center().x, rect.top()),
            egui::pos2(rect.center().x, rect.bottom()),
        ],
        stroke,
    );
    ui.painter().line_segment(
        [
            egui::pos2(rect.left(), rect.center().y),
            egui::pos2(rect.right(), rect.center().y),
        ],
        stroke,
    );
}

fn is_spelling_kind(lint_kind: LintKind) -> bool {
    match lint_kind {
        LintKind::Eggcorn | LintKind::Malapropism | LintKind::Spelling | LintKind::Typo => true,
        LintKind::Agreement
        | LintKind::BoundaryError
        | LintKind::Capitalization
        | LintKind::Enhancement
        | LintKind::Formatting
        | LintKind::Grammar
        | LintKind::Miscellaneous
        | LintKind::Nonstandard
        | LintKind::Punctuation
        | LintKind::Readability
        | LintKind::Redundancy
        | LintKind::Regionalism
        | LintKind::Repetition
        | LintKind::Style
        | LintKind::Usage
        | LintKind::WordChoice
        | LintKind::WordOrder => false,
    }
}

fn popup_style_for_lint_kind(lint_kind: LintKind) -> PopupStyle {
    let color = lint_kind_color32(lint_kind);

    match lint_kind {
        LintKind::Eggcorn | LintKind::Malapropism | LintKind::Spelling | LintKind::Typo => {
            PopupStyle {
                color,
                background: hex(0xff, 0xee, 0xf2),
                foreground: hex(0xbe, 0x12, 0x3c),
            }
        }
        LintKind::Agreement
        | LintKind::BoundaryError
        | LintKind::Grammar
        | LintKind::Repetition => PopupStyle {
            color,
            background: hex(0xff, 0xf7, 0xed),
            foreground: hex(0xc2, 0x41, 0x0c),
        },
        LintKind::Capitalization => PopupStyle {
            color,
            background: hex(0xf3, 0xee, 0xff),
            foreground: hex(0x5b, 0x21, 0xb6),
        },
        LintKind::Formatting | LintKind::Punctuation | LintKind::Readability => PopupStyle {
            color,
            background: hex(0xef, 0xf6, 0xff),
            foreground: hex(0x1d, 0x4e, 0xd8),
        },
        LintKind::Enhancement
        | LintKind::Miscellaneous
        | LintKind::Nonstandard
        | LintKind::Redundancy
        | LintKind::Regionalism
        | LintKind::Style
        | LintKind::Usage
        | LintKind::WordChoice
        | LintKind::WordOrder => PopupStyle {
            color,
            background: hex(0xf3, 0xf4, 0xf6),
            foreground: hex(0x37, 0x41, 0x51),
        },
    }
}

/// Converts Harper suggestion variants into button text.
fn suggestion_text(suggestion: &Suggestion) -> String {
    match suggestion {
        Suggestion::ReplaceWith(chars) | Suggestion::InsertAfter(chars) => chars.iter().collect(),
        Suggestion::Remove => "Remove".to_owned(),
    }
}

fn suggestion_hover_text(suggestion: &Suggestion) -> String {
    match suggestion {
        Suggestion::Remove => "Remove".to_owned(),
        Suggestion::ReplaceWith(chars) | Suggestion::InsertAfter(chars) => {
            format!("Replace with \"{}\"", chars.iter().collect::<String>())
        }
    }
}

/// Converts accessibility rectangles into egui rectangles so rendering and hit-testing use the same
/// screen-space geometry.
fn rect_bounds(rect: &Rect) -> egui::Rect {
    egui::Rect::from_min_size(
        egui::pos2(rect.x as f32, rect.y as f32),
        egui::vec2(rect.width as f32, rect.height as f32),
    )
}

/// Defines popup geometry ahead of rendering so the transparent overlay can enable or disable native
/// hit-testing based on our intended layout, not a previous frame's measured egui output.
fn popup_rect_for_lint(rect: &Rect) -> egui::Rect {
    egui::Rect::from_min_size(
        egui::pos2(
            rect.x as f32,
            rect.y as f32 + rect.height as f32 + CARD_OFFSET_Y,
        ),
        egui::vec2(CARD_WIDTH, CARD_HEIGHT),
    )
}

/// Maps Harper lint kinds to egui colors at the drawing boundary so shared color data stays UI-toolkit
/// agnostic.
fn lint_color(lint: &Lint) -> egui::Color32 {
    lint_kind_color32(lint.lint_kind)
}

fn lint_kind_color32(lint_kind: LintKind) -> egui::Color32 {
    let color = lint_kind_color(lint_kind);

    egui::Color32::from_rgb(color.r, color.g, color.b)
}

fn hex(r: u8, g: u8, b: u8) -> egui::Color32 {
    egui::Color32::from_rgb(r, g, b)
}

/// Names the "Avara" font family installed once on the shared egui context by
/// `install_avara_font` in `highlighter/mod.rs`. Used only for the card's title and the panel's
/// headings; everything else stays on egui's default proportional family. Not a `const` because
/// `FontFamily::Name` wraps an `Arc<str>`.
fn avara() -> egui::FontFamily {
    egui::FontFamily::Name("Avara".into())
}

/// Desaturates and darkens a lint-kind accent color into something a filled button can wear.
/// `lint_kind_color` picks vivid, maximally distinct hues meant for a 2px underline; used verbatim
/// as a large filled surface they read as neon rather than as a deliberate UI accent.
fn muted_accent(color: egui::Color32) -> egui::Color32 {
    let [r, g, b, _] = color.to_array();
    let luminance = 0.299 * f32::from(r) + 0.587 * f32::from(g) + 0.114 * f32::from(b);
    let gray = egui::Color32::from_gray(luminance.round() as u8);

    blend(blend(color, gray, 0.35), egui::Color32::BLACK, 0.12)
}

/// Corner radius for a chrome band pinned to the top of a rounded container (the card and panel
/// headers): its top corners follow the outer radius, its bottom corners stay square so it meets
/// flush with the divider painted directly beneath it.
fn top_rounded(radius: u8) -> egui::CornerRadius {
    egui::CornerRadius {
        nw: radius,
        ne: radius,
        sw: 0,
        se: 0,
    }
}

/// Corner radius for a chrome band pinned to the bottom of a rounded container (the card and panel
/// footers). See `top_rounded`.
fn bottom_rounded(radius: u8) -> egui::CornerRadius {
    egui::CornerRadius {
        nw: 0,
        ne: 0,
        sw: radius,
        se: radius,
    }
}

fn blend(from: egui::Color32, to: egui::Color32, to_weight: f32) -> egui::Color32 {
    let from_weight = 1.0_f32 - to_weight;
    let [fr, fg, fb, _] = from.to_array();
    let [tr, tg, tb, _] = to.to_array();

    egui::Color32::from_rgb(
        ((f32::from(fr) * from_weight) + (f32::from(tr) * to_weight)) as u8,
        ((f32::from(fg) * from_weight) + (f32::from(tg) * to_weight)) as u8,
        ((f32::from(fb) * from_weight) + (f32::from(tb) * to_weight)) as u8,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use harper_core::Span;
    use harper_core::linting::Lint;

    /// Builds an `ActionableLint` carrying just the fields identity is derived from.
    fn identity_fixture(rule_name: &str, span_start: usize, message: &str) -> ActionableLint {
        ActionableLint::new(
            Rect {
                x: 0.0,
                y: 0.0,
                width: 1.0,
                height: 1.0,
            },
            rule_name.to_string(),
            Lint {
                span: Span::new(span_start, span_start + 3),
                lint_kind: LintKind::Miscellaneous,
                suggestions: Vec::new(),
                message: message.to_string(),
                priority: 0,
            },
            String::new(),
            |_| {},
        )
    }

    #[test]
    fn reindex_follows_a_lint_that_shifted_position() {
        // Fixing the first problem removes it and renumbers everything after it; the selection
        // must follow its lint to index 0 rather than keep pointing at slot 1.
        let before = [
            identity_fixture("SpellCheck", 0, "misspelled"),
            identity_fixture("Repetition", 10, "repeated word"),
        ];
        let identity = LintIdentity::of(&before[1]);

        let after = [identity_fixture("Repetition", 10, "repeated word")];

        assert_eq!(reindex(&after, Some(&identity)), Some(0));
    }

    #[test]
    fn reindex_reports_a_lint_that_is_gone() {
        // The card must close rather than silently re-point at whatever moved into its old slot.
        let identity = LintIdentity::of(&identity_fixture("SpellCheck", 0, "misspelled"));
        let after = [identity_fixture("Repetition", 10, "repeated word")];

        assert_eq!(reindex(&after, Some(&identity)), None);
    }

    #[test]
    fn reindex_distinguishes_lints_that_differ_only_by_position() {
        // Two identical messages from the same rule at different offsets are different problems.
        let identity = LintIdentity::of(&identity_fixture("SpellCheck", 20, "misspelled"));
        let after = [
            identity_fixture("SpellCheck", 0, "misspelled"),
            identity_fixture("SpellCheck", 20, "misspelled"),
        ];

        assert_eq!(reindex(&after, Some(&identity)), Some(1));
    }

    #[test]
    fn reindex_without_a_selection_finds_nothing() {
        let after = [identity_fixture("SpellCheck", 0, "misspelled")];

        assert_eq!(reindex(&after, None), None);
    }

    #[test]
    fn suggestion_label_uses_replacement_text() {
        let suggestion = Suggestion::ReplaceWith("a lot".chars().collect());
        assert_eq!(suggestion_label(&suggestion), "a lot");
    }

    #[test]
    fn suggestion_label_insert_after_uses_inserted_text() {
        let suggestion = Suggestion::InsertAfter(",".chars().collect());
        assert_eq!(suggestion_label(&suggestion), ",");
    }

    #[test]
    fn suggestion_label_remove_says_remove() {
        assert_eq!(suggestion_label(&Suggestion::Remove), "Remove");
    }

    #[test]
    fn suggestion_label_truncates_long_replacements() {
        let long_word = "x".repeat(60);
        let suggestion = Suggestion::ReplaceWith(long_word.chars().collect());

        let label = suggestion_label(&suggestion);

        assert_eq!(label.chars().count(), SUGGESTION_LABEL_MAX_CHARS);
        assert!(label.ends_with('\u{2026}'));
        assert!(label.starts_with(&"x".repeat(SUGGESTION_LABEL_MAX_CHARS - 1)));
    }

    #[test]
    fn truncate_label_leaves_short_text_untouched() {
        assert_eq!(truncate_label("short", 40), "short");
    }

    #[test]
    fn move_selection_on_empty_order_selects_nothing() {
        assert_eq!(move_selection(&[], None, true), None);
        assert_eq!(move_selection(&[], Some(0), false), None);
    }

    #[test]
    fn move_selection_with_nothing_selected_picks_first_going_forward() {
        assert_eq!(move_selection(&[5, 2, 9], None, true), Some(5));
    }

    #[test]
    fn move_selection_with_nothing_selected_picks_last_going_backward() {
        assert_eq!(move_selection(&[5, 2, 9], None, false), Some(9));
    }

    #[test]
    fn move_selection_forward_advances_through_order() {
        let order = [5, 2, 9];
        assert_eq!(move_selection(&order, Some(5), true), Some(2));
        assert_eq!(move_selection(&order, Some(2), true), Some(9));
    }

    #[test]
    fn move_selection_forward_wraps_around_at_the_end() {
        assert_eq!(move_selection(&[5, 2, 9], Some(9), true), Some(5));
    }

    #[test]
    fn move_selection_backward_wraps_around_at_the_start() {
        assert_eq!(move_selection(&[5, 2, 9], Some(5), false), Some(9));
    }

    #[test]
    fn move_selection_backward_retreats_through_order() {
        let order = [5, 2, 9];
        assert_eq!(move_selection(&order, Some(9), false), Some(2));
        assert_eq!(move_selection(&order, Some(2), false), Some(5));
    }

    #[test]
    fn move_selection_single_row_stays_selected() {
        assert_eq!(move_selection(&[7], Some(7), true), Some(7));
        assert_eq!(move_selection(&[7], Some(7), false), Some(7));
    }

    #[test]
    fn move_selection_with_stale_index_falls_back_like_no_selection() {
        // The list shrank and the previously selected `rects`-index (3) is no longer in `order`.
        let order = [0, 1];
        assert_eq!(move_selection(&order, Some(3), true), Some(0));
        assert_eq!(move_selection(&order, Some(3), false), Some(1));
    }
}
