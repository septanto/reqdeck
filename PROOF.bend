import Base
import ./spec/variables.bend as Vars
import ./spec/fs_safe.bend as Fs
import ./spec/editor.bend as Ed
import ./spec/code_editor.bend as Ce
import ./spec/gui.bend as Gui
import ./LAWS.bend as Laws

# ============================================================================
# Proofs for all ReqDeck Core & GUI Invariants (PROOF.bend)
#
# Verify with:
#   bend PROOF.bend
#   bend PROOF.bend --verdict
# ============================================================================

# --- Shared proof helpers (Bool & Nat) --------------------------------------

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

def bool_and_true_r(b: Bool) -> {Bool.and(b, True{}) == b : Bool}:
  match b:
    case False{}:
      {==}
    case True{}:
      {==}

def bool_or_false_r(b: Bool) -> {Bool.or(b, False{}) == b : Bool}:
  match b:
    case False{}:
      {==}
    case True{}:
      {==}

def bool_or_true_r(b: Bool) -> {Bool.or(b, True{}) == True{} : Bool}:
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

def bool_and_fst_true(
  a: Bool,
  b: Bool,
  e: {Bool.and(a, b) == True{} : Bool}
) -> {a == True{} : Bool}:
  match a:
    case False{}:
      e
    case True{}:
      {==}

def bool_and_snd_true(
  a: Bool,
  b: Bool,
  e: {Bool.and(a, b) == True{} : Bool}
) -> {b == True{} : Bool}:
  match a:
    case False{}:
      empty_elim({b == True{} : Bool}, absurd_false_eq_true(e))
    case True{}:
      e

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

def svars_ok_pair(
  +b: Bool,
  e: {b == True{} : Bool}
) -> {b == True{} : Bool} & {b == True{} : Bool}:
  match b:
    case True{}:
      ({==}, {==})
    case False{}:
      empty_elim({False{} == True{} : Bool} & {False{} == True{} : Bool}, absurd_false_eq_true(e))

def nat_eq_refl(+n: Nat) -> {Nat.is_eq(n, n) == True{} : Bool}:
  match n:
    case 0n:
      {==}
    case 1n+p:
      nat_eq_refl(p)

def nat_eq_sym(+n: Nat) -> {True{} == Nat.is_eq(n, n) : Bool}:
  match n:
    case 0n:
      {==}
    case 1n+p:
      nat_eq_sym(p)

def nat_ne_succ(+n: Nat) -> {Nat.is_ne(1n+n, n) == True{} : Bool}:
  match n:
    case 0n:
      {==}
    case 1n+p:
      nat_ne_succ(p)

def nat_eq_succ_sym(+n: Nat) -> {False{} == Nat.is_eq(n, 1n+n) : Bool}:
  match n:
    case 0n:
      {==}
    case 1n+p:
      nat_eq_succ_sym(p)

def nat_gt_refl_sym(+n: Nat) -> {False{} == Nat.is_gt(n, n) : Bool}:
  match n:
    case 0n:
      {==}
    case 1n+p:
      nat_gt_refl_sym(p)

def nat_le_zero(n: Nat) -> {Nat.is_le(0n, n) == True{} : Bool}:
  match n:
    case 0n:
      {==}
    case 1n+_:
      {==}

def nat_le_refl(+n: Nat) -> {Nat.is_le(n, n) == True{} : Bool}:
  match n:
    case 0n:
      {==}
    case 1n+p:
      nat_le_refl(p)

def nat_add_zero_sym(a: Nat) -> {a == Nat.add(a, 0n) : Nat}:
  match a:
    case 0n:
      {==}
    case 1n+p:
      %nat_add_zero_sym(p) : {1n+p == 1n+_ : Nat}
      {==}

def nat_le_add_r(a: Nat, b: Nat, c: Nat, h: {Nat.is_le(a, b) == True{} : Bool}) -> {Nat.is_le(a, Nat.add(b, c)) == True{} : Bool}:
  match a b:
    case 0n _:
      nat_le_zero(Nat.add(b, c))
    case 1n+ap 0n:
      empty_elim({Nat.is_le(1n+ap, c) == True{} : Bool}, absurd_false_eq_true(h))
    case 1n+ap 1n+bp:
      nat_le_add_r(ap, bp, c, h)

def nat_le_succ_r(a: Nat, b: Nat, h: {Nat.is_le(a, b) == True{} : Bool}) -> {Nat.is_le(a, 1n+b) == True{} : Bool}:
  match a b:
    case 0n _:
      {==}
    case 1n+ap 0n:
      empty_elim({Nat.is_le(1n+ap, 1n) == True{} : Bool}, absurd_false_eq_true(h))
    case 1n+ap 1n+bp:
      nat_le_succ_r(ap, bp, h)

def nat_sub_le_succ(
  +a: Nat,
  +b: Nat,
  +c: Nat,
  h: {Nat.is_le(a, b) == True{} : Bool}
) -> {Nat.is_le(Nat.sub(a, c), b) == True{} : Bool}:
  match a b c:
    case 0n _ _:
      nat_le_zero(b)
    case 1n+ap 0n _:
      empty_elim({Nat.is_le(Nat.sub(1n+ap, c), 0n) == True{} : Bool}, absurd_false_eq_true(h))
    case 1n+ap 1n+bp 0n:
      h
    case 1n+ap 1n+bp 1n+cp:
      nat_le_succ_r(Nat.sub(ap, cp), bp, nat_sub_le_succ(ap, bp, cp, h))

def nat_le_sub_to_add(
  a: Nat,
  b: Nat,
  c: Nat,
  h1: {Nat.is_le(a, c) == True{} : Bool},
  h2: {Nat.is_le(b, Nat.sub(c, a)) == True{} : Bool}
) -> {Nat.is_le(Nat.add(a, b), c) == True{} : Bool}:
  match a c:
    case 0n 0n:
      h2
    case 0n 1n+cp:
      h2
    case 1n+ap 0n:
      empty_elim({Nat.is_le(1n+Nat.add(ap, b), 0n) == True{} : Bool}, absurd_false_eq_true(h1))
    case 1n+ap 1n+cp:
      nat_le_sub_to_add(ap, b, cp, h1, h2)

def nat_min_le_max(+a: Nat, +b: Nat) -> {Nat.is_le(Nat.min(a, b), Nat.max(a, b)) == True{} : Bool}:
  match a b:
    case 0n 0n:
      {==}
    case 0n 1n+_:
      {==}
    case 1n+_ 0n:
      {==}
    case 1n+ap 1n+bp:
      nat_min_le_max(ap, bp)

# --- 1. Variable Precedence, Secret Safety, Session & ScriptVars Proofs -----

def Laws.vars_script_precedence(s, f, e):
  {==}

def Laws.vars_file_precedence(f, e):
  {==}

def Laws.vars_env_fallback(e):
  {==}

def Laws.vars_plain_ref_ignores_process_and_response(s, f, e, p1, p2, r1, r2):
  {==}

def Laws.vars_process_env_ignores_layers_and_response(s1, f1, e1, r1, s2, f2, e2, r2, p):
  match p:
    case None{}:
      {==}
    case Some{_}:
      {==}

def Laws.vars_response_ref_ignores_layers_and_process(s1, f1, e1, p1, s2, f2, e2, p2, r):
  match r:
    case None{}:
      {==}
    case Some{_}:
      {==}

