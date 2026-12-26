import Base

# Formal model of ReqDeck's lossless BOM, line-ending, majority preferred-ending,
# appended-line styling, and save-safety guards (crates/reqdeck-core/src/editor.rs).

# Supported line endings preserved per line.
type LineEnding is Data:
  LF{}
  CRLF{}

# A single line in a raw file: line body (abstract Nat token) + optional line ending.
# `ending = None{}` models a trailing line without a final newline.
type RawLine is Data:
  RLine{content: Nat, ending: Maybe<&2, LineEnding>}

# Raw on-disk text file representation: optional UTF-8 BOM + sequence of lines.
type RawFile is Data:
  Raw{bom: Bool, lines: List<&2, RawLine>}

# In-memory EditorBuffer representation:
# - `bom`:              whether a UTF-8 BOM was present on load
# - `text_lines`:       LF-normalized lines (content + whether terminated by '\n')
# - `endings`:          per-line original ending captured on load
# - `preferred_ending`: majority ending used only for newly inserted lines
type NormLine is Data:
  NLine{content: Nat, has_nl: Bool}

type Buffer is Data:
  Buf{
    bom: Bool,
    text_lines: List<&2, NormLine>,
    endings: List<&2, LineEnding>,
    preferred_ending: LineEnding
  }

# Count LF and CRLF endings to compute `preferred_ending` (`EditorBuffer::load` in editor.rs).
def count_crlf(endings: List<&2, LineEnding>) -> Nat:
  match endings:
    case Nil{}:
      0n
    case LF{} <> t:
      count_crlf(t)
    case CRLF{} <> t:
      1n+count_crlf(t)

def count_lf(endings: List<&2, LineEnding>) -> Nat:
  match endings:
    case Nil{}:
      0n
    case LF{} <> t:
      1n+count_lf(t)
    case CRLF{} <> t:
      count_lf(t)

# Mirrors `if crlf_count > endings.len() / 2 { "\r\n" } else { "\n" }`:
# strictly more CRLF than LF selects CRLF; ties (including 0/0) select LF.
def pick_preferred(crlf_gt_lf: Bool) -> LineEnding:
  match crlf_gt_lf:
    case True{}:
      CRLF{}
    case False{}:
      LF{}

def compute_preferred_ending(+endings: List<&2, LineEnding>) -> LineEnding:
  pick_preferred(Nat.is_gt(count_crlf(endings), count_lf(endings)))

# Normalize raw lines to LF-only lines (preserving whether each line had a newline).
def normalize_lines(lines: List<&2, RawLine>) -> List<&2, NormLine>:
  match lines:
    case Nil{}:
      Nil{}
    case RLine{content, ending} <> t:
      match ending:
        case None{}:
          NLine{content, False{}} <> normalize_lines(t)
        case Some{_}:
          NLine{content, True{}} <> normalize_lines(t)

# Extract the ordered list of original line endings from raw lines.
def extract_endings(lines: List<&2, RawLine>) -> List<&2, LineEnding>:
  match lines:
    case Nil{}:
      Nil{}
    case RLine{_, ending} <> t:
      match ending:
        case None{}:
          extract_endings(t)
        case Some{e}:
          e <> extract_endings(t)

# Mirrors `EditorBuffer::load` with computed majority `preferred_ending`.
def load_buffer_with_endings(
  bom: Bool,
  norm: List<&2, NormLine>,
  +endings: List<&2, LineEnding>
) -> Buffer:
  Buf{bom, norm, endings, compute_preferred_ending(endings)}

def load_buffer(raw: RawFile) -> Buffer:
  match raw:
    case Raw{bom, +lines}:
      load_buffer_with_endings(bom, normalize_lines(lines), extract_endings(lines))

# Mirrors `EditorBuffer::encoded_text`: re-applies each line's original ending
# (falling back to `preferred` for newly added lines) and preserves missing final newlines.
def encode_lines(
  lines: List<&2, NormLine>,
  endings: List<&2, LineEnding>,
  +preferred: LineEnding
) -> List<&2, RawLine>:
  match lines:
    case Nil{}:
      Nil{}
    case NLine{content, has_nl} <> t:
      match has_nl:
        case False{}:
          RLine{content, None{}} <> encode_lines(t, endings, preferred)
        case True{}:
          match endings:
            case Nil{}:
              RLine{content, Some{preferred}} <> encode_lines(t, Nil{}, preferred)
            case e <> es:
              RLine{content, Some{e}} <> encode_lines(t, es, preferred)

def encode_buffer(buf: Buffer) -> RawFile:
  match buf:
    case Buf{bom, lines, endings, preferred}:
      Raw{bom, encode_lines(lines, endings, preferred)}

