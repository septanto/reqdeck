use super::leading_whitespace;
use crate::highlight::{TokenKind, js_spans, span_at_byte};
use std::ops::Range;

/// A hook body arranged for editing outside its script. Built from the hook as it was found, so
/// text the user doesn't touch is written back exactly as it was.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HookText {
    /// The code lines, without the indent they share.
    content: String,
    /// The same lines as written in the script.
    raw: String,
    /// Indent removed from `content`.
    indent: String,
    /// Text between the opening brace and the code.
    opening: String,
    /// Text between the code and the closing brace.
    closing: String,
    /// Both braces are on lines of their own.
    own_lines: bool,
    /// Indent of the line that opens the hook.
    line_indent: String,
    /// The hook was on one line, and the last edit moved its braces to their own lines.
    expanded: bool,
}

/// Where the content of a [`HookText`] is in its script.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HookPosition {
    /// 1-based script line of the first line of the content.
    pub first_line: usize,
    /// The line that opens the hook, such as `after(res) {`. `None` when code follows the
    /// brace on the same line, or the closing brace doesn't have its own line.
    pub header: Option<String>,
}

impl HookText {
    /// Arrange the hook body at byte range `body` of `source`.
    pub fn new(source: &str, body: &Range<usize>) -> Self {
        let text = &source[body.clone()];
        let line_indent = leading_whitespace(opening_line(source, body.start)).to_owned();
        let is_blank = |text: &str| text.trim().is_empty();
        let first_break = text.find('\n').filter(|&at| is_blank(&text[..at]));
        let last_break = text.rfind('\n').filter(|&at| is_blank(&text[at..]));
        let (own_lines, range) = match first_break.zip(last_break) {
            Some((first, last)) => (true, first + 1..last.max(first + 1)),
            None => {
                let start = text.len() - text.trim_start().len();
                (false, start..start + text.trim().len())
            }
        };
        let raw = &text[range.clone()];
        let indent = if own_lines { shared_indent(raw) } else { "" };
        let content: Vec<&str> = raw
            .split('\n')
            .map(|line| line.strip_prefix(indent).unwrap_or(""))
            .collect();
        Self {
            content: content.join("\n"),
            raw: raw.to_owned(),
            indent: indent.to_owned(),
            opening: text[..range.start].to_owned(),
            closing: text[range.end..].to_owned(),
            own_lines,
            line_indent,
            expanded: false,
        }
    }

    /// The hook at `body` if it is what editing an empty hook to `content` gives. This connects
    /// text typed before the hook existed to the hook created from it.
    pub fn created_from(source: &str, body: &Range<usize>, content: &str) -> Option<Self> {
        let mut text = Self::new(source, &(body.start..body.start));
        (text.edit(content) == source[body.clone()]).then_some(text)
    }

    pub fn content(&self) -> &str {
        &self.content
    }

    /// The hook body to write once its content was edited to `content`.
    pub fn edit(&mut self, content: &str) -> String {
        self.expanded = false;
        if content == self.content {
            return format!("{}{}{}", self.opening, self.raw, self.closing);
        }
        // A trailing comment would hide a closing brace on the same line. This also matches
        // `//` inside a string, where the line break does no harm.
        let hides_brace = content.rsplit('\n').next().unwrap_or("").contains("//");
        let break_line = format!("\n{}", self.line_indent);
        if self.own_lines {
            // The closing brace of an empty hook may directly follow the opening line break.
            let closing = match self.closing.starts_with('\n') {
                true => self.closing.clone(),
                false => format!("\n{}", self.closing),
            };
            return format!(
                "{}{}{closing}",
                self.opening,
                self.indented(content, &self.indent())
            );
        }
        let was_one_line = !self.content.contains('\n');
        self.expanded =
            was_one_line && (self.content.is_empty() || hides_brace || content.contains('\n'));
        if self.expanded {
            let indent = format!("{}{}", self.line_indent, self.indent_unit());
            return format!("\n{}{break_line}", self.indented(content, &indent));
        }
        let closing = if hides_brace {
            &break_line
        } else {
            &self.closing
        };
        format!("{}{content}{closing}", self.opening)
    }

    /// Where the content is, once the last edited body is in `source` from byte `body_start`.
    pub fn position(&self, source: &str, body_start: usize) -> HookPosition {
        let opening_breaks = match self.expanded {
            true => 1,
            false => self.opening.matches('\n').count(),
        };
        HookPosition {
            first_line: source[..body_start].matches('\n').count() + 1 + opening_breaks,
            header: (self.own_lines || self.expanded)
                .then(|| opening_line(source, body_start).trim().to_owned()),
        }
    }

    fn indent_unit(&self) -> &str {
        // Hooks are usually one level deep, so their own indent shows the style in use.
        if self.line_indent.is_empty() {
            "  "
        } else {
            &self.line_indent
        }
    }

    /// Indent for lines added to a hook whose braces are on their own lines.
    fn indent(&self) -> String {
        if self.raw.trim().is_empty() {
            format!("{}{}", self.line_indent, self.indent_unit())
        } else {
            self.indent.clone()
        }
    }

    /// Indent the lines of `content`. Untouched lines are kept as they were, and lines that
    /// start inside a string are left alone, because an indent would change the string.
    fn indented(&self, content: &str, indent: &str) -> String {
        let old: Vec<(&str, &str)> = self.content.split('\n').zip(self.raw.split('\n')).collect();
        let lines: Vec<&str> = content.split('\n').collect();
        // Moving a one-line hook to its own line changes the indent of its code too.
        let limit = if self.expanded {
            0
        } else {
            old.len().min(lines.len())
        };
        let head = (0..limit).take_while(|&i| old[i].0 == lines[i]).count();
        let tail = (1..=limit - head)
            .take_while(|&i| old[old.len() - i].0 == lines[lines.len() - i])
            .count();
        let spans = js_spans(content);
        let mut output = String::with_capacity(content.len() + lines.len() * indent.len());
        let mut start = 0;
        for (i, line) in lines.iter().enumerate() {
            if i > 0 {
                output.push('\n');
            }
            let in_string = span_at_byte(&spans, start).is_some_and(|(_, span)| {
                span.kind == TokenKind::String && span.range.start < start
            });
            if in_string {
                output.push_str(line);
            } else if i < head {
                output.push_str(old[i].1);
            } else if i >= lines.len() - tail {
                output.push_str(old[i + old.len() - lines.len()].1);
            } else if !line.is_empty() {
                output.push_str(indent);
                output.push_str(line);
            }
            start += line.len() + 1;
        }
        output
    }
}

/// The part of the line holding byte `at` that comes before it.
pub(super) fn opening_line(source: &str, at: usize) -> &str {
    &source[source[..at].rfind('\n').map_or(0, |line| line + 1)..at]
}

/// The leading whitespace shared by every non-blank line. Empty for code with a string that
/// spans lines, because the indent can be part of the string.
fn shared_indent(code: &str) -> &str {
    let spans_lines = js_spans(code)
        .iter()
        .any(|span| span.kind == TokenKind::String && code[span.range.clone()].contains('\n'));
    if spans_lines {
        return "";
    }
    code.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| &line[..line.len() - line.trim_start().len()])
        .reduce(|shared, indent| {
            let len = shared
                .bytes()
                .zip(indent.bytes())
                .take_while(|(a, b)| a == b)
                .count();
            // Indents can hold non-ASCII spaces that share only their first bytes.
            &shared[..crate::code_editor::clamp_to_char_boundary(shared, len)]
        })
        .unwrap_or("")
}
