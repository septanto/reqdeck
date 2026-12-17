use super::{
    MAX_RESULTS,
    index::{IndexedRequest, RequestIndexSnapshot},
};
use crate::{fs_safe, parser};
use fuzzy_matcher::{FuzzyMatcher, skim::SkimMatcherV2};
use std::{
    cmp::Ordering,
    path::{Path, PathBuf},
};

/// Active filter scope in [`WorkspaceFinder`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FinderScope {
    #[default]
    All,
    Requests,
    Files,
}

impl FinderScope {
    pub fn cycle(self, delta: isize) -> Self {
        const ORDER: [FinderScope; 3] =
            [FinderScope::All, FinderScope::Requests, FinderScope::Files];
        let idx = match self {
            FinderScope::All => 0,
            FinderScope::Requests => 1,
            FinderScope::Files => 2,
        };
        let len = ORDER.len() as isize;
        let next = ((idx as isize + delta).rem_euclid(len)) as usize;
        ORDER[next]
    }
}

/// Workspace file entry searchable in [`WorkspaceFinder`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileEntry {
    pub path: PathBuf,
    pub posix_path: String,
    pub file_name: String,
    /// POSIX parent directory with trailing `/` (or empty string for root-level files).
    pub parent_dir: String,
    /// Number of parsed request blocks when this is an `.http` file.
    pub request_count: Option<usize>,
    pub is_open: bool,
    pub is_active_env: bool,
}

/// Request entry searchable in [`WorkspaceFinder`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RequestEntry {
    pub path: PathBuf,
    pub posix_path: String,
    pub block_index: usize,
    pub line: usize,
    pub name: String,
    pub request_id: Option<String>,
    pub method: Option<String>,
    pub url: Option<String>,
    pub is_current_file: bool,
}

impl RequestEntry {
    fn from_indexed(req: IndexedRequest, is_current_file: bool) -> Self {
        Self {
            path: req.path,
            posix_path: req.posix_path,
            block_index: req.block_index,
            line: req.line,
            name: req.name,
            request_id: req.request_id,
            method: req.method,
            url: req.url,
            is_current_file,
        }
    }

    pub fn to_target(&self) -> RequestTarget {
        RequestTarget {
            path: self.path.clone(),
            block_index: self.block_index,
            line: self.line,
            name: self.name.clone(),
            request_id: self.request_id.clone(),
            method: self.method.clone(),
            url: self.url.clone(),
        }
    }
}

/// Identifying snapshot of a request picked from [`WorkspaceFinder`], used to resolve the exact
/// block even if the `.http` file shifted after indexing—and to fail cleanly if it was deleted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RequestTarget {
    pub path: PathBuf,
    pub block_index: usize,
    pub line: usize,
    pub name: String,
    pub request_id: Option<String>,
    pub method: Option<String>,
    pub url: Option<String>,
}

fn block_method_url(block: &parser::RequestBlock) -> (Option<&str>, Option<&str>) {
    match &block.request {
        Ok(req) => (Some(req.method.as_str()), Some(req.url.as_str())),
        Err(_) => (None, None),
    }
}

