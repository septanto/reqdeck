import Base

# Formal model of ReqDeck's layered variable resolution, literal non-re-expansion,
# secret masking, and session isolation invariants (crates/reqdeck-core/src/env/).

# Provenance layer (highest precedence first): Script -> File -> Environment.
type VarLayer is Data:
  Script{}
  File{}
  Environment{}

# How a placeholder references a variable:
# - PlainRef:      {{name}}       (resolved across Script -> File -> Environment)
# - ProcessEnvRef: {{$env.NAME}}  (resolved strictly from OS process env)
type RefKind is Data:
  PlainRef{}
  ProcessEnvRef{}

# Abstract representation of a variable value:
# - LiteralVal:  plain text with no unexpanded placeholders
# - TemplateVal: contains {{...}} placeholders that expand to `expanded`
#   (and `touches_secret` indicates whether transitive expansion hits a secret)
type RawVal is Data:
  LiteralVal{id: Nat}
  TemplateVal{raw_id: Nat, expanded_id: Nat, touches_secret: Bool}

# Result of resolving a variable to its winning raw value and layer.
type ResolvedVar is Data:
  Resolved{val: RawVal, layer: VarLayer}

# Result of resolving a reference (either layered or explicit OS process env).
type RefResolution is Data:
  FromLayer{val: RawVal, layer: VarLayer}
  FromProcess{val: RawVal}
  Missing{}

# Result of inspecting a variable for UI hover previews / Variables Inspector.
# When `masked` is True, `preview` MUST be None so plaintext secrets never leak.
type VarInspection is Data:
  Inspected{preview: Maybe<&2, Nat>, layer: VarLayer, masked: Bool}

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

# Balanced binary tree of variable slots for parallel batch inspection.
type SlotTree is Data:
  SlotLeaf{slot: VarSlot}
  SlotNode{left: SlotTree, right: SlotTree}

# Parallel inspection result tree.
type InspectionTree is Data:
  InspLeaf{result: Maybe<&2, VarInspection>}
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

# Helper to map layered resolution into RefResolution.
def resolved_to_ref(res: Maybe<&2, ResolvedVar>) -> RefResolution:
  match res:
    case Some{Resolved{v, l}}:
      FromLayer{v, l}
    case None{}:
      Missing{}

# Mirrors `Variables::interpolate` reference dispatch:
# Plain {{name}} NEVER falls back to OS process env; {{$env.NAME}} ONLY reads OS process env.
def resolve_ref(
  kind: RefKind,
  script: Maybe<&2, RawVal>,
  file: Maybe<&2, RawVal>,
  env: Maybe<&2, RawVal>,
  proc: Maybe<&2, RawVal>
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

# Extract the raw (unexpanded) value ID.
def raw_value_id(val: RawVal) -> Nat:
  match val:
    case LiteralVal{id}:
      id
    case TemplateVal{raw_id, _, _}:
      raw_id

# Expand a value according to its layer:
# Script overlay values are ALWAYS literal (never re-expanded for {{...}}).
# File and Environment values expand TemplateVal to `expanded_id`.
def expand_for_layer(layer: VarLayer, val: RawVal) -> Nat:
  match layer:
    case Script{}:
      raw_value_id(val)
    case File{}:
      match val:
        case LiteralVal{id}:
          id
        case TemplateVal{_, expanded_id, _}:
          expanded_id
    case Environment{}:
      match val:
        case LiteralVal{id}:
          id
        case TemplateVal{_, expanded_id, _}:
          expanded_id

# OS process env values are ALWAYS literal (never re-expanded for {{...}}).
def expand_process_env(val: RawVal) -> Nat:
  raw_value_id(val)

# Helper: build VarInspection once we know whether the variable is directly masked.
def inspect_resolved(directly_masked: Bool, +layer: VarLayer, val: RawVal) -> VarInspection:
  match directly_masked:
    case True{}:
      Inspected{None{}, layer, True{}}
    case False{}:
      match layer:
        case Script{}:
          Inspected{Some{raw_value_id(val)}, Script{}, False{}}
        case File{}:
          match val:
            case LiteralVal{id}:
              Inspected{Some{id}, File{}, False{}}
            case TemplateVal{_, expanded_id, touches_secret}:
              match touches_secret:
                case True{}:
                  Inspected{None{}, File{}, True{}}
                case False{}:
                  Inspected{Some{expanded_id}, File{}, False{}}
        case Environment{}:
          match val:
            case LiteralVal{id}:
              Inspected{Some{id}, Environment{}, False{}}
            case TemplateVal{_, expanded_id, touches_secret}:
              match touches_secret:
                case True{}:
                  Inspected{None{}, Environment{}, True{}}
                case False{}:
                  Inspected{Some{expanded_id}, Environment{}, False{}}

def inspect_maybe_resolved(
  is_secret: Bool,
  res: Maybe<&2, ResolvedVar>
) -> Maybe<&2, VarInspection>:
  match res:
    case None{}:
      None{}
    case Some{Resolved{val, +layer}}:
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

# Clear session overlay on workspace/environment switch.
def clear_session(slot: VarSlot) -> VarSlot:
  match slot:
    case Slot{is_secret, _, file, env, proc}:
      Slot{is_secret, None{}, file, env, proc}

# Safety predicate: an inspection never leaks plaintext when masked.
def inspection_safe(insp: VarInspection) -> Bool:
  match insp:
    case Inspected{preview, _, masked}:
      match preview masked:
        case None{} _:
          True{}
        case Some{_} False{}:
          True{}
        case Some{_} True{}:
          False{}

def maybe_inspection_safe(m: Maybe<&2, VarInspection>) -> Bool:
  match m:
    case None{}:
      True{}
    case Some{insp}:
      inspection_safe(insp)

# Parallel inspection over a tree of variable slots (fork-join parallelism).
def inspect_tree(tree: SlotTree) -> InspectionTree:
  match tree:
    case SlotLeaf{slot}:
      InspLeaf{inspect_slot(slot)}
    case SlotNode{left, right}:
      l r = inspect_tree(left) inspect_tree(right)
      InspNode{l, r}

# Parallel safety check over an inspection tree.
def inspection_tree_safe(tree: InspectionTree) -> Bool:
  match tree:
    case InspLeaf{res}:
      maybe_inspection_safe(res)
    case InspNode{left, right}:
      l r = inspection_tree_safe(left) inspection_tree_safe(right)
      Bool.and(l, r)
