//! Shared language-agnostic completion data types and fuzzy-ranking helpers
//! used by both the JS scripting and `.http` completion engines.

use fuzzy_matcher::{FuzzyMatcher, skim::SkimMatcherV2};
use std::ops::Range;

/// Visual/semantic category of a completion suggestion.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompletionKind {
    Function,
    Property,
    Snippet,
    RequestId,
    Variable,
    Header,
    Matcher,
    Directive,
    Keyword,
    Method,
    Value,
    FilePath,
}

impl CompletionKind {
    pub fn badge(self) -> &'static str {
        match self {
            Self::Function => "fn",
            Self::Property => "prop",
            Self::Snippet => "snip",
            Self::RequestId => "id",
            Self::Variable => "var",
            Self::Header => "hdr",
            Self::Matcher => "chk",
            Self::Directive => "dir",
            Self::Keyword => "kw",
            Self::Method => "meth",
            Self::Value => "val",
            Self::FilePath => "file",
        }
    }
}

/// A single ranked completion candidate.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompletionItem {
    pub label: String,
    pub kind: CompletionKind,
    pub detail: String,
    pub doc: String,
    pub insert_text: String,
    /// UTF-8 byte offset relative to `insert_text` start where the caret (or selection start) lands.
    pub cursor_byte_offset: usize,
    /// Optional UTF-8 byte length of an auto-selected placeholder starting at `cursor_byte_offset`.
    pub select_byte_len: usize,
}

/// Ranked completion results anchored to a byte replacement range in `source`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompletionList {
    pub replace_range: Range<usize>,
    pub items: Vec<CompletionItem>,
}

/// Compute a fuzzy match score for `candidate` against `prefix`, boosting exact and prefix matches.
pub fn match_score(matcher: &SkimMatcherV2, candidate: &str, prefix: &str) -> Option<i64> {
    if prefix.is_empty() {
        return Some(0);
    }
    let score = matcher.fuzzy_match(candidate, prefix)?;
    let lower_cand = candidate.to_ascii_lowercase();
    let lower_pref = prefix.to_ascii_lowercase();
    let bonus = if lower_cand == lower_pref {
        1_000
    } else if lower_cand.starts_with(&lower_pref) {
        500
    } else {
        0
    };
    Some(score + bonus)
}

/// Build a [`CompletionItem`] for a snippet template with indentation and `\n` endings.
pub fn snippet_completion_item(
    trigger: &str,
    label: &str,
    description: &str,
    body: &str,
    indent: &str,
) -> CompletionItem {
    let expanded = crate::code_editor::snippet::expand_snippet(body, indent, "\n");
    let (cursor_byte_offset, select_byte_len) = expanded.cursor_byte_span();
    CompletionItem {
        label: trigger.to_owned(),
        kind: CompletionKind::Snippet,
        detail: label.to_owned(),
        doc: description.to_owned(),
        insert_text: expanded.text,
        cursor_byte_offset,
        select_byte_len,
    }
}

/// Score a snippet against `prefix` (taking the best match across `trigger` and `label`)
/// and build its [`CompletionItem`] if matched.
pub fn score_snippet_completion(
    matcher: &SkimMatcherV2,
    prefix: &str,
    trigger: &str,
    label: &str,
    description: &str,
    body: &str,
    indent: &str,
) -> Option<(i64, CompletionItem)> {
    let trigger_score = match_score(matcher, trigger, prefix);
    let label_score = match_score(matcher, label, prefix);
    let score = trigger_score.into_iter().chain(label_score).max()?;
    Some((
        score,
        snippet_completion_item(trigger, label, description, body, indent),
    ))
}

/// Sort scored completion items by descending score (breaking ties alphabetically by label).
pub fn finish_list(
    replace_range: Range<usize>,
    mut scored: Vec<(i64, CompletionItem)>,
) -> Option<CompletionList> {
    if scored.is_empty() {
        return None;
    }
    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.label.cmp(&b.1.label)));
    let items = scored.into_iter().map(|(_, item)| item).collect();
    Some(CompletionList {
        replace_range,
        items,
    })
}
