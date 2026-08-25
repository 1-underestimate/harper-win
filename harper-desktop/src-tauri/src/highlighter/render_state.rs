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
    egui::Color32::from_rgba_unmultiplied_const(0xff, 0xff, 0xff, 18);
const PANEL_ROW_DIVIDER: egui::Color32 =
    egui::Color32::from_rgba_unmultiplied_const(0xff, 0xff, 0xff, 10);
const PANEL_TEXT_PRIMARY: egui::Color32 = egui::Color32::from_rgb(0xf3, 0xf4, 0xf6);
const PANEL_TEXT_MUTED: egui::Color32 = egui::Color32::from_rgb(0x9c, 0xa3, 0xaf);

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
            markdown_cache: CommonMarkCache::default(),
            ignore_lint,
            add_to_dictionary,
            disable_rule,
            view_origin: egui::Vec2::ZERO,
            panel_close_requested: false,
        };
        state.set_rects(rects);
        state
    }

    /// Replaces the accessibility-derived lint geometry while preventing a popup from pointing at a
    /// lint index that no longer exists after the latest read.
    pub fn set_rects(&mut self, rects: Vec<ActionableLint>) {
        self.rects = rects;

        if self
            .highlighted_lint
            .is_some_and(|index| index >= self.rects.len())
        {
            self.highlighted_lint = None;
        }
    }

    /// Updates which lint owns the suggestion popup without exposing render-state internals.
    ///
    /// Window/input code decides what the user interacted with, while `RenderState` owns the popup
    /// selection. Filtering invalid indexes here keeps stale cursor state from selecting a lint that
    /// disappeared after the latest accessibility read.
    pub fn set_highlighted_lint(&mut self, highlighted_lint: Option<usize>) {
        self.highlighted_lint = highlighted_lint.filter(|index| *index < self.rects.len());
    }

    /// Returns whether the panel's close button was clicked since the last call, clearing the flag.
    ///
    /// The panel has no native window chrome of its own; the window manager polls this each frame
    /// to decide whether to hide the panel window.
    pub fn take_panel_close_request(&mut self) -> bool {
        std::mem::take(&mut self.panel_close_requested)
    }

    /// Renders the problems panel: every current lint as an actionable list.
    ///
    /// The panel window calls this instead of [`Self::render`]; both views share the same lint
    /// data and the same action callbacks. All rows are gathered from `self.rects` up front so the
    /// closures that draw them never need to borrow `self` -- clicks are recorded into locals and
    /// applied through `execute_action` only after layout finishes.
    pub fn render_problems(&mut self, ui: &mut egui::Ui) {
        let mut order: Vec<usize> = (0..self.rects.len()).collect();
        order.sort_by_key(|&index| self.rects[index].lint.span.start);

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

        let mut jump = None;
        let mut pending_action = None;
        let mut close_clicked = false;

        egui::Frame::new()
            .fill(PANEL_BACKGROUND)
            .stroke(egui::Stroke::new(1.0_f32, PANEL_BORDER))
            .corner_radius(egui::CornerRadius::same(12))
            .inner_margin(egui::Margin::same(0))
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
                                render_panel_row(ui, row, &mut jump, &mut pending_action);
                            }
                        });
                }

                render_panel_footer(ui);
            });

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

    /// Sets the global position of the window about to be rendered; see `view_origin`.
    pub fn set_view_origin(&mut self, view_origin: egui::Vec2) {
        self.view_origin = view_origin;
    }

    /// Centralizes the close behavior so the popup close button only has to clear the selected lint.
    pub fn close_popup(&mut self) {
        self.highlighted_lint = None;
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
                .fill(hex(0xff, 0xfd, 0xfa))
                .stroke(egui::Stroke::new(
                    1.0_f32,
                    egui::Color32::from_rgba_unmultiplied(0, 0, 0, 20),
                ))
                .corner_radius(egui::CornerRadius::same(12))
                .inner_margin(egui::Margin::same(0))
                .shadow(egui::Shadow {
                    offset: [0, 14],
                    blur: 32,
                    spread: 0,
                    color: egui::Color32::from_rgba_unmultiplied(20, 12, 2, 56),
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
    egui::Frame::new()
        .fill(PANEL_HEADER_BACKGROUND)
        .stroke(egui::Stroke::new(1.0_f32, PANEL_BORDER))
        .corner_radius(egui::CornerRadius {
            nw: 12,
            ne: 12,
            sw: 0,
            se: 0,
        })
        .inner_margin(egui::Margin::symmetric(14, 10))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new("Problems")
                        .strong()
                        .size(14.0)
                        .color(PANEL_TEXT_PRIMARY),
                );

                egui::Frame::new()
                    .fill(egui::Color32::from_rgba_unmultiplied(0xff, 0xff, 0xff, 20))
                    .corner_radius(egui::CornerRadius::same(20))
                    .inner_margin(egui::Margin::symmetric(7, 2))
                    .show(ui, |ui| {
                        ui.label(
                            egui::RichText::new(count.to_string())
                                .size(11.0)
                                .color(PANEL_TEXT_MUTED),
                        );
                    });

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if icon_button(ui, Glyph::Close, "Close the problems panel.").clicked() {
                        *close_clicked = true;
                    }
                });
            });
        });
}

