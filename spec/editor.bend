import Base

# Formal model of ReqDeck's lossless BOM, line-ending, and final-newline preservation
# (crates/reqdeck-core/src/editor.rs).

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

# Mirrors `EditorBuffer::load`: records BOM, LF-normalized lines, per-line endings,
# and preferred ending.
def load_buffer(raw: RawFile, preferred: LineEnding) -> Buffer:
  match raw:
    case Raw{bom, +lines}:
      Buf{bom, normalize_lines(lines), extract_endings(lines), preferred}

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

# Balanced tree of raw files for parallel batch round-trip checks.
type FileTree is Data:
  FileLeaf{file: RawFile}
  FileNode{left: FileTree, right: FileTree}

def roundtrip_tree(tree: FileTree, +preferred: LineEnding) -> FileTree:
  match tree:
    case FileLeaf{f}:
      FileLeaf{encode_buffer(load_buffer(f, preferred))}
    case FileNode{left, right}:
      l r = roundtrip_tree(left, preferred) roundtrip_tree(right, preferred)
      FileNode{l, r}
