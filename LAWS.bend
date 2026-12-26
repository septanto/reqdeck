import Base
import ./spec/variables.bend as Vars
import ./spec/fs_safe.bend as Fs
import ./spec/editor.bend as Ed
import ./spec/code_editor.bend as Ce
import ./spec/gui.bend as Gui

# ============================================================================
# ReqDeck Core & GUI Invariants (LAWS.bend)
#
# Formal specification of ReqDeck's core and GUI state-machine guarantees:
#   1. Variable precedence, explicit-only OS process env, literal non-re-expansion
#      (Script, OS env, and # @name responses), input-relative secret masking
#      (direct, transitive File/Env, partial-expansion), WorkspaceSession atomic
#      reset + ABA generation guard, and ScriptVars bounded atomic apply.
#   2. Workspace path containment: empty/absolute/non-normal rejection, symlinks,
#      `.git`/`.reqdeck` internals (paths & roots), Windows-unsafe writes, general
#      depth-underflow rejection, positive normalized depth, PathMutation algebra,
#      and file_ops no-clobber / no-move-folder-into-itself.
#   3. Lossless EditorBuffer round-trip, BOM/ending preservation, majority
#      preferred-ending tie-breaking, appended-line styling, and save guards
#      (clean no-op, NUL, external edit, 8 MiB size cap incl. BOM).
#   4. Code editor invariants: Selection ordering/collapse/extend, EditHistory
#      undo/redo round-trip, redo invalidation, bounded stack, stale-history
#      defensive clear, and snippet expansion cursor/selection bounds.
#   5. GUI state-machine invariants: PanelResponseCache bounded FIFO eviction &
#      signature verification, RequestSession reset/ABA stale-worker discard/
#      stash safety/pending restore/delete cleanup, Script Trust Gate,
#      FileCardState BlockId consistency, and EditorCaches / diagnostics debounce.
# ============================================================================

# --- 1. Variable Precedence, Secret Safety, Session & ScriptVars ------------

# Session script overlay has highest precedence over File and Environment.
law vars_script_precedence:
  for s: Vars.RawVal
  for f: Maybe<&2, Vars.RawVal>
  for e: Maybe<&2, Vars.RawVal>
  {Vars.resolve_raw_layer(Some{s}, f, e) == Some{Vars.Resolved{s, Vars.Script{}}} : Maybe<&2, Vars.ResolvedVar>}

# File @var has precedence over Environment when Session overlay is absent.
law vars_file_precedence:
  for f: Vars.RawVal
  for e: Maybe<&2, Vars.RawVal>
  {Vars.resolve_raw_layer(None{}, Some{f}, e) == Some{Vars.Resolved{f, Vars.File{}}} : Maybe<&2, Vars.ResolvedVar>}

# Environment (env/*.env) is used when Session and File layers are absent.
law vars_env_fallback:
  for e: Vars.RawVal
  {Vars.resolve_raw_layer(None{}, None{}, Some{e}) == Some{Vars.Resolved{e, Vars.Environment{}}} : Maybe<&2, Vars.ResolvedVar>}

# Plain {{name}} placeholders NEVER read OS process env or response cache.
law vars_plain_ref_ignores_process_and_response:
  for s: Maybe<&2, Vars.RawVal>
  for f: Maybe<&2, Vars.RawVal>
  for e: Maybe<&2, Vars.RawVal>
  for p1: Maybe<&2, Vars.RawVal>
  for p2: Maybe<&2, Vars.RawVal>
  for r1: Maybe<&2, Vars.RawVal>
  for r2: Maybe<&2, Vars.RawVal>
  {Vars.resolve_ref(Vars.PlainRef{}, s, f, e, p1, r1) == Vars.resolve_ref(Vars.PlainRef{}, s, f, e, p2, r2) : Vars.RefResolution}

# Explicit {{$env.NAME}} references ONLY read OS process env.
law vars_process_env_ignores_layers_and_response:
  for s1: Maybe<&2, Vars.RawVal>
  for f1: Maybe<&2, Vars.RawVal>
  for e1: Maybe<&2, Vars.RawVal>
  for r1: Maybe<&2, Vars.RawVal>
  for s2: Maybe<&2, Vars.RawVal>
  for f2: Maybe<&2, Vars.RawVal>
  for e2: Maybe<&2, Vars.RawVal>
  for r2: Maybe<&2, Vars.RawVal>
  for p: Maybe<&2, Vars.RawVal>
  {Vars.resolve_ref(Vars.ProcessEnvRef{}, s1, f1, e1, p, r1) == Vars.resolve_ref(Vars.ProcessEnvRef{}, s2, f2, e2, p, r2) : Vars.RefResolution}

