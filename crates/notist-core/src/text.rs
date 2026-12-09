//! UTF-8 byte offset ↔ UTF-16 position/offset conversion utilities shared
//! across LSP (`notist lsp`) and editor live-preview backends (CodeMirror 6).

use crate::ast::Span;

/// Compute the canonical URL/anchor slug for a heading's plain text.
///
/// Shared across SSG HTML anchor generation (`notist-ssg`) and static IDE/LSP
/// heading anchor resolution (`notist-core::ide`) so `#heading-slug` links
/// resolve identically everywhere.
pub fn heading_slug(text: &str) -> String {
    let mut result = String::new();
    for ch in text.chars().flat_map(char::to_lowercase) {
        if ch.is_alphanumeric() || ch == '_' {
            result.push(ch);
        } else if !result.is_empty() && !result.ends_with('-') {
            result.push('-');
        }
    }
    let result = result.trim_end_matches('-');
    if result.is_empty() {
        "section".into()
    } else {
        result.into()
    }
}

/// Zero-based line and UTF-16 code unit column (matching LSP `Position`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Utf16Position {
    pub line: u32,
    pub character: u32,
}

impl Utf16Position {
    pub const fn new(line: u32, character: u32) -> Self {
        Self { line, character }
    }
}

/// Half-open UTF-16 code unit range `[from, to)` (matching CodeMirror 6 offsets).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Utf16Range {
    pub from: u32,
    pub to: u32,
}

impl Utf16Range {
    pub const fn new(from: u32, to: u32) -> Self {
        Self { from, to }
    }

    pub const fn is_empty(self) -> bool {
        self.from >= self.to
    }
}

/// Line-start index for converting between UTF-8 byte offsets and UTF-16 `(line, character)`.
#[derive(Debug, Clone)]
pub struct LineIndex {
    starts: Vec<usize>,
}

impl LineIndex {
    pub fn new(src: &str) -> Self {
        let mut starts = vec![0];
        for (i, b) in src.bytes().enumerate() {
            if b == b'\n' {
                starts.push(i + 1);
            }
        }
        Self { starts }
    }

    pub fn line_count(&self) -> usize {
        self.starts.len()
    }

    pub fn position(&self, src: &str, offset: usize) -> Utf16Position {
        let mut offset = offset.min(src.len());
        while offset > 0 && !src.is_char_boundary(offset) {
            offset -= 1;
        }
        let line = self.starts.partition_point(|&s| s <= offset).saturating_sub(1);
        let col = src[self.starts[line]..offset]
            .chars()
            .map(char::len_utf16)
            .sum::<usize>();
        Utf16Position::new(line as u32, col as u32)
    }

    pub fn offset(&self, src: &str, position: Utf16Position) -> usize {
        let line = (position.line as usize).min(self.starts.len().saturating_sub(1));
        let start = self.starts[line];
        let end = self.starts.get(line + 1).copied().unwrap_or(src.len());
        let mut col = 0usize;
        for (i, c) in src[start..end].char_indices() {
            if col >= position.character as usize {
                return start + i;
            }
            col += c.len_utf16();
        }
        end
    }

    pub fn range(&self, src: &str, span: Span) -> (Utf16Position, Utf16Position) {
        (
            self.position(src, span.start as usize),
            self.position(src, span.end as usize),
        )
    }
}

#[derive(Debug, Clone, Copy)]
struct NonAsciiAnchor {
    byte_start: u32,
    byte_end: u32,
    utf16_start: u32,
    utf16_end: u32,
}

/// Fast bidirectional UTF-8 byte offset ↔ UTF-16 code unit offset map.
///
/// Pure-ASCII documents take an O(1) zero-allocation fast path. Documents with
/// multi-byte UTF-8 characters (CJK, emoji surrogate pairs, etc.) record only
/// non-ASCII character anchors and answer conversions in O(log k).
#[derive(Debug, Clone)]
pub struct Utf16OffsetMap {
    byte_len: u32,
    utf16_len: u32,
    anchors: Vec<NonAsciiAnchor>,
}