def Laws.vars_script_never_reexpands(raw_id, expanded_id, touches_secret, expand_ok):
  {==}

def Laws.vars_process_env_never_reexpands(raw_id, expanded_id, touches_secret, expand_ok):
  {==}

def Laws.vars_response_ref_never_reexpands(raw_id, expanded_id, touches_secret, expand_ok):
  {==}

def Laws.vars_secret_script_masked(s, f, e, p):
  {==}

def Laws.vars_secret_env_masked(e, p):
  {==}

def Laws.vars_transitive_secret_file_masked(is_secret, raw_id, expanded_id, expand_ok, e, p):
  {==}

def Laws.vars_transitive_secret_env_masked(raw_id, expanded_id, expand_ok, p):
  {==}

def Laws.vars_nonsecret_script_template_unmasked(raw_id, expanded_id, expand_ok, f, e, p):
  {==}

def Laws.vars_secret_process_env_masked(v):
  {==}

def Laws.vars_clear_session_drops_script_layer(is_secret, s, f, e, p):
  {==}

def inspect_resolved_sound_step(
  +is_secret: Bool,
  +layer: Vars.VarLayer,
  +val: Vars.RawVal
) -> {Vars.layered_inspection_sound_for(Vars.resolved_must_mask(is_secret, layer, val), Vars.inspect_resolved(Vars.is_masked_var(layer, is_secret), layer, val)) == True{} : Bool}:
  match is_secret layer val:
    case True{} Vars.Script{} _:
      {==}
    case False{} Vars.Script{} _:
      {==}
    case _ Vars.File{} Vars.LiteralVal{_}:
      {==}
    case _ Vars.File{} Vars.TemplateVal{_, _, True{}, _}:
      {==}
    case _ Vars.File{} Vars.TemplateVal{_, _, False{}, _}:
      {==}
    case True{} Vars.Environment{} _:
      {==}
    case False{} Vars.Environment{} Vars.LiteralVal{_}:
      {==}
    case False{} Vars.Environment{} Vars.TemplateVal{_, _, True{}, _}:
      {==}
    case False{} Vars.Environment{} Vars.TemplateVal{_, _, False{}, _}:
      {==}

def maybe_layered_sound_lemma(
  +is_secret: Bool,
  +res: Maybe<&2, Vars.ResolvedVar>
) -> {Vars.maybe_layered_sound(is_secret, res, Vars.inspect_maybe_resolved(is_secret, res)) == True{} : Bool}:
  match res:
    case None{}:
      {==}
    case Some{Vars.Resolved{+val, +layer}}:
      inspect_resolved_sound_step(is_secret, layer, val)

def process_inspection_sound_lemma(
  +is_secret: Bool,
  +proc: Maybe<&2, Vars.RawVal>
) -> {Vars.process_inspection_sound(is_secret, proc, Vars.inspect_process_env(proc, is_secret)) == True{} : Bool}:
  match is_secret proc:
    case _ None{}:
      {==}
    case True{} Some{_}:
      {==}
    case False{} Some{_}:
      {==}

def Laws.vars_inspect_slot_sound(slot):
  match slot:
    case Vars.Slot{+is_secret, +script, +file, +env, +proc}:
      bool_and_both_true(
        Vars.maybe_layered_sound(is_secret, Vars.resolve_raw_layer(script, file, env), Vars.inspect_maybe_resolved(is_secret, Vars.resolve_raw_layer(script, file, env))),
        Vars.process_inspection_sound(is_secret, proc, Vars.inspect_process_env(proc, is_secret)),
        maybe_layered_sound_lemma(is_secret, Vars.resolve_raw_layer(script, file, env)),
        process_inspection_sound_lemma(is_secret, proc)
      )

def Laws.vars_parallel_tree_sound(tree):
  match tree:
    case Vars.SlotLeaf{+slot}:
      Laws.vars_inspect_slot_sound(slot)
    case Vars.SlotNode{+left, +right}:
      bool_and_both_true(
        Vars.tree_inspection_sound(left, Vars.inspect_tree(left)),
        Vars.tree_inspection_sound(right, Vars.inspect_tree(right)),
        Laws.vars_parallel_tree_sound(left),
        Laws.vars_parallel_tree_sound(right)
      )

def Laws.session_reset_clears_and_bumps_gen(s, next_env):
  match s:
    case Vars.WsSession{_, _, _, +gen}:
      nat_ne_succ(gen)

def Laws.session_stale_worker_rejected(s, next_env, delta_vars, delta_resp):
  match s:
    case Vars.WsSession{_, _, _, +gen}:
      %nat_eq_succ_sym(gen) : {Vars.accept_in_session_step(_, Vars.WsSession{next_env, 0n, 0n, 1n+gen}, delta_vars, delta_resp) == Vars.WsSession{next_env, 0n, 0n, 1n+gen} : Vars.Session}
      {==}

def svars_maybe_ok(m: Maybe<&2, Vars.ScriptVarsState>) -> Bool:
  match m:
    case None{}:
      True{}
    case Some{sv}:
      Vars.svars_within_limits(sv)

def svars_step_check_maybe_ok(
  ok: Bool,
  +next_e: Nat,
  +next_b: Nat,
  +max_e: Nat,
  +max_b: Nat,
  h: {ok == Bool.and(Nat.is_le(next_e, max_e), Nat.is_le(next_b, max_b)) : Bool}
) -> {svars_maybe_ok(Vars.svars_step_check(ok, next_e, next_b, max_e, max_b)) == True{} : Bool}:
  match ok:
    case False{}:
      {==}
    case True{}:
      Equal.sym(Bool, True{}, Bool.and(Nat.is_le(next_e, max_e), Nat.is_le(next_b, max_b)), h)

def svars_apply_one_preserves(
  sv: Vars.ScriptVarsState,
  op: Vars.OverlayOp,
  ok: {Vars.svars_within_limits(sv) == True{} : Bool}
) -> {svars_maybe_ok(Vars.svars_apply_one(sv, op)) == True{} : Bool}:
  match sv op:
    case Vars.SVars{+entries, +total_bytes, +max_entries, +max_bytes} Vars.OpSetNew{+bytes}:
      svars_step_check_maybe_ok(
        Bool.and(Nat.is_le(1n+entries, max_entries), Nat.is_le(Nat.add(total_bytes, bytes), max_bytes)),
        1n+entries,
        Nat.add(total_bytes, bytes),
        max_entries,
        max_bytes,
        {==}
      )
    case Vars.SVars{+entries, +total_bytes, +max_entries, +max_bytes} Vars.OpUnsetExisting{+bytes}:
      bool_and_map_true(
        Nat.is_le(entries, max_entries),
        Nat.is_le(total_bytes, max_bytes),
        Nat.is_le(Nat.sub(entries, 1n), max_entries),
        Nat.is_le(Nat.sub(total_bytes, bytes), max_bytes),
        ok,
        he => nat_sub_le_succ(entries, max_entries, 1n, he),
        hb => nat_sub_le_succ(total_bytes, max_bytes, bytes, hb)
      )

def svars_apply_opt_preserves(
  acc: Maybe<&2, Vars.ScriptVarsState>,
  op: Vars.OverlayOp,
  ok: {svars_maybe_ok(acc) == True{} : Bool}
) -> {svars_maybe_ok(Vars.svars_apply_opt(acc, op)) == True{} : Bool}:
  match acc:
    case None{}:
      {==}
    case Some{sv}:
      svars_apply_one_preserves(sv, op, ok)

