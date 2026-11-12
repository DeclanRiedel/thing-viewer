//! Unicode-safe single-line input for commands, paths and recent filtering.

use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;

#[derive(Default)]
pub struct Editor {
    pub text: String,
    pub cursor: usize,
    pub anchor: usize,
    pub marked: Option<Range<usize>>,
}

impl Editor {
    pub fn set(&mut self, text: String) {
        self.cursor = text.len();
        self.anchor = self.cursor;
        self.text = text;
        self.marked = None;
    }

    pub fn selection(&self) -> Range<usize> {
        self.anchor.min(self.cursor)..self.anchor.max(self.cursor)
    }

    pub fn byte_offset(&self, utf16: usize) -> usize {
        let mut units = 0;
        for (offset, ch) in self.text.char_indices() {
            if units >= utf16 {
                return offset;
            }
            units += ch.len_utf16();
        }
        self.text.len()
    }

    pub fn utf16_offset(&self, byte: usize) -> usize {
        self.text[..byte].encode_utf16().count()
    }

    pub fn byte_range(&self, range: Range<usize>) -> Range<usize> {
        self.byte_offset(range.start)..self.byte_offset(range.end)
    }

    pub fn replace(&mut self, utf16: Option<Range<usize>>, text: &str) {
        let range = utf16
            .map(|range| self.byte_range(range))
            .or_else(|| self.marked.clone())
            .unwrap_or_else(|| self.selection());
        let text = text.replace(['\n', '\r'], " ");
        self.text.replace_range(range.clone(), &text);
        self.cursor = range.start + text.len();
        self.anchor = self.cursor;
        self.marked = None;
    }

    pub fn move_cursor(&mut self, right: bool, extend: bool) {
        self.cursor = if !extend && !self.selection().is_empty() {
            if right {
                self.selection().end
            } else {
                self.selection().start
            }
        } else if right {
            self.text
                .grapheme_indices(true)
                .map(|(i, _)| i)
                .find(|i| *i > self.cursor)
                .unwrap_or(self.text.len())
        } else {
            self.text
                .grapheme_indices(true)
                .map(|(i, _)| i)
                .take_while(|i| *i < self.cursor)
                .last()
                .unwrap_or(0)
        };
        if !extend {
            self.anchor = self.cursor;
        }
    }

    pub fn delete(&mut self, forward: bool) {
        if self.selection().is_empty() {
            self.move_cursor(forward, true);
        }
        self.replace(None, "");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn deleting_graphemes_and_replacing_utf16_do_not_split_text() {
        let mut editor = Editor::default();
        editor.set("a😀e\u{301}".into());
        editor.delete(false);
        assert_eq!(editor.text, "a😀");
        editor.replace(Some(1..3), "é");
        assert_eq!(editor.text, "aé");
        assert_eq!(editor.utf16_offset(editor.cursor), 2);
        editor.anchor = 0;
        editor.replace(None, "~/a file.pdf");
        assert_eq!(editor.text, "~/a file.pdf");
    }
}
