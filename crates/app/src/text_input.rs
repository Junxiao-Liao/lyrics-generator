use crate::theme::Theme;
use std::ops::Range;
use std::sync::Arc;
use std::time::Instant;

use gpui::{
    actions, div, fill, point, prelude::*, px, relative, size, Action, App, Bounds, ClipboardItem,
    Context, CursorStyle, DispatchPhase, ElementId, ElementInputHandler, Entity,
    EntityInputHandler, EventEmitter, FocusHandle, Focusable, GlobalElementId, KeyBinding,
    KeyBindingContextPredicate, LayoutId, LineLayout, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, PaintQuad, Pixels, Point, ScrollEvent, SharedString, Style, TextRun,
    UTF16Selection, UnderlineStyle, Window, WrappedLine,
};
use unicode_segmentation::*;

actions!(
    text_input,
    [
        Backspace,
        Delete,
        DeleteWordLeft,
        DeleteWordRight,
        DeleteToLineStart,
        Left,
        Right,
        Up,
        Down,
        PageUp,
        PageDown,
        SelectLeft,
        SelectRight,
        SelectUp,
        SelectDown,
        SelectAll,
        WordLeft,
        WordRight,
        SelectWordLeft,
        SelectWordRight,
        Submit,
        Newline,
        Cancel,
        Home,
        End,
        SelectHome,
        SelectEnd,
        DocumentStart,
        DocumentEnd,
        ShowCharacterPalette,
        Paste,
        Cut,
        Copy,
        Undo,
        Redo,
    ]
);

pub enum TextInputEvent {
    Edited,
    Submitted,
    Cancelled,
}

impl EventEmitter<TextInputEvent> for TextInput {}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TextInputMode {
    SingleLine,
    Multiline {
        min_lines: usize,
        max_height_px: f32,
    },
}

impl TextInputMode {
    fn is_multiline(self) -> bool {
        matches!(self, Self::Multiline { .. })
    }
}

#[derive(Clone)]
struct TextSnapshot {
    content: SharedString,
    selected_range: Range<usize>,
    selection_reversed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MouseSelectionKind {
    Character,
    Word,
    Line,
}

#[derive(Clone)]
struct LogicalLineGeometry {
    line_layout: Arc<LineLayout>,
    wrap_boundaries: Vec<gpui::WrapBoundary>,
    display_range: Range<usize>,
    top: Pixels,
    height: Pixels,
}

#[derive(Clone)]
struct TextLayoutGeometry {
    lines: Vec<LogicalLineGeometry>,
    line_height: Pixels,
    content_version: u64,
}

struct PositionedLogicalLine {
    line: WrappedLine,
    top: Pixels,
    height: Pixels,
}

pub struct TextInput {
    focus_handle: FocusHandle,
    content: SharedString,
    placeholder: SharedString,
    mask_display: bool,
    read_only: bool,
    mode: TextInputMode,
    selected_range: Range<usize>,
    selection_reversed: bool,
    marked_range: Option<Range<usize>>,
    last_layout: Option<TextLayoutGeometry>,
    last_bounds: Option<Bounds<Pixels>>,
    horizontal_scroll_offset: f32,
    vertical_scroll_offset: f32,
    preferred_cursor_x: Option<Pixels>,
    is_selecting: bool,
    mouse_selection_kind: MouseSelectionKind,
    mouse_selection_anchor_range: Range<usize>,
    undo_stack: Vec<TextSnapshot>,
    redo_stack: Vec<TextSnapshot>,
    last_edit_at: Option<Instant>,
    last_edit_was_character_insertion: bool,
    content_version: u64,
    last_presented_cursor_state: Option<(usize, u64)>,
    theme: Theme,
    font_scale: f32,
}

pub fn key_binding<A: Action>(
    keystrokes: &str,
    action: A,
    context: Option<&str>,
    cx: &App,
) -> KeyBinding {
    let context_predicate =
        context.map(|context| KeyBindingContextPredicate::parse(context).unwrap().into());
    KeyBinding::load(
        keystrokes,
        Box::new(action),
        context_predicate,
        false,
        None,
        cx,
    )
    .unwrap()
}

pub fn bind_text_input_keys(cx: &mut App) {
    cx.bind_keys([
        key_binding("backspace", Backspace, Some("TextInput"), cx),
        key_binding("delete", Delete, Some("TextInput"), cx),
        key_binding("alt-backspace", DeleteWordLeft, Some("TextInput"), cx),
        key_binding("ctrl-backspace", DeleteWordLeft, Some("TextInput"), cx),
        key_binding("alt-delete", DeleteWordRight, Some("TextInput"), cx),
        key_binding("ctrl-delete", DeleteWordRight, Some("TextInput"), cx),
        key_binding("cmd-backspace", DeleteToLineStart, Some("TextInput"), cx),
        key_binding("left", Left, Some("TextInput"), cx),
        key_binding("right", Right, Some("TextInput"), cx),
        key_binding("up", Up, Some("TextInput"), cx),
        key_binding("down", Down, Some("TextInput"), cx),
        key_binding("pageup", PageUp, Some("TextInput"), cx),
        key_binding("pagedown", PageDown, Some("TextInput"), cx),
        key_binding("shift-left", SelectLeft, Some("TextInput"), cx),
        key_binding("shift-right", SelectRight, Some("TextInput"), cx),
        key_binding("shift-up", SelectUp, Some("TextInput"), cx),
        key_binding("shift-down", SelectDown, Some("TextInput"), cx),
        key_binding("alt-left", WordLeft, Some("TextInput"), cx),
        key_binding("alt-right", WordRight, Some("TextInput"), cx),
        key_binding("ctrl-left", WordLeft, Some("TextInput"), cx),
        key_binding("ctrl-right", WordRight, Some("TextInput"), cx),
        key_binding("alt-shift-left", SelectWordLeft, Some("TextInput"), cx),
        key_binding("alt-shift-right", SelectWordRight, Some("TextInput"), cx),
        key_binding("ctrl-shift-left", SelectWordLeft, Some("TextInput"), cx),
        key_binding("ctrl-shift-right", SelectWordRight, Some("TextInput"), cx),
        key_binding("secondary-a", SelectAll, Some("TextInput"), cx),
        key_binding("secondary-v", Paste, Some("TextInput"), cx),
        key_binding("secondary-c", Copy, Some("TextInput"), cx),
        key_binding("secondary-x", Cut, Some("TextInput"), cx),
        key_binding("secondary-z", Undo, Some("TextInput"), cx),
        key_binding("secondary-shift-z", Redo, Some("TextInput"), cx),
        key_binding("ctrl-y", Redo, Some("TextInput"), cx),
        key_binding("home", Home, Some("TextInput"), cx),
        key_binding("end", End, Some("TextInput"), cx),
        key_binding("cmd-left", Home, Some("TextInput"), cx),
        key_binding("cmd-right", End, Some("TextInput"), cx),
        key_binding("shift-home", SelectHome, Some("TextInput"), cx),
        key_binding("shift-end", SelectEnd, Some("TextInput"), cx),
        key_binding("cmd-shift-left", SelectHome, Some("TextInput"), cx),
        key_binding("cmd-shift-right", SelectEnd, Some("TextInput"), cx),
        key_binding("ctrl-home", DocumentStart, Some("TextInput"), cx),
        key_binding("ctrl-end", DocumentEnd, Some("TextInput"), cx),
        key_binding("cmd-up", DocumentStart, Some("TextInput"), cx),
        key_binding("cmd-down", DocumentEnd, Some("TextInput"), cx),
        key_binding("enter", Newline, Some("TextInput"), cx),
        key_binding("shift-enter", Newline, Some("TextInput"), cx),
        key_binding("secondary-enter", Submit, Some("TextInput"), cx),
        key_binding("escape", Cancel, Some("TextInput"), cx),
        key_binding(
            "ctrl-cmd-space",
            ShowCharacterPalette,
            Some("TextInput"),
            cx,
        ),
    ]);
}

impl TextInput {
    pub fn new(cx: &mut Context<Self>, content: &str, placeholder: &str) -> Self {
        Self::new_with_mode(cx, content, placeholder, TextInputMode::SingleLine)
    }