# Response references {{req.response...}} ONLY read cached responses.
law vars_response_ref_ignores_layers_and_process:
  for s1: Maybe<&2, Vars.RawVal>
  for f1: Maybe<&2, Vars.RawVal>
  for e1: Maybe<&2, Vars.RawVal>
  for p1: Maybe<&2, Vars.RawVal>
  for s2: Maybe<&2, Vars.RawVal>
  for f2: Maybe<&2, Vars.RawVal>
  for e2: Maybe<&2, Vars.RawVal>
  for p2: Maybe<&2, Vars.RawVal>
  for r: Maybe<&2, Vars.RawVal>
  {Vars.resolve_ref(Vars.ResponseRef{}, s1, f1, e1, p1, r) == Vars.resolve_ref(Vars.ResponseRef{}, s2, f2, e2, p2, r) : Vars.RefResolution}

# Script overlay values are strictly literal and NEVER re-expanded for {{...}}.
law vars_script_never_reexpands:
  for raw_id: Nat
  for expanded_id: Nat
  for touches_secret: Bool
  for expand_ok: Bool
  {Vars.expand_for_layer(Vars.Script{}, Vars.TemplateVal{raw_id, expanded_id, touches_secret, expand_ok}) == raw_id : Nat}

# OS process env values are strictly literal and NEVER re-expanded for {{...}}.
law vars_process_env_never_reexpands:
  for raw_id: Nat
  for expanded_id: Nat
  for touches_secret: Bool
  for expand_ok: Bool
  {Vars.expand_process_env(Vars.TemplateVal{raw_id, expanded_id, touches_secret, expand_ok}) == raw_id : Nat}

# Extracted # @name response values are strictly literal and NEVER re-expanded for {{...}}.
law vars_response_ref_never_reexpands:
  for raw_id: Nat
  for expanded_id: Nat
  for touches_secret: Bool
  for expand_ok: Bool
  {Vars.expand_response_ref(Vars.TemplateVal{raw_id, expanded_id, touches_secret, expand_ok}) == raw_id : Nat}

# Secret-named script overlay variables are always masked with preview = None.
law vars_secret_script_masked:
  for s: Vars.RawVal
  for f: Maybe<&2, Vars.RawVal>
  for e: Maybe<&2, Vars.RawVal>
  for p: Maybe<&2, Vars.RawVal>
  {Vars.inspect_slot(Vars.Slot{True{}, Some{s}, f, e, p}) == Some{Vars.Inspected{None{}, Vars.Script{}, False{}, True{}}} : Maybe<&2, Vars.VarInspection>}

# Secret-named env/*.env variables are always masked with preview = None.
law vars_secret_env_masked:
  for e: Vars.RawVal
  for p: Maybe<&2, Vars.RawVal>
  {Vars.inspect_slot(Vars.Slot{True{}, None{}, None{}, Some{e}, p}) == Some{Vars.Inspected{None{}, Vars.Environment{}, False{}, True{}}} : Maybe<&2, Vars.VarInspection>}

# Any File @var that transitively touches a secret is masked even if expansion fails partway.
law vars_transitive_secret_file_masked:
  for is_secret: Bool
  for raw_id: Nat
  for expanded_id: Nat
  for expand_ok: Bool
  for e: Maybe<&2, Vars.RawVal>
  for p: Maybe<&2, Vars.RawVal>
  {Vars.inspect_slot(Vars.Slot{is_secret, None{}, Some{Vars.TemplateVal{raw_id, expanded_id, True{}, expand_ok}}, e, p}) == Some{Vars.Inspected{None{}, Vars.File{}, expand_ok, True{}}} : Maybe<&2, Vars.VarInspection>}

# Any Environment var that transitively touches a secret is masked even when its own name is non-secret and expansion fails partway.
law vars_transitive_secret_env_masked:
  for raw_id: Nat
  for expanded_id: Nat
  for expand_ok: Bool
  for p: Maybe<&2, Vars.RawVal>
  {Vars.inspect_slot(Vars.Slot{False{}, None{}, None{}, Some{Vars.TemplateVal{raw_id, expanded_id, True{}, expand_ok}}, p}) == Some{Vars.Inspected{None{}, Vars.Environment{}, expand_ok, True{}}} : Maybe<&2, Vars.VarInspection>}

# A non-secret Script var containing literal `{{secret}}` is never expanded, so it stays literal and unmasked.
law vars_nonsecret_script_template_unmasked:
  for raw_id: Nat
  for expanded_id: Nat
  for expand_ok: Bool
  for f: Maybe<&2, Vars.RawVal>
  for e: Maybe<&2, Vars.RawVal>
  for p: Maybe<&2, Vars.RawVal>
  {Vars.inspect_slot(Vars.Slot{False{}, Some{Vars.TemplateVal{raw_id, expanded_id, True{}, expand_ok}}, f, e, p}) == Some{Vars.Inspected{Some{raw_id}, Vars.Script{}, True{}, False{}}} : Maybe<&2, Vars.VarInspection>}

