import Base

# Formal model of ReqDeck's workspace path containment, normalization, PathMutation
# algebra, and safe file_ops no-clobber / folder-containment invariants
# (crates/reqdeck-core/src/fs_safe.rs, crates/reqdeck-core/src/file_ops.rs).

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

# Segment-level check for creating/renaming portable workspace files
# (`file_ops::walk_components` = `fs_safe::normal_components` + symlink check):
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

# Mirrors `file_ops::checked_path`: non-empty path with all portable, non-reserved, non-symlink segments.
def validate_write_path(segs: List<&2, Segment>) -> Bool:
  match segs:
    case Nil{}:
      False{}
    case h <> t:
      Bool.and(is_safe_write_segment(h), all_safe_write(t))

# Mirrors `fs_safe::check_root_safe`: workspace root (raw or canonical) must not contain `.git`/`.reqdeck`.
def check_root_safe(segs: List<&2, Segment>) -> Bool:
  match segs:
    case Nil{}:
      True{}
    case h <> t:
      match h:
        case Normal{reserved, _, _}:
          Bool.and(Bool.not(reserved), check_root_safe(t))
        case _:
          check_root_safe(t)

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

# Predicate: does `segs` dip below workspace root depth (0n) at any prefix?
def has_depth_underflow(segs: List<&2, Segment>, depth: Nat) -> Bool:
  match segs:
    case Nil{}:
      False{}
    case h <> t:
      match h:
        case RootPrefix{}:
          False{}
        case CurDir{}:
          has_depth_underflow(t, depth)
        case ParentDir{}:
          match depth:
            case 0n:
              True{}
            case 1n+d:
              has_depth_underflow(t, d)
        case Normal{_, _, _}:
          has_depth_underflow(t, 1n+depth)

# Predicate: is a Maybe<Nat> either None or Some{>= 1n}?
def maybe_positive_depth(m: Maybe<&2, Nat>) -> Bool:
  match m:
    case None{}:
      True{}
    case Some{d}:
      Nat.is_ge(d, 1n)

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

# Predicate: does a segment list contain any non-normal segment (`.`, `..`, or root prefix)?
def has_non_normal(segs: List<&2, Segment>) -> Bool:
  match segs:
    case Nil{}:
      False{}
    case h <> t:
      match h:
        case Normal{_, _, _}:
          has_non_normal(t)
        case CurDir{}:
          True{}
        case ParentDir{}:
          True{}
        case RootPrefix{}:
          True{}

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

# --- PathMutation algebra (`PathMutation` in fs_safe.rs) --------------------------------

# Symbolic workspace-relative path represented as a list of segment IDs.
def path_eq(a: List<&2, Nat>, b: List<&2, Nat>) -> Bool:
  match a b:
    case Nil{} Nil{}:
      True{}
    case h1 <> t1 h2 <> t2:
      Bool.and(Nat.is_eq(h1, h2), path_eq(t1, t2))
    case _ _:
      False{}

def maybe_is_some_path(m: Maybe<&2, List<&2, Nat>>) -> Bool:
  match m:
    case Some{_}:
      True{}
    case None{}:
      False{}

# Keep `res` only when `ok`; otherwise None.
def guard_some_path(ok: Bool, res: Maybe<&2, List<&2, Nat>>) -> Maybe<&2, List<&2, Nat>>:
  match ok:
    case True{}:
      res
    case False{}:
      None{}

# Strip `prefix` from `path` if `path` starts with `prefix`.
def strip_prefix(prefix: List<&2, Nat>, path: List<&2, Nat>) -> Maybe<&2, List<&2, Nat>>:
  match prefix path:
    case Nil{} xs:
      Some{xs}
    case _ Nil{}:
      None{}
    case ph <> pt xh <> xt:
      guard_some_path(Nat.is_eq(ph, xh), strip_prefix(pt, xt))

def path_starts_with(path: List<&2, Nat>, prefix: List<&2, Nat>) -> Bool:
  maybe_is_some_path(strip_prefix(prefix, path))