    pub fn new_multiline(cx: &mut Context<Self>, content: &str, placeholder: &str) -> Self {
        Self::new_with_mode(
            cx,
            content,
            placeholder,
            TextInputMode::Multiline {
                min_lines: 6,
                max_height_px: 180.0,
            },
        )
    }

    fn new_with_mode(
        cx: &mut Context<Self>,
        content: &str,
        placeholder: &str,
        mode: TextInputMode,
    ) -> Self {
        Self {
            focus_handle: cx.focus_handle().tab_stop(true),
            content: normalize_text_for_mode(content, mode).into(),
            placeholder: placeholder.to_string().into(),
            mask_display: false,
            read_only: false,
            mode,
            selected_range: 0..0,
            selection_reversed: false,
            marked_range: None,
            last_layout: None,
            last_bounds: None,
            horizontal_scroll_offset: 0.0,
            vertical_scroll_offset: 0.0,
            preferred_cursor_x: None,
            is_selecting: false,
            mouse_selection_kind: MouseSelectionKind::Character,
            mouse_selection_anchor_range: 0..0,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            last_edit_at: None,
            last_edit_was_character_insertion: false,
            content_version: 0,
            last_presented_cursor_state: None,
            theme: Theme::dark(),
            font_scale: 1.0,
        }
    }

    pub fn new_masked(cx: &mut Context<Self>, content: &str, placeholder: &str) -> Self {
        let mut input = Self::new(cx, content, placeholder);
        input.mask_display = true;
        input
    }

    pub fn set_placeholder(&mut self, placeholder: &str) {
        self.placeholder = placeholder.to_string().into();
    }

    pub fn set_theme(&mut self, theme: Theme) {
        self.theme = theme;
    }

    pub fn set_font_scale(&mut self, font_scale: f32) {
        self.font_scale = font_scale;
    }

    pub fn set_read_only(&mut self, read_only: bool) {
        self.read_only = read_only;
    }

    pub fn is_masked(&self) -> bool {
        self.mask_display
    }

    pub fn has_focus(&self, window: &Window) -> bool {
        self.focus_handle.is_focused(window)
    }

    pub fn set_mask_display(&mut self, mask_display: bool) {
        self.mask_display = mask_display;
    }

    pub fn content(&self) -> String {
        self.content.to_string()
    }

    pub fn content_text(&self) -> &str {
        &self.content
    }

    pub fn set_content(&mut self, content: &str) {
        self.content = normalize_text_for_mode(content, self.mode).into();
        self.selected_range = self.content.len()..self.content.len();
        self.selection_reversed = false;
        self.marked_range = None;
        self.undo_stack.clear();
        self.redo_stack.clear();
        self.preferred_cursor_x = None;
        self.horizontal_scroll_offset = 0.0;
        self.vertical_scroll_offset = 0.0;
        self.content_version = self.content_version.wrapping_add(1);
    }

