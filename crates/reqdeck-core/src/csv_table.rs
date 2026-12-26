//! CSV/TSV response bodies parsed into a table for the response panel.
//!
//! RFC 4180 style parsing: quoted fields may contain delimiters, newlines, and
//! `""` escapes. Ragged rows are padded to the widest record so the table stays
//! rectangular. Parsing is bounded so a hostile body cannot stall the UI.

/// Upper bound on parsed body size; larger bodies stay raw.
pub const MAX_CSV_BYTES: usize = 8 * 1024 * 1024;
/// Upper bound on data rows kept for display.
pub const MAX_CSV_ROWS: usize = 20_000;
/// Upper bound on columns kept for display.
pub const MAX_CSV_COLUMNS: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CsvDelimiter {
    Comma,
    Semicolon,
    Tab,
    Pipe,
}

impl CsvDelimiter {
    pub const fn byte(self) -> u8 {
        match self {
            CsvDelimiter::Comma => b',',
            CsvDelimiter::Semicolon => b';',
            CsvDelimiter::Tab => b'\t',
            CsvDelimiter::Pipe => b'|',
        }
    }
}

impl CsvTable {
    /// Precompute the clamped widest character count for every column in one pass over the table.
    pub fn column_max_chars(&self, max_column_chars: usize) -> Vec<usize> {
        let mut max_chars = vec![0usize; self.column_count];
        if self.has_header {
            for (max_w, header) in max_chars.iter_mut().zip(&self.headers) {
                *max_w = header.chars().count().min(max_column_chars);
            }
        }
        for row in &self.rows {
            for (max_w, cell) in max_chars.iter_mut().zip(row) {
                if *max_w < max_column_chars {
                    *max_w = (*max_w).max(cell.chars().count()).min(max_column_chars);
                }
            }
        }
        max_chars
    }

    /// Column labels: the header row when present, otherwise 1-based column numbers.
    pub fn column_labels(&self) -> Vec<String> {
        if self.has_header {
            self.headers.clone()
        } else {
            (1..=self.column_count)
                .map(|index| index.to_string())
                .collect()
        }
    }
}

/// Flatten embedded line breaks for single-line table cell display while keeping the
/// zero-allocation fast path for ordinary single-line cells.
pub fn single_line_cell(cell: &str) -> std::borrow::Cow<'_, str> {
    if !cell.contains(['\n', '\r']) {
        return std::borrow::Cow::Borrowed(cell);
    }
    let mut flattened = String::with_capacity(cell.len());
    let mut chars = cell.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                flattened.push('↵');
            }
            '\n' => flattened.push('↵'),
            other => flattened.push(other),
        }
    }
    std::borrow::Cow::Owned(flattened)
}

/// A parsed delimited table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CsvTable {
    pub delimiter: CsvDelimiter,
    /// Column names when the first record looks like a header row.
    pub headers: Vec<String>,
    pub has_header: bool,
    /// Data rows, padded to [`CsvTable::column_count`].
    pub rows: Vec<Vec<String>>,
    pub column_count: usize,
    /// Rows or columns were dropped because a limit was reached.
    pub truncated: bool,
}

/// Delimiter implied by a `Content-Type` value, if any.
pub fn delimiter_for_content_type(content_type: &str) -> Option<CsvDelimiter> {
    let media = crate::response_format::media_type(content_type);
    media
        .eq_ignore_ascii_case("text/tab-separated-values")
        .then_some(CsvDelimiter::Tab)
}

/// Guess the delimiter from the first non-blank record by counting candidates outside quotes.
pub fn detect_delimiter(text: &str) -> CsvDelimiter {
    let mut counts = [0usize; 4];
    let mut in_quotes = false;
    let mut seen_non_ws = false;
    for byte in text.bytes() {
        match byte {
            b'"' => {
                seen_non_ws = true;
                in_quotes = !in_quotes;
            }
            b'\n' if !in_quotes => {
                if seen_non_ws {
                    break;
                }
            }
            b',' if !in_quotes => {
                seen_non_ws = true;
                counts[0] += 1;
            }
            b';' if !in_quotes => {
                seen_non_ws = true;
                counts[1] += 1;
            }
            b'\t' if !in_quotes => {
                seen_non_ws = true;
                counts[2] += 1;
            }
            b'|' if !in_quotes => {
                seen_non_ws = true;
                counts[3] += 1;
            }
            b if !b.is_ascii_whitespace() => {
                seen_non_ws = true;
            }
            _ => {}
        }
    }
    let candidates = [
        CsvDelimiter::Comma,
        CsvDelimiter::Semicolon,
        CsvDelimiter::Tab,
        CsvDelimiter::Pipe,
    ];
    let mut best = (0usize, CsvDelimiter::Comma);
    for (count, delimiter) in counts.into_iter().zip(candidates) {
        if count > best.0 {
            best = (count, delimiter);
        }
    }
    best.1
}

