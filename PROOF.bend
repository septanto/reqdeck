import Base
import ./spec/variables.bend as Vars
import ./spec/fs_safe.bend as Fs
import ./spec/editor.bend as Ed
import ./LAWS.bend as Laws

# ============================================================================
# Proofs for all ReqDeck Core Invariants (PROOF.bend)
#
# Verify with:
#   bend PROOF.bend
#   bend PROOF.bend --verdict
# ============================================================================

# --- Shared proof helpers ---------------------------------------------------

def bool_disc(b: Bool) -> Type:
  match b:
    case False{}:
      Empty
    case True{}:
      Unit

def absurd_false_eq_true(e: {False{} == True{} : Bool}) -> Empty:
  %Equal.sym(Bool, False{}, True{}, e) : bool_disc(_)
  Unit{}

def absurd_true_eq_false(e: {True{} == False{} : Bool}) -> Empty:
  %e : bool_disc(_)
  Unit{}

def empty_elim(-A: Type, e: Empty) -> A:
  match e:

def bool_and_false_r(b: Bool) -> {Bool.and(b, False{}) == False{} : Bool}:
  match b:
    case False{}:
      {==}
    case True{}:
      {==}

def bool_and_congr_false_l(
  a: Bool,
  b: Bool,
  ea: {a == False{} : Bool}
) -> {Bool.and(a, b) == False{} : Bool}:
  match a:
    case False{}:
      {==}
    case True{}:
      empty_elim({b == False{} : Bool}, absurd_true_eq_false(ea))

def bool_and_congr_false_r(
  a: Bool,
  b: Bool,
  eb: {b == False{} : Bool}
) -> {Bool.and(a, b) == False{} : Bool}:
  match a b:
    case False{} _:
      {==}
    case True{} False{}:
      {==}
    case True{} True{}:
      empty_elim({True{} == False{} : Bool}, absurd_true_eq_false(eb))

def bool_and_both_true(
  a: Bool,
  b: Bool,
  ea: {a == True{} : Bool},
  eb: {b == True{} : Bool}
) -> {Bool.and(a, b) == True{} : Bool}:
  match a:
    case False{}:
      empty_elim({False{} == True{} : Bool}, absurd_false_eq_true(ea))
    case True{}:
      eb

def bool_and_map_true(
  a1: Bool,
  b1: Bool,
  a2: Bool,
  b2: Bool,
  e: {Bool.and(a1, b1) == True{} : Bool},
  fa: {a1 == True{} : Bool} -> {a2 == True{} : Bool},
  fb: {b1 == True{} : Bool} -> {b2 == True{} : Bool}
) -> {Bool.and(a2, b2) == True{} : Bool}:
  match a1:
    case False{}:
      empty_elim({Bool.and(a2, b2) == True{} : Bool}, absurd_false_eq_true(e))
    case True{}:
      bool_and_both_true(a2, b2, fa({==}), fb(e))

# --- 1. Variable Precedence & Secret Safety Proofs --------------------------

def Laws.vars_script_precedence(s, f, e):
  {==}

def Laws.vars_file_precedence(f, e):
  {==}

def Laws.vars_env_fallback(e):
  {==}

def Laws.vars_plain_ref_ignores_process_env(s, f, e, p1, p2):
  {==}

def Laws.vars_process_env_ignores_layers(s1, f1, e1, s2, f2, e2, p):
  match p:
    case None{}:
      {==}
    case Some{_}:
      {==}

def Laws.vars_script_never_reexpands(raw_id, expanded_id, touches_secret):
  {==}

def Laws.vars_process_env_never_reexpands(raw_id, expanded_id, touches_secret):
  {==}

def Laws.vars_secret_script_masked(s, f, e, p):
  {==}

def Laws.vars_secret_env_masked(e, p):
  {==}

def Laws.vars_transitive_secret_file_masked(is_secret, raw_id, expanded_id, e, p):
  {==}

def Laws.vars_secret_process_env_masked(v):
  {==}

def Laws.vars_clear_session_drops_script_layer(is_secret, s, f, e, p):
  {==}