/// Resolve `target` against a freshly parsed `blocks` slice.
///
/// Resolution order:
/// 1. Exact match at `target.block_index` (`name`, `request_id`, `method`, `url`).
/// 2. Match by `request_id` (tie-broken by matching content, then closest `line` and `block_index`).
/// 3. Match by `(name, method, url)` (tie-broken by closest `line` and `block_index`).
/// 4. Match by explicit `name` (excluding [`parser::UNNAMED_REQUEST`]), tie-broken by closest
///    `line` and `block_index`.
///
/// Never falls back to an unrelated block at `target.block_index`; returns `None` when no block
/// matches so callers can report that the request no longer exists.
pub fn resolve_request_block(
    blocks: &[parser::RequestBlock],
    target: &RequestTarget,
) -> Option<usize> {
    let target_mu = (target.method.as_deref(), target.url.as_deref());

    if let Some(block) = blocks.get(target.block_index)
        && block.name == target.name
        && block.request_id == target.request_id
        && block_method_url(block) == target_mu
    {
        return Some(target.block_index);
    }

    let closest =
        |iter: &mut dyn Iterator<Item = (usize, &parser::RequestBlock)>| -> Option<usize> {
            iter.min_by_key(|(idx, b)| {
                (
                    b.lines.start.abs_diff(target.line),
                    idx.abs_diff(target.block_index),
                )
            })
            .map(|(idx, _)| idx)
        };

    if let Some(id) = target.request_id.as_deref() {
        let by_id = blocks
            .iter()
            .enumerate()
            .filter(|(_, b)| b.request_id.as_deref() == Some(id));
        if let Some((idx, _)) = by_id.min_by_key(|(idx, b)| {
            let content_mismatch =
                usize::from(b.name != target.name || block_method_url(b) != target_mu);
            (
                content_mismatch,
                b.lines.start.abs_diff(target.line),
                idx.abs_diff(target.block_index),
            )
        }) {
            return Some(idx);
        }
    }

    let mut by_content = blocks
        .iter()
        .enumerate()
        .filter(|(_, b)| b.name == target.name && block_method_url(b) == target_mu);
    if let Some(idx) = closest(&mut by_content) {
        return Some(idx);
    }

    if target.name != parser::UNNAMED_REQUEST {
        let mut by_name = blocks
            .iter()
            .enumerate()
            .filter(|(_, b)| b.name == target.name);
        if let Some(idx) = closest(&mut by_name) {
            return Some(idx);
        }
    }

    None
}

/// Unified entry in [`WorkspaceFinder`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FinderItem {
    Request(RequestEntry),
    File(FileEntry),
}

impl FinderItem {
    pub fn is_request(&self) -> bool {
        matches!(self, Self::Request(_))
    }

    pub fn is_file(&self) -> bool {
        matches!(self, Self::File(_))
    }

    pub fn is_current_file_request(&self) -> bool {
        matches!(self, Self::Request(req) if req.is_current_file)
    }

    pub fn path(&self) -> &Path {
        match self {
            Self::Request(req) => &req.path,
            Self::File(file) => &file.path,
        }
    }

    fn posix_path(&self) -> &str {
        match self {
            Self::Request(req) => &req.posix_path,
            Self::File(file) => &file.posix_path,
        }
    }

    fn matches_scope(&self, scope: FinderScope) -> bool {
        match scope {
            FinderScope::All => true,
            FinderScope::Requests => self.is_request(),
            FinderScope::Files => self.is_file(),
        }
    }
}

/// Sorted, deduplicated 0-based character indices of fuzzy-matched characters per field.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MatchHighlights {
    pub name: Vec<usize>,
    pub request_id: Vec<usize>,
    pub method: Vec<usize>,
    pub url: Vec<usize>,
    pub posix_path: Vec<usize>,
    pub file_name: Vec<usize>,
    pub parent_dir: Vec<usize>,
}

impl MatchHighlights {
    fn sort_and_dedup(&mut self) {
        for indices in [
            &mut self.name,
            &mut self.request_id,
            &mut self.method,
            &mut self.url,
            &mut self.posix_path,
            &mut self.file_name,
            &mut self.parent_dir,
        ] {
            if indices.len() > 1 {
                indices.sort_unstable();
                indices.dedup();
            }
        }
    }
}

/// Borrowed match yielded by [`WorkspaceFinder::matched_items`].
#[derive(Clone, Copy, Debug)]
pub struct FinderMatch<'a> {
    pub item: &'a FinderItem,
    pub score: i64,
    pub highlights: &'a MatchHighlights,
}

struct RankedMatch {
    score: i64,
    item_index: usize,
    highlights: MatchHighlights,
}