# Secret-named explicit OS process env variables are always masked with preview = None.
law vars_secret_process_env_masked:
  for v: Vars.RawVal
  {Vars.inspect_process_env(Some{v}, True{}) == Some{Vars.ProcessInspected{None{}, True{}}} : Maybe<&2, Vars.ProcessEnvInspection>}

# Clearing the session overlay on workspace/env switch removes script values completely.
law vars_clear_session_drops_script_layer:
  for is_secret: Bool
  for s: Maybe<&2, Vars.RawVal>
  for f: Maybe<&2, Vars.RawVal>
  for e: Maybe<&2, Vars.RawVal>
  for p: Maybe<&2, Vars.RawVal>
  {Vars.inspect_slot(Vars.clear_session(Vars.Slot{is_secret, s, f, e, p})) == Vars.inspect_slot(Vars.Slot{is_secret, None{}, f, e, p}) : Maybe<&2, Vars.VarInspection>}

# Input-relative non-leakage across BOTH layered inspection and OS process env inspection.
law vars_inspect_slot_sound:
  for +slot: Vars.VarSlot
  {Vars.slot_inspection_sound(slot, Vars.inspect_slot_full(slot)) == True{} : Bool}

# Parallel tree inspection preserves the strong input-relative non-leakage invariant on every node.
law vars_parallel_tree_sound:
  for +tree: Vars.SlotTree
  {Vars.tree_inspection_sound(tree, Vars.inspect_tree(tree)) == True{} : Bool}

# WorkspaceSession reset clears both cached_responses and script_vars atomically and bumps generation.
law session_reset_clears_and_bumps_gen:
  for +s: Vars.Session
  for next_env: Maybe<&2, Nat>
  {Bool.and(Nat.is_eq(Vars.session_cached_responses(Vars.session_reset(s, next_env)), 0n), Bool.and(Nat.is_eq(Vars.session_script_vars(Vars.session_reset(s, next_env)), 0n), Nat.is_ne(Vars.session_gen(Vars.session_reset(s, next_env)), Vars.session_gen(s)))) == True{} : Bool}

# Any worker outcome carrying a pre-reset generation is rejected without mutating the reset session.
law session_stale_worker_rejected:
  for +s: Vars.Session
  for +next_env: Maybe<&2, Nat>
  for delta_vars: Nat
  for delta_resp: Nat
  {Vars.accept_in_session(Vars.session_gen(s), Vars.session_reset(s, next_env), delta_vars, delta_resp) == Vars.session_reset(s, next_env) : Vars.Session}

# Atomic ScriptVars batch apply always preserves entry & byte caps (both on commit and rollback).
law svars_apply_atomic_preserves_limits:
  for +sv: Vars.ScriptVarsState
  for ops: List<&2, Vars.OverlayOp>
  for ok: {Vars.svars_within_limits(sv) == True{} : Bool}
  {Vars.svars_within_limits(Vars.apply_result_state(Vars.svars_apply_atomic(sv, ops))) == True{} : Bool}

# When any op in a ScriptVars batch fails, the original state is returned completely unchanged.
law svars_apply_atomic_err_unchanged:
  for +sv: Vars.ScriptVarsState
  for ops: List<&2, Vars.OverlayOp>
  for failed: {Vars.svars_apply_draft(ops, Some{sv}) == None{} : Maybe<&2, Vars.ScriptVarsState>}
  {Vars.svars_apply_atomic(sv, ops) == Vars.ApplyErr{sv} : Vars.ApplyResult}

# --- 2. Workspace Path Safety, Normalization, PathMutation & File Ops -------

# Empty paths are always rejected.
law fs_empty_path_rejected:
  {Fs.validate_existing_path(Nil{}) == False{} : Bool}

# Absolute paths and drive prefixes are always rejected.
law fs_root_prefix_rejected:
  for rest: List<&2, Fs.Segment>
  {Fs.validate_existing_path(Fs.RootPrefix{} <> rest) == False{} : Bool}

# Any `.`, `..`, or root prefix ANYWHERE in a path is rejected for existing-file resolution.
law fs_non_normal_always_rejected:
  for segs: List<&2, Fs.Segment>
  for has_nn: {Fs.has_non_normal(segs) == True{} : Bool}
  {Fs.validate_existing_path(segs) == False{} : Bool}

# Any path traversing a symlink is rejected for existing-file resolution.
law fs_symlink_always_rejected:
  for segs: List<&2, Fs.Segment>
  for has_sym: {Fs.has_symlink(segs) == True{} : Bool}
  {Fs.validate_existing_path(segs) == False{} : Bool}

# Any path containing `.git` or `.reqdeck` is rejected for existing-file resolution.
law fs_reserved_always_rejected:
  for segs: List<&2, Fs.Segment>
  for has_res: {Fs.has_reserved(segs) == True{} : Bool}
  {Fs.validate_existing_path(segs) == False{} : Bool}