def inspect_resolved_safe(
  directly_masked: Bool,
  +layer: Vars.VarLayer,
  val: Vars.RawVal
) -> {Vars.inspection_safe(Vars.inspect_resolved(directly_masked, layer, val)) == True{} : Bool}:
  match directly_masked:
    case True{}:
      {==}
    case False{}:
      match layer:
        case Vars.Script{}:
          {==}
        case Vars.File{}:
          match val:
            case Vars.LiteralVal{_}:
              {==}
            case Vars.TemplateVal{_, _, touches_secret}:
              match touches_secret:
                case True{}:
                  {==}
                case False{}:
                  {==}
        case Vars.Environment{}:
          match val:
            case Vars.LiteralVal{_}:
              {==}
            case Vars.TemplateVal{_, _, touches_secret}:
              match touches_secret:
                case True{}:
                  {==}
                case False{}:
                  {==}

def inspect_maybe_resolved_safe(
  is_secret: Bool,
  res: Maybe<&2, Vars.ResolvedVar>
) -> {Vars.maybe_inspection_safe(Vars.inspect_maybe_resolved(is_secret, res)) == True{} : Bool}:
  match res:
    case None{}:
      {==}
    case Some{Vars.Resolved{val, +layer}}:
      inspect_resolved_safe(Vars.is_masked_var(layer, is_secret), layer, val)

def Laws.vars_inspect_slot_never_leaks(slot):
  match slot:
    case Vars.Slot{is_secret, script, file, env, _}:
      inspect_maybe_resolved_safe(is_secret, Vars.resolve_raw_layer(script, file, env))

def Laws.vars_parallel_tree_never_leaks(tree):
  match tree:
    case Vars.SlotLeaf{slot}:
      Laws.vars_inspect_slot_never_leaks(slot)
    case Vars.SlotNode{+left, +right}:
      bool_and_both_true(
        Vars.inspection_tree_safe(Vars.inspect_tree(left)),
        Vars.inspection_tree_safe(Vars.inspect_tree(right)),
        Laws.vars_parallel_tree_never_leaks(left),
        Laws.vars_parallel_tree_never_leaks(right)
      )

# --- 2. Workspace Path Safety Proofs ----------------------------------------

def Laws.fs_empty_path_rejected():
  {==}

def Laws.fs_root_prefix_rejected(rest):
  {==}

def all_safe_existing_symlink_false(
  segs: List<&2, Fs.Segment>,
  has_sym: {Fs.has_symlink(segs) == True{} : Bool}
) -> {Fs.all_safe_existing(segs) == False{} : Bool}:
  match segs:
    case Nil{}:
      empty_elim({True{} == False{} : Bool}, absurd_false_eq_true(has_sym))
    case h <> +t:
      match h:
        case Fs.Normal{+reserved, _, symlink}:
          match symlink:
            case True{}:
              bool_and_congr_false_l(
                Bool.and(Bool.not(reserved), False{}),
                Fs.all_safe_existing(t),
                bool_and_false_r(Bool.not(reserved))
              )
            case False{}:
              bool_and_congr_false_r(
                Bool.and(Bool.not(reserved), True{}),
                Fs.all_safe_existing(t),
                all_safe_existing_symlink_false(t, has_sym)
              )
        case Fs.CurDir{}:
          {==}
        case Fs.ParentDir{}:
          {==}
        case Fs.RootPrefix{}:
          {==}

def Laws.fs_symlink_always_rejected(segs, has_sym):
  match segs:
    case Nil{}:
      {==}
    case h <> t:
      all_safe_existing_symlink_false(h <> t, has_sym)

def all_safe_existing_reserved_false(
  segs: List<&2, Fs.Segment>,
  has_res: {Fs.has_reserved(segs) == True{} : Bool}
) -> {Fs.all_safe_existing(segs) == False{} : Bool}:
  match segs:
    case Nil{}:
      empty_elim({True{} == False{} : Bool}, absurd_false_eq_true(has_res))
    case h <> +t:
      match h:
        case Fs.Normal{reserved, _, symlink}:
          match reserved:
            case True{}:
              {==}
            case False{}:
              bool_and_congr_false_r(
                Bool.not(symlink),
                Fs.all_safe_existing(t),
                all_safe_existing_reserved_false(t, has_res)
              )
        case Fs.CurDir{}:
          {==}
        case Fs.ParentDir{}:
          {==}
        case Fs.RootPrefix{}:
          {==}

def Laws.fs_reserved_always_rejected(segs, has_res):
  match segs:
    case Nil{}:
      {==}
    case h <> t:
      all_safe_existing_reserved_false(h <> t, has_res)