/// Unified fuzzy finder over workspace files and `###` requests with scope tabs and per-field
/// match highlighting.
pub struct WorkspaceFinder {
    query: String,
    last_normalized_query: String,
    scope: FinderScope,
    matcher: SkimMatcherV2,
    items: Vec<FinderItem>,
    request_count: usize,
    file_count: usize,
    skipped_files: usize,
    matches: Vec<RankedMatch>,
    total_matches: usize,
    selected: usize,
}

impl WorkspaceFinder {
    pub fn from_snapshot(
        file_paths: &[PathBuf],
        snapshot: RequestIndexSnapshot,
        active_file: Option<&Path>,
        active_env: Option<&Path>,
    ) -> Self {
        let mut unique_paths: Vec<PathBuf> = file_paths.to_vec();
        unique_paths.sort();
        unique_paths.dedup();

        let files: Vec<FileEntry> = unique_paths
            .into_iter()
            .map(|path| {
                let posix_path = fs_safe::format_posix_path(&path);
                let (parent_dir, file_name) = split_posix_path(&posix_path);
                let request_count = snapshot.http_request_counts.get(&path).copied();
                let is_open = active_file.is_some_and(|active| active == path.as_path());
                let is_active_env = active_env.is_some_and(|env| env == path.as_path());
                FileEntry {
                    path,
                    posix_path,
                    file_name,
                    parent_dir,
                    request_count,
                    is_open,
                    is_active_env,
                }
            })
            .collect();

        let requests: Vec<RequestEntry> = snapshot
            .requests
            .into_iter()
            .map(|req| {
                let is_current_file =
                    active_file.is_some_and(|active| active == req.path.as_path());
                RequestEntry::from_indexed(req, is_current_file)
            })
            .collect();

        Self::new(files, requests, snapshot.skipped_files)
    }

    pub fn new(
        mut files: Vec<FileEntry>,
        mut requests: Vec<RequestEntry>,
        skipped_files: usize,
    ) -> Self {
        files.sort_by(|a, b| a.posix_path.cmp(&b.posix_path));
        requests.sort_by(|a, b| {
            b.is_current_file
                .cmp(&a.is_current_file)
                .then_with(|| a.posix_path.cmp(&b.posix_path))
                .then_with(|| a.block_index.cmp(&b.block_index))
        });

        let request_count = requests.len();
        let file_count = files.len();

        // Store items in empty-query `All` order:
        // 1. Requests in the currently open file
        // 2. Workspace files
        // 3. Remaining workspace requests
        let mut items = Vec::with_capacity(request_count + file_count);
        let mut other_requests = Vec::new();
        for req in requests {
            if req.is_current_file {
                items.push(FinderItem::Request(req));
            } else {
                other_requests.push(FinderItem::Request(req));
            }
        }
        items.extend(files.into_iter().map(FinderItem::File));
        items.extend(other_requests);

        let mut finder = Self {
            query: String::new(),
            last_normalized_query: String::new(),
            scope: FinderScope::All,
            matcher: SkimMatcherV2::default().ignore_case(),
            items,
            request_count,
            file_count,
            skipped_files,
            matches: Vec::new(),
            total_matches: 0,
            selected: 0,
        };
        finder.rebuild();
        finder
    }

    pub fn query(&self) -> &str {
        &self.query
    }

    pub fn is_query_empty(&self) -> bool {
        self.last_normalized_query.is_empty()
    }

    pub fn set_query(&mut self, query: String) {
        if self.query != query {
            let normalized = normalize_query(&query);
            self.query = query;
            if self.last_normalized_query != normalized {
                self.last_normalized_query = normalized;
                self.rebuild();
            }
        }
    }

    pub fn scope(&self) -> FinderScope {
        self.scope
    }

    pub fn set_scope(&mut self, scope: FinderScope) {
        if self.scope != scope {
            self.scope = scope;
            self.rebuild();
        }
    }

    pub fn cycle_scope(&mut self, delta: isize) {
        self.set_scope(self.scope.cycle(delta));
    }