    fn left(&mut self, _: &Left, _: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.previous_boundary(self.cursor_offset()), cx);
        } else {
            self.move_to(self.selected_range.start, cx)
        }
    }

    fn right(&mut self, _: &Right, _: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.next_boundary(self.selected_range.end), cx);
        } else {
            self.move_to(self.selected_range.end, cx)
        }
    }

    fn up(&mut self, _: &Up, window: &mut Window, cx: &mut Context<Self>) {
        if self.mode.is_multiline() {
            self.move_cursor_vertically(-1, false, window, cx);
        }
    }

    fn down(&mut self, _: &Down, window: &mut Window, cx: &mut Context<Self>) {
        if self.mode.is_multiline() {
            self.move_cursor_vertically(1, false, window, cx);
        }
    }

    fn page_up(&mut self, _: &PageUp, window: &mut Window, cx: &mut Context<Self>) {
        if self.mode.is_multiline() {
            let rows = self.visible_row_count().max(1) as isize;
            self.move_cursor_vertically(-rows, false, window, cx);
        }
    }

    fn page_down(&mut self, _: &PageDown, window: &mut Window, cx: &mut Context<Self>) {
        if self.mode.is_multiline() {
            let rows = self.visible_row_count().max(1) as isize;
            self.move_cursor_vertically(rows, false, window, cx);
        }
    }

    fn select_left(&mut self, _: &SelectLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.previous_boundary(self.cursor_offset()), cx);
    }

    fn select_right(&mut self, _: &SelectRight, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.next_boundary(self.cursor_offset()), cx);
    }

    fn select_up(&mut self, _: &SelectUp, window: &mut Window, cx: &mut Context<Self>) {
        if self.mode.is_multiline() {
            self.move_cursor_vertically(-1, true, window, cx);
        }
    }

    fn select_down(&mut self, _: &SelectDown, window: &mut Window, cx: &mut Context<Self>) {
        if self.mode.is_multiline() {
            self.move_cursor_vertically(1, true, window, cx);
        }
    }

    fn word_left(&mut self, _: &WordLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(
            previous_word_boundary(&self.content, self.cursor_offset()),
            cx,
        );
    }

    fn word_right(&mut self, _: &WordRight, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(next_word_boundary(&self.content, self.cursor_offset()), cx);
    }

    fn select_word_left(&mut self, _: &SelectWordLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(
            previous_word_boundary(&self.content, self.cursor_offset()),
            cx,
        );
    }

    fn select_word_right(&mut self, _: &SelectWordRight, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(next_word_boundary(&self.content, self.cursor_offset()), cx);
    }

    fn submit(&mut self, _: &Submit, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(TextInputEvent::Submitted);
    }

    fn newline(&mut self, _: &Newline, window: &mut Window, cx: &mut Context<Self>) {
        if self.mode.is_multiline() {
            self.replace_text_in_range(None, "\n", window, cx);
        } else {
            cx.emit(TextInputEvent::Submitted);
        }
    }

    fn cancel(&mut self, _: &Cancel, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(TextInputEvent::Cancelled);
    }

    fn select_all(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, cx);
        self.select_to(self.content.len(), cx)
    }

    fn home(&mut self, _: &Home, _: &mut Window, cx: &mut Context<Self>) {
        let target = if self.mode.is_multiline() {
            line_range_at_offset(&self.content, self.cursor_offset()).start
        } else {
            0
        };
        self.move_to(target, cx);
    }

    fn end(&mut self, _: &End, _: &mut Window, cx: &mut Context<Self>) {
        let target = if self.mode.is_multiline() {
            line_range_at_offset(&self.content, self.cursor_offset()).end
        } else {
            self.content.len()
        };
        self.move_to(target, cx);
    }

    fn select_home(&mut self, _: &SelectHome, _: &mut Window, cx: &mut Context<Self>) {
        let target = if self.mode.is_multiline() {
            line_range_at_offset(&self.content, self.cursor_offset()).start
        } else {
            0
        };
        self.select_to(target, cx);
    }

    fn select_end(&mut self, _: &SelectEnd, _: &mut Window, cx: &mut Context<Self>) {
        let target = if self.mode.is_multiline() {
            line_range_at_offset(&self.content, self.cursor_offset()).end
        } else {
            self.content.len()
        };
        self.select_to(target, cx);
    }

    fn document_start(&mut self, _: &DocumentStart, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, cx);
    }

    fn document_end(&mut self, _: &DocumentEnd, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.content.len(), cx);
    }

    fn backspace(&mut self, _: &Backspace, window: &mut Window, cx: &mut Context<Self>) {
        if self.read_only {
            return;
        }
        if self.selected_range.is_empty() {
            self.select_to(self.previous_boundary(self.cursor_offset()), cx)
        }
        self.replace_text_in_range(None, "", window, cx)
    }

    fn delete(&mut self, _: &Delete, window: &mut Window, cx: &mut Context<Self>) {
        if self.read_only {
            return;
        }
        if self.selected_range.is_empty() {
            self.select_to(self.next_boundary(self.cursor_offset()), cx)
        }
        self.replace_text_in_range(None, "", window, cx)
    }

    fn delete_word_left(
        &mut self,
        _: &DeleteWordLeft,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.read_only {
            return;
        }
        if self.selected_range.is_empty() {
            self.select_to(
                previous_word_boundary(&self.content, self.cursor_offset()),
                cx,
            )
        }
        self.replace_text_in_range(None, "", window, cx)
    }

    fn delete_word_right(
        &mut self,
        _: &DeleteWordRight,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.read_only {
            return;
        }
        if self.selected_range.is_empty() {
            self.select_to(next_word_boundary(&self.content, self.cursor_offset()), cx)
        }
        self.replace_text_in_range(None, "", window, cx)
    }

    fn delete_to_line_start(
        &mut self,
        _: &DeleteToLineStart,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.read_only {
            return;
        }
        if self.selected_range.is_empty() {
            self.select_to(
                line_range_at_offset(&self.content, self.cursor_offset()).start,
                cx,
            )
        }
        self.replace_text_in_range(None, "", window, cx)
    }

    fn undo(&mut self, _: &Undo, window: &mut Window, cx: &mut Context<Self>) {
        if self.read_only {
            return;
        }
        let Some(snapshot) = self.undo_stack.pop() else {
            return;
        };
        self.redo_stack.push(self.current_snapshot());
        self.apply_snapshot(snapshot, window, cx);
    }

    fn redo(&mut self, _: &Redo, window: &mut Window, cx: &mut Context<Self>) {
        if self.read_only {
            return;
        }
        let Some(snapshot) = self.redo_stack.pop() else {
            return;
        };
        self.undo_stack.push(self.current_snapshot());
        self.apply_snapshot(snapshot, window, cx);
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus_handle, cx);
        window.request_virtual_keyboard();
        cx.stop_propagation();
        self.is_selecting = true;
        let index = self.index_for_mouse_position(event.position);
        match event.click_count {
            2 => {
                let range = word_range_at_offset(&self.content, index);
                self.mouse_selection_kind = MouseSelectionKind::Word;
                self.mouse_selection_anchor_range = range.clone();
                self.selected_range = range;
                self.selection_reversed = false;
                cx.notify();
            }
            click_count if click_count >= 3 => {
                let range = if self.mode.is_multiline() {
                    line_range_at_offset(&self.content, index)
                } else {
                    0..self.content.len()
                };
                self.mouse_selection_kind = MouseSelectionKind::Line;
                self.mouse_selection_anchor_range = range.clone();
                self.selected_range = range;
                self.selection_reversed = false;
                cx.notify();
            }
            _ => {
                self.mouse_selection_kind = MouseSelectionKind::Character;
                self.mouse_selection_anchor_range = index..index;
                if event.modifiers.shift {
                    self.select_to(index, cx);
                } else {
                    self.move_to(index, cx)
                }
            }
        }
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _window: &mut Window, _: &mut Context<Self>) {
        self.is_selecting = false;
    }

    fn on_mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.is_selecting {
            self.continue_mouse_selection(event.position, cx);
        }
    }

    fn continue_mouse_selection(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        self.auto_scroll_for_drag_position(position);
        let index = self.index_for_mouse_position(position);
        match self.mouse_selection_kind {
            MouseSelectionKind::Character => self.select_to(index, cx),
            MouseSelectionKind::Word => {
                let current = word_range_at_offset(&self.content, index);
                self.select_unit_range(current, cx);
            }
            MouseSelectionKind::Line => {
                let current = if self.mode.is_multiline() {
                    line_range_at_offset(&self.content, index)
                } else {
                    0..self.content.len()
                };
                self.select_unit_range(current, cx);
            }
        }
    }

    fn select_unit_range(&mut self, current: Range<usize>, cx: &mut Context<Self>) {
        let anchor = self.mouse_selection_anchor_range.clone();
        let reversed = current.start < anchor.start;
        self.selected_range = if reversed {
            current.start..anchor.end
        } else {
            anchor.start..current.end.max(anchor.end)
        };
        self.selection_reversed = reversed;
        cx.notify();
    }

    fn vertical_scroll_limit(&self) -> f32 {
        let Some((layout, bounds)) = self.last_layout.as_ref().zip(self.last_bounds) else {
            return 0.0;
        };
        let content_height = layout
            .lines
            .last()
            .map(|line| line.top + line.height)
            .unwrap_or_default();
        (f32::from(content_height) - f32::from(bounds.size.height)).max(0.0)
    }

    fn on_scroll(&mut self, event: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        if !self.mode.is_multiline() {
            return;
        }
        let delta = event.delta.pixel_delta(px(19.0 * self.font_scale));
        let previous_offset = self.vertical_scroll_offset;
        let next_offset =
            (previous_offset - f32::from(delta.y)).clamp(0.0, self.vertical_scroll_limit());
        if next_offset == previous_offset {
            return;
        }
        self.vertical_scroll_offset = next_offset;
        cx.stop_propagation();
        cx.notify();
    }

    fn show_character_palette(
        &mut self,
        _: &ShowCharacterPalette,
        window: &mut Window,
        _: &mut Context<Self>,
    ) {
        window.show_character_palette();
    }

    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        if self.read_only {
            return;
        }
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            let text = normalize_text_for_mode(&text, self.mode);
            self.replace_text_in_range(None, &text, window, cx);
        }
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if !self.selected_range.is_empty() {
            let range = clamp_range_to_text(&self.content, self.selected_range.clone());
            cx.write_to_clipboard(ClipboardItem::new_string(self.content[range].to_string()));
        }
    }

    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        if self.read_only {
            return;
        }
        if !self.selected_range.is_empty() {
            let range = clamp_range_to_text(&self.content, self.selected_range.clone());
            cx.write_to_clipboard(ClipboardItem::new_string(self.content[range].to_string()));
            self.replace_text_in_range(None, "", window, cx)
        }
    }

    fn move_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        let offset = clamp_offset_to_text(&self.content, offset);
        self.selected_range = offset..offset;
        self.selection_reversed = false;
        self.preferred_cursor_x = None;
        cx.notify()
    }

    fn cursor_offset(&self) -> usize {
        if self.selection_reversed {
            self.selected_range.start
        } else {
            self.selected_range.end
        }
    }

    fn index_for_mouse_position(&self, position: Point<Pixels>) -> usize {
        if self.content.is_empty() {
            return 0;
        }
        let (Some(bounds), Some(layout)) = (self.last_bounds.as_ref(), self.current_layout())
        else {
            return 0;
        };
        let horizontal_scroll = if self.mode.is_multiline() {
            0.0
        } else {
            self.horizontal_scroll_offset
        };
        let vertical_scroll = if self.mode.is_multiline() {
            self.vertical_scroll_offset
        } else {
            0.0
        };
        let x = position.x - bounds.left() + px(horizontal_scroll);
        let y = position.y - bounds.top() + px(vertical_scroll);
        if y <= px(0.0) {
            return self.content_offset_from_display_offset(
                layout
                    .lines
                    .first()
                    .map(|line| line.display_range.start)
                    .unwrap_or(0),
            );
        }
        let mut target_line_index = layout.lines.len().saturating_sub(1);
        for (line_index, line) in layout.lines.iter().enumerate() {
            if y < line.top + line.height {
                target_line_index = line_index;
                break;
            }
        }
        let Some(line) = layout.lines.get(target_line_index) else {
            return self.content.len();
        };
        let y_inside_line = (y - line.top).max(px(0.0));
        let row_index = ((y_inside_line / layout.line_height) as usize)
            .min(wrapped_row_ranges(line).len().saturating_sub(1));
        let rows = wrapped_row_ranges(line);
        let Some(row_range) = rows.get(row_index).cloned() else {
            return self.content.len();
        };
        let display_index_in_line = display_index_for_x_in_row(line, &row_range, x);
        self.content_offset_from_display_offset(line.display_range.start + display_index_in_line)
    }

    fn select_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        let offset = clamp_offset_to_text(&self.content, offset);
        if self.selection_reversed {
            self.selected_range.start = offset
        } else {
            self.selected_range.end = offset
        };
        if self.selected_range.end < self.selected_range.start {
            self.selection_reversed = !self.selection_reversed;
            self.selected_range = self.selected_range.end..self.selected_range.start;
        }
        self.preferred_cursor_x = None;
        cx.notify()
    }

    fn move_cursor_vertically(
        &mut self,
        row_delta: isize,
        selecting: bool,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(layout) = self.current_layout().cloned() else {
            return;
        };
        let display_cursor = self.display_offset_from_content_offset(self.cursor_offset());
        let Some((visual_row, cursor_x)) = visual_row_for_display_offset(&layout, display_cursor)
        else {
            return;
        };
        let preferred_x = self.preferred_cursor_x.unwrap_or(cursor_x);
        let row_count = visual_row_count(&layout);
        if row_count == 0 {
            return;
        }
        let target_row =
            (visual_row as isize + row_delta).clamp(0, row_count as isize - 1) as usize;
        let Some((line, row_range)) = visual_row_at_index(&layout, target_row) else {
            return;
        };
        let display_index_in_line = display_index_for_x_in_row(line, &row_range, preferred_x);
        let content_offset = self
            .content_offset_from_display_offset(line.display_range.start + display_index_in_line);
        if selecting {
            self.select_to(content_offset, cx);
        } else {
            self.move_to(content_offset, cx);
        }
        self.preferred_cursor_x = Some(preferred_x);
        cx.notify();
    }

    fn visible_row_count(&self) -> usize {
        let Some(bounds) = self.last_bounds else {
            return 1;
        };
        (f32::from(bounds.size.height) / (19.0 * self.font_scale))
            .floor()
            .max(1.0) as usize
    }

    fn auto_scroll_for_drag_position(&mut self, position: Point<Pixels>) {
        let Some(bounds) = self.last_bounds else {
            return;
        };
        if self.mode.is_multiline() {
            let line_height = 19.0 * self.font_scale;
            if position.y < bounds.top() + px(4.0) {
                self.vertical_scroll_offset = (self.vertical_scroll_offset - line_height).max(0.0);
            } else if position.y > bounds.bottom() - px(4.0) {
                self.vertical_scroll_offset += line_height;
            }
        } else {
            if position.x < bounds.left() + px(4.0) {
                self.horizontal_scroll_offset = (self.horizontal_scroll_offset - 16.0).max(0.0);
            } else if position.x > bounds.right() - px(4.0) {
                self.horizontal_scroll_offset += 16.0;
            }
        }
    }

    fn current_layout(&self) -> Option<&TextLayoutGeometry> {
        self.last_layout.as_ref().filter(|layout| {
            layout.content_version == self.content_version && !layout.lines.is_empty()
        })
    }

    fn offset_from_utf16(&self, offset: usize) -> usize {
        utf8_offset_from_utf16(&self.content, offset)
    }

    fn offset_to_utf16(&self, offset: usize) -> usize {
        utf16_offset_from_utf8(&self.content, offset)
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_to_utf16(range.start)..self.offset_to_utf16(range.end)
    }

    fn range_from_utf16(&self, range_utf16: &Range<usize>) -> Range<usize> {
        self.offset_from_utf16(range_utf16.start)..self.offset_from_utf16(range_utf16.end)
    }

    fn previous_boundary(&self, offset: usize) -> usize {
        self.content
            .grapheme_indices(true)
            .rev()
            .find_map(|(idx, _)| (idx < offset).then_some(idx))
            .unwrap_or(0)
    }

    fn next_boundary(&self, offset: usize) -> usize {
        self.content
            .grapheme_indices(true)
            .find_map(|(idx, _)| (idx > offset).then_some(idx))
            .unwrap_or(self.content.len())
    }

    fn displayed_content(&self) -> SharedString {
        if self.mask_display {
            "•".repeat(self.content.chars().count()).into()
        } else {
            self.content.clone()
        }
    }

    fn display_offset_from_content_offset(&self, offset: usize) -> usize {
        let offset = clamp_offset_to_text(&self.content, offset);
        if self.mask_display {
            self.content[..offset].chars().count() * "•".len()
        } else {
            offset
        }
    }

    fn content_offset_from_display_offset(&self, offset: usize) -> usize {
        if !self.mask_display {
            return clamp_offset_to_text(&self.content, offset);
        }
        let character_index = offset / "•".len();
        self.content
            .char_indices()
            .nth(character_index)
            .map(|(index, _)| index)
            .unwrap_or(self.content.len())
    }

    fn current_snapshot(&self) -> TextSnapshot {
        TextSnapshot {
            content: self.content.clone(),
            selected_range: self.selected_range.clone(),
            selection_reversed: self.selection_reversed,
        }
    }

    fn push_undo_snapshot(&mut self, coalesce_character_insertion: bool) {
        let now = Instant::now();
        let coalesce = coalesce_character_insertion
            && self.last_edit_was_character_insertion
            && self
                .last_edit_at
                .is_some_and(|last| now.duration_since(last).as_millis() < 500);
        if !coalesce {
            if self.undo_stack.len() >= 100 {
                self.undo_stack.remove(0);
            }
            self.undo_stack.push(self.current_snapshot());
        }
        self.redo_stack.clear();
        self.last_edit_at = Some(now);
        self.last_edit_was_character_insertion = coalesce_character_insertion;
    }

    fn apply_snapshot(&mut self, snapshot: TextSnapshot, window: &Window, cx: &mut Context<Self>) {
        self.content = snapshot.content;
        self.selected_range = clamp_range_to_text(&self.content, snapshot.selected_range);
        self.selection_reversed = snapshot.selection_reversed;
        self.marked_range = None;
        self.content_version = self.content_version.wrapping_add(1);
        self.preferred_cursor_x = None;
        self.last_edit_at = None;
        self.last_edit_was_character_insertion = false;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
        cx.emit(TextInputEvent::Edited);
    }

    fn replace_content_range(
        &mut self,
        range: Range<usize>,
        new_text: &str,
        marked: bool,
        new_selected_range_utf16: Option<Range<usize>>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if self.read_only {
            return;
        }
        let range = clamp_range_to_text(&self.content, range);
        let normalized_text = normalize_text_for_mode(new_text, self.mode);
        let character_insertion = range.is_empty()
            && normalized_text.chars().count() == 1
            && normalized_text
                .chars()
                .next()
                .is_some_and(|character| !character.is_whitespace());
        self.push_undo_snapshot(character_insertion);
        self.content = (self.content[0..range.start].to_owned()
            + &normalized_text
            + &self.content[range.end..])
            .into();
        if marked && !normalized_text.is_empty() {
            self.marked_range = Some(range.start..range.start + normalized_text.len());
        } else {
            self.marked_range = None;
        }
        self.selected_range = new_selected_range_utf16
            .as_ref()
            .map(|selection_utf16| {
                let selection_start = utf8_offset_from_utf16(
                    &normalized_text,
                    selection_utf16.start.min(selection_utf16.end),
                );
                let selection_end = utf8_offset_from_utf16(
                    &normalized_text,
                    selection_utf16.end.max(selection_utf16.start),
                );
                range.start + selection_start..range.start + selection_end
            })
            .unwrap_or_else(|| {
                range.start + normalized_text.len()..range.start + normalized_text.len()
            });
        self.selected_range = clamp_range_to_text(&self.content, self.selected_range.clone());
        self.selection_reversed = false;
        self.content_version = self.content_version.wrapping_add(1);
        self.preferred_cursor_x = None;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
        cx.emit(TextInputEvent::Edited);
    }
}