def all_safe_write_windows_unsafe_false(
  segs: List<&2, Fs.Segment>,
  has_bad: {Fs.has_windows_unsafe(segs) == True{} : Bool}
) -> {Fs.all_safe_write(segs) == False{} : Bool}:
  match segs:
    case Nil{}:
      empty_elim({True{} == False{} : Bool}, absurd_false_eq_true(has_bad))
    case h <> +t:
      match h:
        case Fs.Normal{+reserved, windows_unsafe, symlink}:
          match windows_unsafe:
            case True{}:
              bool_and_congr_false_l(
                Bool.and(Bool.not(reserved), False{}),
                Fs.all_safe_write(t),
                bool_and_false_r(Bool.not(reserved))
              )
            case False{}:
              bool_and_congr_false_r(
                Bool.and(Bool.not(reserved), Bool.not(symlink)),
                Fs.all_safe_write(t),
                all_safe_write_windows_unsafe_false(t, has_bad)
              )
        case Fs.CurDir{}:
          {==}
        case Fs.ParentDir{}:
          {==}
        case Fs.RootPrefix{}:
          {==}

def Laws.fs_windows_unsafe_write_rejected(segs, has_bad):
  match segs:
    case Nil{}:
      {==}
    case h <> t:
      all_safe_write_windows_unsafe_false(h <> t, has_bad)

def write_seg_implies_existing_seg(
  seg: Fs.Segment,
  ok: {Fs.is_safe_write_segment(seg) == True{} : Bool}
) -> {Fs.is_safe_existing_segment(seg) == True{} : Bool}:
  match seg:
    case Fs.Normal{reserved, windows_unsafe, symlink}:
      match reserved windows_unsafe symlink:
        case False{} False{} False{}:
          {==}
        case False{} False{} True{}:
          empty_elim({False{} == True{} : Bool}, absurd_false_eq_true(ok))
        case False{} True{} _:
          empty_elim({Bool.not(symlink) == True{} : Bool}, absurd_false_eq_true(ok))
        case True{} _ _:
          empty_elim({False{} == True{} : Bool}, absurd_false_eq_true(ok))
    case Fs.CurDir{}:
      ok
    case Fs.ParentDir{}:
      ok
    case Fs.RootPrefix{}:
      ok

def all_safe_write_implies_existing(
  segs: List<&2, Fs.Segment>,
  ok: {Fs.all_safe_write(segs) == True{} : Bool}
) -> {Fs.all_safe_existing(segs) == True{} : Bool}:
  match segs:
    case Nil{}:
      {==}
    case +h <> +t:
      bool_and_map_true(
        Fs.is_safe_write_segment(h),
        Fs.all_safe_write(t),
        Fs.is_safe_existing_segment(h),
        Fs.all_safe_existing(t),
        ok,
        eh => write_seg_implies_existing_seg(h, eh),
        et => all_safe_write_implies_existing(t, et)
      )

def Laws.fs_write_safe_implies_read_safe(segs, ok):
  match segs:
    case Nil{}:
      ok
    case h <> t:
      all_safe_write_implies_existing(h <> t, ok)

def Laws.fs_parent_escape_rejected(rest):
  {==}

def Laws.fs_normalize_rejects_reserved(segs, depth, has_res):
  match segs:
    case Nil{}:
      empty_elim({Fs.normalize_step(Nil{}, depth) == None{} : Maybe<&2, Nat>}, absurd_false_eq_true(has_res))
    case h <> t:
      match h:
        case Fs.RootPrefix{}:
          {==}
        case Fs.CurDir{}:
          Laws.fs_normalize_rejects_reserved(t, depth, has_res)
        case Fs.ParentDir{}:
          match depth:
            case 0n:
              {==}
            case 1n+d:
              Laws.fs_normalize_rejects_reserved(t, d, has_res)
        case Fs.Normal{reserved, _, _}:
          match reserved:
            case True{}:
              {==}
            case False{}:
              Laws.fs_normalize_rejects_reserved(t, 1n+depth, has_res)

def Laws.fs_parallel_write_tree_implies_read_tree(tree, ok):
  match tree:
    case Fs.PathLeaf{path}:
      Laws.fs_write_safe_implies_read_safe(path, ok)
    case Fs.PathNode{+left, +right}:
      bool_and_map_true(
        Fs.validate_write_tree(left),
        Fs.validate_write_tree(right),
        Fs.validate_existing_tree(left),
        Fs.validate_existing_tree(right),
        ok,
        el => Laws.fs_parallel_write_tree_implies_read_tree(left, el),
        er => Laws.fs_parallel_write_tree_implies_read_tree(right, er)
      )

# --- 3. Lossless Editor Buffer Proofs ---------------------------------------

