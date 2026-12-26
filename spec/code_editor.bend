import Base

# Formal model of ReqDeck's code editor invariants:
# - Selection invariants (crates/reqdeck-core/src/code_editor/selection.rs)
# - EditHistory undo/redo round-trip, redo invalidation, bounded stack, and
#   stale-history defensive guard (crates/reqdeck-core/src/code_editor/history.rs)
# - Single-placeholder snippet expansion bounds ($0 and ${0:default})
#   (crates/reqdeck-core/src/code_editor/snippet.rs)

# --- 1. Selection -----------------------------------------------------------

type Selection is Data:
  Sel{anchor: Nat, head: Nat}

def sel_start(s: Selection) -> Nat:
  match s:
    case Sel{a, h}:
      Nat.min(a, h)

def sel_end(s: Selection) -> Nat:
  match s:
    case Sel{a, h}:
      Nat.max(a, h)

def sel_is_empty(s: Selection) -> Bool:
  match s:
    case Sel{a, h}:
      Nat.is_eq(a, h)

def sel_anchor(s: Selection) -> Nat:
  match s:
    case Sel{a, _}:
      a

def sel_move_to(s: Selection, +pos: Nat, extend: Bool) -> Selection:
  match s extend:
    case Sel{a, _} True{}:
      Sel{a, pos}
    case Sel{_, _} False{}:
      Sel{pos, pos}

# --- 2. EditHistory (undo/redo, bounds, stale-history guard) ----------------

type EditEntry is Data:
  Entry{
    pre_text: Nat,
    post_text: Nat,
    before_sel: Selection,
    after_sel: Selection
  }

# Undo stack is newest-first (head = latest edit, tail = oldest edits).
type EditHistory is Data:
  Hist{
    undo_stack: List<&2, EditEntry>,
    redo_stack: List<&2, EditEntry>,
    max_entries: Nat
  }

def take_entries(cap: Nat, xs: List<&2, EditEntry>) -> List<&2, EditEntry>:
  match cap xs:
    case 0n _:
      Nil{}
    case _ Nil{}:
      Nil{}
    case 1n+p h <> t:
      h <> take_entries(p, t)

def entry_len(xs: List<&2, EditEntry>) -> Nat:
  match xs:
    case Nil{}:
      0n
    case _ <> t:
      1n+entry_len(t)

# Mirrors `EditHistory::record`: clears redo stack, pushes new entry, enforces cap.
def record_edit(h: EditHistory, entry: EditEntry) -> EditHistory:
  match h:
    case Hist{undo, _, +cap}:
      Hist{take_entries(cap, entry <> undo), Nil{}, cap}

type HistoryStepResult is Data:
  StepApplied{text: Nat, sel: Selection, history: EditHistory}
  StepNoOp{text: Nat, history: EditHistory}

def undo_check(
  valid: Bool,
  buf_text: Nat,
  +pre_text: Nat,
  post_text: Nat,
  +before_sel: Selection,
  after_sel: Selection,
  rest_undo: List<&2, EditEntry>,
  redo: List<&2, EditEntry>,
  cap: Nat
) -> HistoryStepResult:
  match valid:
    case True{}:
      StepApplied{
        pre_text,
        before_sel,
        Hist{rest_undo, Entry{pre_text, post_text, before_sel, after_sel} <> redo, cap}
      }
    case False{}:
      # Defensive clear on external mutation: buffer text untouched, history cleared.
      StepNoOp{buf_text, Hist{Nil{}, Nil{}, cap}}

# Mirrors `EditHistory::undo`.
def hist_undo(h: EditHistory, +buf_text: Nat) -> HistoryStepResult:
  match h:
    case Hist{Nil{}, redo, cap}:
      StepNoOp{buf_text, Hist{Nil{}, redo, cap}}
    case Hist{Entry{+pre, +post, +bsel, +asel} <> rest, redo, cap}:
      undo_check(
        Nat.is_eq(buf_text, post),
        buf_text,
        pre,
        post,
        bsel,
        asel,
        rest,
        redo,
        cap
      )

