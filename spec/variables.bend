import Base

# Formal model of ReqDeck's layered variable resolution, literal non-re-expansion,
# secret masking (direct, transitive, and partial-expansion), response-ref safety,
# WorkspaceSession atomic reset, and ScriptVars bounded atomic apply
# (crates/reqdeck-core/src/env/, workspace/session.rs, script/mod.rs).

# Provenance layer (highest precedence first): Script -> File -> Environment.
type VarLayer is Data:
  Script{}
  File{}
  Environment{}

# How a placeholder references a value:
# - PlainRef:      {{name}}                         (Script -> File -> Environment)
# - ProcessEnvRef: {{$env.NAME}}                    (OS process env only, literal)
# - ResponseRef:   {{req.response.body.$.field}}    (cached response only, literal)
type RefKind is Data:
  PlainRef{}
  ProcessEnvRef{}
  ResponseRef{}

# Abstract representation of a raw value:
# - LiteralVal:  plain text with no unexpanded placeholders
# - TemplateVal: contains {{...}} placeholders:
#     * raw_id:         original unexpanded template token
#     * expanded_id:    result if expansion succeeds
#     * touches_secret: whether expansion visited any secret before finishing/failing
#     * expand_ok:      whether expansion succeeded (False models e.g. missing var error)
type RawVal is Data:
  LiteralVal{id: Nat}
  TemplateVal{raw_id: Nat, expanded_id: Nat, touches_secret: Bool, expand_ok: Bool}

# Result of resolving a variable to its winning raw value and layer.
type ResolvedVar is Data:
  Resolved{val: RawVal, layer: VarLayer}

# Result of resolving a reference (layered, explicit OS process env, or response ref).
type RefResolution is Data:
  FromLayer{val: RawVal, layer: VarLayer}
  FromProcess{val: RawVal}
  FromResponse{val: RawVal}
  Missing{}

# Result of inspecting a variable for UI hover previews / Variables Inspector.
# When `masked` is True, `preview` MUST be None so plaintext secrets never leak.
type VarInspection is Data:
  Inspected{preview: Maybe<&2, Nat>, layer: VarLayer, expanded: Bool, masked: Bool}

# Result of inspecting an explicit OS process environment variable ({{$env.NAME}}).
type ProcessEnvInspection is Data:
  ProcessInspected{preview: Maybe<&2, Nat>, masked: Bool}

# A single variable slot across all active layers plus OS process env.
type VarSlot is Data:
  Slot{
    is_secret_name: Bool,
    script: Maybe<&2, RawVal>,
    file: Maybe<&2, RawVal>,
    env: Maybe<&2, RawVal>,
    proc: Maybe<&2, RawVal>
  }

# Combined inspection outcome for both layered lookup and explicit process env on a slot.
type SlotInspection is Data:
  SlotInsp{
    layered: Maybe<&2, VarInspection>,
    process: Maybe<&2, ProcessEnvInspection>
  }

# Balanced binary tree of variable slots for parallel batch inspection.
type SlotTree is Data:
  SlotLeaf{slot: VarSlot}
  SlotNode{left: SlotTree, right: SlotTree}

# Parallel inspection result tree.
type InspectionTree is Data:
  InspLeaf{result: SlotInspection}
  InspNode{left: InspectionTree, right: InspectionTree}

# Mirrors `reqdeck_core::env::is_masked_var`:
# secret-named variables from Script or Environment layers must be masked.
def is_masked_var(layer: VarLayer, is_secret: Bool) -> Bool:
  match layer:
    case Script{}:
      is_secret
    case File{}:
      False{}
    case Environment{}:
      is_secret