fn is_number(cell: &str) -> bool {
    let trimmed = cell.trim();
    if trimmed.is_empty() {
        return false;
    }
    trimmed.parse::<f64>().is_ok_and(|value| value.is_finite())
}

struct RecordReader<'a> {
    bytes: &'a [u8],
    text: &'a str,
    delimiter: u8,
    pos: usize,
}

impl<'a> RecordReader<'a> {
    fn new(text: &'a str, delimiter: u8) -> Self {
        Self {
            bytes: text.as_bytes(),
            text,
            delimiter,
            pos: 0,
        }
    }

    fn done(&self) -> bool {
        self.pos >= self.bytes.len()
    }

    /// Read one record, or `None` at end of input. Unquoted blank lines are skipped.
    fn next_record(&mut self) -> Option<(Vec<String>, bool)> {
        loop {
            let (fields, truncated, any_quoted) = self.read_record();
            let blank = !any_quoted && fields.len() == 1 && fields[0].is_empty();
            if !blank {
                return Some((fields, truncated));
            }
            if self.done() {
                return None;
            }
        }
    }

    fn read_record(&mut self) -> (Vec<String>, bool, bool) {
        let mut fields = Vec::new();
        let mut truncated = false;
        let mut any_quoted = false;
        loop {
            let (field, quoted) = self.read_field();
            any_quoted |= quoted;
            if fields.len() < MAX_CSV_COLUMNS {
                fields.push(field);
            } else {
                truncated = true;
            }
            match self.bytes.get(self.pos) {
                Some(&byte) if byte == self.delimiter => {
                    self.pos += 1;
                }
                Some(b'\r') => {
                    self.pos += 1;
                    if self.bytes.get(self.pos) == Some(&b'\n') {
                        self.pos += 1;
                    }
                    break;
                }
                Some(b'\n') => {
                    self.pos += 1;
                    break;
                }
                Some(_) => break,
                None => break,
            }
        }
        (fields, truncated, any_quoted)
    }

    fn read_field(&mut self) -> (String, bool) {
        if self.bytes.get(self.pos) == Some(&b'"') {
            self.pos += 1;
            let mut out = String::new();
            loop {
                match self.bytes.get(self.pos) {
                    None => break,
                    Some(b'"') => {
                        if self.bytes.get(self.pos + 1) == Some(&b'"') {
                            out.push('"');
                            self.pos += 2;
                        } else {
                            self.pos += 1;
                            break;
                        }
                    }
                    Some(_) => {
                        let start = self.pos;
                        let mut end = self.pos;
                        while end < self.bytes.len() && self.bytes[end] != b'"' {
                            end += 1;
                        }
                        out.push_str(&self.text[start..end]);
                        self.pos = end;
                    }
                }
            }
            // Trailing characters after a closing quote belong to the same field.
            out.push_str(self.read_until_field_end());
            (out, true)
        } else {
            (self.read_until_field_end().to_owned(), false)
        }
    }

    fn read_until_field_end(&mut self) -> &str {
        let start = self.pos;
        let mut end = self.pos;
        while end < self.bytes.len()
            && self.bytes[end] != self.delimiter
            && self.bytes[end] != b'\n'
            && self.bytes[end] != b'\r'
        {
            end += 1;
        }
        self.pos = end;
        &self.text[start..end]
    }
}