def svars_apply_draft_preserves(
  ops: List<&2, Vars.OverlayOp>,
  +acc: Maybe<&2, Vars.ScriptVarsState>,
  ok: {svars_maybe_ok(acc) == True{} : Bool}
) -> {svars_maybe_ok(Vars.svars_apply_draft(ops, acc)) == True{} : Bool}:
  match ops:
    case Nil{}:
      ok
    case +op <> rest:
      svars_apply_draft_preserves(rest, Vars.svars_apply_opt(acc, op), svars_apply_opt_preserves(acc, op, ok))

def svars_commit_preserves(
  orig: Vars.ScriptVarsState,
  draft: Maybe<&2, Vars.ScriptVarsState>,
  h_orig: {Vars.svars_within_limits(orig) == True{} : Bool},
  h_draft: {svars_maybe_ok(draft) == True{} : Bool}
) -> {Vars.svars_within_limits(Vars.apply_result_state(Vars.svars_commit(orig, draft))) == True{} : Bool}:
  match draft:
    case None{}:
      h_orig
    case Some{_}:
      h_draft

def svars_commit_pair(
  +sv: Vars.ScriptVarsState,
  +ops: List<&2, Vars.OverlayOp>,
  pair: {Vars.svars_within_limits(sv) == True{} : Bool} & {Vars.svars_within_limits(sv) == True{} : Bool}
) -> {Vars.svars_within_limits(Vars.apply_result_state(Vars.svars_apply_atomic(sv, ops))) == True{} : Bool}:
  match pair:
    case (ok1, ok2):
      svars_commit_preserves(
        sv,
        Vars.svars_apply_draft(ops, Some{sv}),
        ok1,
        svars_apply_draft_preserves(ops, Some{sv}, ok2)
      )

def Laws.svars_apply_atomic_preserves_limits(sv, ops, ok):
  svars_commit_pair(sv, ops, svars_ok_pair(Vars.svars_within_limits(sv), ok))

def Laws.svars_apply_atomic_err_unchanged(sv, ops, failed):
  %Equal.sym(Maybe<&2, Vars.ScriptVarsState>, Vars.svars_apply_draft(ops, Some{sv}), None{}, failed) : {Vars.svars_commit(sv, _) == Vars.ApplyErr{sv} : Vars.ApplyResult}
  {==}

# --- 2. Workspace Path Safety, Normalization, PathMutation & File Ops Proofs -

def Laws.fs_empty_path_rejected():
  {==}

def Laws.fs_root_prefix_rejected(rest):
  {==}

def all_safe_existing_non_normal_false(
  segs: List<&2, Fs.Segment>,
  has_nn: {Fs.has_non_normal(segs) == True{} : Bool}
) -> {Fs.all_safe_existing(segs) == False{} : Bool}:
  match segs:
    case Nil{}:
      empty_elim({True{} == False{} : Bool}, absurd_false_eq_true(has_nn))
    case h <> +t:
      match h:
        case Fs.Normal{reserved, _, symlink}:
          bool_and_congr_false_r(
            Bool.and(Bool.not(reserved), Bool.not(symlink)),
            Fs.all_safe_existing(t),
            all_safe_existing_non_normal_false(t, has_nn)
          )
        case Fs.CurDir{}:
          {==}
        case Fs.ParentDir{}:
          {==}
        case Fs.RootPrefix{}:
          {==}

def Laws.fs_non_normal_always_rejected(segs, has_nn):
  match segs:
    case Nil{}:
      {==}
    case h <> t:
      all_safe_existing_non_normal_false(h <> t, has_nn)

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

def Laws.fs_root_rejects_reserved(segs, has_res):
  match segs:
    case Nil{}:
      empty_elim({True{} == False{} : Bool}, absurd_false_eq_true(has_res))
    case h <> t:
      match h:
        case Fs.Normal{reserved, _, _}:
          match reserved:
            case True{}:
              {==}
            case False{}:
              Laws.fs_root_rejects_reserved(t, has_res)
        case Fs.CurDir{}:
          Laws.fs_root_rejects_reserved(t, has_res)
        case Fs.ParentDir{}:
          Laws.fs_root_rejects_reserved(t, has_res)
        case Fs.RootPrefix{}:
          Laws.fs_root_rejects_reserved(t, has_res)

def Laws.fs_parent_escape_rejected(rest):
  {==}

def Laws.fs_depth_underflow_always_rejected(segs, depth, underflows):
  match segs:
    case Nil{}:
      empty_elim({Fs.normalize_step(Nil{}, depth) == None{} : Maybe<&2, Nat>}, absurd_false_eq_true(underflows))
    case h <> t:
      match h:
        case Fs.RootPrefix{}:
          {==}
        case Fs.CurDir{}:
          Laws.fs_depth_underflow_always_rejected(t, depth, underflows)
        case Fs.ParentDir{}:
          match depth:
            case 0n:
              {==}
            case 1n+d:
              Laws.fs_depth_underflow_always_rejected(t, d, underflows)
        case Fs.Normal{reserved, _, _}:
          match reserved:
            case True{}:
              {==}
            case False{}:
              Laws.fs_depth_underflow_always_rejected(t, 1n+depth, underflows)

def Laws.fs_normalize_positive_depth(segs, depth):
  match segs:
    case Nil{}:
      match depth:
        case 0n:
          {==}
        case 1n+d:
          match d:
            case 0n:
              {==}
            case 1n+_:
              {==}
    case h <> t:
      match h:
        case Fs.RootPrefix{}:
          {==}
        case Fs.CurDir{}:
          Laws.fs_normalize_positive_depth(t, depth)
        case Fs.ParentDir{}:
          match depth:
            case 0n:
              {==}
            case 1n+d:
              Laws.fs_normalize_positive_depth(t, d)
        case Fs.Normal{reserved, _, _}:
          match reserved:
            case True{}:
              {==}
            case False{}:
              Laws.fs_normalize_positive_depth(t, 1n+depth)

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

def Laws.fs_pm_file_rename_never_deletes(old, new, path):
  {==}

def Laws.fs_pm_dir_rename_never_deletes(old, new, path):
  {==}

def Laws.fs_pm_file_delete_never_rewrites(target, path):
  {==}

def Laws.fs_pm_dir_delete_never_rewrites(target, path):
  {==}

def pm_rewrite_eq_is_some(eq: Bool, new: List<&2, Nat>) -> {eq == Bool.or(Fs.maybe_is_some_path(Fs.pm_rewrite_eq(eq, new)), False{}) : Bool}:
  match eq:
    case False{}:
      {==}
    case True{}:
      {==}

def pm_rewrite_dir_is_some(new: List<&2, Nat>, rest: Maybe<&2, List<&2, Nat>>) -> {Fs.maybe_is_some_path(rest) == Bool.or(Fs.maybe_is_some_path(Fs.pm_rewrite_dir(new, rest)), False{}) : Bool}:
  match rest:
    case None{}:
      {==}
    case Some{_}:
      {==}

def Laws.fs_pm_affects_equiv(m, path):
  match m:
    case Fs.FileRenamed{old, new}:
      pm_rewrite_eq_is_some(Fs.path_eq(path, old), new)
    case Fs.DirRenamed{old, new}:
      pm_rewrite_dir_is_some(new, Fs.strip_prefix(old, path))
    case Fs.FileDeleted{_}:
      {==}
    case Fs.DirDeleted{_}:
      {==}