# Mirrors `Variables::resolve_raw_layer`:
# precedence is strictly Script -> File -> Environment.
def resolve_raw_layer(
  script: Maybe<&2, RawVal>,
  file: Maybe<&2, RawVal>,
  env: Maybe<&2, RawVal>
) -> Maybe<&2, ResolvedVar>:
  match script:
    case Some{s}:
      Some{Resolved{s, Script{}}}
    case None{}:
      match file:
        case Some{f}:
          Some{Resolved{f, File{}}}
        case None{}:
          match env:
            case Some{e}:
              Some{Resolved{e, Environment{}}}
            case None{}:
              None{}

def resolved_to_ref(res: Maybe<&2, ResolvedVar>) -> RefResolution:
  match res:
    case Some{Resolved{v, l}}:
      FromLayer{v, l}
    case None{}:
      Missing{}

# Mirrors `Variables::expand` reference dispatch:
# - Plain {{name}} ONLY reads Script -> File -> Environment (never OS process env or responses).
# - Explicit {{$env.NAME}} ONLY reads OS process env.
# - Response ref {{req.response...}} ONLY reads cached response.
def resolve_ref(
  kind: RefKind,
  script: Maybe<&2, RawVal>,
  file: Maybe<&2, RawVal>,
  env: Maybe<&2, RawVal>,
  proc: Maybe<&2, RawVal>,
  resp: Maybe<&2, RawVal>
) -> RefResolution:
  match kind:
    case PlainRef{}:
      resolved_to_ref(resolve_raw_layer(script, file, env))
    case ProcessEnvRef{}:
      match proc:
        case Some{p}:
          FromProcess{p}
        case None{}:
          Missing{}
    case ResponseRef{}:
      match resp:
        case Some{r}:
          FromResponse{r}
        case None{}:
          Missing{}

# Extract the raw (unexpanded) value ID.
def raw_value_id(val: RawVal) -> Nat:
  match val:
    case LiteralVal{id}:
      id
    case TemplateVal{raw_id, _, _, _}:
      raw_id

# Expand a value according to its layer:
# - Script overlay values are ALWAYS literal (never re-expanded for {{...}}).
# - File and Environment expand TemplateVal to `expanded_id` on success, or fall back to
#   `raw_id` for unexpanded display when `expand_ok == False`.
def expand_for_layer(layer: VarLayer, val: RawVal) -> Nat:
  match layer:
    case Script{}:
      raw_value_id(val)
    case File{}:
      match val:
        case LiteralVal{id}:
          id
        case TemplateVal{raw_id, expanded_id, _, expand_ok}:
          match expand_ok:
            case True{}:
              expanded_id
            case False{}:
              raw_id
    case Environment{}:
      match val:
        case LiteralVal{id}:
          id
        case TemplateVal{raw_id, expanded_id, _, expand_ok}:
          match expand_ok:
            case True{}:
              expanded_id
            case False{}:
              raw_id

# OS process env values are ALWAYS literal (never re-expanded for {{...}}).
def expand_process_env(val: RawVal) -> Nat:
  raw_value_id(val)

# Cached # @name response values are ALWAYS literal (never re-expanded for {{...}}).
def expand_response_ref(val: RawVal) -> Nat:
  raw_value_id(val)

# Expand a resolved reference to its effective output token.
def expand_ref_resolution(res: RefResolution) -> Maybe<&2, Nat>:
  match res:
    case FromLayer{val, layer}:
      Some{expand_for_layer(layer, val)}
    case FromProcess{val}:
      Some{expand_process_env(val)}
    case FromResponse{val}:
      Some{expand_response_ref(val)}
    case Missing{}:
      None{}

# Whether a resolved layered value transitively touches a secret during expansion.
# Script values are literal and never expanded, so they never transitively touch a secret.
def val_touches_secret(layer: VarLayer, val: RawVal) -> Bool:
  match layer:
    case Script{}:
      False{}
    case File{}:
      match val:
        case LiteralVal{_}:
          False{}
        case TemplateVal{_, _, touches_secret, _}:
          touches_secret
    case Environment{}:
      match val:
        case LiteralVal{_}:
          False{}
        case TemplateVal{_, _, touches_secret, _}:
          touches_secret