# Any path containing a Windows-unsafe component is rejected for write/rename operations.
law fs_windows_unsafe_write_rejected:
  for segs: List<&2, Fs.Segment>
  for has_bad: {Fs.has_windows_unsafe(segs) == True{} : Bool}
  {Fs.validate_write_path(segs) == False{} : Bool}

# Every valid write path is also a valid existing-file path (write rules strictly strengthen read rules).
law fs_write_safe_implies_read_safe:
  for segs: List<&2, Fs.Segment>
  for ok: {Fs.validate_write_path(segs) == True{} : Bool}
  {Fs.validate_existing_path(segs) == True{} : Bool}

# Workspace root validation rejects any root containing `.git` or `.reqdeck`.
law fs_root_rejects_reserved:
  for segs: List<&2, Fs.Segment>
  for has_res: {Fs.has_reserved(segs) == True{} : Bool}
  {Fs.check_root_safe(segs) == False{} : Bool}

# Relative normalization rejects leading `..` when at workspace root depth.
law fs_parent_escape_rejected:
  for rest: List<&2, Fs.Segment>
  {Fs.normalize_step(Fs.ParentDir{} <> rest, 0n) == None{} : Maybe<&2, Nat>}

# General workspace containment: ANY segment sequence whose depth underflows below 0 is rejected.
law fs_depth_underflow_always_rejected:
  for segs: List<&2, Fs.Segment>
  for depth: Nat
  for underflows: {Fs.has_depth_underflow(segs, depth) == True{} : Bool}
  {Fs.normalize_step(segs, depth) == None{} : Maybe<&2, Nat>}

# Relative normalization NEVER returns an empty path (depth 0).
law fs_normalize_positive_depth:
  for segs: List<&2, Fs.Segment>
  for depth: Nat
  {Fs.maybe_positive_depth(Fs.normalize_step(segs, depth)) == True{} : Bool}

# Relative normalization rejects any reference containing `.git` or `.reqdeck` (even before `..`).
law fs_normalize_rejects_reserved:
  for segs: List<&2, Fs.Segment>
  for depth: Nat
  for has_res: {Fs.has_reserved(segs) == True{} : Bool}
  {Fs.normalize_step(segs, depth) == None{} : Maybe<&2, Nat>}

# Parallel write-tree validation implies parallel existing-tree validation.
law fs_parallel_write_tree_implies_read_tree:
  for tree: Fs.PathTree
  for ok: {Fs.validate_write_tree(tree) == True{} : Bool}
  {Fs.validate_existing_tree(tree) == True{} : Bool}

# PathMutation: rename mutations never match as deleted.
law fs_pm_file_rename_never_deletes:
  for old: List<&2, Nat>
  for new: List<&2, Nat>
  for path: List<&2, Nat>
  {Fs.pm_matches_deleted(Fs.FileRenamed{old, new}, path) == False{} : Bool}

law fs_pm_dir_rename_never_deletes:
  for old: List<&2, Nat>
  for new: List<&2, Nat>
  for path: List<&2, Nat>
  {Fs.pm_matches_deleted(Fs.DirRenamed{old, new}, path) == False{} : Bool}

# PathMutation: delete mutations never rewrite paths.
law fs_pm_file_delete_never_rewrites:
  for target: List<&2, Nat>
  for path: List<&2, Nat>
  {Fs.pm_rewrite(Fs.FileDeleted{target}, path) == None{} : Maybe<&2, List<&2, Nat>>}

law fs_pm_dir_delete_never_rewrites:
  for target: List<&2, Nat>
  for path: List<&2, Nat>
  {Fs.pm_rewrite(Fs.DirDeleted{target}, path) == None{} : Maybe<&2, List<&2, Nat>>}

# PathMutation: `affects(m, p)` holds iff `m` either rewrites `p` or deletes `p`.
law fs_pm_affects_equiv:
  for +m: Fs.PathMutation
  for +path: List<&2, Nat>
  {Fs.pm_affects(m, path) == Bool.or(Fs.maybe_is_some_path(Fs.pm_rewrite(m, path)), Fs.pm_matches_deleted(m, path)) : Bool}

# PathMutation: file and directory deletions are never no-ops.
law fs_pm_delete_never_noop:
  for target: List<&2, Nat>
  {Bool.and(Bool.not(Fs.pm_is_noop(Fs.FileDeleted{target})), Bool.not(Fs.pm_is_noop(Fs.DirDeleted{target}))) == True{} : Bool}

# file_ops no-clobber: existing distinct targets (and any symlink target) are always rejected.
law fs_noclobber_rejects_distinct_existing:
  for is_symlink: Bool
  {Fs.allow_noclobber_target(True{}, False{}, is_symlink) == False{} : Bool}

