//! Display-only pretty printing for XML and HTML response bodies.
//!
//! The printer only inserts or removes whitespace *between* tags; text, comments,
//! CDATA sections, processing instructions, doctypes, and the contents of HTML raw
//! text elements (`script`, `style`, `pre`, `textarea`) are copied verbatim. The
//! original response bytes always remain available through the raw view.
//!
//! XML must be well balanced; malformed XML returns `None` so the caller can fall
//! back to the raw view. HTML is handled leniently: void elements never nest,
//! unmatched end tags are kept as-is, and unclosed elements simply end.

use std::collections::{HashMap, HashSet};

/// Upper bound on input size; larger bodies are left raw.
pub const MAX_MARKUP_BYTES: usize = 8 * 1024 * 1024;
/// Upper bound on pretty-printed output size (matches JSON/YAML 32 MiB cap).
pub const MAX_MARKUP_PRETTY_BYTES: usize = 32 * 1024 * 1024;
/// Upper bound on nesting depth, guarding against pathological documents.
pub const MAX_MARKUP_DEPTH: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MarkupFlavor {
    Xml,
    Html,
}

/// A collapsible region: the element opens on `open_line` and closes on
/// `close_line`, both 0-based indexes into [`MarkupDocument::text`] lines.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MarkupFold {
    pub open_line: usize,
    pub close_line: usize,
}

/// One visible line of a foldable code document.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CodeRow {
    /// 0-based line index in the document text.
    pub line: usize,
    /// Fold opening on this line: `(close line, hidden line count)`.
    pub fold: Option<(usize, usize)>,
    /// Whether that fold is currently collapsed.
    pub collapsed: bool,
}

/// Flatten `line_count` lines into visible rows, hiding the interior of every
/// collapsed fold (including folds nested inside it).
pub fn visible_code_rows(
    folds: &HashMap<usize, usize>,
    line_count: usize,
    collapsed: &HashSet<usize>,
) -> Vec<CodeRow> {
    let mut rows = Vec::with_capacity(line_count);
    let mut line = 0usize;
    while line < line_count {
        let fold = folds
            .get(&line)
            .copied()
            .filter(|close| *close > line)
            .map(|close| (close, close - line));
        let is_collapsed = fold.is_some_and(|_| collapsed.contains(&line));
        rows.push(CodeRow {
            line,
            fold,
            collapsed: is_collapsed,
        });
        line = match (fold, is_collapsed) {
            (Some((close, _)), true) => close + 1,
            _ => line + 1,
        };
    }
    rows
}

/// Partition valid folds into `(top_level, nested)` in a single O(F log F) sweep.
pub fn partition_folds(folds: &HashMap<usize, usize>) -> (Vec<usize>, Vec<usize>) {
    let mut ranges: Vec<(usize, usize)> = folds
        .iter()
        .filter(|(open, close)| close > open)
        .map(|(open, close)| (*open, *close))
        .collect();
    ranges.sort_unstable();
    let mut top = Vec::new();
    let mut nested = Vec::new();
    let mut current_end: Option<usize> = None;
    for (open, close) in ranges {
        match current_end {
            Some(end) if open <= end => nested.push(open),
            _ => {
                top.push(open);
                current_end = Some(close);
            }
        }
    }
    (top, nested)
}

/// Precompute the fold map and "Collapse all" target lines for a markup document.
///
/// Targets nested folds when any exist, otherwise every fold, so top-level elements stay readable.
pub fn precompute_folds(document: &MarkupDocument) -> (HashMap<usize, usize>, Vec<usize>) {
    let folds: HashMap<usize, usize> = document
        .folds
        .iter()
        .map(|fold| (fold.open_line, fold.close_line))
        .collect();
    let (top, nested) = partition_folds(&folds);
    let targets = if nested.is_empty() { top } else { nested };
    (folds, targets)
}

/// Pretty-printed markup plus the fold regions of its multi-line elements.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarkupDocument {
    pub text: String,
    pub folds: Vec<MarkupFold>,
    pub element_count: usize,
    line_count: usize,
}

impl MarkupDocument {
    pub fn line_count(&self) -> usize {
        self.line_count
    }
}

#[derive(Debug)]
struct Element {
    name: String,
    open_tag: String,
    /// Verbatim end tag when the source closed this element explicitly.
    close_tag: Option<String>,
    /// Void or self-closing: no children and no end tag.
    leaf: bool,
    /// HTML `<pre>` and `<textarea>`: keep internal whitespace and newlines verbatim.
    preserve_whitespace: bool,
}