# Whether a resolved value expanded cleanly.
def val_expanded_ok(layer: VarLayer, val: RawVal) -> Bool:
  match layer:
    case Script{}:
      True{}
    case File{}:
      match val:
        case LiteralVal{_}:
          True{}
        case TemplateVal{_, _, _, expand_ok}:
          expand_ok
    case Environment{}:
      match val:
        case LiteralVal{_}:
          True{}
        case TemplateVal{_, _, _, expand_ok}:
          expand_ok

# Mirrors `Variables::inspect`: masks both directly secret vars AND any File/Env var that
# transitively touches a secret (even if expansion subsequently fails with `expand_ok = False`).
def inspect_resolved_step(
  directly_masked: Bool,
  touches_secret: Bool,
  +layer: VarLayer,
  +val: RawVal
) -> VarInspection:
  match directly_masked:
    case True{}:
      Inspected{None{}, layer, False{}, True{}}
    case False{}:
      match touches_secret:
        case True{}:
          Inspected{None{}, layer, val_expanded_ok(layer, val), True{}}
        case False{}:
          Inspected{Some{expand_for_layer(layer, val)}, layer, val_expanded_ok(layer, val), False{}}

def inspect_resolved(directly_masked: Bool, +layer: VarLayer, +val: RawVal) -> VarInspection:
  inspect_resolved_step(directly_masked, val_touches_secret(layer, val), layer, val)

def inspect_maybe_resolved(
  is_secret: Bool,
  res: Maybe<&2, ResolvedVar>
) -> Maybe<&2, VarInspection>:
  match res:
    case None{}:
      None{}
    case Some{Resolved{+val, +layer}}:
      Some{inspect_resolved(is_masked_var(layer, is_secret), layer, val)}

# Mirrors `Variables::inspect` for a variable slot.
def inspect_slot(slot: VarSlot) -> Maybe<&2, VarInspection>:
  match slot:
    case Slot{is_secret, script, file, env, _}:
      inspect_maybe_resolved(is_secret, resolve_raw_layer(script, file, env))

# Mirrors `Variables::inspect_process_env`:
# secret-named OS process env variables always return masked = True and preview = None.
def inspect_process_env(
  proc: Maybe<&2, RawVal>,
  is_secret: Bool
) -> Maybe<&2, ProcessEnvInspection>:
  match proc:
    case None{}:
      None{}
    case Some{val}:
      match is_secret:
        case True{}:
          Some{ProcessInspected{None{}, True{}}}
        case False{}:
          Some{ProcessInspected{Some{expand_process_env(val)}, False{}}}

# Inspect both the layered variable and the process env entry of a slot.
def inspect_slot_full(slot: VarSlot) -> SlotInspection:
  match slot:
    case Slot{+is_secret, script, file, env, proc}:
      SlotInsp{
        inspect_maybe_resolved(is_secret, resolve_raw_layer(script, file, env)),
        inspect_process_env(proc, is_secret)
      }

# Clear session overlay on workspace/environment switch.
def clear_session(slot: VarSlot) -> VarSlot:
  match slot:
    case Slot{is_secret, _, file, env, proc}:
      Slot{is_secret, None{}, file, env, proc}

# --- Input-relative non-leakage specification -------------------------------

# Whether a resolved layered value MUST be masked according to ReqDeck's security policy.
def resolved_must_mask(is_secret: Bool, +layer: VarLayer, val: RawVal) -> Bool:
  Bool.or(is_masked_var(layer, is_secret), val_touches_secret(layer, val))

# Soundness check for a layered inspection against its input `(is_secret, resolved)`:
# 1. If the input must be masked, output MUST have `masked = True` AND `preview = None`.
# 2. Whenever `masked = True`, `preview` MUST be `None`.
def layered_inspection_sound_for(
  must_mask: Bool,
  insp: VarInspection
) -> Bool:
  match must_mask insp:
    case True{} Inspected{None{}, _, _, True{}}:
      True{}
    case True{} _:
      False{}
    case False{} Inspected{None{}, _, _, _}:
      True{}
    case False{} Inspected{Some{_}, _, _, False{}}:
      True{}
    case False{} Inspected{Some{_}, _, _, True{}}:
      False{}

