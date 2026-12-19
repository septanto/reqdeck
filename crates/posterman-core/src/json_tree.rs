use serde_json::Value;
use std::collections::HashSet;
use std::fmt::Write as _;
use std::sync::OnceLock;

/// Zero-allocation ASCII case-insensitive substring check matching
/// `haystack.to_ascii_lowercase().contains(&needle.to_ascii_lowercase())`.
pub fn contains_ascii_case_insensitive(haystack: &str, needle: &str) -> bool {
    let needle_bytes = needle.as_bytes();
    if needle_bytes.is_empty() {
        return true;
    }
    let haystack_bytes = haystack.as_bytes();
    if needle_bytes.len() > haystack_bytes.len() {
        return false;
    }
    let first = needle_bytes[0].to_ascii_lowercase();
    let last_start = haystack_bytes.len() - needle_bytes.len();
    let mut i = 0;
    while i <= last_start {
        if haystack_bytes[i].to_ascii_lowercase() == first
            && haystack_bytes[i..i + needle_bytes.len()].eq_ignore_ascii_case(needle_bytes)
        {
            return true;
        }
        i += 1;
    }
    false
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JsonNodeKind {
    Object { children: Vec<usize> },
    Array { children: Vec<usize> },
    String(String),
    Number(String),
    Bool(bool),
    Null,
}

#[derive(Clone, Debug)]
pub struct JsonNode {
    pub id: usize,
    pub parent: Option<usize>,
    pub key: Option<String>,
    pub index_in_parent: Option<usize>,
    pub depth: usize,
    pub has_trailing_comma: bool,
    pub open_line: usize,
    pub close_line: usize,
    pub kind: JsonNodeKind,
    quoted_key_cache: OnceLock<String>,
    scalar_display_cache: OnceLock<String>,
}

impl JsonNode {
    pub fn is_foldable(&self) -> bool {
        match &self.kind {
            JsonNodeKind::Object { children } | JsonNodeKind::Array { children } => {
                !children.is_empty()
            }
            _ => false,
        }
    }

    pub fn is_object(&self) -> bool {
        matches!(self.kind, JsonNodeKind::Object { .. })
    }

    fn child_count(&self) -> usize {
        match &self.kind {
            JsonNodeKind::Object { children } | JsonNodeKind::Array { children } => children.len(),
            _ => 0,
        }
    }

    pub fn collapsed_summary(&self) -> Option<String> {
        match &self.kind {
            JsonNodeKind::Object { children } if !children.is_empty() => {
                let n = children.len();
                Some(if n == 1 {
                    "1 key".to_owned()
                } else {
                    format!("{n} keys")
                })
            }
            JsonNodeKind::Array { children } if !children.is_empty() => {
                let n = children.len();
                Some(if n == 1 {
                    "1 item".to_owned()
                } else {
                    format!("{n} items")
                })
            }
            _ => None,
        }
    }

    /// JSON-encoded literal for scalar values or empty containers.
    pub fn scalar_display(&self) -> Option<&str> {
        match &self.kind {
            JsonNodeKind::String(s) => Some(
                self.scalar_display_cache
                    .get_or_init(|| serde_json::to_string(s).unwrap_or_default())
                    .as_str(),
            ),
            JsonNodeKind::Number(n) => Some(n.as_str()),
            JsonNodeKind::Bool(b) => Some(if *b { "true" } else { "false" }),
            JsonNodeKind::Null => Some("null"),
            JsonNodeKind::Object { children } if children.is_empty() => Some("{}"),
            JsonNodeKind::Array { children } if children.is_empty() => Some("[]"),
            _ => None,
        }
    }

    /// JSON-encoded object key including surrounding quotes (e.g. `"id"`).
    pub fn quoted_key(&self) -> Option<&str> {
        self.key.as_deref().map(|k| {
            self.quoted_key_cache
                .get_or_init(|| serde_json::to_string(k).unwrap_or_default())
                .as_str()
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JsonRowKind {
    ContainerOpen { collapsed: bool },
    ContainerClose,
    Leaf,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JsonRow {
    pub node_id: usize,
    pub line_number: usize,
    pub depth: usize,
    pub kind: JsonRowKind,
    pub matched: bool,
}

#[derive(Clone, Debug)]
pub struct JsonTree {
    nodes: Vec<JsonNode>,
    total_lines: usize,
    foldable_ids: Vec<usize>,
    has_nested_foldables: bool,
}

impl JsonTree {
    /// Parse valid JSON text into a foldable node arena preserving key order
    /// and arbitrary-precision numbers.
    pub fn parse(text: &str) -> Option<Self> {
        let value: Value = serde_json::from_str(text).ok()?;
        Some(Self::from_value(value))
    }

    /// Build a foldable node arena from an already-parsed owned [`serde_json::Value`],
    /// moving keys and strings directly without re-parsing or cloning.
    pub fn from_value(value: Value) -> Self {
        let mut builder = TreeBuilder {
            nodes: Vec::new(),
            foldable_ids: Vec::new(),
            next_line: 1,
        };
        builder.build_node(value, NodeSlot::root());
        let total_lines = builder.next_line.saturating_sub(1).max(1);
        let has_nested_foldables = builder
            .foldable_ids
            .iter()
            .any(|&id| builder.nodes[id].depth > 0);
        Self {
            nodes: builder.nodes,
            total_lines,
            foldable_ids: builder.foldable_ids,
            has_nested_foldables,
        }
    }

    /// Approximate heap footprint of this tree in bytes, used by bounded response caches.
    pub fn approx_bytes(&self) -> usize {
        let mut bytes = self.nodes.len() * std::mem::size_of::<JsonNode>()
            + self.foldable_ids.len() * std::mem::size_of::<usize>();
        for node in &self.nodes {
            bytes += node.key.as_ref().map_or(0, String::len);
            bytes += node.quoted_key_cache.get().map_or(0, String::len);
            bytes += node.scalar_display_cache.get().map_or(0, String::len);
            bytes += match &node.kind {
                JsonNodeKind::Object { children } | JsonNodeKind::Array { children } => {
                    children.len() * std::mem::size_of::<usize>()
                }
                JsonNodeKind::String(s) | JsonNodeKind::Number(s) => s.len(),
                JsonNodeKind::Bool(_) | JsonNodeKind::Null => 0,
            };
        }
        bytes
    }

    pub fn total_lines(&self) -> usize {
        self.total_lines
    }

    pub fn node(&self, id: usize) -> Option<&JsonNode> {
        self.nodes.get(id)
    }

    pub fn has_foldable_nodes(&self) -> bool {
        !self.foldable_ids.is_empty()
    }

    pub fn foldable_ids(&self) -> &[usize] {
        &self.foldable_ids
    }

    /// Nodes targeted by the toolbar "Collapse all" action:
    /// collapses nested containers (depth >= 1) so top-level keys stay visible,
    /// or collapses root when only root is foldable.
    pub fn collapse_all_targets(&self) -> Vec<usize> {
        if self.has_nested_foldables {
            self.foldable_ids
                .iter()
                .copied()
                .filter(|&id| self.nodes[id].depth > 0)
                .collect()
        } else {
            self.foldable_ids.clone()
        }
    }

    /// Whether "Collapse all" would fold at least one currently expanded target.
    pub fn can_collapse_all(&self, collapsed: &HashSet<usize>) -> bool {
        if self.has_nested_foldables {
            self.foldable_ids
                .iter()
                .any(|&id| self.nodes[id].depth > 0 && !collapsed.contains(&id))
        } else {
            self.foldable_ids.iter().any(|id| !collapsed.contains(id))
        }
    }

    /// All foldable descendants strictly inside `node_id`.
    pub fn foldable_descendants(&self, node_id: usize) -> Vec<usize> {
        let mut out = Vec::new();
        if let Some(node) = self.nodes.get(node_id) {
            self.collect_foldable_children(node, &mut out);
        }
        out
    }

    fn collect_foldable_children(&self, node: &JsonNode, out: &mut Vec<usize>) {
        let children = match &node.kind {
            JsonNodeKind::Object { children } | JsonNodeKind::Array { children } => children,
            _ => return,
        };
        for &child_id in children {
            let child = &self.nodes[child_id];
            if child.is_foldable() {
                out.push(child_id);
                self.collect_foldable_children(child, out);
            }
        }
    }

    /// Build the flat list of visible rows given the set of collapsed node IDs
    /// and an optional case-insensitive filter query.
    pub fn visible_rows(&self, collapsed: &HashSet<usize>, filter: &str) -> Vec<JsonRow> {
        if self.nodes.is_empty() {
            return Vec::new();
        }
        let query = filter.trim();
        let mut rows = Vec::new();
        if query.is_empty() {
            self.emit_unfiltered(0, collapsed, &mut rows);
            return rows;
        }

        let mut self_matched = vec![false; self.nodes.len()];
        let mut subtree_matched = vec![false; self.nodes.len()];
        self.mark_matches(0, query, &mut self_matched, &mut subtree_matched);
        if !subtree_matched[0] {
            return rows;
        }
        self.emit_filtered(
            0,
            collapsed,
            false,
            &self_matched,
            &subtree_matched,
            &mut rows,
        );
        rows
    }

    fn emit_unfiltered(&self, id: usize, collapsed: &HashSet<usize>, out: &mut Vec<JsonRow>) {
        let node = &self.nodes[id];
        match &node.kind {
            JsonNodeKind::Object { children } | JsonNodeKind::Array { children }
                if !children.is_empty() =>
            {
                let is_collapsed = collapsed.contains(&id);
                out.push(JsonRow {
                    node_id: id,
                    line_number: node.open_line,
                    depth: node.depth,
                    kind: JsonRowKind::ContainerOpen {
                        collapsed: is_collapsed,
                    },
                    matched: false,
                });
                if !is_collapsed {
                    for &child_id in children {
                        self.emit_unfiltered(child_id, collapsed, out);
                    }
                    out.push(JsonRow {
                        node_id: id,
                        line_number: node.close_line,
                        depth: node.depth,
                        kind: JsonRowKind::ContainerClose,
                        matched: false,
                    });
                }
            }
            _ => {
                out.push(JsonRow {
                    node_id: id,
                    line_number: node.open_line,
                    depth: node.depth,
                    kind: JsonRowKind::Leaf,
                    matched: false,
                });
            }
        }
    }

    fn mark_matches(
        &self,
        id: usize,
        query: &str,
        self_matched: &mut [bool],
        subtree_matched: &mut [bool],
    ) -> bool {
        let node = &self.nodes[id];
        let mut direct = node
            .key
            .as_deref()
            .is_some_and(|key| contains_ascii_case_insensitive(key, query));
        if !direct {
            direct = match &node.kind {
                JsonNodeKind::String(s) => contains_ascii_case_insensitive(s, query),
                JsonNodeKind::Number(n) => contains_ascii_case_insensitive(n, query),
                JsonNodeKind::Bool(b) => {
                    let lit = if *b { "true" } else { "false" };
                    contains_ascii_case_insensitive(lit, query)
                }
                JsonNodeKind::Null => contains_ascii_case_insensitive("null", query),
                JsonNodeKind::Object { .. } | JsonNodeKind::Array { .. } => false,
            };
        }
        self_matched[id] = direct;

        let mut any_child = false;
        if let JsonNodeKind::Object { children } | JsonNodeKind::Array { children } = &node.kind {
            for &child_id in children {
                if self.mark_matches(child_id, query, self_matched, subtree_matched) {
                    any_child = true;
                }
            }
        }
        let any = direct || any_child;
        subtree_matched[id] = any;
        any
    }

    fn emit_filtered(
        &self,
        id: usize,
        collapsed: &HashSet<usize>,
        ancestor_matched: bool,
        self_matched: &[bool],
        subtree_matched: &[bool],
        out: &mut Vec<JsonRow>,
    ) {
        if !ancestor_matched && !subtree_matched[id] {
            return;
        }
        let node = &self.nodes[id];
        let matched = self_matched[id];
        match &node.kind {
            JsonNodeKind::Object { children } | JsonNodeKind::Array { children }
                if !children.is_empty() =>
            {
                let has_matching_descendant = children.iter().any(|&c| subtree_matched[c]);
                // Auto-expand containers that lead to a matching descendant so results
                // are immediately visible (just like Explorer's filter tree).
                let is_collapsed = !has_matching_descendant && collapsed.contains(&id);
                out.push(JsonRow {
                    node_id: id,
                    line_number: node.open_line,
                    depth: node.depth,
                    kind: JsonRowKind::ContainerOpen {
                        collapsed: is_collapsed,
                    },
                    matched,
                });
                if !is_collapsed {
                    let pass_ancestor = ancestor_matched || matched;
                    for &child_id in children {
                        self.emit_filtered(
                            child_id,
                            collapsed,
                            pass_ancestor,
                            self_matched,
                            subtree_matched,
                            out,
                        );
                    }
                    out.push(JsonRow {
                        node_id: id,
                        line_number: node.close_line,
                        depth: node.depth,
                        kind: JsonRowKind::ContainerClose,
                        matched: false,
                    });
                }
            }
            _ => {
                out.push(JsonRow {
                    node_id: id,
                    line_number: node.open_line,
                    depth: node.depth,
                    kind: JsonRowKind::Leaf,
                    matched,
                });
            }
        }
    }

    /// Format the JSONPath for `node_id` compatible with `response_ref::ResponseRef`
    /// (e.g. `$.users[0].name` or `$["content-type"]`).
    pub fn json_path(&self, node_id: usize) -> String {
        let mut chain = Vec::new();
        let mut cursor = Some(node_id);
        while let Some(id) = cursor {
            let Some(node) = self.nodes.get(id) else {
                break;
            };
            chain.push(node);
            cursor = node.parent;
        }
        chain.reverse();

        let mut path = String::from("$");
        for node in chain.into_iter().skip(1) {
            if let Some(key) = &node.key {
                if is_bare_json_path_key(key) {
                    path.push('.');
                    path.push_str(key);
                } else {
                    path.push_str("[\"");
                    for ch in key.chars() {
                        match ch {
                            '\\' => path.push_str("\\\\"),
                            '"' => path.push_str("\\\""),
                            '\n' => path.push_str("\\n"),
                            '\r' => path.push_str("\\r"),
                            '\t' => path.push_str("\\t"),
                            other => path.push(other),
                        }
                    }
                    path.push_str("\"]");
                }
            } else if let Some(index) = node.index_in_parent {
                let _ = write!(path, "[{index}]");
            }
        }
        path
    }

    /// Format a JavaScript property access expression rooted at `base` (e.g. `"res.json()"`),
    /// producing `res.json().users[0].access_token` or `res.json()["content-type"]`.
    pub fn js_property_access(&self, base: &str, node_id: usize) -> String {
        let mut chain = Vec::new();
        let mut cursor = Some(node_id);
        while let Some(id) = cursor {
            let Some(node) = self.nodes.get(id) else {
                break;
            };
            chain.push(node);
            cursor = node.parent;
        }
        chain.reverse();

        let mut expr = String::from(base);
        for node in chain.into_iter().skip(1) {
            if let Some(key) = &node.key {
                if is_js_dot_identifier(key) {
                    expr.push('.');
                    expr.push_str(key);
                } else {
                    let quoted =
                        serde_json::to_string(key).unwrap_or_else(|_| format!("\"{key}\""));
                    let _ = write!(expr, "[{quoted}]");
                }
            } else if let Some(index) = node.index_in_parent {
                let _ = write!(expr, "[{index}]");
            }
        }
        expr
    }

    /// Format a Posterman JS `expect(...)` assertion for `node_id`.
    pub fn format_js_expect(&self, node_id: usize) -> String {
        let Some(node) = self.nodes.get(node_id) else {
            return String::new();
        };
        let access = self.js_property_access("res.json()", node_id);
        match &node.kind {
            JsonNodeKind::String(s) => {
                let lit = serde_json::to_string(s).unwrap_or_else(|_| format!("\"{s}\""));
                format!("expect({access}).toBe({lit});")
            }
            JsonNodeKind::Number(n) => format!("expect({access}).toBe({n});"),
            JsonNodeKind::Bool(b) => {
                let lit = if *b { "true" } else { "false" };
                format!("expect({access}).toBe({lit});")
            }
            JsonNodeKind::Null => format!("expect({access}).toBe(null);"),
            JsonNodeKind::Array { children } => {
                format!("expect({access}).toHaveLength({});", children.len())
            }
            JsonNodeKind::Object { .. } => format!("expect({access}).toBeType(\"object\");"),
        }
    }

    /// Format a Posterman JS `vars.set(...)` statement capturing `node_id`.
    pub fn format_js_vars_set(&self, node_id: usize) -> String {
        let Some(node) = self.nodes.get(node_id) else {
            return String::new();
        };
        let access = self.js_property_access("res.json()", node_id);
        let var_name = self
            .suggested_var_name(node)
            .unwrap_or_else(|| "value".to_owned());
        let name_lit =
            serde_json::to_string(&var_name).unwrap_or_else(|_| format!("\"{var_name}\""));
        format!("vars.set({name_lit}, {access});")
    }

    fn suggested_var_name(&self, node: &JsonNode) -> Option<String> {
        if let Some(key) = node.key.as_deref() {
            let clean = sanitize_var_name(key);
            if !clean.is_empty() {
                return Some(clean);
            }
        }
        // For array items without a direct object key (e.g. `$.tokens[0]`), walk up to the
        // nearest keyed ancestor and append the intervening index(es) -> `tokens_0`.
        let mut indices = Vec::new();
        let mut cursor = Some(node);
        while let Some(cur) = cursor {
            if let Some(key) = cur.key.as_deref() {
                let base = sanitize_var_name(key);
                if !base.is_empty() {
                    let mut name = base;
                    for idx in indices.into_iter().rev() {
                        let _ = write!(name, "_{idx}");
                    }
                    return Some(name);
                }
            } else if let Some(index) = cur.index_in_parent {
                indices.push(index);
            }
            cursor = cur.parent.and_then(|pid| self.nodes.get(pid));
        }
        None
    }

    /// Copy-friendly value for `node_id`: unquoted string for JSON strings,
    /// literal for numbers/booleans/null, and pretty-printed JSON for containers.
    pub fn copy_value(&self, node_id: usize) -> String {
        let Some(node) = self.nodes.get(node_id) else {
            return String::new();
        };
        match &node.kind {
            JsonNodeKind::String(s) => s.clone(),
            JsonNodeKind::Number(n) => n.clone(),
            JsonNodeKind::Bool(b) => if *b { "true" } else { "false" }.to_owned(),
            JsonNodeKind::Null => "null".to_owned(),
            JsonNodeKind::Object { .. } | JsonNodeKind::Array { .. } => self.copy_json(node_id),
        }
    }

    /// Pretty-printed JSON representation of the subtree rooted at `node_id`.
    pub fn copy_json(&self, node_id: usize) -> String {
        let mut out = String::new();
        self.write_pretty_node(node_id, 0, &mut out);
        out
    }

    fn write_pretty_node(&self, id: usize, indent: usize, out: &mut String) {
        let Some(node) = self.nodes.get(id) else {
            return;
        };
        match &node.kind {
            JsonNodeKind::Object { children } => {
                if children.is_empty() {
                    out.push_str("{}");
                    return;
                }
                out.push_str("{\n");
                for (idx, &child_id) in children.iter().enumerate() {
                    let child = &self.nodes[child_id];
                    for _ in 0..((indent + 1) * 2) {
                        out.push(' ');
                    }
                    if let Some(quoted) = child.quoted_key() {
                        out.push_str(quoted);
                        out.push_str(": ");
                    }
                    self.write_pretty_node(child_id, indent + 1, out);
                    if idx + 1 < children.len() {
                        out.push(',');
                    }
                    out.push('\n');
                }
                for _ in 0..(indent * 2) {
                    out.push(' ');
                }
                out.push('}');
            }
            JsonNodeKind::Array { children } => {
                if children.is_empty() {
                    out.push_str("[]");
                    return;
                }
                out.push_str("[\n");
                for (idx, &child_id) in children.iter().enumerate() {
                    for _ in 0..((indent + 1) * 2) {
                        out.push(' ');
                    }
                    self.write_pretty_node(child_id, indent + 1, out);
                    if idx + 1 < children.len() {
                        out.push(',');
                    }
                    out.push('\n');
                }
                for _ in 0..(indent * 2) {
                    out.push(' ');
                }
                out.push(']');
            }
            _ => {
                if let Some(lit) = node.scalar_display() {
                    out.push_str(lit);
                }
            }
        }
    }

    /// Zero-allocation fast ASCII character length for a row when its rendered text
    /// contains only plain printable ASCII (no JSON escapes or multi-byte UTF-8).
    /// Returns `None` if full display formatting / shaping is needed.
    pub fn row_fast_ascii_len(&self, row: &JsonRow) -> Option<usize> {
        let node = self.nodes.get(row.node_id)?;
        let comma = usize::from(node.has_trailing_comma);
        match row.kind {
            JsonRowKind::ContainerClose => Some(1 + comma),
            JsonRowKind::ContainerOpen { collapsed } => {
                let key_len = match node.key.as_deref() {
                    Some(key) if is_plain_json_ascii(key) => key.len() + 4, // `"key": `
                    Some(_) => return None,
                    None => 0,
                };
                if collapsed {
                    // `{ … N keys },` (approx <= key_len + 20)
                    let count = node.child_count();
                    let digits = count.checked_ilog10().map_or(1, |d| d as usize + 1);
                    Some(key_len + digits + 14 + comma)
                } else {
                    Some(key_len + 1)
                }
            }
            JsonRowKind::Leaf => {
                let key_len = match node.key.as_deref() {
                    Some(key) if is_plain_json_ascii(key) => key.len() + 4,
                    Some(_) => return None,
                    None => 0,
                };
                let val_len = match &node.kind {
                    JsonNodeKind::String(s) if is_plain_json_ascii(s) => s.len() + 2,
                    JsonNodeKind::String(_) => return None,
                    JsonNodeKind::Number(n) => n.len(),
                    JsonNodeKind::Bool(b) => {
                        if *b {
                            4
                        } else {
                            5
                        }
                    }
                    JsonNodeKind::Null => 4,
                    JsonNodeKind::Object { .. } | JsonNodeKind::Array { .. } => 2,
                };
                Some(key_len + val_len + comma)
            }
        }
    }

    /// Plain text representation of a single row (without leading indentation)
    /// used for width estimation and accessible labels.
    pub fn row_display_text(&self, row: &JsonRow) -> String {
        let Some(node) = self.nodes.get(row.node_id) else {
            return String::new();
        };
        let mut out = String::new();
        match row.kind {
            JsonRowKind::ContainerClose => {
                out.push(if node.is_object() { '}' } else { ']' });
                if node.has_trailing_comma {
                    out.push(',');
                }
            }
            JsonRowKind::ContainerOpen { collapsed } => {
                if let Some(key) = node.quoted_key() {
                    out.push_str(key);
                    out.push_str(": ");
                }
                if collapsed {
                    let (open, close) = if node.is_object() {
                        ('{', '}')
                    } else {
                        ('[', ']')
                    };
                    let summary = node.collapsed_summary().unwrap_or_default();
                    let _ = write!(out, "{open} … {summary} {close}");
                    if node.has_trailing_comma {
                        out.push(',');
                    }
                } else {
                    out.push(if node.is_object() { '{' } else { '[' });
                }
            }
            JsonRowKind::Leaf => {
                if let Some(key) = node.quoted_key() {
                    out.push_str(key);
                    out.push_str(": ");
                }
                if let Some(val) = node.scalar_display() {
                    out.push_str(val);
                }
                if node.has_trailing_comma {
                    out.push(',');
                }
            }
        }
        out
    }
}

fn is_plain_json_ascii(s: &str) -> bool {
    s.bytes()
        .all(|b| (0x20..0x7f).contains(&b) && b != b'"' && b != b'\\')
}

struct NodeSlot {
    parent: Option<usize>,
    key: Option<String>,
    index_in_parent: Option<usize>,
    depth: usize,
    has_trailing_comma: bool,
}

impl NodeSlot {
    fn root() -> Self {
        Self {
            parent: None,
            key: None,
            index_in_parent: None,
            depth: 0,
            has_trailing_comma: false,
        }
    }
}

struct TreeBuilder {
    nodes: Vec<JsonNode>,
    foldable_ids: Vec<usize>,
    next_line: usize,
}

impl TreeBuilder {
    fn push_node(&mut self, slot: NodeSlot, open_line: usize, kind: JsonNodeKind) -> usize {
        let id = self.nodes.len();
        self.nodes.push(JsonNode {
            id,
            parent: slot.parent,
            key: slot.key,
            index_in_parent: slot.index_in_parent,
            depth: slot.depth,
            has_trailing_comma: slot.has_trailing_comma,
            open_line,
            close_line: open_line,
            kind,
            quoted_key_cache: OnceLock::new(),
            scalar_display_cache: OnceLock::new(),
        });
        id
    }

    fn build_node(&mut self, value: Value, slot: NodeSlot) -> usize {
        let open_line = self.next_line;
        self.next_line += 1;
        let depth = slot.depth;

        match value {
            Value::Object(map) => {
                let id = self.push_node(
                    slot,
                    open_line,
                    JsonNodeKind::Object {
                        children: Vec::new(),
                    },
                );
                if !map.is_empty() {
                    self.foldable_ids.push(id);
                    let len = map.len();
                    let mut child_ids = Vec::with_capacity(len);
                    for (idx, (child_key, child_val)) in map.into_iter().enumerate() {
                        let child_id = self.build_node(
                            child_val,
                            NodeSlot {
                                parent: Some(id),
                                key: Some(child_key),
                                index_in_parent: None,
                                depth: depth + 1,
                                has_trailing_comma: idx + 1 < len,
                            },
                        );
                        child_ids.push(child_id);
                    }
                    let close_line = self.next_line;
                    self.next_line += 1;
                    self.nodes[id].close_line = close_line;
                    self.nodes[id].kind = JsonNodeKind::Object {
                        children: child_ids,
                    };
                }
                id
            }
            Value::Array(items) => {
                let id = self.push_node(
                    slot,
                    open_line,
                    JsonNodeKind::Array {
                        children: Vec::new(),
                    },
                );
                if !items.is_empty() {
                    self.foldable_ids.push(id);
                    let len = items.len();
                    let mut child_ids = Vec::with_capacity(len);
                    for (idx, child_val) in items.into_iter().enumerate() {
                        let child_id = self.build_node(
                            child_val,
                            NodeSlot {
                                parent: Some(id),
                                key: None,
                                index_in_parent: Some(idx),
                                depth: depth + 1,
                                has_trailing_comma: idx + 1 < len,
                            },
                        );
                        child_ids.push(child_id);
                    }
                    let close_line = self.next_line;
                    self.next_line += 1;
                    self.nodes[id].close_line = close_line;
                    self.nodes[id].kind = JsonNodeKind::Array {
                        children: child_ids,
                    };
                }
                id
            }
            Value::String(s) => self.push_node(slot, open_line, JsonNodeKind::String(s)),
            Value::Number(n) => {
                self.push_node(slot, open_line, JsonNodeKind::Number(n.to_string()))
            }
            Value::Bool(b) => self.push_node(slot, open_line, JsonNodeKind::Bool(b)),
            Value::Null => self.push_node(slot, open_line, JsonNodeKind::Null),
        }
    }
}

/// Character position within a rendered [`JsonRow`] list, used for text extraction.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct JsonTextCursor {
    pub row_idx: usize,
    pub char_offset: usize,
}

fn close_token(is_object: bool, trailing_comma: bool) -> &'static str {
    match (is_object, trailing_comma) {
        (true, true) => "},",
        (true, false) => "}",
        (false, true) => "],",
        (false, false) => "]",
    }
}

fn slice_chars(s: &str, start_char: usize, end_char: usize) -> &str {
    if start_char >= end_char {
        return "";
    }
    let mut start_byte = s.len();
    let mut end_byte = s.len();
    for (ci, (bi, _)) in s.char_indices().enumerate() {
        if ci == start_char {
            start_byte = bi;
        }
        if ci == end_char {
            end_byte = bi;
            break;
        }
    }
    if start_byte >= end_byte {
        ""
    } else {
        &s[start_byte..end_byte]
    }
}

/// Find the `[start, end)` character range of the identifier/word (or single punctuation char)
/// at `char_offset` within `text`.
pub fn word_range_at(text: &str, char_offset: usize) -> (usize, usize) {
    let chars: Vec<char> = text.chars().collect();
    if chars.is_empty() {
        return (0, 0);
    }
    let idx = char_offset.min(chars.len().saturating_sub(1));
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    if is_word(chars[idx]) {
        let mut start = idx;
        while start > 0 && is_word(chars[start - 1]) {
            start -= 1;
        }
        let mut end = idx + 1;
        while end < chars.len() && is_word(chars[end]) {
            end += 1;
        }
        (start, end)
    } else {
        (idx, (idx + 1).min(chars.len()))
    }
}

impl JsonTree {
    fn row_text_for_copy(&self, row: &JsonRow) -> String {
        if matches!(row.kind, JsonRowKind::ContainerOpen { collapsed: true })
            && let Some(node) = self.node(row.node_id)
        {
            let mut out = String::new();
            if let Some(key) = node.quoted_key() {
                out.push_str(key);
                out.push_str(": ");
            }
            out.push(if node.is_object() { '{' } else { '[' });
            out.push(' ');
            out.push_str(close_token(node.is_object(), node.has_trailing_comma));
            return out;
        }
        self.row_display_text(row)
    }

    /// Extract plain text between `start` and `end` across `rows`, preserving indentation
    /// for multi-line selections.
    pub fn extract_text_range(
        &self,
        rows: &[JsonRow],
        start: JsonTextCursor,
        end: JsonTextCursor,
    ) -> String {
        if start.row_idx >= rows.len() || start > end {
            return String::new();
        }
        let end_row = end.row_idx.min(rows.len() - 1);
        if start.row_idx == end_row {
            let text = self.row_text_for_copy(&rows[start.row_idx]);
            return slice_chars(&text, start.char_offset, end.char_offset).to_owned();
        }

        let mut out = String::new();
        for (i, row) in rows[start.row_idx..=end_row].iter().enumerate() {
            let row_idx = start.row_idx + i;
            let text = self.row_text_for_copy(row);
            let char_len = text.chars().count();
            if i > 0 {
                out.push('\n');
            }
            if row_idx == start.row_idx {
                if start.char_offset == 0 {
                    for _ in 0..row.depth {
                        out.push_str("  ");
                    }
                }
                out.push_str(slice_chars(&text, start.char_offset, char_len));
            } else if row_idx == end_row {
                let slice = slice_chars(&text, 0, end.char_offset);
                if !slice.is_empty() {
                    for _ in 0..row.depth {
                        out.push_str("  ");
                    }
                    out.push_str(slice);
                }
            } else {
                for _ in 0..row.depth {
                    out.push_str("  ");
                }
                out.push_str(&text);
            }
        }
        out
    }
}

fn is_bare_json_path_key(key: &str) -> bool {
    !key.is_empty()
        && !key.bytes().any(|b| {
            matches!(b, b'.' | b'[' | b']' | b'"' | b'\'' | b'{' | b'}') || b.is_ascii_whitespace()
        })
}

fn is_js_dot_identifier(key: &str) -> bool {
    let mut chars = key.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || matches!(first, '_' | '$'))
        && chars.all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '$'))
}

fn sanitize_var_name(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            out.push(ch);
        } else if !out.ends_with('_') {
            out.push('_');
        }
    }
    let trimmed = out.trim_matches('_');
    if trimmed.is_empty() {
        return String::new();
    }
    if trimmed.as_bytes()[0].is_ascii_digit() {
        format!("_{trimmed}")
    } else {
        trimmed.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::response_ref::ResponseRef;

    #[test]
    fn parses_order_precision_line_numbers_and_folding() {
        let json = r#"{
  "z": 9007199254740993123456789,
  "user": {
    "name": "Ada",
    "active": true
  },
  "tags": [
    "admin",
    "ops"
  ],
  "empty_obj": {},
  "empty_arr": [],
  "note": null
}"#;
        let tree = JsonTree::parse(json).expect("valid json");
        assert_eq!(tree.total_lines(), 14);
        assert!(tree.has_foldable_nodes());
        // Foldable: root (0), "user" (2), "tags" (5)
        assert_eq!(tree.foldable_ids().len(), 3);

        let empty_collapsed = HashSet::new();
        let all_rows = tree.visible_rows(&empty_collapsed, "");
        assert_eq!(all_rows.len(), 14);
        assert_eq!(tree.row_display_text(&all_rows[0]), "{");
        assert_eq!(
            tree.row_display_text(&all_rows[1]),
            "\"z\": 9007199254740993123456789,"
        );
        assert_eq!(tree.row_display_text(&all_rows[2]), "\"user\": {");
        assert_eq!(tree.row_display_text(&all_rows[5]), "},");
        assert_eq!(tree.row_display_text(&all_rows[10]), "\"empty_obj\": {},");
        assert_eq!(tree.row_display_text(&all_rows[11]), "\"empty_arr\": [],");
        assert_eq!(tree.row_display_text(&all_rows[12]), "\"note\": null");
        assert_eq!(tree.row_display_text(&all_rows[13]), "}");

        // Collapse "user" (node id of row 2) -> removes its 2 children + close line (3 rows)
        let user_id = all_rows[2].node_id;
        let collapsed = HashSet::from([user_id]);
        let folded_rows = tree.visible_rows(&collapsed, "");
        assert_eq!(folded_rows.len(), 11);
        assert_eq!(
            tree.row_display_text(&folded_rows[2]),
            "\"user\": { … 2 keys },"
        );
        // Line numbers stay anchored to original pretty JSON lines!
        assert_eq!(folded_rows[2].line_number, 3);
        assert_eq!(folded_rows[3].line_number, 7);

        // Collapse all targets nested containers while keeping root open
        let targets = tree.collapse_all_targets();
        assert_eq!(targets.len(), 2);
        assert!(!targets.contains(&0));
        let collapsed_all: HashSet<usize> = targets.into_iter().collect();
        assert!(!tree.can_collapse_all(&collapsed_all));
        let rows_after_collapse_all = tree.visible_rows(&collapsed_all, "");
        assert_eq!(rows_after_collapse_all.len(), 8);
        assert_eq!(
            tree.row_display_text(&rows_after_collapse_all[3]),
            "\"tags\": [ … 2 items ],"
        );
    }

    #[test]
    fn flat_object_collapses_root_on_collapse_all() {
        let tree = JsonTree::parse(r#"{"hello":"world"}"#).unwrap();
        assert_eq!(tree.collapse_all_targets(), vec![0]);
        let collapsed = HashSet::from([0]);
        assert!(!tree.can_collapse_all(&collapsed));
        let rows = tree.visible_rows(&collapsed, "");
        assert_eq!(rows.len(), 1);
        assert_eq!(tree.row_display_text(&rows[0]), "{ … 1 key }");
    }

    #[test]
    fn filter_auto_expands_matching_branches_and_hides_unrelated_siblings() {
        let json = r#"{
  "meta": { "version": 1 },
  "users": [
    { "id": 1, "name": "Ada" },
    { "id": 2, "name": "Grace" }
  ]
}"#;
        let tree = JsonTree::parse(json).unwrap();
        let all_collapsed: HashSet<usize> = tree.foldable_ids().iter().copied().collect();

        // Filter for "grace" even when everything is collapsed:
        // must auto-expand root -> users -> [1] -> name: "Grace", hiding meta and Ada.
        let rows = tree.visible_rows(&all_collapsed, "grace");
        let texts: Vec<String> = rows.iter().map(|r| tree.row_display_text(r)).collect();
        assert!(texts.iter().any(|t| t.contains("\"Grace\"")));
        assert!(!texts.iter().any(|t| t.contains("\"Ada\"")));
        assert!(!texts.iter().any(|t| t.contains("\"meta\"")));
        assert!(rows.iter().any(|r| r.matched));

        // Non-matching query returns empty rows.
        assert!(tree.visible_rows(&all_collapsed, "nonexistent").is_empty());
    }

    #[test]
    fn json_paths_are_valid_response_ref_selectors_and_copy_value_works() {
        let json = r#"{
  "users": [
    { "access_token": "tok-123", "weird.key": 42 }
  ]
}"#;
        let tree = JsonTree::parse(json).unwrap();
        let rows = tree.visible_rows(&HashSet::new(), "");

        let token_row = rows
            .iter()
            .find(|r| tree.row_display_text(r).contains("access_token"))
            .unwrap();
        let token_path = tree.json_path(token_row.node_id);
        assert_eq!(token_path, "$.users[0].access_token");
        assert_eq!(tree.copy_value(token_row.node_id), "tok-123");
        // Verify compatibility with ResponseRef parser!
        let parsed = ResponseRef::parse(&format!("login.response.body.{token_path}"))
            .unwrap()
            .unwrap();
        assert_eq!(parsed.request_id, "login");

        let weird_row = rows
            .iter()
            .find(|r| tree.row_display_text(r).contains("weird.key"))
            .unwrap();
        let weird_path = tree.json_path(weird_row.node_id);
        assert_eq!(weird_path, "$.users[0][\"weird.key\"]");
        assert_eq!(tree.copy_value(weird_row.node_id), "42");
        assert!(
            ResponseRef::parse(&format!("login.response.body.{weird_path}"))
                .unwrap()
                .is_some()
        );

        let users_row = rows
            .iter()
            .find(|r| tree.row_display_text(r) == "\"users\": [")
            .unwrap();
        let copied_users = tree.copy_value(users_row.node_id);
        assert!(copied_users.starts_with("[\n  {\n"));
        assert!(copied_users.contains("\"access_token\": \"tok-123\""));
    }

    #[test]
    fn zero_alloc_ascii_case_insensitive_contains_and_cached_displays() {
        assert!(contains_ascii_case_insensitive("Hello World", ""));
        assert!(contains_ascii_case_insensitive("Hello World", "world"));
        assert!(contains_ascii_case_insensitive("Hello World", "HELLO"));
        assert!(!contains_ascii_case_insensitive("Hi", "Hello"));
        assert!(contains_ascii_case_insensitive("café-API", "api"));
        assert!(contains_ascii_case_insensitive("接口/用户", "用户"));

        let tree = JsonTree::parse(r#"{"plain":"abc","escaped":"a\"b"}"#).unwrap();
        let rows = tree.visible_rows(&HashSet::new(), "");
        let plain_node = tree.node(rows[1].node_id).unwrap();
        assert_eq!(plain_node.quoted_key(), Some("\"plain\""));
        assert_eq!(plain_node.scalar_display(), Some("\"abc\""));
        assert_eq!(tree.row_fast_ascii_len(&rows[1]), Some(15));
        // Escaped strings fall back to None on fast ASCII length check.
        assert_eq!(tree.row_fast_ascii_len(&rows[2]), None);
    }

    #[test]
    fn json_path_quotes_keys_containing_braces() {
        let json = r#"{ "a{b}": 1, "{id}": "ok", "end}": true }"#;
        let tree = JsonTree::parse(json).unwrap();
        let rows = tree.visible_rows(&HashSet::new(), "");

        for (key, expected_path) in [
            ("a{b}", r#"$["a{b}"]"#),
            ("{id}", r#"$["{id}"]"#),
            ("end}", r#"$["end}"]"#),
        ] {
            let row = rows
                .iter()
                .find(|r| tree.row_display_text(r).contains(key))
                .unwrap();
            let path = tree.json_path(row.node_id);
            assert_eq!(path, expected_path);
            assert!(
                ResponseRef::parse(&format!("req.response.body.{path}"))
                    .unwrap()
                    .is_some()
            );
        }
    }

    #[test]
    fn formats_js_property_access_expect_and_vars_set() {
        let json = r#"{
            "data": {
                "users": [
                    { "access-token": "tok\"1", "count": 3, "active": true, "extra": null }
                ]
            }
        }"#;
        let tree = JsonTree::parse(json).unwrap();
        let rows = tree.visible_rows(&HashSet::new(), "");
        let find_id = |needle: &str| {
            rows.iter()
                .find(|r| tree.row_display_text(r).contains(needle))
                .unwrap()
                .node_id
        };

        let token_id = find_id("access-token");
        assert_eq!(
            tree.js_property_access("res.json()", token_id),
            r#"res.json().data.users[0]["access-token"]"#
        );
        assert_eq!(
            tree.format_js_expect(token_id),
            r#"expect(res.json().data.users[0]["access-token"]).toBe("tok\"1");"#
        );
        assert_eq!(
            tree.format_js_vars_set(token_id),
            r#"vars.set("access_token", res.json().data.users[0]["access-token"]);"#
        );

        let count_id = find_id("\"count\"");
        assert_eq!(
            tree.format_js_expect(count_id),
            "expect(res.json().data.users[0].count).toBe(3);"
        );

        let active_id = find_id("\"active\"");
        assert_eq!(
            tree.format_js_expect(active_id),
            "expect(res.json().data.users[0].active).toBe(true);"
        );

        let extra_id = find_id("\"extra\"");
        assert_eq!(
            tree.format_js_expect(extra_id),
            "expect(res.json().data.users[0].extra).toBe(null);"
        );

        let users_id = find_id("\"users\"");
        assert_eq!(
            tree.format_js_expect(users_id),
            "expect(res.json().data.users).toHaveLength(1);"
        );

        let data_id = find_id("\"data\"");
        assert_eq!(
            tree.format_js_expect(data_id),
            r#"expect(res.json().data).toBeType("object");"#
        );

        let arr_tree = JsonTree::parse(r#"{"tokens":["t0","t1"]}"#).unwrap();
        let arr_rows = arr_tree.visible_rows(&HashSet::new(), "");
        let t1_id = arr_rows
            .iter()
            .find(|r| arr_tree.row_display_text(r).contains("\"t1\""))
            .unwrap()
            .node_id;
        assert_eq!(
            arr_tree.format_js_vars_set(t1_id),
            r#"vars.set("tokens_1", res.json().tokens[1]);"#
        );
    }
}