/// Parse `text` into a table, auto-detecting the delimiter when none is given.
///
/// Returns `None` for empty input or bodies above [`MAX_CSV_BYTES`].
pub fn parse_table(text: &str, delimiter: Option<CsvDelimiter>) -> Option<CsvTable> {
    if text.trim().is_empty() || text.len() > MAX_CSV_BYTES {
        return None;
    }
    let text = crate::strip_utf8_bom(text);
    let delimiter = delimiter.unwrap_or_else(|| detect_delimiter(text));
    let mut reader = RecordReader::new(text, delimiter.byte());
    let mut records: Vec<Vec<String>> = Vec::new();
    let mut truncated = false;
    while !reader.done() {
        let Some((fields, fields_truncated)) = reader.next_record() else {
            break;
        };
        if records.len() > MAX_CSV_ROWS {
            truncated = true;
            break;
        }
        truncated |= fields_truncated;
        records.push(fields);
    }
    if records.is_empty() {
        return None;
    }

    let has_header = !records[0].is_empty()
        && records[0].iter().all(|cell| !cell.trim().is_empty())
        && !records[0].iter().any(|cell| is_number(cell));
    let (headers, mut body) = if has_header {
        let mut iter = records.into_iter();
        let first = iter.next().unwrap_or_default();
        (first, iter.collect())
    } else {
        (Vec::new(), records)
    };
    if body.len() > MAX_CSV_ROWS {
        body.truncate(MAX_CSV_ROWS);
        truncated = true;
    }

    let column_count = headers
        .len()
        .max(body.iter().map(Vec::len).max().unwrap_or(0))
        .max(1);

    let pad = |mut row: Vec<String>| {
        row.resize(column_count, String::new());
        row
    };
    let headers = if has_header { pad(headers) } else { headers };
    let rows = body.into_iter().map(pad).collect();

    Some(CsvTable {
        delimiter,
        headers,
        has_header,
        rows,
        column_count,
        truncated,
    })
}

