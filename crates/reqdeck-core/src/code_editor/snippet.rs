//! Single-placeholder snippet expansion (`$0` and `${0:default}`) and edit planning
//! shared by ReqDeck's JS and `.http` editors.

use crate::code_editor::{Selection, char_index_to_byte};
use std::ops::Range;

/// Pending snippet or reference template chosen from an editor header popover.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SnippetInsertion {
    pub template: String,
    pub top_level: bool,
    pub label: String,
}

/// Pure edit plan for inserting a snippet into an [`crate::editor::EditorBuffer`].
pub struct SnippetEditPlan {
    pub range: Range<usize>,
    pub replacement: String,
    pub selection: Selection,
    pub start_char: usize,
}

/// Compute the byte range, replacement text, and resulting UTF-8 selection for `insertion`.
///
/// `text` must be `\n`-normalized (matching [`crate::editor::EditorBuffer`]).
pub fn plan_snippet_insertion(
    text: &str,
    cursor_char: usize,
    insertion: &SnippetInsertion,
) -> SnippetEditPlan {
    // `EditorBuffer` normalizes line endings to `\n` internally and restores the file's
    // original LF/CRLF endings losslessly on save.
    let line_ending = "\n";
    let byte_pos = char_index_to_byte(text, cursor_char);
    let line_start = text[..byte_pos].rfind('\n').map_or(0, |idx| idx + 1);
    let indent = if insertion.top_level {
        ""
    } else {
        let leading: &str = &text[line_start..byte_pos];
        let indent_bytes = leading
            .bytes()
            .take_while(|&b| b == b' ' || b == b'\t')
            .count();
        &leading[..indent_bytes]
    };

    let mut prefix = String::new();
    let mut suffix = String::new();
    if insertion.top_level {
        let before = &text[..byte_pos];
        if !before.is_empty() && !before.ends_with("\n\n") {
            if before.ends_with('\n') {
                prefix.push_str(line_ending);
            } else {
                prefix.push_str(line_ending);
                prefix.push_str(line_ending);
            }
        }
        let after = &text[byte_pos..];
        if after.is_empty() || !after.starts_with('\n') {
            suffix.push_str(line_ending);
        }
    }

    let normalized_template = crate::code_editor::ops::normalize_newlines(&insertion.template);
    let expanded = expand_snippet(&normalized_template, indent, line_ending);
    let prefix_chars = prefix.chars().count();
    let insert_start_char = text[..byte_pos].chars().count();
    let replacement = format!("{prefix}{}{suffix}", expanded.text);

    let rel_start_byte =
        char_index_to_byte(&replacement, prefix_chars + expanded.cursor_char_offset);
    let sel_start_byte = byte_pos + rel_start_byte;
    let selection = if expanded.select_char_len > 0 {
        let rel_end_byte = char_index_to_byte(
            &replacement,
            prefix_chars + expanded.cursor_char_offset + expanded.select_char_len,
        );
        Selection::new(sel_start_byte, byte_pos + rel_end_byte)
    } else {
        Selection::collapsed(sel_start_byte)
    };

    let start_char = insert_start_char + prefix_chars + expanded.cursor_char_offset;

    SnippetEditPlan {
        range: byte_pos..byte_pos,
        replacement,
        selection,
        start_char,
    }
}

/// Expanded snippet text with char-indexed cursor/selection offset relative to `text` start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExpandedSnippet {
    pub text: String,
    pub cursor_char_offset: usize,
    pub select_char_len: usize,
}

impl ExpandedSnippet {
    /// UTF-8 byte range `(start, len)` of the expanded cursor/selection inside `self.text`.
    pub fn cursor_byte_span(&self) -> (usize, usize) {
        let start = crate::code_editor::char_index_to_byte(&self.text, self.cursor_char_offset);
        if self.select_char_len == 0 {
            return (start, 0);
        }
        let end = crate::code_editor::char_index_to_byte(
            &self.text,
            self.cursor_char_offset + self.select_char_len,
        );
        (start, end.saturating_sub(start))
    }
}