def Laws.fs_pm_delete_never_noop(target):
  {==}

def Laws.fs_noclobber_rejects_distinct_existing(is_symlink):
  match is_symlink:
    case True{}:
      {==}
    case False{}:
      {==}

def Laws.fs_rename_dir_rejects_into_self(src, dst, dest_exists, same_id, is_symlink, diff, sub):
  %Equal.sym(Bool, Fs.path_eq(src, dst), False{}, diff) : {Fs.allow_rename_dir_step(_, Fs.path_starts_with(dst, src), dest_exists, same_id, is_symlink) == False{} : Bool}
  %Equal.sym(Bool, Fs.path_starts_with(dst, src), True{}, sub) : {Fs.allow_rename_dir_step(False{}, _, dest_exists, same_id, is_symlink) == False{} : Bool}
  {==}

# --- 3. Lossless Editor Buffer, Preferred Ending & Save Guards Proofs -------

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

def Laws.editor_lossless_roundtrip(raw):
  match raw:
    case Ed.Raw{bom, +lines}:
      %encode_normalize_lines_id(lines, Ed.compute_preferred_ending(Ed.extract_endings(lines))) : {Ed.Raw{bom, Ed.encode_lines(Ed.normalize_lines(lines), Ed.extract_endings(lines), Ed.compute_preferred_ending(Ed.extract_endings(lines)))} == Ed.Raw{bom, _} : Ed.RawFile}
      {==}

def Laws.editor_edit_preserves_bom(raw, idx, new_content):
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

def Laws.editor_edit_preserves_endings(raw, idx, new_content):
  match raw:
    case Ed.Raw{_, +lines}:
      extract_encode_edited_endings(lines, idx, new_content, Ed.compute_preferred_ending(Ed.extract_endings(lines)))

def extract_encode_append_endings(
  lines: List<&2, Ed.RawLine>,
  new_content: Nat,
  +preferred: Ed.LineEnding
) -> {Ed.extract_endings(Ed.encode_lines(Ed.append_norm_line(Ed.normalize_lines(lines), new_content), Ed.extract_endings(lines), preferred)) == Ed.snoc_ending(Ed.extract_endings(lines), preferred) : List<&2, Ed.LineEnding>}:
  match lines:
    case Nil{}:
      {==}
    case Ed.RLine{_, None{}} <> t:
      extract_encode_append_endings(t, new_content, preferred)
    case Ed.RLine{_, Some{e}} <> t:
      %extract_encode_append_endings(t, new_content, preferred) : {e <> Ed.extract_endings(Ed.encode_lines(Ed.append_norm_line(Ed.normalize_lines(t), new_content), Ed.extract_endings(t), preferred)) == e <> _ : List<&2, Ed.LineEnding>}
      {==}

def Laws.editor_append_uses_preferred_ending(raw, new_content):
  match raw:
    case Ed.Raw{_, +lines}:
      extract_encode_append_endings(lines, new_content, Ed.compute_preferred_ending(Ed.extract_endings(lines)))

def Laws.editor_majority_tie_prefers_lf(count):
  %nat_gt_refl_sym(count) : {Ed.pick_preferred(_) == Ed.LF{} : Ed.LineEnding}
  {==}

def Laws.editor_parallel_roundtrip_tree(tree):
  match tree:
    case Ed.FileLeaf{f}:
      %Laws.editor_lossless_roundtrip(f) : {Ed.FileLeaf{Ed.encode_buffer(Ed.load_buffer(f))} == Ed.FileLeaf{_} : Ed.FileTree}
      {==}
    case Ed.FileNode{left, right}:
      %Laws.editor_parallel_roundtrip_tree(left) : {Ed.FileNode{Ed.roundtrip_tree(left), Ed.roundtrip_tree(right)} == Ed.FileNode{_, right} : Ed.FileTree}
      %Laws.editor_parallel_roundtrip_tree(right) : {Ed.FileNode{Ed.roundtrip_tree(left), Ed.roundtrip_tree(right)} == Ed.FileNode{Ed.roundtrip_tree(left), _} : Ed.FileTree}
      {==}

def Laws.editor_save_clean_noop(has_nul, disk_unchanged, bom, body_bytes, max_bytes):
  {==}

def Laws.editor_save_nul_refused(disk_unchanged, bom, body_bytes, max_bytes):
  {==}

def Laws.editor_save_external_change_refused(bom, body_bytes, max_bytes):
  {==}

def Laws.editor_save_size_cap_refused(bom, body_bytes, max_bytes, over):
  %Equal.sym(Bool, Nat.is_gt(Nat.add(body_bytes, Ed.bom_overhead(bom)), max_bytes), True{}, over) : {Ed.save_size_check(_) == Ed.SaveRefused{False{}, True{}} : Ed.SaveOutcome}
  {==}

# --- 4. Code Editor Proofs --------------------------------------------------

def Laws.ce_sel_start_le_end(s):
  match s:
    case Ce.Sel{+a, +h}:
      nat_min_le_max(a, h)

def Laws.ce_sel_move_collapsed(s, pos):
  match s:
    case Ce.Sel{_, _}:
      nat_eq_refl(pos)

def Laws.ce_sel_move_extend_preserves_anchor(s, pos):
  match s:
    case Ce.Sel{_, _}:
      {==}

def Laws.ce_history_record_clears_redo(h, e):
  match h:
    case Ce.Hist{_, _, _}:
      {==}

def take_entries_len_le(+cap: Nat, xs: List<&2, Ce.EditEntry>) -> {Nat.is_le(Ce.entry_len(Ce.take_entries(cap, xs)), cap) == True{} : Bool}:
  match cap xs:
    case 0n Nil{}:
      {==}
    case 0n _ <> _:
      {==}
    case 1n+_ Nil{}:
      {==}
    case 1n+p _ <> t:
      take_entries_len_le(p, t)

def Laws.ce_history_record_bounded(undo, redo, cap, e):
  take_entries_len_le(cap, e <> undo)

def Laws.ce_history_undo_roundtrip(undo, redo, cap_pred, pre, post, bsel, asel):
  %nat_eq_sym(post) : {Ce.undo_check(_, post, pre, post, bsel, asel, Ce.take_entries(cap_pred, undo), Nil{}, 1n+cap_pred) == Ce.StepApplied{pre, bsel, Ce.Hist{Ce.take_entries(cap_pred, undo), Ce.Entry{pre, post, bsel, asel} <> Nil{}, 1n+cap_pred}} : Ce.HistoryStepResult}
  {==}

def Laws.ce_history_redo_roundtrip(rest_undo, redo, cap, pre, post, bsel, asel):
  %nat_eq_sym(pre) : {Ce.redo_check(_, pre, pre, post, bsel, asel, rest_undo, redo, cap) == Ce.StepApplied{post, asel, Ce.Hist{Ce.Entry{pre, post, bsel, asel} <> rest_undo, redo, cap}} : Ce.HistoryStepResult}
  {==}

def Laws.ce_history_stale_undo_safe(rest_undo, redo, cap, pre, post, bsel, asel, buf_text, mismatch):
  %Equal.sym(Bool, Nat.is_eq(buf_text, post), False{}, mismatch) : {Ce.undo_check(_, buf_text, pre, post, bsel, asel, rest_undo, redo, cap) == Ce.StepNoOp{buf_text, Ce.Hist{Nil{}, Nil{}, cap}} : Ce.HistoryStepResult}
  {==}