def encode_normalize_lines_id(
  lines: List<&2, Ed.RawLine>,
  +preferred: Ed.LineEnding
) -> {Ed.encode_lines(Ed.normalize_lines(lines), Ed.extract_endings(lines), preferred) == lines : List<&2, Ed.RawLine>}:
  match lines:
    case Nil{}:
      {==}
    case Ed.RLine{content, ending} <> t:
      match ending:
        case None{}:
          %encode_normalize_lines_id(t, preferred) : {Ed.RLine{content, None{}} <> Ed.encode_lines(Ed.normalize_lines(t), Ed.extract_endings(t), preferred) == Ed.RLine{content, None{}} <> _ : List<&2, Ed.RawLine>}
          {==}
        case Some{e}:
          %encode_normalize_lines_id(t, preferred) : {Ed.RLine{content, Some{e}} <> Ed.encode_lines(Ed.normalize_lines(t), Ed.extract_endings(t), preferred) == Ed.RLine{content, Some{e}} <> _ : List<&2, Ed.RawLine>}
          {==}

def Laws.editor_lossless_roundtrip(raw, preferred):
  match raw:
    case Ed.Raw{bom, lines}:
      %encode_normalize_lines_id(lines, preferred) : {Ed.Raw{bom, Ed.encode_lines(Ed.normalize_lines(lines), Ed.extract_endings(lines), preferred)} == Ed.Raw{bom, _} : Ed.RawFile}
      {==}

def Laws.editor_edit_preserves_bom(raw, preferred, idx, new_content):
  match raw:
    case Ed.Raw{bom, _}:
      {==}

def extract_encode_edited_endings(
  lines: List<&2, Ed.RawLine>,
  idx: Nat,
  new_content: Nat,
  +preferred: Ed.LineEnding
) -> {Ed.extract_endings(Ed.encode_lines(Ed.edit_norm_lines(Ed.normalize_lines(lines), idx, new_content), Ed.extract_endings(lines), preferred)) == Ed.extract_endings(lines) : List<&2, Ed.LineEnding>}:
  match lines idx:
    case Nil{} _:
      {==}
    case Ed.RLine{_, None{}} <> t 0n:
      %encode_normalize_lines_id(t, preferred) : {Ed.extract_endings(Ed.encode_lines(Ed.normalize_lines(t), Ed.extract_endings(t), preferred)) == Ed.extract_endings(_) : List<&2, Ed.LineEnding>}
      {==}
    case Ed.RLine{_, Some{e}} <> t 0n:
      %encode_normalize_lines_id(t, preferred) : {e <> Ed.extract_endings(Ed.encode_lines(Ed.normalize_lines(t), Ed.extract_endings(t), preferred)) == e <> Ed.extract_endings(_) : List<&2, Ed.LineEnding>}
      {==}
    case Ed.RLine{_, None{}} <> t 1n+p:
      extract_encode_edited_endings(t, p, new_content, preferred)
    case Ed.RLine{_, Some{e}} <> t 1n+p:
      %extract_encode_edited_endings(t, p, new_content, preferred) : {e <> Ed.extract_endings(Ed.encode_lines(Ed.edit_norm_lines(Ed.normalize_lines(t), p, new_content), Ed.extract_endings(t), preferred)) == e <> _ : List<&2, Ed.LineEnding>}
      {==}

def Laws.editor_edit_preserves_endings(raw, preferred, idx, new_content):
  match raw:
    case Ed.Raw{_, lines}:
      extract_encode_edited_endings(lines, idx, new_content, preferred)

def Laws.editor_parallel_roundtrip_tree(tree, preferred):
  match tree:
    case Ed.FileLeaf{f}:
      %Laws.editor_lossless_roundtrip(f, preferred) : {Ed.FileLeaf{Ed.encode_buffer(Ed.load_buffer(f, preferred))} == Ed.FileLeaf{_} : Ed.FileTree}
      {==}
    case Ed.FileNode{left, right}:
      %Laws.editor_parallel_roundtrip_tree(left, preferred) : {Ed.FileNode{Ed.roundtrip_tree(left, preferred), Ed.roundtrip_tree(right, preferred)} == Ed.FileNode{_, right} : Ed.FileTree}
      %Laws.editor_parallel_roundtrip_tree(right, preferred) : {Ed.FileNode{Ed.roundtrip_tree(left, preferred), Ed.roundtrip_tree(right, preferred)} == Ed.FileNode{Ed.roundtrip_tree(left, preferred), _} : Ed.FileTree}
      {==}