def redo_check(
  valid: Bool,
  buf_text: Nat,
  pre_text: Nat,
  +post_text: Nat,
  before_sel: Selection,
  +after_sel: Selection,
  undo: List<&2, EditEntry>,
  rest_redo: List<&2, EditEntry>,
  cap: Nat
) -> HistoryStepResult:
  match valid:
    case True{}:
      StepApplied{
        post_text,
        after_sel,
        Hist{Entry{pre_text, post_text, before_sel, after_sel} <> undo, rest_redo, cap}
      }
    case False{}:
      StepNoOp{buf_text, Hist{Nil{}, Nil{}, cap}}

# Mirrors `EditHistory::redo`.
def hist_redo(h: EditHistory, +buf_text: Nat) -> HistoryStepResult:
  match h:
    case Hist{undo, Nil{}, cap}:
      StepNoOp{buf_text, Hist{undo, Nil{}, cap}}
    case Hist{undo, Entry{+pre, +post, +bsel, +asel} <> rest, cap}:
      redo_check(
        Nat.is_eq(buf_text, pre),
        buf_text,
        pre,
        post,
        bsel,
        asel,
        undo,
        rest,
        cap
      )

def step_text(res: HistoryStepResult) -> Nat:
  match res:
    case StepApplied{t, _, _}:
      t
    case StepNoOp{t, _}:
      t

def step_history(res: HistoryStepResult) -> EditHistory:
  match res:
    case StepApplied{_, _, h}:
      h
    case StepNoOp{_, h}:
      h

def hist_redo_stack(h: EditHistory) -> List<&2, EditEntry>:
  match h:
    case Hist{_, redo, _}:
      redo

def hist_undo_stack(h: EditHistory) -> List<&2, EditEntry>:
  match h:
    case Hist{undo, _, _}:
      undo

# --- 3. Snippet expansion bounds ($0 and ${0:default}) ----------------------

type SnippetToken is Data:
  TextRun{len: Nat}
  CaretMarker{}
  PlaceholderMarker{len: Nat}

type ExpandedSnippet is Data:
  Expanded{total_len: Nat, cursor_offset: Nat, select_len: Nat}

def expand_snippet_go(
  toks: List<&2, SnippetToken>,
  +cur_len: Nat,
  cursor_opt: Maybe<&2, Nat>,
  sel_len: Nat
) -> ExpandedSnippet:
  match toks:
    case Nil{}:
      match cursor_opt:
        case None{}:
          Expanded{cur_len, cur_len, 0n}
        case Some{off}:
          Expanded{cur_len, off, sel_len}
    case tok <> rest:
      match tok:
        case TextRun{n}:
          expand_snippet_go(rest, Nat.add(cur_len, n), cursor_opt, sel_len)
        case CaretMarker{}:
          match cursor_opt:
            case None{}:
              expand_snippet_go(rest, cur_len, Some{cur_len}, 0n)
            case Some{off}:
              expand_snippet_go(rest, cur_len, Some{off}, sel_len)
        case PlaceholderMarker{+n}:
          match cursor_opt:
            case None{}:
              expand_snippet_go(rest, Nat.add(cur_len, n), Some{cur_len}, n)
            case Some{off}:
              expand_snippet_go(rest, Nat.add(cur_len, n), Some{off}, sel_len)

def expand_snippet(toks: List<&2, SnippetToken>) -> ExpandedSnippet:
  expand_snippet_go(toks, 0n, None{}, 0n)

def snippet_in_bounds(exp: ExpandedSnippet) -> Bool:
  match exp:
    case Expanded{total_len, cursor_offset, select_len}:
      Nat.is_le(Nat.add(cursor_offset, select_len), total_len)

# Parallel batch verification over a tree of snippet templates.
type SnippetTree is Data:
  SnippetLeaf{toks: List<&2, SnippetToken>}
  SnippetNode{left: SnippetTree, right: SnippetTree}

def all_snippets_in_bounds(tree: SnippetTree) -> Bool:
  match tree:
    case SnippetLeaf{toks}:
      snippet_in_bounds(expand_snippet(toks))
    case SnippetNode{left, right}:
      l r = all_snippets_in_bounds(left) all_snippets_in_bounds(right)
      Bool.and(l, r)