def cursor_inv(cur_len: Nat, cursor_opt: Maybe<&2, Nat>, sel_len: Nat) -> Bool:
  match cursor_opt:
    case None{}:
      True{}
    case Some{off}:
      Nat.is_le(Nat.add(off, sel_len), cur_len)

def cursor_inv_grow(
  cur_len: Nat,
  n: Nat,
  cursor_opt: Maybe<&2, Nat>,
  sel_len: Nat,
  h: {cursor_inv(cur_len, cursor_opt, sel_len) == True{} : Bool}
) -> {cursor_inv(Nat.add(cur_len, n), cursor_opt, sel_len) == True{} : Bool}:
  match cursor_opt:
    case None{}:
      {==}
    case Some{off}:
      nat_le_add_r(Nat.add(off, sel_len), cur_len, n, h)

def nat_le_add_zero_refl(+n: Nat) -> {Nat.is_le(Nat.add(n, 0n), n) == True{} : Bool}:
  %nat_add_zero_sym(n) : {Nat.is_le(_, n) == True{} : Bool}
  nat_le_refl(n)

def expand_snippet_go_in_bounds(
  toks: List<&2, Ce.SnippetToken>,
  +cur_len: Nat,
  +cursor_opt: Maybe<&2, Nat>,
  +sel_len: Nat,
  inv: {cursor_inv(cur_len, cursor_opt, sel_len) == True{} : Bool}
) -> {Ce.snippet_in_bounds(Ce.expand_snippet_go(toks, cur_len, cursor_opt, sel_len)) == True{} : Bool}:
  match toks:
    case Nil{}:
      match cursor_opt:
        case None{}:
          nat_le_add_zero_refl(cur_len)
        case Some{_}:
          inv
    case tok <> rest:
      match tok:
        case Ce.TextRun{+n}:
          expand_snippet_go_in_bounds(
            rest,
            Nat.add(cur_len, n),
            cursor_opt,
            sel_len,
            cursor_inv_grow(cur_len, n, cursor_opt, sel_len, inv)
          )
        case Ce.CaretMarker{}:
          match cursor_opt:
            case None{}:
              expand_snippet_go_in_bounds(rest, cur_len, Some{cur_len}, 0n, nat_le_add_zero_refl(cur_len))
            case Some{+off}:
              expand_snippet_go_in_bounds(rest, cur_len, Some{off}, sel_len, inv)
        case Ce.PlaceholderMarker{+n}:
          match cursor_opt:
            case None{}:
              expand_snippet_go_in_bounds(rest, Nat.add(cur_len, n), Some{cur_len}, n, nat_le_refl(Nat.add(cur_len, n)))
            case Some{+off}:
              expand_snippet_go_in_bounds(
                rest,
                Nat.add(cur_len, n),
                Some{off},
                sel_len,
                nat_le_add_r(Nat.add(off, sel_len), cur_len, n, inv)
              )

def Laws.ce_snippet_cursor_in_bounds(toks):
  expand_snippet_go_in_bounds(toks, 0n, None{}, 0n, {==})

def Laws.ce_parallel_snippets_in_bounds(tree):
  match tree:
    case Ce.SnippetLeaf{toks}:
      Laws.ce_snippet_cursor_in_bounds(toks)
    case Ce.SnippetNode{+left, +right}:
      bool_and_both_true(
        Ce.all_snippets_in_bounds(left),
        Ce.all_snippets_in_bounds(right),
        Laws.ce_parallel_snippets_in_bounds(left),
        Laws.ce_parallel_snippets_in_bounds(right)
      )

# --- 5. GUI State-Machine Proofs --------------------------------------------

def keep_fitting_count_le(
  fits: Bool,
  head: Gui.CacheEntry,
  tail: List<&2, Gui.CacheEntry>,
  re: Nat,
  h_tail: {Nat.is_le(Gui.entry_count(tail), re) == True{} : Bool}
) -> {Nat.is_le(Gui.entry_count(Gui.keep_fitting_prefix(fits, head, tail)), 1n+re) == True{} : Bool}:
  match fits:
    case False{}:
      {==}
    case True{}:
      h_tail

def take_fitting_count_le(
  +re: Nat,
  +rb: Nat,
  entries: List<&2, Gui.CacheEntry>
) -> {Nat.is_le(Gui.entry_count(Gui.take_fitting(re, rb, entries)), re) == True{} : Bool}:
  match re entries:
    case 0n Nil{}:
      {==}
    case 0n _ <> _:
      {==}
    case 1n+_ Nil{}:
      {==}
    case 1n+rep Gui.CEntry{k, p, s, +b} <> +rest:
      keep_fitting_count_le(
        Nat.is_le(b, rb),
        Gui.CEntry{k, p, s, b},
        Gui.take_fitting(rep, Nat.sub(rb, b), rest),
        rep,
        take_fitting_count_le(rep, Nat.sub(rb, b), rest)
      )

def keep_fitting_bytes_le(
  fits: Bool,
  k: Nat,
  p: Nat,
  s: Nat,
  +b: Nat,
  tail: List<&2, Gui.CacheEntry>,
  +rb: Nat,
  h_fits: {fits == Nat.is_le(b, rb) : Bool},
  h_tail: {Nat.is_le(Gui.total_cache_bytes(tail), Nat.sub(rb, b)) == True{} : Bool}
) -> {Nat.is_le(Gui.total_cache_bytes(Gui.keep_fitting_prefix(fits, Gui.CEntry{k, p, s, b}, tail)), rb) == True{} : Bool}:
  match fits:
    case False{}:
      nat_le_zero(rb)
    case True{}:
      nat_le_sub_to_add(
        b,
        Gui.total_cache_bytes(tail),
        rb,
        Equal.sym(Bool, True{}, Nat.is_le(b, rb), h_fits),
        h_tail
      )

def take_fitting_bytes_le(
  +re: Nat,
  +rb: Nat,
  entries: List<&2, Gui.CacheEntry>
) -> {Nat.is_le(Gui.total_cache_bytes(Gui.take_fitting(re, rb, entries)), rb) == True{} : Bool}:
  match re entries:
    case 0n Nil{}:
      nat_le_zero(rb)
    case 0n _ <> _:
      nat_le_zero(rb)
    case 1n+_ Nil{}:
      nat_le_zero(rb)
    case 1n+rep Gui.CEntry{k, p, s, +b} <> +rest:
      keep_fitting_bytes_le(
        Nat.is_le(b, rb),
        k, p, s, b,
        Gui.take_fitting(rep, Nat.sub(rb, b), rest),
        rb,
        {==},
        take_fitting_bytes_le(rep, Nat.sub(rb, b), rest)
      )