fn normalize_text_for_mode(text: &str, mode: TextInputMode) -> String {
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    if mode.is_multiline() {
        normalized
    } else {
        normalized.replace('\n', " ")
    }
}

fn clamp_offset_to_text(text: &str, mut offset: usize) -> usize {
    offset = offset.min(text.len());
    while offset > 0 && !text.is_char_boundary(offset) {
        offset -= 1;
    }
    offset
}

fn clamp_range_to_text(text: &str, range: Range<usize>) -> Range<usize> {
    let start = clamp_offset_to_text(text, range.start.min(range.end));
    let end = clamp_offset_to_text(text, range.end.max(range.start));
    start..end
}

fn utf8_offset_from_utf16(text: &str, offset: usize) -> usize {
    let mut utf8_offset = 0;
    let mut utf16_count = 0;
    for character in text.chars() {
        if utf16_count >= offset {
            break;
        }
        utf16_count += character.len_utf16();
        utf8_offset += character.len_utf8();
    }
    utf8_offset
}

fn utf16_offset_from_utf8(text: &str, offset: usize) -> usize {
    let mut utf16_offset = 0;
    let mut utf8_count = 0;
    for character in text.chars() {
        if utf8_count >= offset {
            break;
        }
        utf8_count += character.len_utf8();
        utf16_offset += character.len_utf16();
    }
    utf16_offset
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WordCharacterClass {
    Whitespace,
    Alphanumeric,
    Cjk,
    Punctuation,
}

fn word_character_class(character: char) -> WordCharacterClass {
    if character.is_whitespace() {
        WordCharacterClass::Whitespace
    } else if matches!(
        character as u32,
        0x2E80..=0x9FFF
            | 0xF900..=0xFAFF
            | 0xAC00..=0xD7AF
            | 0x20000..=0x2FA1F
            | 0xFF66..=0xFF9D
    ) {
        WordCharacterClass::Cjk
    } else if character.is_alphanumeric() || character == '_' {
        WordCharacterClass::Alphanumeric
    } else {
        WordCharacterClass::Punctuation
    }
}

fn previous_word_boundary(text: &str, offset: usize) -> usize {
    let offset = clamp_offset_to_text(text, offset);
    let mut index = offset;
    let mut class: Option<WordCharacterClass> = None;
    for (byte_index, character) in text[..offset].char_indices().rev() {
        let character_class = word_character_class(character);
        if class.is_none() && character_class == WordCharacterClass::Whitespace {
            index = byte_index;
            continue;
        }
        match class {
            None => {
                class = Some(character_class);
                index = byte_index;
            }
            Some(existing) if existing == character_class => {
                index = byte_index;
            }
            Some(_) => break,
        }
    }
    index
}

fn next_word_boundary(text: &str, offset: usize) -> usize {
    let offset = clamp_offset_to_text(text, offset);
    let mut class: Option<WordCharacterClass> = None;
    for (byte_index, character) in text[offset..].char_indices() {
        let character_class = word_character_class(character);
        if class.is_none() && character_class == WordCharacterClass::Whitespace {
            continue;
        }
        match class {
            None => class = Some(character_class),
            Some(existing) if existing == character_class => {}
            Some(_) => return offset + byte_index,
        }
    }
    text.len()
}

fn word_range_at_offset(text: &str, offset: usize) -> Range<usize> {
    if text.is_empty() {
        return 0..0;
    }
    let probe = clamp_offset_to_text(text, offset);
    if let Some(timestamp_range) = timestamp_range_at_offset(text, probe) {
        return timestamp_range;
    }
    let mut probe = probe;
    if probe == text.len() {
        probe = text
            .char_indices()
            .last()
            .map(|(index, _)| index)
            .unwrap_or(0);
    }
    let Some(probe_character) = text[probe..].chars().next() else {
        return text.len()..text.len();
    };
    let class = word_character_class(probe_character);
    let mut start = probe;
    for (byte_index, character) in text[..probe].char_indices().rev() {
        if word_character_class(character) == class {
            start = byte_index;
        } else {
            break;
        }
    }
    let mut end = probe + probe_character.len_utf8();
    for (_, character) in text[end..].char_indices() {
        if word_character_class(character) == class {
            end += character.len_utf8();
        } else {
            break;
        }
    }
    start..end
}

fn timestamp_range_at_offset(text: &str, offset: usize) -> Option<Range<usize>> {
    for (start, character) in text.char_indices() {
        if character != '[' {
            continue;
        }
        let content_start = start + 1;
        let Some(relative_end) = text[content_start..].find(']') else {
            continue;
        };
        let end = content_start + relative_end;
        if offset < start || offset > end {
            continue;
        }
        if valid_lrc_timestamp_content(&text[content_start..end]) {
            return Some(start..end + 1);
        }
    }
    None
}

fn valid_lrc_timestamp_content(content: &str) -> bool {
    let Some((minutes, seconds_and_fraction)) = content.split_once(':') else {
        return false;
    };
    if minutes.is_empty()
        || minutes.len() > 3
        || !minutes.chars().all(|character| character.is_ascii_digit())
    {
        return false;
    }
    let (seconds, fraction) = seconds_and_fraction
        .split_once('.')
        .map(|(seconds, fraction)| (seconds, Some(fraction)))
        .unwrap_or((seconds_and_fraction, None));
    if seconds.len() != 2 || !seconds.chars().all(|character| character.is_ascii_digit()) {
        return false;
    }
    fraction.is_none_or(|fraction| {
        (1..=3).contains(&fraction.len())
            && fraction.chars().all(|character| character.is_ascii_digit())
    })
}

fn logical_line_ranges(text: &str) -> Vec<Range<usize>> {
    let mut ranges = Vec::new();
    let mut start = 0;
    for (index, character) in text.char_indices() {
        if character == '\n' {
            ranges.push(start..index);
            start = index + 1;
        }
    }
    ranges.push(start..text.len());
    ranges
}

fn line_range_at_offset(text: &str, offset: usize) -> Range<usize> {
    let offset = clamp_offset_to_text(text, offset);
    let ranges = logical_line_ranges(text);
    ranges
        .iter()
        .find(|range| offset <= range.end)
        .cloned()
        .or_else(|| ranges.last().cloned())
        .unwrap_or(0..0)
}

fn wrapped_row_ranges(line: &LogicalLineGeometry) -> Vec<Range<usize>> {
    let mut rows = Vec::new();
    let mut start = 0;
    for boundary in &line.wrap_boundaries {
        let end = line
            .line_layout
            .runs
            .get(boundary.run_ix)
            .and_then(|run| run.glyphs.get(boundary.glyph_ix))
            .map(|glyph| glyph.index.min(line.line_layout.len));
        if let Some(end) = end {
            if end > start {
                rows.push(start..end);
                start = end;
            }
        }
    }
    rows.push(start..line.line_layout.len);
    if rows.is_empty() {
        rows.push(0..0);
    }
    rows
}

fn visual_row_count(layout: &TextLayoutGeometry) -> usize {
    layout
        .lines
        .iter()
        .map(|line| wrapped_row_ranges(line).len())
        .sum()
}

fn visual_row_at_index(
    layout: &TextLayoutGeometry,
    target_row: usize,
) -> Option<(&LogicalLineGeometry, Range<usize>)> {
    let mut row_index = 0;
    for line in &layout.lines {
        for row_range in wrapped_row_ranges(line) {
            if row_index == target_row {
                return Some((line, row_range));
            }
            row_index += 1;
        }
    }
    None
}

fn visual_row_for_display_offset(
    layout: &TextLayoutGeometry,
    display_offset: usize,
) -> Option<(usize, Pixels)> {
    let mut visual_row = 0;
    for line in &layout.lines {
        let rows = wrapped_row_ranges(line);
        if display_offset < line.display_range.start || display_offset > line.display_range.end {
            visual_row += rows.len();
            continue;
        }
        let index_in_line = display_offset
            .saturating_sub(line.display_range.start)
            .min(line.line_layout.len);
        for (row_index, row_range) in rows.iter().enumerate() {
            let at_start_of_row = index_in_line == row_range.start && row_index > 0;
            let inside_row = index_in_line >= row_range.start && index_in_line < row_range.end;
            let at_end_of_last_row = row_index + 1 == rows.len()
                && index_in_line == line.line_layout.len
                && row_range.end == line.line_layout.len;
            let empty_row = row_range.is_empty() && index_in_line == row_range.start;
            if at_start_of_row || inside_row || at_end_of_last_row || empty_row {
                let row_start_x = line.line_layout.x_for_index(row_range.start);
                let x = line.line_layout.x_for_index(index_in_line) - row_start_x;
                return Some((visual_row + row_index, x));
            }
        }
    }
    None
}

fn display_index_for_x_in_row(
    line: &LogicalLineGeometry,
    row_range: &Range<usize>,
    x: Pixels,
) -> usize {
    let row_start_x = line.line_layout.x_for_index(row_range.start);
    let row_end_x = if row_range.end == line.line_layout.len {
        line.line_layout.width
    } else {
        line.line_layout.x_for_index(row_range.end)
    };
    let x_in_unwrapped_line = x + row_start_x;
    if x_in_unwrapped_line <= row_start_x {
        row_range.start
    } else if x_in_unwrapped_line >= row_end_x {
        row_range.end
    } else {
        line.line_layout
            .closest_index_for_x(x_in_unwrapped_line)
            .clamp(row_range.start, row_range.end)
    }
}

fn text_runs_for_line(
    display_line_len: usize,
    display_line_range: Range<usize>,
    marked_display_range: Option<Range<usize>>,
    base_run: &TextRun,
) -> Vec<TextRun> {
    let local_marked_range = marked_display_range.and_then(|range| {
        let start = range.start.max(display_line_range.start);
        let end = range.end.min(display_line_range.end);
        (start < end).then(|| {
            start.saturating_sub(display_line_range.start)
                ..end.saturating_sub(display_line_range.start)
        })
    });
    let Some(marked_range) = local_marked_range else {
        return if display_line_len == 0 {
            Vec::new()
        } else {
            vec![TextRun {
                len: display_line_len,
                ..base_run.clone()
            }]
        };
    };
    let marked_end = marked_range.end.min(display_line_len);
    let marked_start = marked_range.start.min(marked_end);
    [
        (0..marked_start, None),
        (
            marked_start..marked_end,
            Some(UnderlineStyle {
                color: Some(base_run.color),
                thickness: px(1.0),
                wavy: false,
            }),
        ),
        (marked_end..display_line_len, None),
    ]
    .into_iter()
    .filter(|(range, _)| !range.is_empty())
    .map(|(range, underline)| TextRun {
        len: range.end - range.start,
        underline,
        ..base_run.clone()
    })
    .collect()
}

impl EntityInputHandler for TextInput {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let range = clamp_range_to_text(&self.content, self.range_from_utf16(&range_utf16));
        actual_range.replace(self.range_to_utf16(&range));
        Some(self.content[range].to_string())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.range_to_utf16(&self.selected_range),
            reversed: self.selection_reversed,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.marked_range
            .as_ref()
            .map(|range| self.range_to_utf16(range))
    }

    fn unmark_text(&mut self, _window: &mut Window, _cx: &mut Context<Self>) {
        self.marked_range = None;
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .as_ref()
            .map(|range_utf16| self.range_from_utf16(range_utf16))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());
        self.replace_content_range(range, new_text, false, None, window, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .as_ref()
            .map(|range_utf16| self.range_from_utf16(range_utf16))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());
        self.replace_content_range(range, new_text, true, new_selected_range_utf16, window, cx);
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let layout = self.current_layout()?.clone();
        let range = clamp_range_to_text(&self.content, self.range_from_utf16(&range_utf16));
        let display_start = self.display_offset_from_content_offset(range.start);
        let display_end = self.display_offset_from_content_offset(range.end);
        let selection_bounds = selection_bounds_in_layout(
            &layout,
            display_start..display_end,
            bounds,
            px(self.horizontal_scroll_offset),
            px(self.vertical_scroll_offset),
        );
        if !selection_bounds.is_empty() {
            let mut union = selection_bounds[0];
            for bounds in selection_bounds.iter().skip(1) {
                union = union.union(bounds);
            }
            return Some(union);
        }
        cursor_bounds_in_layout(
            &layout,
            display_start,
            bounds,
            px(self.horizontal_scroll_offset),
            px(self.vertical_scroll_offset),
        )
    }

    fn character_index_for_point(
        &mut self,
        point: gpui::Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        let bounds = self.last_bounds?;
        bounds.localize(&point)?;
        let content_index = self.index_for_mouse_position(point);
        Some(self.offset_to_utf16(content_index))
    }
}