/// Expand a snippet template body with the given line indentation and line ending (`"\n"` or `"\r\n"`).
///
/// Supports:
/// - `$0`: places a collapsed caret at that position.
/// - `${0:default}`: inserts `default` and selects it (`select_char_len = default.chars().count()`).
///
/// If no marker is present, places the caret at the end of the expanded text.
pub fn expand_snippet(body: &str, indent: &str, line_ending: &str) -> ExpandedSnippet {
    let mut text = String::with_capacity(body.len() + indent.len() * 4);
    let mut cursor_char_offset: Option<usize> = None;
    let mut select_char_len = 0usize;
    let mut char_count = 0usize;

    let push_str = |text: &mut String, char_count: &mut usize, s: &str| {
        text.push_str(s);
        *char_count += s.chars().count();
    };

    let bytes = body.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\n' {
            push_str(&mut text, &mut char_count, line_ending);
            if !indent.is_empty() && i + 1 < bytes.len() && bytes[i + 1] != b'\n' {
                push_str(&mut text, &mut char_count, indent);
            }
            i += 1;
            continue;
        }
        if bytes[i] == b'$' && cursor_char_offset.is_none() {
            if body[i..].starts_with("$0") {
                cursor_char_offset = Some(char_count);
                i += 2;
                continue;
            }
            if let Some(rest) = body[i..].strip_prefix("${0:")
                && let Some(close) = find_placeholder_close(rest)
            {
                let placeholder = &rest[..close];
                cursor_char_offset = Some(char_count);
                select_char_len = placeholder.chars().count();
                push_str(&mut text, &mut char_count, placeholder);
                i += "${0:".len() + close + 1;
                continue;
            }
        }
        let ch = body[i..].chars().next().expect("valid UTF-8");
        text.push(ch);
        char_count += 1;
        i += ch.len_utf8();
    }

    ExpandedSnippet {
        text,
        cursor_char_offset: cursor_char_offset.unwrap_or(char_count),
        select_char_len,
    }
}