    pub fn total_requests(&self) -> usize {
        self.request_count
    }

    pub fn total_files(&self) -> usize {
        self.file_count
    }

    pub fn total_matches(&self) -> usize {
        self.total_matches
    }

    pub fn skipped_files(&self) -> usize {
        self.skipped_files
    }

    pub fn matched_items(&self) -> impl ExactSizeIterator<Item = FinderMatch<'_>> {
        self.matches.iter().map(|m| FinderMatch {
            item: &self.items[m.item_index],
            score: m.score,
            highlights: &m.highlights,
        })
    }

    pub fn selected_index(&self) -> usize {
        self.selected
    }

    pub fn selected_item(&self) -> Option<&FinderItem> {
        self.matches
            .get(self.selected)
            .map(|m| &self.items[m.item_index])
    }

    pub fn selected_path(&self) -> Option<&Path> {
        self.selected_item().map(FinderItem::path)
    }

    /// Move selection by `delta`, wrapping around at list boundaries.
    pub fn move_selection(&mut self, delta: isize) {
        let len = self.matches.len();
        if len == 0 {
            self.selected = 0;
            return;
        }
        let next = (self.selected as isize + delta).rem_euclid(len as isize);
        self.selected = next as usize;
    }

    /// Jump selection by `delta` rows, clamped to `[0, len - 1]`.
    pub fn move_page(&mut self, delta: isize) {
        let len = self.matches.len();
        if len == 0 {
            self.selected = 0;
            return;
        }
        self.selected = self.selected.saturating_add_signed(delta).min(len - 1);
    }

    fn rebuild(&mut self) {
        self.matches.clear();
        let tokens: Vec<&str> = self.last_normalized_query.split_whitespace().collect();

        if tokens.is_empty() {
            let mut total = 0usize;
            for (item_index, item) in self.items.iter().enumerate() {
                if !item.matches_scope(self.scope) {
                    continue;
                }
                total += 1;
                if self.matches.len() < MAX_RESULTS {
                    self.matches.push(RankedMatch {
                        score: 0,
                        item_index,
                        highlights: MatchHighlights::default(),
                    });
                }
            }
            self.total_matches = total;
            self.selected = 0;
            return;
        }

        for (item_index, item) in self.items.iter().enumerate() {
            if !item.matches_scope(self.scope) {
                continue;
            }
            if let Some((score, highlights)) = score_item(&self.matcher, item, &tokens) {
                self.matches.push(RankedMatch {
                    score,
                    item_index,
                    highlights,
                });
            }
        }

        self.total_matches = self.matches.len();
        self.matches.sort_by(|a, b| {
            b.score
                .cmp(&a.score)
                .then_with(|| cmp_tiebreak(&self.items[a.item_index], &self.items[b.item_index]))
        });
        self.matches.truncate(MAX_RESULTS);
        self.selected = 0;
    }
}