def maybe_layered_sound(
  is_secret: Bool,
  res: Maybe<&2, ResolvedVar>,
  insp: Maybe<&2, VarInspection>
) -> Bool:
  match res insp:
    case None{} None{}:
      True{}
    case Some{Resolved{val, +layer}} Some{i}:
      layered_inspection_sound_for(resolved_must_mask(is_secret, layer, val), i)
    case _ _:
      False{}

def process_inspection_sound(
  is_secret: Bool,
  proc: Maybe<&2, RawVal>,
  insp: Maybe<&2, ProcessEnvInspection>
) -> Bool:
  match is_secret proc insp:
    case _ None{} None{}:
      True{}
    case True{} Some{_} Some{ProcessInspected{None{}, True{}}}:
      True{}
    case True{} Some{_} Some{ProcessInspected{_, _}}:
      False{}
    case False{} Some{_} Some{ProcessInspected{None{}, _}}:
      True{}
    case False{} Some{_} Some{ProcessInspected{Some{_}, False{}}}:
      True{}
    case False{} Some{_} Some{ProcessInspected{Some{_}, True{}}}:
      False{}
    case _ _ _:
      False{}

# End-to-end input-relative security check for a full VarSlot inspection.
def slot_inspection_sound(slot: VarSlot, insp: SlotInspection) -> Bool:
  match slot insp:
    case Slot{+is_secret, script, file, env, proc} SlotInsp{layered, process}:
      Bool.and(
        maybe_layered_sound(is_secret, resolve_raw_layer(script, file, env), layered),
        process_inspection_sound(is_secret, proc, process)
      )

# Parallel inspection over a tree of variable slots (fork-join parallelism).
def inspect_tree(tree: SlotTree) -> InspectionTree:
  match tree:
    case SlotLeaf{slot}:
      InspLeaf{inspect_slot_full(slot)}
    case SlotNode{left, right}:
      l r = inspect_tree(left) inspect_tree(right)
      InspNode{l, r}

# Parallel input-relative soundness verification over paired slot/inspection trees.
def tree_inspection_sound(slots: SlotTree, insps: InspectionTree) -> Bool:
  match slots insps:
    case SlotLeaf{slot} InspLeaf{insp}:
      slot_inspection_sound(slot, insp)
    case SlotNode{sl, sr} InspNode{il, ir}:
      l r = tree_inspection_sound(sl, il) tree_inspection_sound(sr, ir)
      Bool.and(l, r)
    case _ _:
      False{}

# --- WorkspaceSession atomic reset & generation guard -----------------------

# Mirrors `reqdeck_core::workspace::WorkspaceSession`:
# bundles selected_environment, cached_responses, script_vars, and generation.
type Session is Data:
  WsSession{
    selected_env: Maybe<&2, Nat>,
    cached_responses: Nat,
    script_vars: Nat,
    generation: Nat
  }

def session_reset(s: Session, next_env: Maybe<&2, Nat>) -> Session:
  match s:
    case WsSession{_, _, _, gen}:
      WsSession{next_env, 0n, 0n, 1n+gen}

def session_gen(s: Session) -> Nat:
  match s:
    case WsSession{_, _, _, gen}:
      gen

def session_cached_responses(s: Session) -> Nat:
  match s:
    case WsSession{_, cached, _, _}:
      cached

def session_script_vars(s: Session) -> Nat:
  match s:
    case WsSession{_, _, svars, _}:
      svars