/// Find the matching closing `}` for a `${0:...}` placeholder, honoring nested `{` / `}`
/// pairs (such as `{{token}}` inside `Authorization: ${0:Bearer {{token}}}`).
fn find_placeholder_close(rest: &str) -> Option<usize> {
    let mut depth = 1usize;
    for (idx, b) in rest.bytes().enumerate() {
        match b {
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(idx);
                }
            }
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expand_snippet_handles_nested_braces_inside_placeholder() {
        let expanded = expand_snippet("Authorization: ${0:Bearer {{token}}}", "", "\n");
        assert_eq!(expanded.text, "Authorization: Bearer {{token}}");
        let (start, len) = expanded.cursor_byte_span();
        assert_eq!(&expanded.text[start..start + len], "Bearer {{token}}");
    }

    fn apply_snippet_insertion(
        buffer: &mut crate::editor::EditorBuffer,
        cursor_char: usize,
        insertion: &SnippetInsertion,
    ) -> Selection {
        use crate::code_editor::{EditCtx, EditHistory, LineIndex};

        let plan = plan_snippet_insertion(buffer.text(), cursor_char, insertion);
        let mut line_index = LineIndex::from_text(buffer.text());
        let mut selection = Selection::collapsed(plan.range.start);
        let mut history = EditHistory::new();
        EditCtx::new(buffer, &mut line_index, &mut selection, &mut history)
            .replace_range_with_selection(plan.range, &plan.replacement, plan.selection, 0);
        assert_eq!(selection, plan.selection);
        assert_eq!(
            plan.start_char,
            buffer.text()[..selection.start()].chars().count()
        );
        selection
    }

    #[test]
    fn apply_snippet_insertion_preserves_crlf_on_save_and_selects_placeholder() {
        use crate::editor::EditorBuffer;
        use std::path::Path;

        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("users.http.js"),
            "beforeEach((req) => {\r\n  \r\n});\r\n",
        )
        .unwrap();
        let mut buf = EditorBuffer::load(dir.path(), Path::new("users.http.js")).unwrap();
        let cursor = "beforeEach((req) => {\n  ".chars().count();
        let sel = apply_snippet_insertion(
            &mut buf,
            cursor,
            &SnippetInsertion {
                template: "req.setHeader(\"${0:X-Id}\", crypto.uuid());".into(),
                top_level: false,
                label: "X-Id".into(),
            },
        );
        assert!(buf.is_dirty());
        assert!(
            buf.text()
                .contains("  req.setHeader(\"X-Id\", crypto.uuid());\n")
        );
        assert_eq!(&buf.text()[sel.range()], "X-Id");

        buf.save(dir.path()).unwrap();
        let saved = std::fs::read_to_string(dir.path().join("users.http.js")).unwrap();
        assert!(saved.contains("  req.setHeader(\"X-Id\", crypto.uuid());\r\n"));
    }

    #[test]
    fn apply_top_level_snippet_adds_clean_blank_line_separation() {
        use crate::editor::EditorBuffer;
        use std::path::Path;

        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("users.http.js"), "beforeEach(() => {});\n").unwrap();
        let mut buf = EditorBuffer::load(dir.path(), Path::new("users.http.js")).unwrap();
        let end_cursor = buf.text().chars().count();
        let _ = apply_snippet_insertion(
            &mut buf,
            end_cursor,
            &SnippetInsertion {
                template: "afterEach((res) => {\n  $0\n});".into(),
                top_level: true,
                label: "afterEach".into(),
            },
        );
        assert_eq!(
            buf.text(),
            "beforeEach(() => {});\n\nafterEach((res) => {\n  \n});\n"
        );
    }

    #[test]
    fn apply_snippet_handles_empty_file_utf8_cursor_and_mid_line_insertion() {
        use crate::editor::EditorBuffer;
        use std::path::Path;

        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("empty.http.js"), "").unwrap();
        let mut empty = EditorBuffer::load(dir.path(), Path::new("empty.http.js")).unwrap();
        let sel = apply_snippet_insertion(
            &mut empty,
            0,
            &SnippetInsertion {
                template: "// @timeout ${0:1500}".into(),
                top_level: true,
                label: "timeout".into(),
            },
        );
        assert_eq!(empty.text(), "// @timeout 1500\n");
        assert_eq!(&empty.text()[sel.range()], "1500");

        std::fs::write(dir.path().join("utf8.http.js"), "// 🚀 café\nconst x = ;\n").unwrap();
        let mut utf8 = EditorBuffer::load(dir.path(), Path::new("utf8.http.js")).unwrap();
        let cursor = "// 🚀 café\nconst x = ".chars().count();
        let sel = apply_snippet_insertion(
            &mut utf8,
            cursor,
            &SnippetInsertion {
                template: "vars.get(\"${0:token}\")".into(),
                top_level: false,
                label: "vars.get".into(),
            },
        );
        assert_eq!(utf8.text(), "// 🚀 café\nconst x = vars.get(\"token\");\n");
        assert_eq!(&utf8.text()[sel.range()], "token");
    }

    #[test]
    fn plan_snippet_insertion_normalizes_crlf_templates_without_offset_drift() {
        use crate::editor::EditorBuffer;

        let mut buf = EditorBuffer::from_str_for_test("a.http.js", "  ");
        let sel = apply_snippet_insertion(
            &mut buf,
            2,
            &SnippetInsertion {
                template: "foo();\r\nbar(\"${0:café}\");\rbaz();".into(),
                top_level: false,
                label: "crlf".into(),
            },
        );
        assert_eq!(buf.text(), "  foo();\n  bar(\"café\");\n  baz();");
        assert_eq!(&buf.text()[sel.range()], "café");
    }
}