#[derive(Debug)]
enum NodeKind {
    Element(Element),
    Text(String),
    /// Comment, CDATA, processing instruction, or doctype, kept verbatim.
    Verbatim(String),
}

#[derive(Debug)]
struct Node {
    kind: NodeKind,
    children: Vec<usize>,
}

fn is_html_void(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}

fn is_self_closing_tag(body: &str, name_len: usize) -> bool {
    let trimmed = body.trim_end();
    let Some(before_slash) = trimmed.strip_suffix('/') else {
        return false;
    };
    if before_slash.len() == name_len
        || before_slash.ends_with(|ch: char| ch.is_whitespace() || ch == '"' || ch == '\'')
    {
        return true;
    }
    // Unquoted attribute values like `href=https://example.com/` end with `/` and are NOT self-closing.
    let last_token = before_slash
        .rsplit(|ch: char| ch.is_whitespace())
        .next()
        .unwrap_or("");
    !last_token.contains('=')
}

fn is_html_raw_text(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "script" | "style" | "pre" | "textarea"
    )
}

/// HTML elements whose end tag may be omitted when a sibling start tag follows.
fn html_implies_close(open_name: &str, new_name: &str) -> bool {
    let open = open_name.to_ascii_lowercase();
    let new = new_name.to_ascii_lowercase();
    match new.as_str() {
        "li" => open == "li",
        "dt" | "dd" => matches!(open.as_str(), "dt" | "dd"),
        "option" | "optgroup" => matches!(open.as_str(), "option" | "optgroup"),
        "tr" => matches!(open.as_str(), "tr" | "td" | "th"),
        "td" | "th" => matches!(open.as_str(), "td" | "th"),
        "p" => open == "p",
        _ => false,
    }
}

fn is_name_start(ch: char) -> bool {
    ch.is_alphabetic() || ch == '_' || ch == ':'
}

/// End offset (exclusive) of a tag body starting at `start`, honoring quoted
/// attribute values. `bytes[start]` is the first byte after `<`.
fn find_tag_end(source: &str, start: usize) -> Option<usize> {
    let bytes = source.as_bytes();
    let mut quote: Option<u8> = None;
    let mut i = start;
    while i < bytes.len() {
        let byte = bytes[i];
        match quote {
            Some(open) if byte == open => quote = None,
            Some(_) => {}
            None if byte == b'"' || byte == b'\'' => quote = Some(byte),
            None if byte == b'>' => return Some(i + 1),
            None => {}
        }
        i += 1;
    }
    None
}

/// End offset (exclusive) of a `<!…>` declaration, skipping a `[…]` internal subset.
fn find_declaration_end(source: &str, start: usize) -> Option<usize> {
    let bytes = source.as_bytes();
    let mut depth = 0usize;
    let mut quote: Option<u8> = None;
    let mut i = start;
    while i < bytes.len() {
        let byte = bytes[i];
        match quote {
            Some(open) if byte == open => quote = None,
            Some(_) => {}
            None if byte == b'"' || byte == b'\'' => quote = Some(byte),
            None if byte == b'[' => depth += 1,
            None if byte == b']' => depth = depth.saturating_sub(1),
            None if byte == b'>' && depth == 0 => return Some(i + 1),
            None => {}
        }
        i += 1;
    }
    None
}

/// Kind of a raw XML/HTML token produced by [`next_markup_token`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MarkupTokenKind {
    /// `<!-- ... -->`
    Comment,
    /// `<![CDATA[ ... ]]>`, with `body_end` marking the end of the CDATA body (before `]]>` or EOF).
    Cdata { body_end: usize },
    /// `<? ... ?>`
    ProcessingInstruction,
    /// `<! ... >` (DOCTYPE or other declaration, including `[...]` internal subsets).
    Declaration,
    /// Opening `<name ...>` or closing `</name>` tag.
    Tag { closing: bool },
    /// Plain text run (including any stray `<` that does not start a recognized markup construct).
    Text,
}

/// One scanned token in an XML/HTML document, shared by the pretty-printer and syntax highlighter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct MarkupToken {
    pub start: usize,
    pub end: usize,
    pub terminated: bool,
    pub kind: MarkupTokenKind,
}