# file_ops rename_dir: moving a folder into a strict descendant of itself is always rejected.
law fs_rename_dir_rejects_into_self:
  for +src: List<&2, Nat>
  for +dst: List<&2, Nat>
  for dest_exists: Bool
  for same_id: Bool
  for is_symlink: Bool
  for diff: {Fs.path_eq(src, dst) == False{} : Bool}
  for sub: {Fs.path_starts_with(dst, src) == True{} : Bool}
  {Fs.allow_rename_dir(src, dst, dest_exists, same_id, is_symlink) == False{} : Bool}

# --- 3. Lossless Editor Buffer, Preferred Ending & Save Guards --------------

# Loading (with computed majority preferred_ending) and re-encoding any raw file is strictly lossless.
law editor_lossless_roundtrip:
  for raw: Ed.RawFile
  {Ed.encode_buffer(Ed.load_buffer(raw)) == raw : Ed.RawFile}

# In-place line edits preserve UTF-8 BOM presence.
law editor_edit_preserves_bom:
  for raw: Ed.RawFile
  for idx: Nat
  for new_content: Nat
  {Ed.raw_bom(Ed.encode_buffer(Ed.edit_line_content(Ed.load_buffer(raw), idx, new_content))) == Ed.raw_bom(raw) : Bool}

# In-place line edits preserve every line's original LF/CRLF ending and missing final newline.
law editor_edit_preserves_endings:
  for raw: Ed.RawFile
  for idx: Nat
  for new_content: Nat
  {Ed.raw_endings(Ed.encode_buffer(Ed.edit_line_content(Ed.load_buffer(raw), idx, new_content))) == Ed.raw_endings(raw) : List<&2, Ed.LineEnding>}

# Appending a new line preserves all original endings and applies `preferred_ending` to the new line.
law editor_append_uses_preferred_ending:
  for +raw: Ed.RawFile
  for new_content: Nat
  {Ed.raw_endings(Ed.encode_buffer(Ed.append_line(Ed.load_buffer(raw), new_content))) == Ed.snoc_ending(Ed.raw_endings(raw), Ed.buf_preferred(Ed.load_buffer(raw))) : List<&2, Ed.LineEnding>}

# Majority-ending tie-breaker: equal LF and CRLF counts always pick LF.
law editor_majority_tie_prefers_lf:
  for count: Nat
  {Ed.pick_preferred(Nat.is_gt(count, count)) == Ed.LF{} : Ed.LineEnding}

# Parallel batch round-trip across a tree of raw files is the identity function.
law editor_parallel_roundtrip_tree:
  for tree: Ed.FileTree
  {Ed.roundtrip_tree(tree) == tree : Ed.FileTree}

# Save guard: clean buffer is a no-op (disk untouched, still clean).
law editor_save_clean_noop:
  for has_nul: Bool
  for disk_unchanged: Bool
  for bom: Bool
  for body_bytes: Nat
  for max_bytes: Nat
  {Ed.try_save(False{}, has_nul, disk_unchanged, bom, body_bytes, max_bytes) == Ed.SaveNoOp{False{}, False{}} : Ed.SaveOutcome}

# Save guard: NUL byte refuses save (disk untouched, buffer stays dirty).
law editor_save_nul_refused:
  for disk_unchanged: Bool
  for bom: Bool
  for body_bytes: Nat
  for max_bytes: Nat
  {Ed.try_save(True{}, True{}, disk_unchanged, bom, body_bytes, max_bytes) == Ed.SaveRefused{False{}, True{}} : Ed.SaveOutcome}

# Save guard: externally modified file refuses save (disk untouched, buffer stays dirty).
law editor_save_external_change_refused:
  for bom: Bool
  for body_bytes: Nat
  for max_bytes: Nat
  {Ed.try_save(True{}, False{}, False{}, bom, body_bytes, max_bytes) == Ed.SaveRefused{False{}, True{}} : Ed.SaveOutcome}

# Save guard: exceeding max_bytes (including 3-byte UTF-8 BOM overhead) refuses save.
law editor_save_size_cap_refused:
  for +bom: Bool
  for +body_bytes: Nat
  for +max_bytes: Nat
  for over: {Nat.is_gt(Nat.add(body_bytes, Ed.bom_overhead(bom)), max_bytes) == True{} : Bool}
  {Ed.try_save(True{}, False{}, True{}, bom, body_bytes, max_bytes) == Ed.SaveRefused{False{}, True{}} : Ed.SaveOutcome}

# --- 4. Code Editor Invariants (code_editor/) -------------------------------

# Selection start is always <= Selection end.
law ce_sel_start_le_end:
  for +s: Ce.Selection
  {Nat.is_le(Ce.sel_start(s), Ce.sel_end(s)) == True{} : Bool}

# Moving the caret without extending always collapses the selection to empty.
law ce_sel_move_collapsed:
  for s: Ce.Selection
  for pos: Nat
  {Ce.sel_is_empty(Ce.sel_move_to(s, pos, False{})) == True{} : Bool}

