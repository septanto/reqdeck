import Base

# Formal model of ReqDeck's workspace path containment and safety invariants
# (crates/reqdeck-core/src/fs_safe.rs).

# A single component of a workspace path.
# - Normal:     a regular path segment annotated with safety predicates:
#                 * reserved:       `.git` or `.reqdeck` (case-insensitive)
#                 * windows_unsafe: Windows device name, control char, reserved punctuation,
#                                   or trailing dot/space
#                 * symlink:        component resolves through a symlink on disk
# - CurDir:     `.`
# - ParentDir:  `..`
# - RootPrefix: leading `/`, `\`, or Windows drive prefix (`C:`)
type Segment is Data:
  Normal{reserved: Bool, windows_unsafe: Bool, symlink: Bool}
  CurDir{}
  ParentDir{}
  RootPrefix{}

# Balanced tree of workspace paths for parallel batch validation.
type PathTree is Data:
  PathLeaf{path: List<&2, Segment>}
  PathNode{left: PathTree, right: PathTree}

# Segment-level check for reading existing workspace files (`resolve_existing_in_workspace`):
# rejects traversal, absolute prefixes, `.git`/`.reqdeck`, and symlinks.
def is_safe_existing_segment(seg: Segment) -> Bool:
  match seg:
    case Normal{reserved, _, symlink}:
      Bool.and(Bool.not(reserved), Bool.not(symlink))
    case CurDir{}:
      False{}
    case ParentDir{}:
      False{}
    case RootPrefix{}:
      False{}

# Segment-level check for creating/renaming portable workspace files (`normal_components`):
# additionally rejects Windows-unsafe names.
def is_safe_write_segment(seg: Segment) -> Bool:
  match seg:
    case Normal{reserved, windows_unsafe, symlink}:
      Bool.and(Bool.not(reserved), Bool.and(Bool.not(windows_unsafe), Bool.not(symlink)))
    case CurDir{}:
      False{}
    case ParentDir{}:
      False{}
    case RootPrefix{}:
      False{}

# All segments satisfy `is_safe_existing_segment`.
def all_safe_existing(segs: List<&2, Segment>) -> Bool:
  match segs:
    case Nil{}:
      True{}
    case h <> t:
      Bool.and(is_safe_existing_segment(h), all_safe_existing(t))

# Mirrors `resolve_existing_in_workspace`: non-empty path with all safe existing segments.
def validate_existing_path(segs: List<&2, Segment>) -> Bool:
  match segs:
    case Nil{}:
      False{}
    case h <> t:
      Bool.and(is_safe_existing_segment(h), all_safe_existing(t))

# All segments satisfy `is_safe_write_segment`.
def all_safe_write(segs: List<&2, Segment>) -> Bool:
  match segs:
    case Nil{}:
      True{}
    case h <> t:
      Bool.and(is_safe_write_segment(h), all_safe_write(t))

# Mirrors `normal_components`: non-empty path with all portable, non-reserved, non-symlink segments.
def validate_write_path(segs: List<&2, Segment>) -> Bool:
  match segs:
    case Nil{}:
      False{}
    case h <> t:
      Bool.and(is_safe_write_segment(h), all_safe_write(t))

# Mirrors `normalize_relative_file_in_workspace`:
# Tracks stack depth starting from `base_depth`, rejecting `RootPrefix`, `.git`/`.reqdeck`,
# workspace escapes (`..` when depth is 0), and empty final stacks.
def normalize_step(segs: List<&2, Segment>, depth: Nat) -> Maybe<&2, Nat>:
  match segs:
    case Nil{}:
      match depth:
        case 0n:
          None{}
        case 1n+d:
          Some{1n+d}
    case h <> t:
      match h:
        case RootPrefix{}:
          None{}
        case CurDir{}:
          normalize_step(t, depth)
        case ParentDir{}:
          match depth:
            case 0n:
              None{}
            case 1n+d:
              normalize_step(t, d)
        case Normal{reserved, _, _}:
          match reserved:
            case True{}:
              None{}
            case False{}:
              normalize_step(t, 1n+depth)

# Predicate: does a segment list contain any symlink?
def has_symlink(segs: List<&2, Segment>) -> Bool:
  match segs:
    case Nil{}:
      False{}
    case h <> t:
      match h:
        case Normal{_, _, True{}}:
          True{}
        case _:
          has_symlink(t)

# Predicate: does a segment list contain any reserved `.git`/`.reqdeck` segment?
def has_reserved(segs: List<&2, Segment>) -> Bool:
  match segs:
    case Nil{}:
      False{}
    case h <> t:
      match h:
        case Normal{True{}, _, _}:
          True{}
        case _:
          has_reserved(t)

# Predicate: does a segment list contain any Windows-unsafe segment?
def has_windows_unsafe(segs: List<&2, Segment>) -> Bool:
  match segs:
    case Nil{}:
      False{}
    case h <> t:
      match h:
        case Normal{_, True{}, _}:
          True{}
        case _:
          has_windows_unsafe(t)

# Parallel validation of a workspace path tree.
def validate_existing_tree(tree: PathTree) -> Bool:
  match tree:
    case PathLeaf{path}:
      validate_existing_path(path)
    case PathNode{left, right}:
      l r = validate_existing_tree(left) validate_existing_tree(right)
      Bool.and(l, r)

# Parallel write-path validation of a workspace path tree.
def validate_write_tree(tree: PathTree) -> Bool:
  match tree:
    case PathLeaf{path}:
      validate_write_path(path)
    case PathNode{left, right}:
      l r = validate_write_tree(left) validate_write_tree(right)
      Bool.and(l, r)