pub struct TextElement {
    input: Entity<TextInput>,
}

pub struct PrepaintState {
    lines: Vec<PositionedLogicalLine>,
    horizontal_scroll_offset: f32,
    vertical_scroll_offset: f32,
    cursor: Option<PaintQuad>,
    selections: Vec<PaintQuad>,
    scrollbar: Option<PaintQuad>,
    geometry: TextLayoutGeometry,
    cursor_offset: usize,
    content_version: u64,
}

impl Element for TextElement {
    type RequestLayoutState = ();
    type PrepaintState = PrepaintState;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let input = self.input.read(cx);
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = if input.mode.is_multiline() {
            relative(1.).into()
        } else {
            window.line_height().into()
        };
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let input = self.input.read(cx);
        let content_is_empty = input.content.is_empty();
        let selected_range = clamp_range_to_text(&input.content, input.selected_range.clone());
        let cursor = input.cursor_offset();
        let style = window.text_style();
        let (display_text, text_color) = if content_is_empty {
            (input.placeholder.clone(), input.theme.text_muted.into())
        } else {
            (input.displayed_content(), style.color)
        };
        let base_run = TextRun {
            len: display_text.len(),
            font: style.font(),
            color: text_color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let font_size = style.font_size.to_pixels(window.rem_size());
        let line_height = window.line_height();
        let wrap_width = input.mode.is_multiline().then_some(bounds.size.width);
        let marked_display_range = input.marked_range.as_ref().map(|range| {
            input.display_offset_from_content_offset(range.start)
                ..input.display_offset_from_content_offset(range.end)
        });
        let display_ranges = logical_line_ranges(&display_text);
        let mut positioned_lines = Vec::new();
        let mut geometry_lines = Vec::new();
        let mut top = px(0.0);
        for display_range in display_ranges {
            let line_text = display_text[display_range.clone()].to_string();
            let runs = text_runs_for_line(
                display_range.end - display_range.start,
                display_range.clone(),
                marked_display_range.clone(),
                &base_run,
            );
            let shaped_lines = window.text_system().shape_text(
                line_text.into(),
                font_size,
                &runs,
                wrap_width,
                None,
            );
            let line = shaped_lines
                .ok()
                .and_then(|mut lines| lines.pop())
                .unwrap_or_default();
            let row_count = line.wrap_boundaries.len() + 1;
            let height = line_height * row_count as f32;
            let geometry_line = LogicalLineGeometry {
                line_layout: line.unwrapped_layout.clone(),
                wrap_boundaries: line.wrap_boundaries.iter().copied().collect(),
                display_range,
                top,
                height,
            };
            geometry_lines.push(geometry_line);
            positioned_lines.push(PositionedLogicalLine { line, top, height });
            top += height;
        }
        let content_height = top;
        let geometry = TextLayoutGeometry {
            lines: geometry_lines,
            line_height,
            content_version: input.content_version,
        };
        let display_cursor = input.display_offset_from_content_offset(cursor);
        let display_selection_start =
            input.display_offset_from_content_offset(selected_range.start);
        let display_selection_end = input.display_offset_from_content_offset(selected_range.end);
        let mut horizontal_scroll_offset = input.horizontal_scroll_offset;
        let mut vertical_scroll_offset = input.vertical_scroll_offset;
        let visible_width = f32::from(bounds.size.width);
        let visible_height = f32::from(bounds.size.height);
        let maximum_scroll = if input.mode.is_multiline() {
            (f32::from(content_height) - visible_height).max(0.0)
        } else {
            let text_width = geometry
                .lines
                .first()
                .map(|line| f32::from(line.line_layout.width))
                .unwrap_or(0.0);
            (text_width - visible_width).max(0.0)
        };
        if input.mode.is_multiline() {
            horizontal_scroll_offset = 0.0;
            vertical_scroll_offset = vertical_scroll_offset.clamp(0.0, maximum_scroll);
        } else {
            vertical_scroll_offset = 0.0;
            horizontal_scroll_offset = horizontal_scroll_offset.min(maximum_scroll);
        }
        let cursor_state_changed =
            input.last_presented_cursor_state != Some((cursor, input.content_version));
        let cursor_bounds = if cursor_state_changed {
            cursor_bounds_in_layout(
                &geometry,
                display_cursor,
                bounds,
                px(horizontal_scroll_offset),
                px(vertical_scroll_offset),
            )
        } else {
            None
        };
        if let Some(cursor_bounds) = cursor_bounds {
            if input.mode.is_multiline() {
                let cursor_top = f32::from(cursor_bounds.origin.y - bounds.origin.y);
                let cursor_bottom = cursor_top + f32::from(cursor_bounds.size.height);
                if cursor_top < 0.0 {
                    vertical_scroll_offset =
                        (vertical_scroll_offset + cursor_top).clamp(0.0, maximum_scroll);
                } else if cursor_bottom > visible_height {
                    vertical_scroll_offset = (vertical_scroll_offset + cursor_bottom
                        - visible_height)
                        .clamp(0.0, maximum_scroll);
                }
            } else {
                let cursor_x = f32::from(cursor_bounds.origin.x - bounds.origin.x);
                if cursor_x > visible_width - 8.0 {
                    horizontal_scroll_offset =
                        (horizontal_scroll_offset + cursor_x - visible_width + 8.0)
                            .clamp(0.0, maximum_scroll);
                } else if cursor_x < 0.0 {
                    horizontal_scroll_offset =
                        (horizontal_scroll_offset + cursor_x - 8.0).clamp(0.0, maximum_scroll);
                }
            }
        }
        let selection_color = if input.focus_handle.is_focused(window) {
            input.theme.text_selection
        } else {
            input.theme.text_selection_unfocused
        };
        let selections = if content_is_empty || selected_range.is_empty() {
            Vec::new()
        } else {
            selection_bounds_in_layout(
                &geometry,
                display_selection_start..display_selection_end,
                bounds,
                px(horizontal_scroll_offset),
                px(vertical_scroll_offset),
            )
            .into_iter()
            .map(|bounds| fill(bounds, selection_color))
            .collect()
        };
        let cursor_quad = if selected_range.is_empty() && input.focus_handle.is_focused(window) {
            cursor_bounds_in_layout(
                &geometry,
                display_cursor,
                bounds,
                px(horizontal_scroll_offset),
                px(vertical_scroll_offset),
            )
            .map(|cursor_bounds| fill(cursor_bounds, input.theme.accent_primary))
        } else {
            None
        };
        let scrollbar = if input.mode.is_multiline()
            && f32::from(content_height) > visible_height
            && visible_height > 0.0
        {
            let content_height_f32 = f32::from(content_height);
            let thumb_height = (visible_height * visible_height / content_height_f32)
                .max(18.0)
                .min(visible_height);
            let maximum_scroll = (content_height_f32 - visible_height).max(1.0);
            let thumb_travel = (visible_height - thumb_height).max(0.0);
            let thumb_top =
                bounds.top() + px(thumb_travel * vertical_scroll_offset / maximum_scroll);
            Some(fill(
                Bounds::new(
                    point(bounds.right() - px(3.0), thumb_top),
                    size(px(2.0), px(thumb_height)),
                ),
                input.theme.border_default,
            ))
        } else {
            None
        };
        PrepaintState {
            lines: positioned_lines,
            horizontal_scroll_offset,
            vertical_scroll_offset,
            cursor: cursor_quad,
            selections,
            scrollbar,
            geometry,
            cursor_offset: cursor,
            content_version: input.content_version,
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus_handle = self.input.read(cx).focus_handle.clone();
        window.handle_input(
            &focus_handle,
            ElementInputHandler::new(bounds, self.input.clone()),
            cx,
        );
        if self.input.read(cx).is_selecting {
            let input = self.input.clone();
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, _window, cx| {
                if phase == DispatchPhase::Bubble {
                    input.update(cx, |input, cx| {
                        if input.is_selecting {
                            input.continue_mouse_selection(event.position, cx);
                        }
                    });
                }
            });
            let input = self.input.clone();
            window.on_mouse_event(move |_: &MouseUpEvent, phase, _window, cx| {
                if phase == DispatchPhase::Bubble {
                    input.update(cx, |input, cx| {
                        input.is_selecting = false;
                        cx.notify();
                    });
                }
            });
        }
        let selections = std::mem::take(&mut prepaint.selections);
        let cursor = prepaint.cursor.take();
        let scrollbar = prepaint.scrollbar.take();
        let lines = std::mem::take(&mut prepaint.lines);
        let horizontal_scroll_offset = prepaint.horizontal_scroll_offset;
        let vertical_scroll_offset = prepaint.vertical_scroll_offset;
        let line_height = prepaint.geometry.line_height;
        window.with_content_mask(Some(gpui::ContentMask { bounds }), |window| {
            for selection in selections {
                window.paint_quad(selection);
            }
            for positioned_line in lines {
                let origin = point(
                    bounds.left() - px(horizontal_scroll_offset),
                    bounds.top() + positioned_line.top - px(vertical_scroll_offset),
                );
                if origin.y + positioned_line.height >= bounds.top() && origin.y <= bounds.bottom()
                {
                    let _ = positioned_line.line.paint(
                        origin,
                        line_height,
                        gpui::TextAlign::Left,
                        None,
                        window,
                        cx,
                    );
                }
            }
            if focus_handle.is_focused(window) {
                if let Some(cursor) = cursor {
                    window.paint_quad(cursor);
                }
            }
        });
        if let Some(scrollbar) = scrollbar {
            window.paint_quad(scrollbar);
        }
        self.input.update(cx, |input, _cx| {
            input.last_layout = Some(prepaint.geometry.clone());
            input.last_bounds = Some(bounds);
            input.horizontal_scroll_offset = horizontal_scroll_offset;
            input.vertical_scroll_offset = vertical_scroll_offset;
            input.last_presented_cursor_state =
                Some((prepaint.cursor_offset, prepaint.content_version));
        });
    }
}