/// Scan the next XML/HTML token starting at byte offset `start` (`start < source.len()`).
///
/// Always advances at least one UTF-8 character (`end > start`), setting `terminated = false`
/// when a delimited construct reaches EOF without its closing delimiter.
pub(crate) fn next_markup_token(source: &str, start: usize) -> MarkupToken {
    let len = source.len();
    let rest = &source[start..];

    if rest.starts_with("<!--") {
        let (end, terminated) = match source[start + 4..].find("-->") {
            Some(offset) => (start + 4 + offset + 3, true),
            None => (len, false),
        };
        return MarkupToken {
            start,
            end,
            terminated,
            kind: MarkupTokenKind::Comment,
        };
    }
    if rest.starts_with("<![CDATA[") {
        let open_end = start + 9;
        let (body_end, end, terminated) = match source[open_end..].find("]]>") {
            Some(offset) => (open_end + offset, open_end + offset + 3, true),
            None => (len, len, false),
        };
        return MarkupToken {
            start,
            end,
            terminated,
            kind: MarkupTokenKind::Cdata { body_end },
        };
    }
    if rest.starts_with("<?") {
        let (end, terminated) = match source[start + 2..].find("?>") {
            Some(offset) => (start + 2 + offset + 2, true),
            None => (len, false),
        };
        return MarkupToken {
            start,
            end,
            terminated,
            kind: MarkupTokenKind::ProcessingInstruction,
        };
    }
    if rest.starts_with("<!") {
        let (end, terminated) = match find_declaration_end(source, start + 2) {
            Some(end) => (end, true),
            None => (len, false),
        };
        return MarkupToken {
            start,
            end,
            terminated,
            kind: MarkupTokenKind::Declaration,
        };
    }
    if rest.starts_with("</") {
        let (end, terminated) = match find_tag_end(source, start + 2) {
            Some(end) => (end, true),
            None => (len, false),
        };
        return MarkupToken {
            start,
            end,
            terminated,
            kind: MarkupTokenKind::Tag { closing: true },
        };
    }
    if rest.starts_with('<') && rest[1..].chars().next().is_some_and(is_name_start) {
        let (end, terminated) = match find_tag_end(source, start + 1) {
            Some(end) => (end, true),
            None => (len, false),
        };
        return MarkupToken {
            start,
            end,
            terminated,
            kind: MarkupTokenKind::Tag { closing: false },
        };
    }
    let end = if rest.starts_with('<') {
        source[start + 1..]
            .find('<')
            .map_or(len, |offset| start + 1 + offset)
    } else {
        rest.find('<').map_or(len, |offset| start + offset)
    };
    MarkupToken {
        start,
        end,
        terminated: true,
        kind: MarkupTokenKind::Text,
    }
}

/// Start offset of the matching `</name…>` end tag for an HTML raw-text element,
/// requiring a tag-name boundary (`>`, `/`, or ASCII whitespace) without allocating
/// a lowercased copy of the remaining document.
pub(crate) fn find_raw_text_close(source: &str, name: &str, from: usize) -> Option<usize> {
    let bytes = source.as_bytes();
    let name_bytes = name.as_bytes();
    let mut i = from;
    while i + 2 + name_bytes.len() < bytes.len() {
        let rel = bytes[i..].iter().position(|&b| b == b'<')?;
        let pos = i + rel;
        let after_name = pos + 2 + name_bytes.len();
        if after_name < bytes.len()
            && bytes[pos + 1] == b'/'
            && bytes[pos + 2..after_name].eq_ignore_ascii_case(name_bytes)
            && (bytes[after_name].is_ascii_whitespace() || matches!(bytes[after_name], b'>' | b'/'))
        {
            return Some(pos);
        }
        i = pos + 1;
    }
    None
}

struct Parser<'a> {
    source: &'a str,
    flavor: MarkupFlavor,
    nodes: Vec<Node>,
    roots: Vec<usize>,
    /// Stack of open element node ids.
    open: Vec<usize>,
    element_count: usize,
}

impl<'a> Parser<'a> {
    fn new(source: &'a str, flavor: MarkupFlavor) -> Self {
        Self {
            source,
            flavor,
            nodes: Vec::new(),
            roots: Vec::new(),
            open: Vec::new(),
            element_count: 0,
        }
    }

    fn push(&mut self, kind: NodeKind) -> usize {
        let id = self.nodes.len();
        self.nodes.push(Node {
            kind,
            children: Vec::new(),
        });
        self.attach(id);
        id
    }

    fn push_child_of(&mut self, parent: usize, kind: NodeKind) -> usize {
        let id = self.nodes.len();
        self.nodes.push(Node {
            kind,
            children: Vec::new(),
        });
        self.nodes[parent].children.push(id);
        id
    }

    fn attach(&mut self, id: usize) {
        match self.open.last() {
            Some(&parent) => self.nodes[parent].children.push(id),
            None => self.roots.push(id),
        }
    }