# Replace content of line `idx` in place without altering `has_nl`, `bom`, or `endings`.
def edit_norm_lines(
  lines: List<&2, NormLine>,
  idx: Nat,
  new_content: Nat
) -> List<&2, NormLine>:
  match lines idx:
    case Nil{} _:
      Nil{}
    case NLine{_, has_nl} <> t 0n:
      NLine{new_content, has_nl} <> t
    case h <> t 1n+p:
      h <> edit_norm_lines(t, p, new_content)

def edit_line_content(buf: Buffer, idx: Nat, new_content: Nat) -> Buffer:
  match buf:
    case Buf{bom, lines, endings, preferred}:
      Buf{bom, edit_norm_lines(lines, idx, new_content), endings, preferred}

# Append a new newline-terminated line to the end of `lines`.
def append_norm_line(lines: List<&2, NormLine>, content: Nat) -> List<&2, NormLine>:
  match lines:
    case Nil{}:
      NLine{content, True{}} <> Nil{}
    case h <> t:
      h <> append_norm_line(t, content)

def append_line(buf: Buffer, content: Nat) -> Buffer:
  match buf:
    case Buf{bom, lines, endings, preferred}:
      Buf{bom, append_norm_line(lines, content), endings, preferred}

# Append an ending to a list of endings.
def snoc_ending(xs: List<&2, LineEnding>, e: LineEnding) -> List<&2, LineEnding>:
  match xs:
    case Nil{}:
      e <> Nil{}
    case h <> t:
      h <> snoc_ending(t, e)

# Extract BOM from a RawFile.
def raw_bom(raw: RawFile) -> Bool:
  match raw:
    case Raw{bom, _}:
      bom

# Extract the sequence of endings from a RawFile.
def raw_endings(raw: RawFile) -> List<&2, LineEnding>:
  match raw:
    case Raw{_, lines}:
      extract_endings(lines)

def buf_preferred(buf: Buffer) -> LineEnding:
  match buf:
    case Buf{_, _, _, pref}:
      pref

# Balanced tree of raw files for parallel batch round-trip checks.
type FileTree is Data:
  FileLeaf{file: RawFile}
  FileNode{left: FileTree, right: FileTree}

def roundtrip_tree(tree: FileTree) -> FileTree:
  match tree:
    case FileLeaf{f}:
      FileLeaf{encode_buffer(load_buffer(f))}
    case FileNode{left, right}:
      l r = roundtrip_tree(left) roundtrip_tree(right)
      FileNode{l, r}

# --- Save safety guards (`EditorBuffer` save in editor.rs) ---------------------------------

# Outcome of `EditorBuffer::save`:
# - SaveNoOp:    buffer was clean (`!dirty`) — disk untouched, still clean
# - SaveWritten: disk updated atomically, buffer now clean (`dirty = False`)
# - SaveRefused: refused (external change, NUL byte, or >8 MiB cap incl. BOM);
#                disk untouched, buffer stays dirty (`dirty = True`)
type SaveOutcome is Data:
  SaveNoOp{disk_written: Bool, still_dirty: Bool}
  SaveWritten{disk_written: Bool, still_dirty: Bool}
  SaveRefused{disk_written: Bool, still_dirty: Bool}

def bom_overhead(bom: Bool) -> Nat:
  match bom:
    case True{}:
      3n
    case False{}:
      0n

def save_size_check(over_limit: Bool) -> SaveOutcome:
  match over_limit:
    case True{}:
      SaveRefused{False{}, True{}}
    case False{}:
      SaveWritten{True{}, False{}}

# Mirrors `EditorBuffer::save` guard order:
# 1. Clean buffer -> no-op.
# 2. NUL byte in text -> refuse.
# 3. External disk edit (`disk_unchanged == False`) -> refuse.
# 4. Encoded size (`body_bytes + bom_overhead(bom) > max_bytes`) -> refuse.
# 5. Otherwise write atomically and clear dirty flag.
def try_save(
  dirty: Bool,
  has_nul: Bool,
  disk_unchanged: Bool,
  bom: Bool,
  body_bytes: Nat,
  max_bytes: Nat
) -> SaveOutcome:
  match dirty:
    case False{}:
      SaveNoOp{False{}, False{}}
    case True{}:
      match has_nul:
        case True{}:
          SaveRefused{False{}, True{}}
        case False{}:
          match disk_unchanged:
            case False{}:
              SaveRefused{False{}, True{}}
            case True{}:
              save_size_check(Nat.is_gt(Nat.add(body_bytes, bom_overhead(bom)), max_bytes))

def outcome_wrote_disk(o: SaveOutcome) -> Bool:
  match o:
    case SaveNoOp{w, _}:
      w
    case SaveWritten{w, _}:
      w
    case SaveRefused{w, _}:
      w

def outcome_dirty(o: SaveOutcome) -> Bool:
  match o:
    case SaveNoOp{_, d}:
      d
    case SaveWritten{_, d}:
      d
    case SaveRefused{_, d}:
      d