# Mirrors `apply_script_overlay_in_session` / `record_named_response_in_session`:
# rejects any worker outcome whose captured generation no longer matches the session.
def accept_in_session_step(gen_match: Bool, s: Session, delta_vars: Nat, delta_resp: Nat) -> Session:
  match gen_match:
    case False{}:
      s
    case True{}:
      match s:
        case WsSession{env, cached, svars, gen}:
          WsSession{env, Nat.add(cached, delta_resp), Nat.add(svars, delta_vars), gen}

def accept_in_session(worker_gen: Nat, +s: Session, delta_vars: Nat, delta_resp: Nat) -> Session:
  accept_in_session_step(Nat.is_eq(worker_gen, session_gen(s)), s, delta_vars, delta_resp)

# --- ScriptVars bounded atomic apply ----------------------------------------

# Mirrors `reqdeck_core::script::ScriptVars`:
# tracks entry count and total bytes against caps; `apply_ops` is all-or-nothing.
type ScriptVarsState is Data:
  SVars{entries: Nat, total_bytes: Nat, max_entries: Nat, max_bytes: Nat}

type OverlayOp is Data:
  OpSetNew{bytes: Nat}
  OpUnsetExisting{bytes: Nat}

def svars_within_limits(sv: ScriptVarsState) -> Bool:
  match sv:
    case SVars{entries, total_bytes, max_entries, max_bytes}:
      Bool.and(Nat.is_le(entries, max_entries), Nat.is_le(total_bytes, max_bytes))

def svars_step_check(
  ok: Bool,
  next_entries: Nat,
  next_bytes: Nat,
  max_entries: Nat,
  max_bytes: Nat
) -> Maybe<&2, ScriptVarsState>:
  match ok:
    case True{}:
      Some{SVars{next_entries, next_bytes, max_entries, max_bytes}}
    case False{}:
      None{}

def svars_apply_one(sv: ScriptVarsState, op: OverlayOp) -> Maybe<&2, ScriptVarsState>:
  match sv op:
    case SVars{+entries, +total_bytes, +max_entries, +max_bytes} OpSetNew{+bytes}:
      svars_step_check(
        Bool.and(
          Nat.is_le(1n+entries, max_entries),
          Nat.is_le(Nat.add(total_bytes, bytes), max_bytes)
        ),
        1n+entries,
        Nat.add(total_bytes, bytes),
        max_entries,
        max_bytes
      )
    case SVars{entries, total_bytes, max_entries, max_bytes} OpUnsetExisting{bytes}:
      Some{SVars{Nat.sub(entries, 1n), Nat.sub(total_bytes, bytes), max_entries, max_bytes}}

def svars_apply_opt(
  acc: Maybe<&2, ScriptVarsState>,
  op: OverlayOp
) -> Maybe<&2, ScriptVarsState>:
  match acc:
    case None{}:
      None{}
    case Some{sv}:
      svars_apply_one(sv, op)

def svars_apply_draft(
  ops: List<&2, OverlayOp>,
  acc: Maybe<&2, ScriptVarsState>
) -> Maybe<&2, ScriptVarsState>:
  match ops:
    case Nil{}:
      acc
    case op <> rest:
      svars_apply_draft(rest, svars_apply_opt(acc, op))

type ApplyResult is Data:
  ApplyOk{state: ScriptVarsState}
  ApplyErr{unchanged: ScriptVarsState}

def svars_commit(orig: ScriptVarsState, draft: Maybe<&2, ScriptVarsState>) -> ApplyResult:
  match draft:
    case Some{next}:
      ApplyOk{next}
    case None{}:
      ApplyErr{orig}

# Atomic batch apply: runs on a working copy and commits only if every op succeeds.
def svars_apply_atomic(+sv: ScriptVarsState, ops: List<&2, OverlayOp>) -> ApplyResult:
  svars_commit(sv, svars_apply_draft(ops, Some{sv}))

def apply_result_state(res: ApplyResult) -> ScriptVarsState:
  match res:
    case ApplyOk{st}:
      st
    case ApplyErr{st}:
      st
