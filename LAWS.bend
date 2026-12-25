import Base
import ./spec/variables.bend as Vars
import ./spec/fs_safe.bend as Fs
import ./spec/editor.bend as Ed

# ============================================================================
# ReqDeck Core Invariants (LAWS.bend)
#
# Formal specification of ReqDeck's core guarantees from AGENTS.md:
#   1. Variable precedence, explicit-only OS process env, literal non-re-expansion,
#      secret masking (direct & transitive), session isolation, and parallel batch safety.
#   2. Workspace path containment: rejection of empty/absolute paths, symlinks,
#      `.git`/`.reqdeck` internals, Windows-unsafe write paths, and `..` escapes.
#   3. Lossless EditorBuffer round-trip and preservation of UTF-8 BOM, mixed
#      LF/CRLF line endings, and final-newline presence across edits.
# ============================================================================

# --- 1. Variable Precedence & Secret Safety ---------------------------------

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

# Plain {{name}} placeholders NEVER read or fall back to OS process env.
law vars_plain_ref_ignores_process_env:
  for s: Maybe<&2, Vars.RawVal>
  for f: Maybe<&2, Vars.RawVal>
  for e: Maybe<&2, Vars.RawVal>
  for p1: Maybe<&2, Vars.RawVal>
  for p2: Maybe<&2, Vars.RawVal>
  {Vars.resolve_ref(Vars.PlainRef{}, s, f, e, p1) == Vars.resolve_ref(Vars.PlainRef{}, s, f, e, p2) : Vars.RefResolution}

# Explicit {{$env.NAME}} references ONLY read OS process env and ignore layered vars.
law vars_process_env_ignores_layers:
  for s1: Maybe<&2, Vars.RawVal>
  for f1: Maybe<&2, Vars.RawVal>
  for e1: Maybe<&2, Vars.RawVal>
  for s2: Maybe<&2, Vars.RawVal>
  for f2: Maybe<&2, Vars.RawVal>
  for e2: Maybe<&2, Vars.RawVal>
  for p: Maybe<&2, Vars.RawVal>
  {Vars.resolve_ref(Vars.ProcessEnvRef{}, s1, f1, e1, p) == Vars.resolve_ref(Vars.ProcessEnvRef{}, s2, f2, e2, p) : Vars.RefResolution}

# Script overlay values are strictly literal and NEVER re-expanded for {{...}}.
law vars_script_never_reexpands:
  for raw_id: Nat
  for expanded_id: Nat
  for touches_secret: Bool
  {Vars.expand_for_layer(Vars.Script{}, Vars.TemplateVal{raw_id, expanded_id, touches_secret}) == raw_id : Nat}

# OS process env values are strictly literal and NEVER re-expanded for {{...}}.
law vars_process_env_never_reexpands:
  for raw_id: Nat
  for expanded_id: Nat
  for touches_secret: Bool
  {Vars.expand_process_env(Vars.TemplateVal{raw_id, expanded_id, touches_secret}) == raw_id : Nat}

# Secret-named script overlay variables are always masked with preview = None.
law vars_secret_script_masked:
  for s: Vars.RawVal
  for f: Maybe<&2, Vars.RawVal>
  for e: Maybe<&2, Vars.RawVal>
  for p: Maybe<&2, Vars.RawVal>
  {Vars.inspect_slot(Vars.Slot{True{}, Some{s}, f, e, p}) == Some{Vars.Inspected{None{}, Vars.Script{}, True{}}} : Maybe<&2, Vars.VarInspection>}

# Secret-named env/*.env variables are always masked with preview = None.
law vars_secret_env_masked:
  for e: Vars.RawVal
  for p: Maybe<&2, Vars.RawVal>
  {Vars.inspect_slot(Vars.Slot{True{}, None{}, None{}, Some{e}, p}) == Some{Vars.Inspected{None{}, Vars.Environment{}, True{}}} : Maybe<&2, Vars.VarInspection>}

# Any File @var that transitively expands a secret is masked with preview = None.
law vars_transitive_secret_file_masked:
  for is_secret: Bool
  for raw_id: Nat
  for expanded_id: Nat
  for e: Maybe<&2, Vars.RawVal>
  for p: Maybe<&2, Vars.RawVal>
  {Vars.inspect_slot(Vars.Slot{is_secret, None{}, Some{Vars.TemplateVal{raw_id, expanded_id, True{}}}, e, p}) == Some{Vars.Inspected{None{}, Vars.File{}, True{}}} : Maybe<&2, Vars.VarInspection>}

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

# No variable inspection can EVER return a plaintext preview while masked = True.
law vars_inspect_slot_never_leaks:
  for slot: Vars.VarSlot
  {Vars.maybe_inspection_safe(Vars.inspect_slot(slot)) == True{} : Bool}

# Parallel tree inspection preserves the no-secret-leak invariant on every node.
law vars_parallel_tree_never_leaks:
  for tree: Vars.SlotTree
  {Vars.inspection_tree_safe(Vars.inspect_tree(tree)) == True{} : Bool}

# --- 2. Workspace Path Safety (fs_safe) -------------------------------------

# Empty paths are always rejected.
law fs_empty_path_rejected:
  {Fs.validate_existing_path(Nil{}) == False{} : Bool}

# Absolute paths and drive prefixes are always rejected.
law fs_root_prefix_rejected:
  for rest: List<&2, Fs.Segment>
  {Fs.validate_existing_path(Fs.RootPrefix{} <> rest) == False{} : Bool}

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

# Relative normalization rejects `..` when at workspace root depth (no workspace escape).
law fs_parent_escape_rejected:
  for rest: List<&2, Fs.Segment>
  {Fs.normalize_step(Fs.ParentDir{} <> rest, 0n) == None{} : Maybe<&2, Nat>}

# Relative normalization rejects any reference containing `.git` or `.reqdeck`.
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

# --- 3. Lossless Editor Buffer Round-Trip & Preservation --------------------

# Loading and re-encoding any raw file (arbitrary BOM, mixed LF/CRLF, optional final newline)
# is strictly lossless.
law editor_lossless_roundtrip:
  for raw: Ed.RawFile
  for +preferred: Ed.LineEnding
  {Ed.encode_buffer(Ed.load_buffer(raw, preferred)) == raw : Ed.RawFile}

# In-place line edits preserve UTF-8 BOM presence.
law editor_edit_preserves_bom:
  for raw: Ed.RawFile
  for +preferred: Ed.LineEnding
  for idx: Nat
  for new_content: Nat
  {Ed.raw_bom(Ed.encode_buffer(Ed.edit_line_content(Ed.load_buffer(raw, preferred), idx, new_content))) == Ed.raw_bom(raw) : Bool}

# In-place line edits preserve every line's original LF/CRLF ending and missing final newline.
law editor_edit_preserves_endings:
  for raw: Ed.RawFile
  for +preferred: Ed.LineEnding
  for idx: Nat
  for new_content: Nat
  {Ed.raw_endings(Ed.encode_buffer(Ed.edit_line_content(Ed.load_buffer(raw, preferred), idx, new_content))) == Ed.raw_endings(raw) : List<&2, Ed.LineEnding>}

# Parallel batch round-trip across a tree of raw files is the identity function.
law editor_parallel_roundtrip_tree:
  for tree: Ed.FileTree
  for +preferred: Ed.LineEnding
  {Ed.roundtrip_tree(tree, preferred) == tree : Ed.FileTree}