fn selection_bounds_in_layout(
    layout: &TextLayoutGeometry,
    display_range: Range<usize>,
    bounds: Bounds<Pixels>,
    horizontal_scroll_offset: Pixels,
    vertical_scroll_offset: Pixels,
) -> Vec<Bounds<Pixels>> {
    if display_range.start >= display_range.end {
        return Vec::new();
    }
    let mut output = Vec::new();
    for line in &layout.lines {
        let intersection_start = display_range.start.max(line.display_range.start);
        let intersection_end = display_range.end.min(line.display_range.end);
        if intersection_start >= intersection_end {
            continue;
        }
        let local_start = intersection_start - line.display_range.start;
        let local_end = intersection_end - line.display_range.start;
        for (row_index, row_range) in wrapped_row_ranges(line).into_iter().enumerate() {
            let start = local_start.max(row_range.start);
            let end = local_end.min(row_range.end);
            if start >= end {
                continue;
            }
            let row_start_x = line.line_layout.x_for_index(row_range.start);
            let start_x = line.line_layout.x_for_index(start) - row_start_x;
            let end_x = line.line_layout.x_for_index(end) - row_start_x;
            let y = line.top + layout.line_height * row_index as f32;
            output.push(Bounds::new(
                point(
                    bounds.left() + start_x - horizontal_scroll_offset,
                    bounds.top() + y - vertical_scroll_offset,
                ),
                size(end_x - start_x, layout.line_height),
            ));
        }
    }
    output
}