def append_path(a: List<&2, Nat>, b: List<&2, Nat>) -> List<&2, Nat>:
  match a:
    case Nil{}:
      b
    case h <> t:
      h <> append_path(t, b)

type PathMutation is Data:
  FileRenamed{old: List<&2, Nat>, new: List<&2, Nat>}
  DirRenamed{old: List<&2, Nat>, new: List<&2, Nat>}
  FileDeleted{target: List<&2, Nat>}
  DirDeleted{target: List<&2, Nat>}

def pm_rewrite_eq(eq: Bool, new: List<&2, Nat>) -> Maybe<&2, List<&2, Nat>>:
  match eq:
    case True{}:
      Some{new}
    case False{}:
      None{}

def pm_rewrite_dir(new: List<&2, Nat>, rest: Maybe<&2, List<&2, Nat>>) -> Maybe<&2, List<&2, Nat>>:
  match rest:
    case None{}:
      None{}
    case Some{r}:
      Some{append_path(new, r)}

def pm_rewrite(m: PathMutation, path: List<&2, Nat>) -> Maybe<&2, List<&2, Nat>>:
  match m:
    case FileRenamed{old, new}:
      pm_rewrite_eq(path_eq(path, old), new)
    case DirRenamed{old, new}:
      pm_rewrite_dir(new, strip_prefix(old, path))
    case FileDeleted{_}:
      None{}
    case DirDeleted{_}:
      None{}

def pm_matches_deleted(m: PathMutation, path: List<&2, Nat>) -> Bool:
  match m:
    case FileDeleted{target}:
      path_eq(path, target)
    case DirDeleted{target}:
      path_starts_with(path, target)
    case FileRenamed{_, _}:
      False{}
    case DirRenamed{_, _}:
      False{}

def pm_affects(m: PathMutation, path: List<&2, Nat>) -> Bool:
  match m:
    case FileRenamed{old, _}:
      path_eq(path, old)
    case FileDeleted{target}:
      path_eq(path, target)
    case DirRenamed{old, _}:
      path_starts_with(path, old)
    case DirDeleted{target}:
      path_starts_with(path, target)

def pm_is_noop(m: PathMutation) -> Bool:
  match m:
    case FileRenamed{old, new}:
      path_eq(old, new)
    case DirRenamed{old, new}:
      path_eq(old, new)
    case FileDeleted{_}:
      False{}
    case DirDeleted{_}:
      False{}

# --- file_ops safety gates (file_ops.rs) ------------------------------------

# Mirrors `file_ops::rename_dir` self-containment guard + no-clobber rule:
# 1. Rejects moving a directory into itself (`dest.starts_with(src)` when `src != dest`).
# 2. Rejects overwriting any existing target unless it is a case-only rename of the same OS identity.
def allow_noclobber_target(dest_exists: Bool, is_case_only_same_id: Bool, is_symlink: Bool) -> Bool:
  match dest_exists is_case_only_same_id is_symlink:
    case _ _ True{}:
      False{}
    case False{} _ False{}:
      True{}
    case True{} same False{}:
      same

def allow_rename_dir_step(
  same_path: Bool,
  into_self: Bool,
  dest_exists: Bool,
  is_case_only_same_id: Bool,
  is_symlink: Bool
) -> Bool:
  match same_path:
    case True{}:
      True{}
    case False{}:
      match into_self:
        case True{}:
          False{}
        case False{}:
          allow_noclobber_target(dest_exists, is_case_only_same_id, is_symlink)

def allow_rename_dir(
  +src: List<&2, Nat>,
  +dst: List<&2, Nat>,
  dest_exists: Bool,
  is_case_only_same_id: Bool,
  is_symlink: Bool
) -> Bool:
  allow_rename_dir_step(
    path_eq(src, dst),
    path_starts_with(dst, src),
    dest_exists,
    is_case_only_same_id,
    is_symlink
  )