def cache_insert_step_bounded(
  fits_budget: Bool,
  +detached: List<&2, Gui.CacheEntry>,
  k: Nat,
  p: Nat,
  s: Nat,
  +b: Nat,
  +max_entries: Nat,
  +max_bytes: Nat,
  h_fits: {fits_budget == Nat.is_le(b, max_bytes) : Bool}
) -> {Gui.cache_within_bounds(Gui.cache_insert_step(fits_budget, detached, Gui.CEntry{k, p, s, b}, b, max_entries, max_bytes)) == True{} : Bool}:
  match fits_budget:
    case False{}:
      bool_and_both_true(
        Nat.is_le(Gui.entry_count(Gui.take_fitting(max_entries, max_bytes, detached)), max_entries),
        Nat.is_le(Gui.total_cache_bytes(Gui.take_fitting(max_entries, max_bytes, detached)), max_bytes),
        take_fitting_count_le(max_entries, max_bytes, detached),
        take_fitting_bytes_le(max_entries, max_bytes, detached)
      )
    case True{}:
      match max_entries:
        case 0n:
          nat_le_zero(max_bytes)
        case 1n+cap_rest:
          bool_and_both_true(
            Nat.is_le(Gui.entry_count(Gui.take_fitting(cap_rest, Nat.sub(max_bytes, b), detached)), cap_rest),
            Nat.is_le(Nat.add(b, Gui.total_cache_bytes(Gui.take_fitting(cap_rest, Nat.sub(max_bytes, b), detached))), max_bytes),
            take_fitting_count_le(cap_rest, Nat.sub(max_bytes, b), detached),
            nat_le_sub_to_add(
              b,
              Gui.total_cache_bytes(Gui.take_fitting(cap_rest, Nat.sub(max_bytes, b), detached)),
              max_bytes,
              Equal.sym(Bool, True{}, Nat.is_le(b, max_bytes), h_fits),
              take_fitting_bytes_le(cap_rest, Nat.sub(max_bytes, b), detached)
            )
          )

def Laws.gui_cache_insert_bounded(c, e):
  match c e:
    case Gui.PCache{entries, +max_entries, +max_bytes} Gui.CEntry{+k, p, s, +b}:
      cache_insert_step_bounded(
        Nat.is_le(b, max_bytes),
        Gui.detach_key(entries, k),
        k, p, s, b,
        max_entries,
        max_bytes,
        {==}
      )

def Laws.gui_cache_take_rejects_stale_sig(k, p, stored_sig, expected_sig, b, rest, max_e, max_b, stale):
  %nat_eq_sym(k) : {Gui.cache_take_step(_, Gui.CEntry{k, p, stored_sig, b}, stored_sig, expected_sig, Gui.cache_take_entries(rest, k, expected_sig)) == None{} : Maybe<&2, Gui.CacheEntry>}
  %Equal.sym(Bool, Nat.is_eq(stored_sig, expected_sig), False{}, stale) : {Gui.match_sig_take(_, Gui.CEntry{k, p, stored_sig, b}) == None{} : Maybe<&2, Gui.CacheEntry>}
  {==}

def Laws.gui_session_reset_clears_and_bumps_gen(s):
  match s:
    case Gui.RSession{_, _, _, _, _, _, +gen, _, _, _, _, _, _}:
      nat_ne_succ(gen)

def Laws.gui_session_stale_worker_discarded(s, sig, bytes):
  match s:
    case Gui.RSession{_, _, _, _, _, _, +gen, _, _, _, +cache, _, _}:
      %nat_eq_succ_sym(gen) : {Gui.poll_worker_step(_, Gui.RSession{False{}, 0n, 0n, 0n, False{}, 0n, 1n+gen, None{}, None{}, Gui.PanelEmpty{}, Gui.cache_clear(cache), False{}, 0n}, sig, bytes) == Gui.RSession{False{}, 0n, 0n, 0n, False{}, 0n, 1n+gen, None{}, None{}, Gui.PanelEmpty{}, Gui.cache_clear(cache), False{}, 0n} : Gui.ReqSession}
      {==}

def Laws.gui_session_stash_never_stores_empty(hw, wg, wid, wp, hsa, sap, pg, pid, pp, cache, hro, rop):
  match pid pp:
    case None{} _:
      {==}
    case Some{_} None{}:
      {==}
    case Some{_} Some{_}:
      {==}

def Laws.gui_session_stash_never_stores_pending(hw, wg, wid, wp, hsa, sap, pg, pid, pp, cache, hro, rop):
  match pid pp:
    case None{} _:
      {==}
    case Some{_} None{}:
      {==}
    case Some{_} Some{_}:
      {==}

def sync_panel_with_stashed_pending(
  stashed: Gui.ReqSession,
  active_id: Nat,
  active_path: Nat
) -> {Gui.session_panel_content(Gui.sync_panel_with_stashed(True{}, stashed, active_id, active_path)) == Gui.PanelPending{} : Gui.PanelContent}:
  match stashed:
    case Gui.RSession{_, _, _, _, _, _, _, _, _, _, _, _, _}:
      {==}

def Laws.gui_session_sync_restores_pending(pg, wid, wp, hsa, sap, pid, pp, content, cache, hro, rop, active_path):
  %nat_eq_sym(pg) : {Gui.session_panel_content(Gui.sync_panel_with_stashed(Bool.and(_, Nat.is_eq(wid, wid)), Gui.stash_displayed(Gui.RSession{True{}, pg, wid, wp, hsa, sap, pg, pid, pp, content, cache, hro, rop}), wid, active_path)) == Gui.PanelPending{} : Gui.PanelContent}
  %nat_eq_sym(wid) : {Gui.session_panel_content(Gui.sync_panel_with_stashed(_, Gui.stash_displayed(Gui.RSession{True{}, pg, wid, wp, hsa, sap, pg, pid, pp, content, cache, hro, rop}), wid, active_path)) == Gui.PanelPending{} : Gui.PanelContent}
  sync_panel_with_stashed_pending(
    Gui.stash_displayed(Gui.RSession{True{}, pg, wid, wp, hsa, sap, pg, pid, pp, content, cache, hro, rop}),
    wid,
    active_path
  )

def clear_flag_self_sym(flag: Bool, +p: Nat) -> {False{} == Gui.clear_flag_if_match(flag, p, p) : Bool}:
  match flag:
    case False{}:
      {==}
    case True{}:
      %nat_eq_sym(p) : {False{} == Bool.not(_) : Bool}
      {==}

def keep_entry_no_match(
  eq_p: Bool,
  k: Nat,
  +p: Nat,
  s: Nat,
  b: Nat,
  rest: List<&2, Gui.CacheEntry>,
  +del_path: Nat,
  h_eq: {eq_p == Nat.is_eq(p, del_path) : Bool},
  h_rest: {False{} == Gui.has_path_entry(rest, del_path) : Bool}
) -> {False{} == Gui.has_path_entry(Gui.keep_entry_if(Bool.not(eq_p), Gui.CEntry{k, p, s, b}, rest), del_path) : Bool}:
  match eq_p:
    case True{}:
      h_rest
    case False{}:
      %h_eq : {False{} == Bool.or(_, Gui.has_path_entry(rest, del_path)) : Bool}
      h_rest

def remove_path_entries_clears_sym(
  entries: List<&2, Gui.CacheEntry>,
  +del_path: Nat
) -> {False{} == Gui.has_path_entry(Gui.remove_path_entries(entries, del_path), del_path) : Bool}:
  match entries:
    case Nil{}:
      {==}
    case Gui.CEntry{k, +p, s, b} <> +rest:
      keep_entry_no_match(
        Nat.is_eq(p, del_path),
        k, p, s, b,
        Gui.remove_path_entries(rest, del_path),
        del_path,
        {==},
        remove_path_entries_clears_sym(rest, del_path)
      )