# Extending a selection always preserves the original anchor.
law ce_sel_move_extend_preserves_anchor:
  for +s: Ce.Selection
  for pos: Nat
  {Ce.sel_anchor(Ce.sel_move_to(s, pos, True{})) == Ce.sel_anchor(s) : Nat}

# Recording a new edit always clears the redo stack.
law ce_history_record_clears_redo:
  for h: Ce.EditHistory
  for e: Ce.EditEntry
  {Ce.hist_redo_stack(Ce.record_edit(h, e)) == Nil{} : List<&2, Ce.EditEntry>}

# Recording an edit always keeps the undo stack within max_entries.
law ce_history_record_bounded:
  for undo: List<&2, Ce.EditEntry>
  for redo: List<&2, Ce.EditEntry>
  for +cap: Nat
  for e: Ce.EditEntry
  {Nat.is_le(Ce.entry_len(Ce.hist_undo_stack(Ce.record_edit(Ce.Hist{undo, redo, cap}, e))), cap) == True{} : Bool}

# Undoing immediately after recording an edit (with cap >= 1) restores pre_text and before_sel.
law ce_history_undo_roundtrip:
  for undo: List<&2, Ce.EditEntry>
  for redo: List<&2, Ce.EditEntry>
  for cap_pred: Nat
  for +pre: Nat
  for +post: Nat
  for +bsel: Ce.Selection
  for +asel: Ce.Selection
  {Ce.hist_undo(Ce.record_edit(Ce.Hist{undo, redo, 1n+cap_pred}, Ce.Entry{pre, post, bsel, asel}), post) == Ce.StepApplied{pre, bsel, Ce.Hist{Ce.take_entries(cap_pred, undo), Ce.Entry{pre, post, bsel, asel} <> Nil{}, 1n+cap_pred}} : Ce.HistoryStepResult}

# Redoing immediately after a successful undo restores post_text and after_sel.
law ce_history_redo_roundtrip:
  for rest_undo: List<&2, Ce.EditEntry>
  for redo: List<&2, Ce.EditEntry>
  for +cap: Nat
  for +pre: Nat
  for +post: Nat
  for +bsel: Ce.Selection
  for +asel: Ce.Selection
  {Ce.hist_redo(Ce.Hist{rest_undo, Ce.Entry{pre, post, bsel, asel} <> redo, cap}, pre) == Ce.StepApplied{post, asel, Ce.Hist{Ce.Entry{pre, post, bsel, asel} <> rest_undo, redo, cap}} : Ce.HistoryStepResult}

# Stale history guard: if buffer text no longer matches post_text, undo leaves buffer unchanged and clears history.
law ce_history_stale_undo_safe:
  for rest_undo: List<&2, Ce.EditEntry>
  for redo: List<&2, Ce.EditEntry>
  for +cap: Nat
  for pre: Nat
  for +post: Nat
  for bsel: Ce.Selection
  for asel: Ce.Selection
  for +buf_text: Nat
  for mismatch: {Nat.is_eq(buf_text, post) == False{} : Bool}
  {Ce.hist_undo(Ce.Hist{Ce.Entry{pre, post, bsel, asel} <> rest_undo, redo, cap}, buf_text) == Ce.StepNoOp{buf_text, Ce.Hist{Nil{}, Nil{}, cap}} : Ce.HistoryStepResult}

# Snippet expansion ALWAYS places cursor + selection within the expanded text length.
law ce_snippet_cursor_in_bounds:
  for toks: List<&2, Ce.SnippetToken>
  {Ce.snippet_in_bounds(Ce.expand_snippet(toks)) == True{} : Bool}

# Parallel batch verification of snippet bounds across a tree of templates.
law ce_parallel_snippets_in_bounds:
  for tree: Ce.SnippetTree
  {Ce.all_snippets_in_bounds(tree) == True{} : Bool}

# --- 5. GUI State-Machine Invariants (reqdeck-egui) -------------------------

# PanelResponseCache: insert ALWAYS satisfies both entry count and byte caps (including oversized entries).
law gui_cache_insert_bounded:
  for c: Gui.PanelCache
  for e: Gui.CacheEntry
  {Gui.cache_within_bounds(Gui.cache_insert(c, e)) == True{} : Bool}

# PanelResponseCache: taking a key whose stored signature mismatches expected_sig returns None (drops stale response).
law gui_cache_take_rejects_stale_sig:
  for +k: Nat
  for p: Nat
  for +stored_sig: Nat
  for +expected_sig: Nat
  for b: Nat
  for rest: List<&2, Gui.CacheEntry>
  for max_e: Nat
  for max_b: Nat
  for stale: {Nat.is_eq(stored_sig, expected_sig) == False{} : Bool}
  {Gui.cache_take(Gui.PCache{Gui.CEntry{k, p, stored_sig, b} <> rest, max_e, max_b}, k, expected_sig) == None{} : Maybe<&2, Gui.CacheEntry>}