fn normalize_query(query: &str) -> String {
    query
        .trim()
        .replace('\\', "/")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn split_posix_path(posix_path: &str) -> (String, String) {
    match posix_path.rsplit_once('/') {
        Some((dir, name)) => (format!("{dir}/"), name.to_owned()),
        None => (String::new(), posix_path.to_owned()),
    }
}

fn cmp_tiebreak(a: &FinderItem, b: &FinderItem) -> Ordering {
    b.is_current_file_request()
        .cmp(&a.is_current_file_request())
        .then_with(|| a.posix_path().cmp(b.posix_path()))
        .then_with(|| match (a, b) {
            (FinderItem::Request(ra), FinderItem::Request(rb)) => {
                ra.block_index.cmp(&rb.block_index)
            }
            (FinderItem::File(_), FinderItem::Request(_)) => Ordering::Less,
            (FinderItem::Request(_), FinderItem::File(_)) => Ordering::Greater,
            (FinderItem::File(_), FinderItem::File(_)) => Ordering::Equal,
        })
}

enum RequestField {
    Name,
    RequestId,
    Method,
    Url,
    Path,
    Fallback,
}

fn score_item(
    matcher: &SkimMatcherV2,
    item: &FinderItem,
    tokens: &[&str],
) -> Option<(i64, MatchHighlights)> {
    match item {
        FinderItem::Request(req) => score_request(matcher, req, tokens),
        FinderItem::File(file) => score_file(matcher, file, tokens),
    }
}

fn score_request(
    matcher: &SkimMatcherV2,
    req: &RequestEntry,
    tokens: &[&str],
) -> Option<(i64, MatchHighlights)> {
    let mut total_score = 0i64;
    let mut highlights = MatchHighlights::default();
    let mut fallback_text: Option<String> = None;

    for &tok in tokens {
        let mut best: Option<(i64, RequestField, Vec<usize>)> = None;
        let mut consider = |score: i64, field: RequestField, indices: Vec<usize>| {
            if best
                .as_ref()
                .is_none_or(|(best_score, _, _)| score > *best_score)
            {
                best = Some((score, field, indices));
            }
        };

        if let Some((s, idx)) = matcher.fuzzy_indices(&req.name, tok) {
            consider(s * 14 / 10, RequestField::Name, idx);
        }
        if let Some(id) = &req.request_id {
            let id_tok = tok.strip_prefix('@').unwrap_or(tok);
            if !id_tok.is_empty()
                && let Some((s, idx)) = matcher.fuzzy_indices(id, id_tok)
            {
                let bonus = if tok.starts_with('@') { 25 } else { 0 };
                consider(s * 13 / 10 + bonus, RequestField::RequestId, idx);
            }
        }
        if let Some(method) = &req.method
            && let Some((s, idx)) = matcher.fuzzy_indices(method, tok)
        {
            let exact_bonus = if method.eq_ignore_ascii_case(tok) {
                40
            } else {
                0
            };
            consider(s * 12 / 10 + exact_bonus, RequestField::Method, idx);
        }
        if let Some(url) = &req.url
            && let Some((s, idx)) = matcher.fuzzy_indices(url, tok)
        {
            consider(s * 11 / 10, RequestField::Url, idx);
        }
        if let Some((s, idx)) = matcher.fuzzy_indices(&req.posix_path, tok) {
            consider(s * 8 / 10, RequestField::Path, idx);
        }
        drop(consider);

        if best.is_none() {
            let combined = fallback_text.get_or_insert_with(|| {
                format!(
                    "{} {} {} {} {}",
                    req.method.as_deref().unwrap_or(""),
                    req.name,
                    req.request_id.as_deref().unwrap_or(""),
                    req.url.as_deref().unwrap_or(""),
                    req.posix_path
                )
            });
            if let Some(s) = matcher.fuzzy_match(combined, tok) {
                best = Some((s * 5 / 10, RequestField::Fallback, Vec::new()));
            }
        }

        let (score, field, indices) = best?;
        total_score += score;
        match field {
            RequestField::Name => highlights.name.extend(indices),
            RequestField::RequestId => highlights.request_id.extend(indices),
            RequestField::Method => highlights.method.extend(indices),
            RequestField::Url => highlights.url.extend(indices),
            RequestField::Path => highlights.posix_path.extend(indices),
            RequestField::Fallback => {}
        }
    }

    highlights.sort_and_dedup();
    Some((total_score, highlights))
}

fn score_file(
    matcher: &SkimMatcherV2,
    file: &FileEntry,
    tokens: &[&str],
) -> Option<(i64, MatchHighlights)> {
    let mut total_score = 0i64;
    let mut highlights = MatchHighlights::default();
    let parent_chars = file.parent_dir.chars().count();

    for &tok in tokens {
        let name_match = matcher
            .fuzzy_indices(&file.file_name, tok)
            .map(|(s, idx)| (s * 13 / 10, idx));
        let path_match = matcher.fuzzy_indices(&file.posix_path, tok);

        match (name_match, path_match) {
            (Some((ns, nidx)), Some((ps, pidx))) => {
                if ns >= ps {
                    total_score += ns;
                    highlights.file_name.extend(nidx);
                } else {
                    total_score += ps;
                    split_path_highlights(pidx, parent_chars, &mut highlights);
                }
            }
            (Some((ns, nidx)), None) => {
                total_score += ns;
                highlights.file_name.extend(nidx);
            }
            (None, Some((ps, pidx))) => {
                total_score += ps;
                split_path_highlights(pidx, parent_chars, &mut highlights);
            }
            (None, None) => return None,
        }
    }

    highlights.sort_and_dedup();
    Some((total_score, highlights))
}

fn split_path_highlights(
    indices: Vec<usize>,
    parent_chars: usize,
    highlights: &mut MatchHighlights,
) {
    for idx in indices {
        if idx < parent_chars {
            highlights.parent_dir.push(idx);
        } else {
            highlights.file_name.push(idx - parent_chars);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn sample_finder(active_file: Option<&Path>) -> WorkspaceFinder {
        let files = vec![
            PathBuf::from("dummyjson-api/auth.http"),
            PathBuf::from("dummyjson-api/users.http"),
            PathBuf::from("env/dev.env"),
            PathBuf::from("接口/用户.http"),
        ];
        let mut counts = HashMap::new();
        counts.insert(PathBuf::from("dummyjson-api/auth.http"), 2);
        counts.insert(PathBuf::from("dummyjson-api/users.http"), 2);
        counts.insert(PathBuf::from("接口/用户.http"), 1);

        let snapshot = RequestIndexSnapshot {
            requests: vec![
                IndexedRequest {
                    path: PathBuf::from("dummyjson-api/auth.http"),
                    posix_path: "dummyjson-api/auth.http".into(),
                    block_index: 0,
                    line: 0,
                    name: "Login and get tokens".into(),
                    request_id: Some("login".into()),
                    method: Some("POST".into()),
                    url: Some("{{baseUrl}}/auth/login".into()),
                },
                IndexedRequest {
                    path: PathBuf::from("dummyjson-api/auth.http"),
                    posix_path: "dummyjson-api/auth.http".into(),
                    block_index: 1,
                    line: 10,
                    name: "Get current auth user".into(),
                    request_id: None,
                    method: Some("GET".into()),
                    url: Some("{{baseUrl}}/auth/me".into()),
                },
                IndexedRequest {
                    path: PathBuf::from("dummyjson-api/users.http"),
                    posix_path: "dummyjson-api/users.http".into(),
                    block_index: 0,
                    line: 0,
                    name: "List users".into(),
                    request_id: Some("listUsers".into()),
                    method: Some("GET".into()),
                    url: Some("{{baseUrl}}/users".into()),
                },
                IndexedRequest {
                    path: PathBuf::from("dummyjson-api/users.http"),
                    posix_path: "dummyjson-api/users.http".into(),
                    block_index: 1,
                    line: 8,
                    name: "Delete user".into(),
                    request_id: None,
                    method: Some("DELETE".into()),
                    url: Some("{{baseUrl}}/users/1".into()),
                },
                IndexedRequest {
                    path: PathBuf::from("接口/用户.http"),
                    posix_path: "接口/用户.http".into(),
                    block_index: 0,
                    line: 0,
                    name: "获取用户列表".into(),
                    request_id: None,
                    method: Some("GET".into()),
                    url: Some("{{baseUrl}}/v1/用户".into()),
                },
            ],
            http_request_counts: counts,
            skipped_files: 0,
        };

        WorkspaceFinder::from_snapshot(
            &files,
            snapshot,
            active_file,
            Some(Path::new("env/dev.env")),
        )
    }

    #[test]
    fn empty_query_prioritizes_current_file_requests_then_files_then_other_requests() {
        let finder = sample_finder(Some(Path::new("dummyjson-api/auth.http")));
        assert_eq!(finder.total_requests(), 5);
        assert_eq!(finder.total_files(), 4);
        assert_eq!(finder.total_matches(), 9);

        let items: Vec<&FinderItem> = finder.matched_items().map(|m| m.item).collect();
        // First two are requests in active file auth.http.
        assert!(matches!(
            items[0],
            FinderItem::Request(r) if r.name == "Login and get tokens" && r.is_current_file
        ));
        assert!(matches!(
            items[1],
            FinderItem::Request(r) if r.name == "Get current auth user" && r.is_current_file
        ));
        // Next four are workspace files sorted by POSIX path.
        assert!(matches!(
            items[2],
            FinderItem::File(f) if f.posix_path == "dummyjson-api/auth.http" && f.is_open && f.request_count == Some(2)
        ));
        assert!(matches!(
            items[4],
            FinderItem::File(f) if f.posix_path == "env/dev.env" && f.is_active_env && f.request_count.is_none()
        ));
        // Remaining three are other workspace requests.
        assert!(matches!(
            items[6],
            FinderItem::Request(r) if r.name == "List users" && !r.is_current_file
        ));
    }

    #[test]
    fn multi_token_method_and_url_matching_works_in_any_token_order() {
        let mut finder = sample_finder(None);

        finder.set_query("delete users".into());
        let top = finder.selected_item().expect("should match Delete user");
        assert!(matches!(
            top,
            FinderItem::Request(r) if r.name == "Delete user" && r.method.as_deref() == Some("DELETE")
        ));

        finder.set_query("users delete".into());
        let top_reversed = finder
            .selected_item()
            .expect("token order should not matter");
        assert!(matches!(
            top_reversed,
            FinderItem::Request(r) if r.name == "Delete user"
        ));

        // Exact HTTP verb boost puts POST Login above GET auth requests.
        finder.set_query("post auth".into());
        let top_post = finder.selected_item().unwrap();
        assert!(matches!(
            top_post,
            FinderItem::Request(r) if r.name == "Login and get tokens"
        ));
    }

    #[test]
    fn matches_at_name_directive_and_records_valid_highlight_indices() {
        let mut finder = sample_finder(None);
        finder.set_query("@listUsers".into());

        let first = finder
            .matched_items()
            .next()
            .expect("should match @listUsers");
        let FinderItem::Request(req) = first.item else {
            panic!("expected request item");
        };
        assert_eq!(req.request_id.as_deref(), Some("listUsers"));
        let id_len = req.request_id.as_deref().unwrap().chars().count();
        assert!(!first.highlights.request_id.is_empty());
        assert!(first.highlights.request_id.iter().all(|&i| i < id_len));
    }

    #[test]
    fn scope_filtering_and_cycling_work_and_reset_selection() {
        let mut finder = sample_finder(None);
        finder.move_selection(2);
        assert_eq!(finder.selected_index(), 2);

        finder.cycle_scope(1);
        assert_eq!(finder.scope(), FinderScope::Requests);
        assert_eq!(finder.selected_index(), 0);
        assert!(finder.matched_items().all(|m| m.item.is_request()));
        assert_eq!(finder.total_matches(), 5);

        finder.cycle_scope(1);
        assert_eq!(finder.scope(), FinderScope::Files);
        assert!(finder.matched_items().all(|m| m.item.is_file()));
        assert_eq!(finder.total_matches(), 4);

        finder.cycle_scope(-1);
        assert_eq!(finder.scope(), FinderScope::Requests);
        finder.cycle_scope(-1);
        assert_eq!(finder.scope(), FinderScope::All);
    }

    #[test]
    fn selection_wraps_and_page_jump_clamps() {
        let mut finder = sample_finder(None);
        let len = finder.matched_items().len();
        finder.move_selection(-1);
        assert_eq!(finder.selected_index(), len - 1);
        finder.move_selection(1);
        assert_eq!(finder.selected_index(), 0);

        finder.move_page(100);
        assert_eq!(finder.selected_index(), len - 1);
        finder.move_page(-100);
        assert_eq!(finder.selected_index(), 0);
    }

    #[test]
    fn handles_unicode_and_windows_backslashes_and_file_path_highlights() {
        let mut finder = sample_finder(None);

        finder.set_query("获取用户".into());
        let first = finder.matched_items().next().unwrap();
        let FinderItem::Request(req) = first.item else {
            panic!("expected unicode request");
        };
        assert_eq!(req.name, "获取用户列表");
        let name_chars = req.name.chars().count();
        assert!(first.highlights.name.iter().all(|&i| i < name_chars));

        finder.set_scope(FinderScope::Files);
        finder.set_query(r"dummyjson-api\auth".into());
        let first_file = finder.matched_items().next().unwrap();
        let FinderItem::File(file) = first_file.item else {
            panic!("expected file");
        };
        assert_eq!(file.posix_path, "dummyjson-api/auth.http");
        assert_eq!(file.parent_dir, "dummyjson-api/");
        assert_eq!(file.file_name, "auth.http");
        assert!(
            first_file
                .highlights
                .parent_dir
                .iter()
                .all(|&i| i < file.parent_dir.chars().count())
        );
        assert!(
            first_file
                .highlights
                .file_name
                .iter()
                .all(|&i| i < file.file_name.chars().count())
        );
    }

    #[test]
    fn resolve_request_block_handles_duplicates_shifts_and_never_falls_back_to_unrelated_block() {
        // File with two duplicate "Get user" blocks and a newly prepended block that shifted them.
        let shifted = "\
### Prepended
GET https://example.test/health

### Get user
GET https://example.test/users/1

### Get user
GET https://example.test/users/2
";
        let doc = parser::parse_document(shifted);

        // Picking the second "Get user" (which was at block_index 1, line 3 before prepending)
        // resolves to index 2 by matching (name, method, url), not index 1.
        let second_user = RequestTarget {
            path: PathBuf::from("users.http"),
            block_index: 1,
            line: 3,
            name: "Get user".into(),
            request_id: None,
            method: Some("GET".into()),
            url: Some("https://example.test/users/2".into()),
        };
        assert_eq!(resolve_request_block(&doc.blocks, &second_user), Some(2));

        // Even when duplicate blocks have identical name, method, and URL, line proximity picks the closer one.
        let dup_same_url = "\
### Get user
GET https://example.test/users/1



### Get user
GET https://example.test/users/1
";
        let dup_doc = parser::parse_document(dup_same_url);
        let near_second = RequestTarget {
            path: PathBuf::from("users.http"),
            block_index: 2, // shifted index
            line: 5,
            name: "Get user".into(),
            request_id: None,
            method: Some("GET".into()),
            url: Some("https://example.test/users/1".into()),
        };
        assert_eq!(
            resolve_request_block(&dup_doc.blocks, &near_second),
            Some(1)
        );

        // If the target request was deleted and replaced by an unrelated request at the same index,
        // resolution must return None instead of silently landing on the unrelated block.
        let deleted = RequestTarget {
            path: PathBuf::from("users.http"),
            block_index: 0,
            line: 0,
            name: "Delete account".into(),
            request_id: None,
            method: Some("DELETE".into()),
            url: Some("https://example.test/account".into()),
        };
        assert_eq!(resolve_request_block(&doc.blocks, &deleted), None);

        // Unnamed requests must not match another unnamed request with a different URL.
        let unnamed_doc = parser::parse_document("GET https://example.test/different\n");
        let missing_unnamed = RequestTarget {
            path: PathBuf::from("users.http"),
            block_index: 0,
            line: 0,
            name: parser::UNNAMED_REQUEST.into(),
            request_id: None,
            method: Some("POST".into()),
            url: Some("https://example.test/original".into()),
        };
        assert_eq!(
            resolve_request_block(&unnamed_doc.blocks, &missing_unnamed),
            None
        );
    }
}