def Laws.gui_session_delete_clears_matching(del_path, hw, wg, wid, hsa, pg, pid, content, entries, max_e, max_b, hro):
  %nat_eq_sym(del_path) : {Bool.and(Bool.not(Gui.session_has_worker(Gui.apply_session_delete_step(_, Gui.clear_flag_if_match(hw, del_path, del_path), wg, wid, del_path, Gui.clear_flag_if_match(hsa, del_path, del_path), del_path, pg, pid, Some{del_path}, content, Gui.PCache{Gui.remove_path_entries(entries, del_path), max_e, max_b}, Gui.clear_flag_if_match(hro, del_path, del_path), del_path))), Bool.and(Bool.not(Gui.session_has_send_all(Gui.apply_session_delete_step(_, Gui.clear_flag_if_match(hw, del_path, del_path), wg, wid, del_path, Gui.clear_flag_if_match(hsa, del_path, del_path), del_path, pg, pid, Some{del_path}, content, Gui.PCache{Gui.remove_path_entries(entries, del_path), max_e, max_b}, Gui.clear_flag_if_match(hro, del_path, del_path), del_path))), Bool.and(Bool.not(Gui.session_has_raw_override(Gui.apply_session_delete_step(_, Gui.clear_flag_if_match(hw, del_path, del_path), wg, wid, del_path, Gui.clear_flag_if_match(hsa, del_path, del_path), del_path, pg, pid, Some{del_path}, content, Gui.PCache{Gui.remove_path_entries(entries, del_path), max_e, max_b}, Gui.clear_flag_if_match(hro, del_path, del_path), del_path))), Bool.not(Gui.has_path_entry(Gui.remove_path_entries(entries, del_path), del_path))))) == True{} : Bool}
  %clear_flag_self_sym(hw, del_path) : {Bool.and(Bool.not(_), Bool.and(Bool.not(Gui.clear_flag_if_match(hsa, del_path, del_path)), Bool.and(Bool.not(Gui.clear_flag_if_match(hro, del_path, del_path)), Bool.not(Gui.has_path_entry(Gui.remove_path_entries(entries, del_path), del_path))))) == True{} : Bool}
  %clear_flag_self_sym(hsa, del_path) : {Bool.and(Bool.not(_), Bool.and(Bool.not(Gui.clear_flag_if_match(hro, del_path, del_path)), Bool.not(Gui.has_path_entry(Gui.remove_path_entries(entries, del_path), del_path)))) == True{} : Bool}
  %clear_flag_self_sym(hro, del_path) : {Bool.and(Bool.not(_), Bool.not(Gui.has_path_entry(Gui.remove_path_entries(entries, del_path), del_path))) == True{} : Bool}
  %remove_path_entries_clears_sym(entries, del_path) : {Bool.not(_) == True{} : Bool}
  {==}

def Laws.gui_session_delete_clears_panel(del_path, hw, wg, wid, wp, hsa, sap, pg, pid, content, cache, hro, rop):
  %nat_eq_sym(del_path) : {Gui.session_panel_content(Gui.apply_session_delete_step(_, Gui.clear_flag_if_match(hw, wp, del_path), wg, wid, wp, Gui.clear_flag_if_match(hsa, sap, del_path), sap, pg, pid, Some{del_path}, content, Gui.cache_delete_path(cache, del_path), Gui.clear_flag_if_match(hro, rop, del_path), rop)) == Gui.PanelEmpty{} : Gui.PanelContent}
  {==}

def Laws.gui_trust_untrusted_script_opens_modal():
  {==}

def Laws.gui_trust_resolution_never_runs_untrusted(action):
  match action:
    case Gui.TrustApprove{}:
      {==}
    case Gui.TrustSendWithout{}:
      {==}
    case Gui.TrustViewScript{}:
      {==}
    case Gui.TrustCancel{}:
      {==}

def Laws.gui_trust_send_without_strips_script():
  {==}

def Laws.gui_parallel_trust_tree_safe(tree):
  match tree:
    case Gui.TrustLeaf{action}:
      Laws.gui_trust_resolution_never_runs_untrusted(action)
    case Gui.TrustNode{+left, +right}:
      bool_and_both_true(
        Gui.all_trust_resolutions_safe(left),
        Gui.all_trust_resolutions_safe(right),
        Laws.gui_parallel_trust_tree_safe(left),
        Laws.gui_parallel_trust_tree_safe(right)
      )

def resize_block_ids_len(
  +target: Nat,
  ids: List<&2, Nat>,
  +next_id: Nat
) -> {Gui.nat_len(Gui.resize_block_ids(target, ids, next_id)) == target : Nat}:
  match target ids:
    case 0n Nil{}:
      {==}
    case 0n _ <> _:
      {==}
    case 1n+p Nil{}:
      %resize_block_ids_len(p, Nil{}, 1n+next_id) : {1n+Gui.nat_len(Gui.resize_block_ids(p, Nil{}, 1n+next_id)) == 1n+_ : Nat}
      {==}
    case 1n+p _ <> t:
      %resize_block_ids_len(p, t, next_id) : {1n+Gui.nat_len(Gui.resize_block_ids(p, t, next_id)) == 1n+_ : Nat}
      {==}

def Laws.gui_cards_sync_exact_length(st, target):
  match st:
    case Gui.Cards{ids, _, _, _, _, +next_id}:
      resize_block_ids_len(target, ids, next_id)

def keep_nat_subset(
  keep: Bool,
  +h: Nat,
  rest: List<&2, Nat>,
  +allowed: List<&2, Nat>,
  h_keep: {keep == Gui.id_in_list(h, allowed) : Bool},
  h_rest: {Gui.subset_of(rest, allowed) == True{} : Bool}
) -> {Gui.subset_of(Gui.keep_nat_if(keep, h, rest), allowed) == True{} : Bool}:
  match keep:
    case False{}:
      h_rest
    case True{}:
      bool_and_both_true(
        Gui.id_in_list(h, allowed),
        Gui.subset_of(rest, allowed),
        Equal.sym(Bool, True{}, Gui.id_in_list(h, allowed), h_keep),
        h_rest
      )

def filter_in_list_subset(
  xs: List<&2, Nat>,
  +allowed: List<&2, Nat>
) -> {Gui.subset_of(Gui.filter_in_list(xs, allowed), allowed) == True{} : Bool}:
  match xs:
    case Nil{}:
      {==}
    case +h <> +t:
      keep_nat_subset(
        Gui.id_in_list(h, allowed),
        h,
        Gui.filter_in_list(t, allowed),
        allowed,
        {==},
        filter_in_list_subset(t, allowed)
      )

def Laws.gui_cards_sync_no_dangling_ids(st, target):
  match st:
    case Gui.Cards{ids, +exp, +body, +drafts, _, +next_id}:
      +new_ids = Gui.resize_block_ids(target, ids, next_id)
      bool_and_both_true(
        Gui.subset_of(Gui.filter_in_list(exp, new_ids), new_ids),
        Bool.and(Gui.subset_of(Gui.filter_in_list(body, new_ids), new_ids), Gui.subset_of(Gui.filter_in_list(drafts, new_ids), new_ids)),
        filter_in_list_subset(exp, new_ids),
        bool_and_both_true(
          Gui.subset_of(Gui.filter_in_list(body, new_ids), new_ids),
          Gui.subset_of(Gui.filter_in_list(drafts, new_ids), new_ids),
          filter_in_list_subset(body, new_ids),
          filter_in_list_subset(drafts, new_ids)
        )
      )