/// Format a slice of cells back into a single delimited RFC 4180 record,
/// quoting fields that contain the delimiter, double quotes, or line breaks.
pub fn format_record(cells: &[String], delimiter: CsvDelimiter) -> String {
    let sep = delimiter.byte() as char;
    let mut out = String::new();
    for (index, cell) in cells.iter().enumerate() {
        if index > 0 {
            out.push(sep);
        }
        let needs_quotes = cell
            .chars()
            .any(|ch| ch == sep || ch == '"' || ch == '\n' || ch == '\r');
        if needs_quotes {
            out.push('"');
            for ch in cell.chars() {
                if ch == '"' {
                    out.push_str("\"\"");
                } else {
                    out.push(ch);
                }
            }
            out.push('"');
        } else {
            out.push_str(cell);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_header_and_rows_with_quoted_fields() {
        let text = "id,name,note\n1,Ada,\"says \"\"hi\"\", ok\"\n2,Grace,\"multi\nline\"\n";
        let table = parse_table(text, None).expect("table");
        assert_eq!(table.delimiter, CsvDelimiter::Comma);
        assert!(table.has_header);
        assert_eq!(table.headers, ["id", "name", "note"]);
        assert_eq!(table.column_count, 3);
        assert_eq!(
            table.rows,
            vec![
                vec![
                    "1".to_owned(),
                    "Ada".to_owned(),
                    "says \"hi\", ok".to_owned()
                ],
                vec!["2".to_owned(), "Grace".to_owned(), "multi\nline".to_owned()],
            ]
        );
        assert!(!table.truncated);
    }

    #[test]
    fn handles_crlf_ragged_rows_blank_lines_and_trailing_newline() {
        let text = "a,b,c\r\n1,2\r\n\r\n3,4,5\r\n";
        let table = parse_table(text, Some(CsvDelimiter::Comma)).expect("table");
        assert_eq!(table.headers, ["a", "b", "c"]);
        assert_eq!(
            table.rows,
            vec![
                vec!["1".to_owned(), "2".to_owned(), String::new()],
                vec!["3".to_owned(), "4".to_owned(), "5".to_owned()],
            ]
        );
    }

    #[test]
    fn numeric_first_row_is_treated_as_data() {
        let table = parse_table("1,2\n3,4\n", None).expect("table");
        assert!(!table.has_header);
        assert!(table.headers.is_empty());
        assert_eq!(table.rows.len(), 2);

        // A single non-numeric record still renders as a header row.
        let single = parse_table("id,name\n", None).expect("table");
        assert!(single.has_header);
        assert!(single.rows.is_empty());
    }

    #[test]
    fn detects_delimiters_and_honors_explicit_ones() {
        assert_eq!(detect_delimiter("a,b\n1,2\n"), CsvDelimiter::Comma);
        assert_eq!(detect_delimiter("a;b\n1;2\n"), CsvDelimiter::Semicolon);
        assert_eq!(detect_delimiter("a\tb\n1\t2\n"), CsvDelimiter::Tab);
        assert_eq!(detect_delimiter("a|b\n1|2\n"), CsvDelimiter::Pipe);
        // Delimiters inside quotes on the first record are ignored.
        assert_eq!(detect_delimiter("\"a;b\",c\n"), CsvDelimiter::Comma);
        assert_eq!(detect_delimiter("no delimiters\n"), CsvDelimiter::Comma);

        let tsv = parse_table("a\tb\n1\t2\n", None).expect("tsv");
        assert_eq!(tsv.delimiter, CsvDelimiter::Tab);
        assert_eq!(tsv.headers, ["a", "b"]);
        assert_eq!(
            delimiter_for_content_type("text/tab-separated-values; charset=utf-8"),
            Some(CsvDelimiter::Tab)
        );
        assert_eq!(delimiter_for_content_type("text/csv"), None);
    }

    #[test]
    fn empty_oversized_and_unterminated_input_is_handled() {
        assert!(parse_table("", None).is_none());
        assert!(parse_table("   \n\n", None).is_none());
        let huge = format!("a\n{}", "1\n".repeat(MAX_CSV_BYTES));
        assert!(parse_table(&huge, None).is_none());
        // An unterminated quote keeps the rest of the body in one field.
        let unterminated = parse_table("a,b\n1,\"open\n", None).expect("table");
        assert_eq!(unterminated.rows[0][1], "open\n");
    }

    #[test]
    fn enforces_row_and_column_limits() {
        let mut text = String::from("a,b\n");
        for index in 0..(MAX_CSV_ROWS + 10) {
            text.push_str(&format!("{index},x\n"));
        }
        let table = parse_table(&text, None).expect("table");
        assert_eq!(table.rows.len(), MAX_CSV_ROWS);
        assert!(table.truncated);

        let mut headerless = String::new();
        for index in 0..(MAX_CSV_ROWS + 10) {
            headerless.push_str(&format!("{index},1\n"));
        }
        let headerless_table = parse_table(&headerless, None).expect("table");
        assert!(!headerless_table.has_header);
        assert_eq!(headerless_table.rows.len(), MAX_CSV_ROWS);
        assert!(headerless_table.truncated);

        let wide = format!(
            "{}\n{}\n",
            (0..MAX_CSV_COLUMNS + 5)
                .map(|index| format!("h{index}"))
                .collect::<Vec<_>>()
                .join(","),
            (0..MAX_CSV_COLUMNS + 5)
                .map(|index| index.to_string())
                .collect::<Vec<_>>()
                .join(",")
        );
        let wide_table = parse_table(&wide, None).expect("table");
        assert_eq!(wide_table.column_count, MAX_CSV_COLUMNS);
        assert!(wide_table.truncated);
    }

    #[test]
    fn single_column_and_bom_input_parse() {
        let table = parse_table("\u{feff}value\n1\n2\n", None).expect("table");
        assert_eq!(table.headers, ["value"]);
        assert_eq!(table.column_count, 1);
        assert_eq!(table.rows, vec![vec!["1".to_owned()], vec!["2".to_owned()]]);
    }

    #[test]
    fn format_record_quotes_delimiters_quotes_and_newlines_and_roundtrips() {
        let cells = vec![
            "1".to_owned(),
            "Ada".to_owned(),
            "says \"hi\", ok".to_owned(),
            "multi\nline".to_owned(),
        ];
        let encoded = format_record(&cells, CsvDelimiter::Comma);
        assert_eq!(encoded, "1,Ada,\"says \"\"hi\"\", ok\",\"multi\nline\"");
        let parsed = parse_table(&format!("a,b,c,d\n{encoded}\n"), Some(CsvDelimiter::Comma))
            .expect("roundtrip");
        assert_eq!(parsed.rows[0], cells);
    }

    #[test]
    fn column_labels_fall_back_to_numbers_without_a_header() {
        assert_eq!(
            parse_table("1,2\n3,4\n", Some(CsvDelimiter::Comma))
                .unwrap()
                .column_labels(),
            ["1", "2"]
        );
        assert_eq!(
            parse_table("id,name\n1,Ada\n", Some(CsvDelimiter::Comma))
                .unwrap()
                .column_labels(),
            ["id", "name"]
        );
    }

    #[test]
    fn single_line_cell_flattens_line_breaks_without_allocating_plain_cells() {
        assert!(matches!(
            single_line_cell("plain"),
            std::borrow::Cow::Borrowed("plain")
        ));
        assert_eq!(single_line_cell("a\nb\r\nc\rd").as_ref(), "a↵b↵c↵d");
    }
}