impl Utf16OffsetMap {
    pub fn new(src: &str) -> Self {
        let byte_len = src.len() as u32;
        if src.is_ascii() {
            return Self {
                byte_len,
                utf16_len: byte_len,
                anchors: Vec::new(),
            };
        }

        let mut anchors = Vec::new();
        let mut utf16 = 0u32;
        for (byte_start, ch) in src.char_indices() {
            let u8_len = ch.len_utf8() as u32;
            let u16_len = ch.len_utf16() as u32;
            if u8_len > 1 {
                let b_start = byte_start as u32;
                anchors.push(NonAsciiAnchor {
                    byte_start: b_start,
                    byte_end: b_start + u8_len,
                    utf16_start: utf16,
                    utf16_end: utf16 + u16_len,
                });
            }
            utf16 += u16_len;
        }
        Self {
            byte_len,
            utf16_len: utf16,
            anchors,
        }
    }

    pub fn byte_len(&self) -> u32 {
        self.byte_len
    }

    pub fn utf16_len(&self) -> u32 {
        self.utf16_len
    }

    pub fn byte_to_utf16(&self, byte_offset: u32) -> u32 {
        let offset = byte_offset.min(self.byte_len);
        if self.anchors.is_empty() {
            return offset;
        }
        let idx = self.anchors.partition_point(|a| a.byte_end <= offset);
        if idx < self.anchors.len() && offset >= self.anchors[idx].byte_start {
            return self.anchors[idx].utf16_start;
        }
        if idx == 0 {
            offset
        } else {
            let prev = self.anchors[idx - 1];
            prev.utf16_end + (offset - prev.byte_end)
        }
    }

    pub fn utf16_to_byte(&self, utf16_offset: u32) -> u32 {
        let offset = utf16_offset.min(self.utf16_len);
        if self.anchors.is_empty() {
            return offset;
        }
        let idx = self.anchors.partition_point(|a| a.utf16_end <= offset);
        if idx < self.anchors.len() && offset >= self.anchors[idx].utf16_start {
            return self.anchors[idx].byte_start;
        }
        if idx == 0 {
            offset
        } else {
            let prev = self.anchors[idx - 1];
            prev.byte_end + (offset - prev.utf16_end)
        }
    }

    pub fn span_to_utf16(&self, span: Span) -> Utf16Range {
        let from = self.byte_to_utf16(span.start);
        let to = self.byte_to_utf16(span.end).max(from);
        Utf16Range::new(from, to)
    }

    pub fn utf16_to_span(&self, range: Utf16Range) -> Span {
        let start = self.utf16_to_byte(range.from);
        let end = self.utf16_to_byte(range.to).max(start);
        Span::new(start, end)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_index_handles_multibyte_and_surrogate_pairs() {
        let src = "a\n😀中b";
        let lines = LineIndex::new(src);
        let pos_zhong = lines.position(src, 2 + 4);
        assert_eq!(pos_zhong, Utf16Position::new(1, 2));
        assert_eq!(lines.offset(src, pos_zhong), 6);
        let pos_b = lines.position(src, 2 + 4 + 3);
        assert_eq!(pos_b, Utf16Position::new(1, 3));
        assert_eq!(lines.offset(src, pos_b), 9);
    }

    #[test]
    fn utf16_offset_map_roundtrips_ascii_and_unicode() {
        let ascii = "hello world";
        let ascii_map = Utf16OffsetMap::new(ascii);
        assert_eq!(ascii_map.byte_to_utf16(5), 5);
        assert_eq!(ascii_map.utf16_to_byte(11), 11);

        // "a" (1B/1U) + "😀" (4B/2U) + "中" (3B/1U) + "b" (1B/1U) = 9B / 5U
        let src = "a😀中b";
        let map = Utf16OffsetMap::new(src);
        assert_eq!(map.byte_len(), 9);
        assert_eq!(map.utf16_len(), 5);
        assert_eq!(map.byte_to_utf16(0), 0);
        assert_eq!(map.byte_to_utf16(1), 1);
        assert_eq!(map.byte_to_utf16(3), 1); // mid-emoji clamps to start
        assert_eq!(map.byte_to_utf16(5), 3);
        assert_eq!(map.byte_to_utf16(8), 4);
        assert_eq!(map.byte_to_utf16(9), 5);

        assert_eq!(map.utf16_to_byte(0), 0);
        assert_eq!(map.utf16_to_byte(1), 1);
        assert_eq!(map.utf16_to_byte(2), 1); // low surrogate clamps to char start
        assert_eq!(map.utf16_to_byte(3), 5);
        assert_eq!(map.utf16_to_byte(4), 8);
        assert_eq!(map.utf16_to_byte(5), 9);
        assert_eq!(
            map.span_to_utf16(Span::new(1, 8)),
            Utf16Range::new(1, 4)
        );
    }
}