def keep_or_fallback_valid(
  valid: Bool,
  +id: Nat,
  +h: Nat,
  +t: List<&2, Nat>,
  exp: List<&2, Nat>,
  body: List<&2, Nat>,
  drafts: List<&2, Nat>,
  next_id: Nat,
  h_valid: {valid == Gui.id_in_list(id, h <> t) : Bool}
) -> {Gui.card_active_valid(Gui.Cards{h <> t, exp, body, drafts, Gui.keep_or_fallback(valid, id, Some{h}), next_id}) == True{} : Bool}:
  match valid:
    case True{}:
      Equal.sym(Bool, True{}, Gui.id_in_list(id, h <> t), h_valid)
    case False{}:
      %nat_eq_sym(h) : {Bool.or(_, Gui.id_in_list(h, t)) == True{} : Bool}
      {==}

def repair_active_valid(
  active: Maybe<&2, Nat>,
  +ids: List<&2, Nat>,
  exp: List<&2, Nat>,
  body: List<&2, Nat>,
  drafts: List<&2, Nat>,
  next_id: Nat
) -> {Gui.card_active_valid(Gui.Cards{ids, exp, body, drafts, Gui.repair_active(active, ids), next_id}) == True{} : Bool}:
  match active ids:
    case None{} Nil{}:
      {==}
    case Some{_} Nil{}:
      {==}
    case None{} +h <> +t:
      %nat_eq_sym(h) : {Bool.or(_, Gui.id_in_list(h, t)) == True{} : Bool}
      {==}
    case Some{+id} +h <> +t:
      keep_or_fallback_valid(Gui.id_in_list(id, h <> t), id, h, t, exp, body, drafts, next_id, {==})

def sync_block_count_active_valid(
  +new_ids: List<&2, Nat>,
  exp: List<&2, Nat>,
  body: List<&2, Nat>,
  drafts: List<&2, Nat>,
  active: Maybe<&2, Nat>,
  next_id: Nat
) -> {Gui.card_active_valid(Gui.sync_block_count_with(new_ids, exp, body, drafts, active, next_id)) == True{} : Bool}:
  repair_active_valid(
    active,
    new_ids,
    Gui.filter_in_list(exp, new_ids),
    Gui.filter_in_list(body, new_ids),
    Gui.filter_in_list(drafts, new_ids),
    next_id
  )

def Laws.gui_cards_sync_active_valid(st, target):
  match st:
    case Gui.Cards{ids, exp, body, drafts, active, +next_id}:
      sync_block_count_active_valid(
        Gui.resize_block_ids(target, ids, next_id),
        exp,
        body,
        drafts,
        active,
        Nat.add(next_id, target)
      )

def id_in_append_r(
  +x: Nat,
  prefix: List<&2, Nat>,
  +xs: List<&2, Nat>,
  h: {Gui.id_in_list(x, xs) == True{} : Bool}
) -> {Gui.id_in_list(x, Gui.append_nats(prefix, xs)) == True{} : Bool}:
  match prefix:
    case Nil{}:
      h
    case +p <> +pt:
      %Equal.sym(Bool, Gui.id_in_list(x, Gui.append_nats(pt, xs)), True{}, id_in_append_r(x, pt, xs, h)) : {Bool.or(Nat.is_eq(x, p), _) == True{} : Bool}
      bool_or_true_r(Nat.is_eq(x, p))

def id_in_tail(
  +x: Nat,
  +h_el: Nat,
  xs: List<&2, Nat>,
  h: {Gui.id_in_list(x, xs) == True{} : Bool}
) -> {Gui.id_in_list(x, h_el <> xs) == True{} : Bool}:
  %Equal.sym(Bool, Gui.id_in_list(x, xs), True{}, h) : {Bool.or(Nat.is_eq(x, h_el), _) == True{} : Bool}
  bool_or_true_r(Nat.is_eq(x, h_el))

def subset_weaken_head(
  sub: List<&2, Nat>,
  +h_el: Nat,
  +sup: List<&2, Nat>,
  h: {Gui.subset_of(sub, sup) == True{} : Bool}
) -> {Gui.subset_of(sub, h_el <> sup) == True{} : Bool}:
  match sub:
    case Nil{}:
      {==}
    case +x <> +xt:
      bool_and_map_true(
        Gui.id_in_list(x, sup),
        Gui.subset_of(xt, sup),
        Gui.id_in_list(x, h_el <> sup),
        Gui.subset_of(xt, h_el <> sup),
        h,
        ex => id_in_tail(x, h_el, sup, ex),
        et => subset_weaken_head(xt, h_el, sup, et)
      )

def nat_eq_refl_or(+h: Nat, b: Bool) -> {Bool.or(Nat.is_eq(h, h), b) == True{} : Bool}:
  %nat_eq_sym(h) : {Bool.or(_, b) == True{} : Bool}
  {==}

def subset_refl(+xs: List<&2, Nat>) -> {Gui.subset_of(xs, xs) == True{} : Bool}:
  match xs:
    case Nil{}:
      {==}
    case +h <> +t:
      bool_and_both_true(
        Bool.or(Nat.is_eq(h, h), Gui.id_in_list(h, t)),
        Gui.subset_of(t, h <> t),
        nat_eq_refl_or(h, Gui.id_in_list(h, t)),
        subset_weaken_head(t, h, t, subset_refl(t))
      )

def subset_append_r(
  sub: List<&2, Nat>,
  +prefix: List<&2, Nat>,
  +sup: List<&2, Nat>,
  h: {Gui.subset_of(sub, sup) == True{} : Bool}
) -> {Gui.subset_of(sub, Gui.append_nats(prefix, sup)) == True{} : Bool}:
  match sub:
    case Nil{}:
      {==}
    case +x <> +xt:
      bool_and_map_true(
        Gui.id_in_list(x, sup),
        Gui.subset_of(xt, sup),
        Gui.id_in_list(x, Gui.append_nats(prefix, sup)),
        Gui.subset_of(xt, Gui.append_nats(prefix, sup)),
        h,
        ex => id_in_append_r(x, prefix, sup, ex),
        et => subset_append_r(xt, prefix, sup, et)
      )

def Laws.gui_cards_prepend_preserves_ids(st, delta):
  match st:
    case Gui.Cards{+ids, _, _, _, _, next_id}:
      subset_append_r(ids, Gui.gen_fresh_ids(delta, next_id), ids, subset_refl(ids))

def Laws.gui_vars_cache_key_refl(k):
  match k:
    case Gui.VKey{+p, +b, +e}:
      %nat_eq_sym(p) : {Bool.and(_, Bool.and(Nat.is_eq(b, b), Nat.is_eq(e, e))) == True{} : Bool}
      %nat_eq_sym(b) : {Bool.and(_, Nat.is_eq(e, e)) == True{} : Bool}
      nat_eq_refl(e)

def Laws.gui_vars_cache_key_stale_rev_misses(p1, p2, b1, b2, e1, e2, diff_buf):
  %Equal.sym(Bool, Nat.is_eq(b1, b2), False{}, diff_buf) : {Bool.and(Nat.is_eq(p1, p2), Bool.and(_, Nat.is_eq(e1, e2))) == False{} : Bool}
  bool_and_false_r(Nat.is_eq(p1, p2))

def Laws.gui_diag_cache_hit_uses_cached(is_new, is_dirty, elapsed_ready):
  {==}

def Laws.gui_diag_new_file_runs_immediately(is_dirty, elapsed_ready):
  {==}

def Laws.gui_diag_clean_buffer_runs_immediately(is_new, elapsed_ready):
  match is_new:
    case True{}:
      {==}
    case False{}:
      {==}
