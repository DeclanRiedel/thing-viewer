use crate::reader::{Entry, Reader};
use gpui::{prelude::*, *};
use std::ops::Range;

impl Reader {
    pub(crate) fn input_field(
        &self,
        placeholder: &'static str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let entity = cx.entity();
        div()
            .id("text-field")
            .flex_1()
            .min_w_0()
            .h(px(24.))
            .cursor_text()
            .overflow_hidden()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|reader, event: &MouseDownEvent, window, cx| {
                    reader.clear_completions();
                    window.focus(&reader.focus);
                    if let (Some(bounds), Some(line)) = (&reader.input_bounds, &reader.input_line) {
                        let index = line.closest_index_for_x(
                            event.position.x - bounds.left() + reader.input_scroll,
                        );
                        reader.editor.cursor = index.min(reader.editor.text.len());
                        if !event.modifiers.shift {
                            reader.editor.anchor = reader.editor.cursor;
                        }
                        cx.notify();
                    }
                }),
            )
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, cx| {
                        let reader = entity.read(cx);
                        let (foreground, muted, selection_color, caret_color) =
                            reader.field_colors();
                        let style = window.text_style();
                        let is_empty = reader.editor.text.is_empty();
                        let idle_recent = reader.entry == Some(Entry::Recent) && is_empty;
                        let content: SharedString = if is_empty {
                            placeholder.into()
                        } else {
                            reader.editor.text.clone().into()
                        };
                        let line = window.text_system().shape_line(
                            content.clone(),
                            style.font_size.to_pixels(window.rem_size()),
                            &[TextRun {
                                len: content.len(),
                                font: style.font(),
                                color: rgb(if is_empty && !idle_recent {
                                    muted
                                } else {
                                    foreground
                                })
                                .into(),
                                background_color: None,
                                underline: None,
                                strikethrough: None,
                            }],
                            None,
                        );
                        let selection = reader.editor.selection();
                        let cursor = if is_empty {
                            px(0.)
                        } else {
                            line.x_for_index(reader.editor.cursor)
                        };
                        let scroll = (cursor - bounds.size.width + px(8.)).max(px(0.));
                        let origin = point(bounds.left() - scroll, bounds.top());
                        let caret_height = (line.ascent + line.descent).min(bounds.size.height);
                        let caret_top = bounds.top() + (bounds.size.height - caret_height) / 2.;
                        let focus = reader.focus.clone();
                        window.handle_input(
                            &focus,
                            ElementInputHandler::new(bounds, entity.clone()),
                            cx,
                        );
                        window.with_content_mask(Some(ContentMask { bounds }), |window| {
                            if !selection.is_empty() {
                                window.paint_quad(fill(
                                    Bounds::from_corners(
                                        point(
                                            origin.x + line.x_for_index(selection.start),
                                            caret_top,
                                        ),
                                        point(
                                            origin.x + line.x_for_index(selection.end),
                                            caret_top + caret_height,
                                        ),
                                    ),
                                    rgb(selection_color),
                                ));
                            }
                            let _ = line.paint(origin, bounds.size.height, window, cx);
                            if focus.is_focused(window) && !idle_recent {
                                window.paint_quad(fill(
                                    Bounds::new(
                                        point(origin.x + cursor, caret_top),
                                        size(px(1.5), caret_height),
                                    ),
                                    rgb(caret_color),
                                ));
                            }
                        });
                        entity.update(cx, |reader, _| {
                            reader.input_bounds = Some(bounds);
                            reader.input_line = Some(line);
                            reader.input_scroll = scroll;
                        });
                    },
                )
                .size_full(),
            )
            .into_any_element()
    }
}

impl EntityInputHandler for Reader {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        actual: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        self.entry?;
        let bytes = self.editor.byte_range(range);
        *actual = Some(self.editor.utf16_offset(bytes.start)..self.editor.utf16_offset(bytes.end));
        Some(self.editor.text[bytes].into())
    }
    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        self.entry?;
        let range = self.editor.selection();
        Some(UTF16Selection {
            range: self.editor.utf16_offset(range.start)..self.editor.utf16_offset(range.end),
            reversed: self.editor.cursor < self.editor.anchor,
        })
    }
    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.editor
            .marked
            .as_ref()
            .map(|r| self.editor.utf16_offset(r.start)..self.editor.utf16_offset(r.end))
    }
    fn unmark_text(&mut self, _: &mut Window, _: &mut Context<Self>) {
        self.editor.marked = None;
    }
    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.entry.is_some() {
            self.editor.replace(range, text);
            self.input_changed(cx);
        }
    }
    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selection: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.entry.is_none() {
            return;
        }
        self.editor.replace(range, text);
        let start = self
            .editor
            .cursor
            .saturating_sub(text.replace(['\n', '\r'], " ").len());
        self.editor.marked = (!text.is_empty()).then_some(start..self.editor.cursor);
        if let Some(selection) = selection {
            let relative = |units: usize| {
                let mut count = 0;
                for (offset, ch) in text.char_indices() {
                    if count >= units {
                        return offset;
                    }
                    count += ch.len_utf16();
                }
                text.len()
            };
            self.editor.anchor = start + relative(selection.start);
            self.editor.cursor = start + relative(selection.end);
        }
        self.input_changed(cx);
    }
    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let line = self.input_line.as_ref()?;
        let range = self.editor.byte_range(range);
        Some(Bounds::from_corners(
            point(
                bounds.left() + line.x_for_index(range.start) - self.input_scroll,
                bounds.top(),
            ),
            point(
                bounds.left() + line.x_for_index(range.end) - self.input_scroll,
                bounds.bottom(),
            ),
        ))
    }
    fn character_index_for_point(
        &mut self,
        position: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        let line = self.input_line.as_ref()?;
        let bounds = self.input_bounds?;
        let index = line.closest_index_for_x(position.x - bounds.left() + self.input_scroll);
        Some(self.editor.utf16_offset(index.min(self.editor.text.len())))
    }
}