    fn parse(mut self) -> Option<(Vec<Node>, Vec<usize>, usize)> {
        let source = self.source;
        let mut i = 0usize;
        while i < source.len() {
            let token = next_markup_token(source, i);
            let raw = &source[token.start..token.end];
            match token.kind {
                MarkupTokenKind::Comment
                | MarkupTokenKind::Cdata { .. }
                | MarkupTokenKind::ProcessingInstruction
                | MarkupTokenKind::Declaration => {
                    if !token.terminated {
                        return None;
                    }
                    self.push(NodeKind::Verbatim(raw.to_owned()));
                    i = token.end;
                }
                MarkupTokenKind::Tag { closing: true } => {
                    if !token.terminated {
                        return None;
                    }
                    let name = raw[2..raw.len() - 1].trim();
                    self.close_element(name, raw)?;
                    i = token.end;
                }
                MarkupTokenKind::Tag { closing: false } => {
                    if !token.terminated {
                        return None;
                    }
                    let end = token.end;
                    let body = &raw[1..raw.len() - 1];
                    let name_len = body
                        .find(|ch: char| ch.is_whitespace() || ch == '/')
                        .unwrap_or(body.len());
                    let name = &body[..name_len];
                    let self_closing = is_self_closing_tag(body, name_len);
                    let leaf =
                        self_closing || (self.flavor == MarkupFlavor::Html && is_html_void(name));
                    if !leaf && self.open.len() >= MAX_MARKUP_DEPTH {
                        return None;
                    }
                    if self.flavor == MarkupFlavor::Html && !leaf {
                        // `<li>a<li>b` closes the first `<li>` implicitly.
                        while let Some(&top) = self.open.last() {
                            let NodeKind::Element(element) = &self.nodes[top].kind else {
                                break;
                            };
                            if html_implies_close(&element.name, name) {
                                self.open.pop();
                            } else {
                                break;
                            }
                        }
                    }
                    let preserve_whitespace = self.flavor == MarkupFlavor::Html
                        && matches!(
                            name.to_ascii_lowercase().as_str(),
                            "pre" | "textarea" | "script" | "style"
                        );
                    let id = self.push(NodeKind::Element(Element {
                        name: name.to_owned(),
                        open_tag: raw.to_owned(),
                        close_tag: None,
                        leaf,
                        preserve_whitespace,
                    }));
                    self.element_count += 1;
                    if leaf {
                        i = end;
                        continue;
                    }
                    if self.flavor == MarkupFlavor::Html && is_html_raw_text(name) {
                        // Copy the raw text content verbatim up to the matching end tag.
                        match find_raw_text_close(source, name, end).and_then(|close_start| {
                            find_tag_end(source, close_start + 2)
                                .map(|close_end| (close_start, close_end))
                        }) {
                            Some((close_start, close_end)) => {
                                if close_start > end {
                                    self.push_child_of(
                                        id,
                                        NodeKind::Text(source[end..close_start].to_owned()),
                                    );
                                }
                                let close_raw = &source[close_start..close_end];
                                if let NodeKind::Element(element) = &mut self.nodes[id].kind {
                                    element.close_tag = Some(close_raw.to_owned());
                                }
                                i = close_end;
                            }
                            None => {
                                self.push_child_of(id, NodeKind::Text(source[end..].to_owned()));
                                i = source.len();
                            }
                        }
                        continue;
                    }
                    self.open.push(id);
                    i = end;
                }
                MarkupTokenKind::Text => {
                    self.push(NodeKind::Text(raw.to_owned()));
                    i = token.end;
                }
            }
        }
        if self.flavor == MarkupFlavor::Xml && !self.open.is_empty() {
            return None;
        }
        if self.element_count == 0 {
            return None;
        }
        Some((self.nodes, self.roots, self.element_count))
    }

    /// Close the innermost matching element, recording its verbatim end tag.
    fn close_element(&mut self, name: &str, raw: &str) -> Option<()> {
        let matches_name = |element: &Element| match self.flavor {
            MarkupFlavor::Xml => element.name == name,
            MarkupFlavor::Html => element.name.eq_ignore_ascii_case(name),
        };
        let position = self
            .open
            .iter()
            .rposition(|&id| match &self.nodes[id].kind {
                NodeKind::Element(element) => matches_name(element),
                _ => false,
            });
        match position {
            Some(position) => {
                if self.flavor == MarkupFlavor::Xml && position + 1 != self.open.len() {
                    // XML must nest strictly; anything else is malformed.
                    return None;
                }
                let id = self.open[position];
                if let NodeKind::Element(element) = &mut self.nodes[id].kind {
                    element.close_tag = Some(raw.to_owned());
                }
                // HTML: elements left open above the match end implicitly.
                self.open.truncate(position);
                Some(())
            }
            None if self.flavor == MarkupFlavor::Xml => None,
            None => {
                self.push(NodeKind::Verbatim(raw.to_owned()));
                Some(())
            }
        }
    }
}