# RequestSession: reset_for_session_change cancels worker, clears send_all/override/panel/cache, and bumps panel_gen.
law gui_session_reset_clears_and_bumps_gen:
  for +s: Gui.ReqSession
  {Bool.and(Bool.not(Gui.session_has_worker(Gui.reset_for_session_change(s))), Bool.and(Bool.not(Gui.session_has_send_all(Gui.reset_for_session_change(s))), Bool.and(Bool.not(Gui.session_has_raw_override(Gui.reset_for_session_change(s))), Nat.is_ne(Gui.session_panel_gen(Gui.reset_for_session_change(s)), Gui.session_panel_gen(s))))) == True{} : Bool}

# RequestSession: any late worker outcome with pre-reset panel_gen is discarded without mutating panel or cache.
law gui_session_stale_worker_discarded:
  for +s: Gui.ReqSession
  for sig: Nat
  for bytes: Nat
  {Gui.poll_worker_outcome(Gui.reset_for_session_change(s), Gui.session_panel_gen(s), sig, bytes) == Gui.reset_for_session_change(s) : Gui.ReqSession}

# RequestSession: stashing an Empty panel never modifies panel_cache.
law gui_session_stash_never_stores_empty:
  for hw: Bool
  for wg: Nat
  for wid: Nat
  for wp: Nat
  for hsa: Bool
  for sap: Nat
  for pg: Nat
  for pid: Maybe<&2, Nat>
  for pp: Maybe<&2, Nat>
  for +cache: Gui.PanelCache
  for hro: Bool
  for rop: Nat
  {Gui.session_cache(Gui.stash_displayed(Gui.RSession{hw, wg, wid, wp, hsa, sap, pg, pid, pp, Gui.PanelEmpty{}, cache, hro, rop})) == cache : Gui.PanelCache}

# RequestSession: stashing a Pending panel never modifies panel_cache.
law gui_session_stash_never_stores_pending:
  for hw: Bool
  for wg: Nat
  for wid: Nat
  for wp: Nat
  for hsa: Bool
  for sap: Nat
  for pg: Nat
  for pid: Maybe<&2, Nat>
  for pp: Maybe<&2, Nat>
  for +cache: Gui.PanelCache
  for hro: Bool
  for rop: Nat
  {Gui.session_cache(Gui.stash_displayed(Gui.RSession{hw, wg, wid, wp, hsa, sap, pg, pid, pp, Gui.PanelPending{}, cache, hro, rop})) == cache : Gui.PanelCache}

# RequestSession: syncing panel to the active in-flight worker at current panel_gen restores PanelPending.
law gui_session_sync_restores_pending:
  for +pg: Nat
  for +wid: Nat
  for wp: Nat
  for hsa: Bool
  for sap: Nat
  for pid: Maybe<&2, Nat>
  for pp: Maybe<&2, Nat>
  for content: Gui.PanelContent
  for cache: Gui.PanelCache
  for hro: Bool
  for rop: Nat
  for active_path: Nat
  {Gui.session_panel_content(Gui.sync_panel(Gui.RSession{True{}, pg, wid, wp, hsa, sap, pg, pid, pp, content, cache, hro, rop}, wid, active_path)) == Gui.PanelPending{} : Gui.PanelContent}

# RequestSession: deleting a path cancels matching worker/send_all/override, clears matching panel, and purges cache.
law gui_session_delete_clears_matching:
  for +del_path: Nat
  for hw: Bool
  for wg: Nat
  for wid: Nat
  for hsa: Bool
  for pg: Nat
  for pid: Maybe<&2, Nat>
  for content: Gui.PanelContent
  for entries: List<&2, Gui.CacheEntry>
  for max_e: Nat
  for max_b: Nat
  for hro: Bool
  {Bool.and(Bool.not(Gui.session_has_worker(Gui.apply_session_delete(Gui.RSession{hw, wg, wid, del_path, hsa, del_path, pg, pid, Some{del_path}, content, Gui.PCache{entries, max_e, max_b}, hro, del_path}, del_path))), Bool.and(Bool.not(Gui.session_has_send_all(Gui.apply_session_delete(Gui.RSession{hw, wg, wid, del_path, hsa, del_path, pg, pid, Some{del_path}, content, Gui.PCache{entries, max_e, max_b}, hro, del_path}, del_path))), Bool.and(Bool.not(Gui.session_has_raw_override(Gui.apply_session_delete(Gui.RSession{hw, wg, wid, del_path, hsa, del_path, pg, pid, Some{del_path}, content, Gui.PCache{entries, max_e, max_b}, hro, del_path}, del_path))), Bool.not(Gui.has_path_entry(Gui.remove_path_entries(entries, del_path), del_path))))) == True{} : Bool}

