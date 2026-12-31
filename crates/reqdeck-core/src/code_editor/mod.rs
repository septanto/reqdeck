//! UI-agnostic text editing primitives for the retained code editor widget.
//!
//! All positions are UTF-8 byte offsets guaranteed to sit on `char` boundaries,
//! operating directly on [`crate::editor::EditorBuffer`] without `egui` dependencies.

pub mod brackets;
pub mod completion;
pub mod diagnostics;
pub mod folding;
pub mod history;
pub mod line_index;
pub mod ops;
pub mod selection;
pub mod snippet;

pub use brackets::find_matching_bracket;
pub use completion::{CompletionItem, CompletionKind, CompletionList};
pub use diagnostics::{
    Diagnostic, DiagnosticSeverity, LineMarker, collect_line_markers, collect_script_line_markers,
    count_marker_severities,
};
pub use folding::{
    CodeRow, FoldMap, FoldRegion, LineEditDelta, adjust_collapsed_lines_for_edit,
    caret_collapse_target, caret_expand_target, collapse_all_targets, compute_http_json_folds,
    enclosing_fold_at_line, partition_folds, visible_code_rows,
};
pub use history::{COALESCE_WINDOW_MS, EditEntry, EditHistory, EditKind};
pub use line_index::{
    LineIndex, byte_to_char_index, char_index_to_byte, clamp_to_char_boundary, next_char_boundary,
    prev_char_boundary,
};
pub use ops::{EditCtx, PairAction, PairPolicy};
pub use selection::Selection;
pub use snippet::{ExpandedSnippet, expand_snippet};