/// Renders the small "toggle" hint pinned to the bottom of the panel.
fn render_panel_footer(ui: &mut egui::Ui) {
    egui::Frame::new()
        .inner_margin(egui::Margin::symmetric(14, 8))
        .show(ui, |ui| {
            ui.label(
                egui::RichText::new("Ctrl+Shift+H to toggle")
                    .size(10.5)
                    .color(PANEL_TEXT_MUTED),
            );
        });
}

/// Renders one lint as a panel row: a colored accent bar, the rule name, the message, and buttons
/// for its suggestions plus ignore/add-to-dictionary.
///
/// Clicks are written into `jump`/`action` instead of executed here so the caller can run them
/// after the whole row list has been laid out, matching the borrow discipline `render()` uses for
/// the card.
fn render_panel_row(
    ui: &mut egui::Ui,
    row: &PanelRow,
    jump: &mut Option<usize>,
    action: &mut Option<(usize, LintCardAction)>,
) {
    let accent = lint_kind_color32(row.lint.lint_kind);

    let frame_response = egui::Frame::new()
        .inner_margin(egui::Margin::symmetric(16, 10))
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

                    for suggestion in row.lint.suggestions.iter().take(PANEL_MAX_SUGGESTIONS) {
                        if panel_suggestion_button(ui, suggestion, accent).clicked() {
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
    ui.painter().rect_filled(
        egui::Rect::from_min_size(row_rect.min, egui::vec2(3.0, row_rect.height())),
        0.0,
        accent,
    );
    ui.painter().hline(
        row_rect.x_range(),
        row_rect.bottom(),
        egui::Stroke::new(1.0_f32, PANEL_ROW_DIVIDER),
    );
}

/// Renders a suggestion as a small panel button, reusing the card's per-suggestion label logic.
fn panel_suggestion_button(
    ui: &mut egui::Ui,
    suggestion: &Suggestion,
    accent: egui::Color32,
) -> egui::Response {
    ui.scope(|ui| {
        ui.spacing_mut().button_padding = egui::vec2(10.0, 6.0);
        ui.add(
            egui::Button::new(
                egui::RichText::new(suggestion_label(suggestion))
                    .size(12.0)
                    .color(PANEL_TEXT_PRIMARY),
            )
            .fill(egui::Color32::from_rgba_unmultiplied(
                accent.r(),
                accent.g(),
                accent.b(),
                46,
            ))
            .stroke(egui::Stroke::NONE)
            .corner_radius(egui::CornerRadius::same(6)),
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
            .corner_radius(egui::CornerRadius::same(6)),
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

    egui::Frame::new()
        .fill(blend(style.background, hex(0xff, 0xfd, 0xfa), 0.42))
        .stroke(egui::Stroke::new(
            1.0_f32,
            egui::Color32::from_rgba_unmultiplied(0, 0, 0, 15),
        ))
        .corner_radius(egui::CornerRadius {
            nw: 12,
            ne: 12,
            sw: 0,
            se: 0,
        })
        .inner_margin(egui::Margin::symmetric(10, 10))
        .show(ui, |ui| {
            ui.set_width(CARD_WIDTH - 20.0);
            ui.set_height(HEADER_HEIGHT - 20.0);
            ui.horizontal(|ui| {
                lint_kind_badge(ui, lint, style);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if icon_button(ui, Glyph::Close, "Close this suggestion popup.").clicked() {
                        *action = Some(LintCardAction::Close);
                    }
                    icon_button(ui, Glyph::Settings, "Open Harper settings.");
                    if icon_button(ui, Glyph::Disable, "Disable this rule.").clicked() {
                        *action = Some(LintCardAction::DisableRule);
                    }
                });
            });
        });
}

/// Renders the markdown explanation and horizontal suggestion chip row from the prototype body.
fn render_popover_body(
    ui: &mut egui::Ui,
    lint: &Lint,
    markdown_cache: &mut CommonMarkCache,
    action: &mut Option<LintCardAction>,
) {
    egui::Frame::new()
        .fill(hex(0xff, 0xfd, 0xfa))
        .inner_margin(egui::Margin::symmetric(16, 12))
        .show(ui, |ui| {
            ui.set_width(CARD_WIDTH - 32.0);
            ui.set_min_height(CARD_HEIGHT - HEADER_HEIGHT - FOOTER_HEIGHT - 24.0);
            ui.spacing_mut().item_spacing = egui::vec2(8.0, 8.0);

            render_lint_message(ui, markdown_cache, &lint.message);

            if !lint.suggestions.is_empty() {
                ui.add_space(6.0);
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
    egui::Frame::new()
        .fill(egui::Color32::from_rgba_unmultiplied(0, 0, 0, 5))
        .stroke(egui::Stroke::new(
            1.0_f32,
            egui::Color32::from_rgba_unmultiplied(0, 0, 0, 15),
        ))
        .inner_margin(egui::Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_width(CARD_WIDTH - 20.0);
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
        .corner_radius(egui::CornerRadius::same(20))
        .inner_margin(egui::Margin::symmetric(8, 3))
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
                        .color(style.foreground),
                );
            });
        });
}

/// Renders a suggestion as a compact button so later replacement behavior can attach to one place.
fn suggestion_option(
    ui: &mut egui::Ui,
    lint_kind: LintKind,
    suggestion: &Suggestion,
    primary: bool,
) -> egui::Response {
    let lint_color = lint_kind_color32(lint_kind);
    let fill = if primary {
        lint_color
    } else {
        blend(lint_color, hex(0xff, 0xfd, 0xfa), 0.88)
    };
    let text_color = if primary {
        hex(0xff, 0xfd, 0xfa)
    } else {
        hex(0x0a, 0x0a, 0x0a)
    };
    let stroke = if primary {
        egui::Stroke::NONE
    } else {
        egui::Stroke::new(1.0_f32, blend(lint_color, hex(0xff, 0xfd, 0xfa), 0.64))
    };

    ui.scope(|ui| {
        ui.spacing_mut().button_padding = egui::vec2(16.0, 10.0);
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
        .corner_radius(egui::CornerRadius::same(8))
        .min_size(egui::vec2(0.0, 38.0));

        hover_text(ui.add(button), suggestion_hover_text(suggestion))
    })
    .inner
}

/// Renders the prototype's square icon-only controls without coupling their visual treatment to any
/// behavior beyond the response returned to the caller.
fn icon_button(ui: &mut egui::Ui, glyph: Glyph, text: &str) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(26.0, 26.0), egui::Sense::click());
    let background = if response.hovered() {
        egui::Color32::from_rgba_unmultiplied(0, 0, 0, 15)
    } else {
        egui::Color32::TRANSPARENT
    };
    let color = if response.hovered() {
        hex(0x00, 0x00, 0x00)
    } else {
        hex(0x6b, 0x72, 0x80)
    };

    ui.painter().rect_filled(rect, 6.0, background);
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
        ui.spacing_mut().button_padding = egui::vec2(8.0, 6.0);
        let response = ui.add(
            egui::Button::new(
                egui::RichText::new(label)
                    .size(12.0)
                    .color(hex(0x4b, 0x55, 0x63)),
            )
            .fill(egui::Color32::TRANSPARENT)
            .stroke(egui::Stroke::NONE)
            .corner_radius(egui::CornerRadius::same(6)),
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
            .fill(hex(0xff, 0xfd, 0xfa))
            .stroke(egui::Stroke::new(
                1.0_f32,
                egui::Color32::from_rgba_unmultiplied(0, 0, 0, 20),
            ))
            .corner_radius(egui::CornerRadius::same(8))
            .inner_margin(egui::Margin::symmetric(8, 6))
            .shadow(egui::Shadow {
                offset: [0, 8],
                blur: 18,
                spread: 0,
                color: egui::Color32::from_rgba_unmultiplied(20, 12, 2, 42),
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
}