fn is_block_child(node: &Node) -> bool {
    match &node.kind {
        NodeKind::Element(_) => true,
        NodeKind::Text(text) => !text.trim().is_empty(),
        NodeKind::Verbatim(_) => true,
    }
}

fn has_element_child(nodes: &[Node], children: &[usize]) -> bool {
    children
        .iter()
        .any(|&id| matches!(nodes[id].kind, NodeKind::Element(_)))
}

fn has_meaningful_text(nodes: &[Node], children: &[usize]) -> bool {
    children.iter().any(|&id| match &nodes[id].kind {
        NodeKind::Text(text) => !text.trim().is_empty(),
        NodeKind::Verbatim(_) | NodeKind::Element(_) => false,
    })
}

fn contains_newline(nodes: &[Node], children: &[usize]) -> bool {
    children.iter().any(|&id| match &nodes[id].kind {
        NodeKind::Element(element) => element.open_tag.contains('\n'),
        NodeKind::Text(text) => text.contains('\n'),
        NodeKind::Verbatim(text) => text.contains('\n'),
    })
}

/// Single-line rendering used for text-only and mixed-content elements.
fn render_compact(nodes: &[Node], id: usize, out: &mut String) {
    let node = &nodes[id];
    match &node.kind {
        NodeKind::Element(element) => {
            out.push_str(&element.open_tag);
            if !element.leaf {
                for &child in &node.children {
                    render_compact(nodes, child, out);
                }
                if let Some(close_tag) = &element.close_tag {
                    out.push_str(close_tag);
                }
            }
        }
        NodeKind::Text(text) => out.push_str(text),
        NodeKind::Verbatim(text) => out.push_str(text),
    }
}

struct Renderer<'a> {
    nodes: &'a [Node],
    lines: Vec<String>,
    folds: Vec<MarkupFold>,
    total_bytes: usize,
    max_bytes: usize,
    overflowed: bool,
}

impl Renderer<'_> {
    fn indent(depth: usize) -> String {
        "  ".repeat(depth)
    }

    fn push_line(&mut self, line: String) {
        if self.overflowed {
            return;
        }
        // Account for the line bytes plus the `\n` separator when joined.
        let added = line
            .len()
            .saturating_add(usize::from(!self.lines.is_empty()));
        let next_total = self.total_bytes.saturating_add(added);
        if next_total > self.max_bytes {
            self.overflowed = true;
            return;
        }
        self.total_bytes = next_total;
        self.lines.push(line);
    }

    /// Append one or more lines, splitting embedded `\n`s so `self.lines.len()`
    /// always matches the 0-based line index in [`MarkupDocument::text`].
    fn push_lines(&mut self, text: &str) {
        for part in text.split('\n') {
            self.push_line(part.trim_end_matches('\r').to_owned());
            if self.overflowed {
                return;
            }
        }
    }

    fn push_verbatim(&mut self, text: &str, depth: usize) {
        let mut lines = text.split('\n');
        if let Some(first) = lines.next() {
            let mut line = Self::indent(depth);
            line.push_str(first.trim_end_matches('\r'));
            self.push_line(line);
            if self.overflowed {
                return;
            }
        }
        for rest in lines {
            // Multi-line verbatim content keeps its own indentation.
            self.push_line(rest.trim_end_matches('\r').to_owned());
            if self.overflowed {
                return;
            }
        }
    }

    fn record_fold_since(&mut self, open_line: usize) {
        let close_line = self.lines.len().saturating_sub(1);
        if close_line > open_line {
            self.folds.push(MarkupFold {
                open_line,
                close_line,
            });
        }
    }

    fn render_block(&mut self, id: usize, depth: usize) {
        if self.overflowed {
            return;
        }
        let node = &self.nodes[id];
        match &node.kind {
            NodeKind::Element(element) => {
                let open_line = self.lines.len();
                if element.leaf {
                    self.push_lines(&format!("{}{}", Self::indent(depth), element.open_tag));
                    self.record_fold_since(open_line);
                    return;
                }
                if element.preserve_whitespace {
                    let mut line = Self::indent(depth);
                    line.push_str(&element.open_tag);
                    for &child in &node.children {
                        render_compact(self.nodes, child, &mut line);
                    }
                    if let Some(close_tag) = &element.close_tag {
                        line.push_str(close_tag);
                    }
                    self.push_lines(&line);
                    self.record_fold_since(open_line);
                    return;
                }
                let block_children: Vec<usize> = node
                    .children
                    .iter()
                    .copied()
                    .filter(|&child| is_block_child(&self.nodes[child]))
                    .collect();
                let mixed_content = has_element_child(self.nodes, &node.children)
                    && has_meaningful_text(self.nodes, &node.children);
                let inline = block_children.is_empty()
                    || (!has_element_child(self.nodes, &node.children)
                        && !contains_newline(self.nodes, &node.children))
                    || mixed_content;
                if inline {
                    let mut line = Self::indent(depth);
                    line.push_str(&element.open_tag);
                    let child_count = node.children.len();
                    for (idx, &child) in node.children.iter().enumerate() {
                        if let NodeKind::Text(text) = &self.nodes[child].kind
                            && text.trim().is_empty()
                        {
                            if text.contains('\n') {
                                // Drop structural indentation at boundaries or inside empty tags;
                                // collapse inter-tag line breaks in mixed content to a single space.
                                if mixed_content && idx > 0 && idx + 1 < child_count {
                                    line.push(' ');
                                }
                                continue;
                            }
                            line.push_str(text);
                            continue;
                        }
                        render_compact(self.nodes, child, &mut line);
                    }
                    if let Some(close_tag) = &element.close_tag {
                        line.push_str(close_tag);
                    }
                    self.push_lines(&line);
                    self.record_fold_since(open_line);
                    return;
                }
                self.push_lines(&format!("{}{}", Self::indent(depth), element.open_tag));
                for child in block_children {
                    self.render_block(child, depth + 1);
                }
                if let Some(close_tag) = &element.close_tag {
                    self.push_lines(&format!("{}{}", Self::indent(depth), close_tag));
                }
                self.record_fold_since(open_line);
            }
            NodeKind::Text(text) => self.push_verbatim(text.trim_end(), depth),
            NodeKind::Verbatim(text) => self.push_verbatim(text, depth),
        }
    }
}