# RequestSession: deleting the displayed file's path clears panel_id and resets panel_content to PanelEmpty.
law gui_session_delete_clears_panel:
  for +del_path: Nat
  for hw: Bool
  for wg: Nat
  for wid: Nat
  for wp: Nat
  for hsa: Bool
  for sap: Nat
  for pg: Nat
  for pid: Maybe<&2, Nat>
  for content: Gui.PanelContent
  for cache: Gui.PanelCache
  for hro: Bool
  for rop: Nat
  {Gui.session_panel_content(Gui.apply_session_delete(Gui.RSession{hw, wg, wid, wp, hsa, sap, pg, pid, Some{del_path}, content, cache, hro, rop}, del_path)) == Gui.PanelEmpty{} : Gui.PanelContent}

# Script Trust Gate: untrusted workspace with a sidecar script ALWAYS opens TrustScriptsModal.
law gui_trust_untrusted_script_opens_modal:
  {Gui.submit_request(True{}, False{}) == Gui.OpenTrustModal{} : Gui.SubmitOutcome}

# Script Trust Gate: no modal resolution can ever run a script while untrusted.
law gui_trust_resolution_never_runs_untrusted:
  for action: Gui.TrustAction
  {Gui.trust_resolution_safe(Gui.resolve_trust_modal(action)) == True{} : Bool}

# Script Trust Gate: "Send without scripts" launches with ran_script = False.
law gui_trust_send_without_strips_script:
  {Gui.resolve_trust_modal(Gui.TrustSendWithout{}) == Gui.TrustResolved{False{}, True{}, False{}} : Gui.TrustResolution}

# Parallel batch check of trust-gate resolutions across a tree.
law gui_parallel_trust_tree_safe:
  for tree: Gui.TrustTree
  {Gui.all_trust_resolutions_safe(tree) == True{} : Bool}

# FileCardState: sync_block_count(st, target) ALWAYS yields exactly `target` block IDs.
law gui_cards_sync_exact_length:
  for st: Gui.CardState
  for +target: Nat
  {Gui.nat_len(Gui.card_block_ids(Gui.sync_block_count(st, target))) == target : Nat}

# FileCardState: sync_block_count ALWAYS prunes expanded/body_shown/drafts so no dangling IDs remain.
law gui_cards_sync_no_dangling_ids:
  for st: Gui.CardState
  for target: Nat
  {Gui.card_sets_valid(Gui.sync_block_count(st, target)) == True{} : Bool}

# FileCardState: sync_block_count ALWAYS keeps active_block valid (None iff empty, else in block_ids).
law gui_cards_sync_active_valid:
  for st: Gui.CardState
  for +target: Nat
  {Gui.card_active_valid(Gui.sync_block_count(st, target)) == True{} : Bool}

# FileCardState: prepending blocks preserves every existing BlockId.
law gui_cards_prepend_preserves_ids:
  for +st: Gui.CardState
  for delta: Nat
  {Gui.subset_of(Gui.card_block_ids(st), Gui.card_block_ids(Gui.on_blocks_prepended(st, delta))) == True{} : Bool}

# EditorCaches: exact VarsCacheKey always hits.
law gui_vars_cache_key_refl:
  for +k: Gui.VarsCacheKey
  {Gui.vars_cache_hit(k, k) == True{} : Bool}

# EditorCaches: mismatched buffer_revision or env_revision always misses.
law gui_vars_cache_key_stale_rev_misses:
  for p1: Nat
  for p2: Nat
  for +b1: Nat
  for +b2: Nat
  for e1: Nat
  for e2: Nat
  for diff_buf: {Nat.is_eq(b1, b2) == False{} : Bool}
  {Gui.vars_cache_hit(Gui.VKey{p1, b1, e1}, Gui.VKey{p2, b2, e2}) == False{} : Bool}

# EditorCaches: diagnostics cache hit always returns DiagUseCached.
law gui_diag_cache_hit_uses_cached:
  for is_new: Bool
  for is_dirty: Bool
  for elapsed_ready: Bool
  {Gui.decide_diagnostics(True{}, is_new, is_dirty, elapsed_ready) == Gui.DiagUseCached{} : Gui.DiagDecision}

# EditorCaches: cache miss on a newly opened file ALWAYS runs diagnostics immediately.
law gui_diag_new_file_runs_immediately:
  for is_dirty: Bool
  for elapsed_ready: Bool
  {Gui.decide_diagnostics(False{}, True{}, is_dirty, elapsed_ready) == Gui.DiagRunNow{} : Gui.DiagDecision}

# EditorCaches: cache miss on a clean (!dirty) buffer ALWAYS runs diagnostics immediately.
law gui_diag_clean_buffer_runs_immediately:
  for is_new: Bool
  for elapsed_ready: Bool
  {Gui.decide_diagnostics(False{}, is_new, False{}, elapsed_ready) == Gui.DiagRunNow{} : Gui.DiagDecision}