fn cursor_bounds_in_layout(
    layout: &TextLayoutGeometry,
    display_cursor: usize,
    bounds: Bounds<Pixels>,
    horizontal_scroll_offset: Pixels,
    vertical_scroll_offset: Pixels,
) -> Option<Bounds<Pixels>> {
    let (visual_row, x) = visual_row_for_display_offset(layout, display_cursor)?;
    let (line, row_range) = visual_row_at_index(layout, visual_row)?;
    let row_index = wrapped_row_ranges(line)
        .iter()
        .position(|range| *range == row_range)
        .unwrap_or(0);
    let y = line.top + layout.line_height * row_index as f32;
    Some(Bounds::new(
        point(
            bounds.left() + x - horizontal_scroll_offset,
            bounds.top() + y - vertical_scroll_offset,
        ),
        size(px(2.0), layout.line_height),
    ))
}

impl Render for TextInput {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let multiline = self.mode.is_multiline();
        let line_height = 19.0 * self.font_scale;
        let frame_height = match self.mode {
            TextInputMode::SingleLine => 24.0 * self.font_scale + 8.0,
            TextInputMode::Multiline {
                min_lines,
                max_height_px,
            } => {
                let content_lines = logical_line_ranges(&self.displayed_content()).len();
                let minimum_height = min_lines as f32 * line_height + 8.0;
                let desired_height = content_lines.max(min_lines) as f32 * line_height + 8.0;
                desired_height
                    .min((max_height_px * self.font_scale.max(0.85)).max(minimum_height))
                    .max(minimum_height)
            }
        };
        div()
            .flex()
            .key_context("TextInput")
            .track_focus(&self.focus_handle(cx))
            .cursor(CursorStyle::IBeam)
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::delete_word_left))
            .on_action(cx.listener(Self::delete_word_right))
            .on_action(cx.listener(Self::delete_to_line_start))
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(Self::up))
            .on_action(cx.listener(Self::down))
            .on_action(cx.listener(Self::page_up))
            .on_action(cx.listener(Self::page_down))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::select_up))
            .on_action(cx.listener(Self::select_down))
            .on_action(cx.listener(Self::word_left))
            .on_action(cx.listener(Self::word_right))
            .on_action(cx.listener(Self::select_word_left))
            .on_action(cx.listener(Self::select_word_right))
            .on_action(cx.listener(Self::submit))
            .on_action(cx.listener(Self::newline))
            .on_action(cx.listener(Self::cancel))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::home))
            .on_action(cx.listener(Self::end))
            .on_action(cx.listener(Self::select_home))
            .on_action(cx.listener(Self::select_end))
            .on_action(cx.listener(Self::document_start))
            .on_action(cx.listener(Self::document_end))
            .on_action(cx.listener(Self::show_character_palette))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::undo))
            .on_action(cx.listener(Self::redo))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_scroll(cx.listener(Self::on_scroll))
            .h(px(frame_height))
            .w_full()
            .min_w_0()
            .overflow_hidden()
            .px_2()
            .py_1()
            .flex()
            .when(!multiline, |element| element.items_center())
            .when(multiline, |element| element.items_start())
            .rounded(px(6.0))
            .border_1()
            .border_color(if self.focus_handle.is_focused(window) && !self.read_only {
                self.theme.border_focus
            } else if self.read_only {
                self.theme.border_subtle
            } else {
                self.theme.border_default
            })
            .bg(if self.read_only {
                self.theme.elevated
            } else {
                self.theme.canvas
            })
            .text_color(if self.read_only {
                self.theme.text_secondary
            } else {
                self.theme.text_primary
            })
            .line_height(px(line_height))
            .text_size(px(13.0 * self.font_scale))
            .child(
                div()
                    .w_full()
                    .when(multiline, |element| element.h_full())
                    .child(TextElement { input: cx.entity() }),
            )
    }
}

impl Focusable for TextInput {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}