/// Pretty print `source` for inspection.
///
/// Returns `None` when the input is too large, too deep, has no elements, or (for
/// [`MarkupFlavor::Xml`]) is not well balanced.
pub fn pretty_print(source: &str, flavor: MarkupFlavor) -> Option<MarkupDocument> {
    pretty_print_limited(source, flavor, MAX_MARKUP_PRETTY_BYTES)
}

fn pretty_print_limited(
    source: &str,
    flavor: MarkupFlavor,
    max_output_bytes: usize,
) -> Option<MarkupDocument> {
    if source.len() > MAX_MARKUP_BYTES {
        return None;
    }
    let text = crate::strip_utf8_bom(source);
    let (nodes, roots, element_count) = Parser::new(text, flavor).parse()?;
    let mut renderer = Renderer {
        nodes: &nodes,
        lines: Vec::new(),
        folds: Vec::new(),
        total_bytes: 0,
        max_bytes: max_output_bytes,
        overflowed: false,
    };
    for root in roots {
        match &nodes[root].kind {
            NodeKind::Text(root_text) if root_text.trim().is_empty() => {}
            _ => renderer.render_block(root, 0),
        }
        if renderer.overflowed {
            return None;
        }
    }
    if renderer.overflowed || renderer.lines.is_empty() {
        return None;
    }
    let line_count = renderer.lines.len();
    let mut folds = renderer.folds;
    folds.sort_by_key(|fold| (fold.open_line, fold.close_line));
    Some(MarkupDocument {
        text: renderer.lines.join("\n"),
        folds,
        element_count,
        line_count,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn xml(source: &str) -> MarkupDocument {
        pretty_print(source, MarkupFlavor::Xml).expect("valid xml")
    }

    fn html(source: &str) -> MarkupDocument {
        pretty_print(source, MarkupFlavor::Html).expect("parseable html")
    }

    #[test]
    fn indents_nested_elements_and_records_fold_regions() {
        let doc =
            xml("<root><user id=\"1\"><name>Ada</name><tags><tag>a</tag></tags></user></root>");
        assert_eq!(
            doc.text,
            concat!(
                "<root>\n",
                "  <user id=\"1\">\n",
                "    <name>Ada</name>\n",
                "    <tags>\n",
                "      <tag>a</tag>\n",
                "    </tags>\n",
                "  </user>\n",
                "</root>"
            )
        );
        assert_eq!(doc.element_count, 5);
        assert_eq!(doc.line_count(), 8);
        assert_eq!(
            doc.folds,
            vec![
                MarkupFold {
                    open_line: 0,
                    close_line: 7
                },
                MarkupFold {
                    open_line: 1,
                    close_line: 6
                },
                MarkupFold {
                    open_line: 3,
                    close_line: 5
                },
            ]
        );
    }

    #[test]
    fn keeps_declarations_comments_cdata_and_attributes_verbatim() {
        let doc = xml(concat!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>",
            "<!-- note -->",
            "<root attr=\"a > b\">",
            "<![CDATA[  <raw> & text  ]]>",
            "<empty/>",
            "</root>"
        ));
        assert_eq!(
            doc.text,
            concat!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n",
                "<!-- note -->\n",
                "<root attr=\"a > b\">\n",
                "  <![CDATA[  <raw> & text  ]]>\n",
                "  <empty/>\n",
                "</root>"
            )
        );
        assert_eq!(doc.folds.len(), 1);
    }

    #[test]
    fn text_only_elements_stay_inline_and_whitespace_between_tags_is_normalized() {
        let doc = xml("<a>\n  <b>  hello  </b>\n  <c>world</c>\n</a>");
        assert_eq!(doc.text, "<a>\n  <b>  hello  </b>\n  <c>world</c>\n</a>");
        assert_eq!(doc.folds.len(), 1);
    }

    #[test]
    fn mixed_content_stays_on_one_line_to_preserve_inline_spacing() {
        let doc = xml("<p>Hello <b>bold</b> world</p>");
        assert_eq!(doc.text, "<p>Hello <b>bold</b> world</p>");
        assert!(doc.folds.is_empty());

        let nested = xml("<root><p>a <i>b</i> c</p><p>d</p></root>");
        assert_eq!(
            nested.text,
            "<root>\n  <p>a <i>b</i> c</p>\n  <p>d</p>\n</root>"
        );

        // Spaces between inline sibling tags and inside inline-space elements are preserved.
        let sibling_space = html("<p>Hello <b>bold</b> <i>italic</i></p>");
        assert_eq!(sibling_space.text, "<p>Hello <b>bold</b> <i>italic</i></p>");
        let space_only = html("<span> </span>");
        assert_eq!(space_only.text, "<span> </span>");
        // Formatting-only newlines inside an empty container still collapse cleanly.
        let empty_indented = xml("<a>\n  </a>");
        assert_eq!(empty_indented.text, "<a></a>");
        // Stray '<' characters that do not open a tag are preserved verbatim.
        let stray_lt = html("<p>a < 5 and b <= c</p>");
        assert_eq!(stray_lt.text, "<p>a < 5 and b <= c</p>");
        let trailing_lt = html("<p>x <");
        assert_eq!(trailing_lt.text, "<p>x <");
    }

    #[test]
    fn rejects_malformed_xml_but_accepts_lenient_html() {
        assert!(pretty_print("<root><child></root>", MarkupFlavor::Xml).is_none());
        assert!(pretty_print("<root>", MarkupFlavor::Xml).is_none());
        assert!(pretty_print("</root>", MarkupFlavor::Xml).is_none());
        assert!(pretty_print("just text", MarkupFlavor::Xml).is_none());
        assert!(pretty_print("", MarkupFlavor::Xml).is_none());
        assert!(pretty_print("<root><a></root>", MarkupFlavor::Html).is_some());
    }

    #[test]
    fn html_void_elements_unclosed_tags_and_raw_text_are_handled() {
        let doc = html(concat!(
            "<!DOCTYPE html>",
            "<html><head><meta charset=\"utf-8\"><title>T</title></head>",
            "<body><p>one<br>two</p><ul><li>a<li>b</ul>",
            "<script>if (a < b) { x(); }</script></body></html>"
        ));
        assert_eq!(
            doc.text,
            concat!(
                "<!DOCTYPE html>\n",
                "<html>\n",
                "  <head>\n",
                "    <meta charset=\"utf-8\">\n",
                "    <title>T</title>\n",
                "  </head>\n",
                "  <body>\n",
                "    <p>one<br>two</p>\n",
                "    <ul>\n",
                "      <li>a\n",
                "      <li>b\n",
                "    </ul>\n",
                "    <script>if (a < b) { x(); }</script>\n",
                "  </body>\n",
                "</html>"
            )
        );
        // Unmatched end tags are preserved instead of discarded.
        let stray = html("<div>text</span></div>");
        assert_eq!(stray.text, "<div>text</span></div>");
        let stray_block = html("<div><b>x</b></div></span>");
        assert_eq!(stray_block.text, "<div>\n  <b>x</b>\n</div>\n</span>");
    }

    #[test]
    fn html_tag_matching_is_case_insensitive_and_script_content_is_verbatim() {
        // End tags are copied verbatim, so the source casing is preserved.
        let doc = html("<DIV><SCRIPT>const a = \"</div>\";</SCRIPT></div>");
        assert_eq!(
            doc.text,
            "<DIV>\n  <SCRIPT>const a = \"</div>\";</SCRIPT>\n</div>"
        );
        let unterminated = html("<pre>keep <b>this");
        assert_eq!(unterminated.text, "<pre>keep <b>this");
    }

    #[test]
    fn guards_against_oversized_and_pathologically_deep_documents() {
        let deep = format!(
            "{}<a/>{}",
            "<a>".repeat(MAX_MARKUP_DEPTH + 2),
            "</a>".repeat(MAX_MARKUP_DEPTH + 2)
        );
        assert!(pretty_print(&deep, MarkupFlavor::Xml).is_none());
        let huge = format!("<a>{}</a>", "x".repeat(MAX_MARKUP_BYTES));
        assert!(pretty_print(&huge, MarkupFlavor::Xml).is_none());
    }

    #[test]
    fn multiline_verbatim_content_keeps_its_own_lines() {
        let doc = xml("<root><!-- first\nsecond --><child/></root>");
        assert_eq!(
            doc.text,
            "<root>\n  <!-- first\nsecond -->\n  <child/>\n</root>"
        );
    }

    #[test]
    fn multiline_open_tags_and_mixed_content_keep_fold_lines_aligned() {
        let doc = xml(concat!(
            "<root>",
            "<item\n  id=\"1\"><name>Ada</name></item>",
            "<note>Hello\n  <b>world</b></note>",
            "<tail><x>1</x></tail>",
            "</root>"
        ));
        let lines: Vec<&str> = doc.text.lines().collect();
        assert_eq!(lines[0], "<root>");
        assert_eq!(lines[1], "  <item");
        assert_eq!(lines[2], "  id=\"1\">");
        assert_eq!(lines[3], "    <name>Ada</name>");
        assert_eq!(lines[4], "  </item>");
        assert_eq!(lines[5], "  <note>Hello");
        assert_eq!(lines[6], "  <b>world</b></note>");
        assert_eq!(lines[7], "  <tail>");
        assert_eq!(lines[8], "    <x>1</x>");
        assert_eq!(lines[9], "  </tail>");
        assert_eq!(lines[10], "</root>");
        assert_eq!(
            doc.folds,
            vec![
                MarkupFold {
                    open_line: 0,
                    close_line: 10
                },
                MarkupFold {
                    open_line: 1,
                    close_line: 4
                },
                MarkupFold {
                    open_line: 5,
                    close_line: 6
                },
                MarkupFold {
                    open_line: 7,
                    close_line: 9
                },
            ]
        );
    }

    #[test]
    fn html_raw_text_requires_matching_end_tag_boundary_and_preserves_pre_whitespace() {
        let doc =
            html("<div><pre>line 1\n  </prefix>  </pre><script>\"</scripture>\"</script></div>");
        assert_eq!(
            doc.text,
            "<div>\n  <pre>line 1\n  </prefix>  </pre>\n  <script>\"</scripture>\"</script>\n</div>"
        );
        assert_eq!(
            doc.folds,
            vec![
                MarkupFold {
                    open_line: 0,
                    close_line: 4
                },
                MarkupFold {
                    open_line: 1,
                    close_line: 2
                },
            ]
        );
    }

    #[test]
    fn comment_and_pi_delimiters_skip_opening_prefix_and_lenient_html_keeps_unterminated_raw_close()
    {
        let comment = next_markup_token("<!-->hello-->", 0);
        assert_eq!(comment.end, "<!-->hello-->".len());
        assert!(comment.terminated);

        let unterminated_comment = next_markup_token("<!-->", 0);
        assert_eq!(unterminated_comment.end, 5);
        assert!(!unterminated_comment.terminated);

        let pi = next_markup_token("<?>hello?>", 0);
        assert_eq!(pi.end, "<?>hello?>".len());
        assert!(pi.terminated);

        let unterminated_pi = next_markup_token("<?>", 0);
        assert_eq!(unterminated_pi.end, 3);
        assert!(!unterminated_pi.terminated);

        let doc = html("<div><script>foo</script  ");
        assert!(doc.text.contains("<div>"));
        assert!(doc.text.contains("foo</script  "));

        let small = "<r><a/></r>";
        assert!(pretty_print_limited(small, MarkupFlavor::Xml, 10).is_none());
    }
}
