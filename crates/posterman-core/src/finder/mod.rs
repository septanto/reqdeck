mod index;
mod workspace;

pub use index::{IndexedRequest, RequestIndex, RequestIndexSnapshot};
pub use workspace::{
    FileEntry, FinderItem, FinderMatch, FinderScope, MatchHighlights, RequestEntry, RequestTarget,
    WorkspaceFinder, resolve_request_block,
};

use fuzzy_matcher::{FuzzyMatcher, skim::SkimMatcherV2};
use std::path::{Path, PathBuf};

pub const MAX_RESULTS: usize = 200;

/// An item searchable by [`Finder`]. Implement this trait for workspace files,
/// `###` requests, or any other fuzzy-searchable entry.
pub trait SearchableItem {
    /// Normalized string matched against the user's fuzzy query.
    fn search_text(&self) -> String;

    /// Tie-breaker ordering when fuzzy scores are equal (and default ordering for empty queries).
    fn cmp_tiebreak(&self, other: &Self) -> std::cmp::Ordering;
}

impl SearchableItem for PathBuf {
    fn search_text(&self) -> String {
        self.to_string_lossy().replace('\\', "/")
    }

    fn cmp_tiebreak(&self, other: &Self) -> std::cmp::Ordering {
        self.cmp(other)
    }
}

/// Generic fuzzy finder over any [`SearchableItem`] collection.
pub struct Finder<T: SearchableItem> {
    query: String,
    last_normalized_query: String,
    matcher: SkimMatcherV2,
    items: Vec<T>,
    normalized_texts: Vec<String>,
    matches: Vec<(i64, usize)>,
    selected: usize,
}

impl<T: SearchableItem> Finder<T> {
    pub fn from_items(mut items: Vec<T>) -> Self {
        items.sort_by(SearchableItem::cmp_tiebreak);
        let normalized_texts = items.iter().map(SearchableItem::search_text).collect();
        let mut finder = Self {
            query: String::new(),
            last_normalized_query: String::new(),
            matcher: SkimMatcherV2::default().ignore_case(),
            items,
            normalized_texts,
            matches: Vec::new(),
            selected: 0,
        };
        finder.rebuild("");
        finder
    }

    fn rebuild(&mut self, query: &str) {
        self.matches.clear();
        if query.is_empty() {
            self.matches
                .extend((0..self.items.len().min(MAX_RESULTS)).map(|index| (0, index)));
        } else {
            for (index, normalized) in self.normalized_texts.iter().enumerate() {
                if let Some(score) = self.matcher.fuzzy_match(normalized, query) {
                    self.matches.push((score, index));
                }
            }
            self.matches.sort_by(|a, b| {
                b.0.cmp(&a.0)
                    .then_with(|| self.items[a.1].cmp_tiebreak(&self.items[b.1]))
            });
            self.matches.truncate(MAX_RESULTS);
        }
        self.selected = 0;
    }

    pub fn query(&self) -> &str {
        &self.query
    }

    pub fn set_query(&mut self, query: String) {
        if self.query != query {
            let normalized = query.trim().replace('\\', "/");
            self.query = query;
            if self.last_normalized_query != normalized {
                self.last_normalized_query = normalized;
                let query = self.last_normalized_query.clone();
                self.rebuild(&query);
            }
        }
    }

    pub fn items(&self) -> &[T] {
        &self.items
    }

    pub fn matched_items(&self) -> impl ExactSizeIterator<Item = &T> {
        self.matches.iter().map(|&(_, index)| &self.items[index])
    }

    pub fn selected_index(&self) -> usize {
        self.selected
    }

    pub fn selected_item(&self) -> Option<&T> {
        self.matches
            .get(self.selected)
            .map(|&(_, index)| &self.items[index])
    }

    pub fn move_selection(&mut self, delta: isize) {
        self.selected = self
            .selected
            .saturating_add_signed(delta)
            .min(self.matches.len().saturating_sub(1));
    }
}

pub type FileFinder = Finder<PathBuf>;

impl FileFinder {
    pub fn new(mut paths: Vec<PathBuf>) -> Self {
        paths.sort();
        paths.dedup();
        Self::from_items(paths)
    }

    pub fn paths(&self) -> &[PathBuf] {
        self.items()
    }

    pub fn matched_paths(&self) -> impl ExactSizeIterator<Item = &Path> {
        self.matched_items().map(PathBuf::as_path)
    }

    pub fn selected_path(&self) -> Option<&Path> {
        self.selected_item().map(PathBuf::as_path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn finder() -> FileFinder {
        FileFinder::new(
            ["users.http", "auth/login.http", "env/dev.env", "users.http"]
                .map(PathBuf::from)
                .to_vec(),
        )
    }

    #[test]
    fn empty_query_is_sorted_and_deduplicated() {
        let finder = finder();
        assert_eq!(finder.matches.len(), 3);
        assert_eq!(finder.selected_path(), Some(Path::new("auth/login.http")));
        assert!(finder.paths().iter().all(|path| !path.is_absolute()));
    }

    #[test]
    fn fuzzy_matching_searches_full_paths_case_insensitively() {
        let mut finder = finder();
        finder.set_query("ATHLGN".into());
        assert_eq!(finder.selected_path(), Some(Path::new("auth/login.http")));
        finder.set_query("DEV".into());
        assert_eq!(finder.selected_path(), Some(Path::new("env/dev.env")));
        finder.set_query("does-not-exist".into());
        assert!(finder.selected_path().is_none());
    }

    #[test]
    fn selection_is_bounded_and_query_changes_reset_it() {
        let mut finder = finder();
        finder.move_selection(-1);
        assert_eq!(finder.selected, 0);
        finder.move_selection(100);
        assert_eq!(finder.selected, 2);
        finder.set_query("login".into());
        assert_eq!(finder.selected, 0);
        finder.set_query("nothing".into());
        finder.move_selection(1);
        assert!(finder.selected_path().is_none());
    }

    #[test]
    fn ranking_prefers_a_strong_match_and_handles_unicode() {
        let mut finder = FileFinder::new(
            [
                "users.http",
                "u_long_s_long_e_long_r_long_s.http",
                "接口/用户.http",
            ]
            .map(PathBuf::from)
            .to_vec(),
        );
        finder.set_query("users".into());
        assert_eq!(finder.selected_path(), Some(Path::new("users.http")));
        finder.set_query("用户".into());
        assert_eq!(finder.selected_path(), Some(Path::new("接口/用户.http")));
    }

    #[test]
    fn result_limit_does_not_prevent_specific_queries() {
        let mut finder = FileFinder::new(
            (0..300)
                .map(|i| PathBuf::from(format!("file-{i:03}.http")))
                .collect(),
        );
        assert_eq!(finder.matches.len(), MAX_RESULTS);
        finder.set_query("file-299".into());
        assert_eq!(finder.selected_path(), Some(Path::new("file-299.http")));
    }

    #[test]
    fn whitespace_only_query_changes_preserve_selection_without_rebuilding() {
        let mut finder = finder();
        finder.set_query("http".into());
        finder.move_selection(1);
        let picked = finder.selected_path().unwrap().to_path_buf();
        finder.set_query("  http  ".into());
        assert_eq!(finder.selected_path(), Some(picked.as_path()));
    }

    #[test]
    fn generic_finder_supports_custom_searchable_items() {
        #[derive(Debug, PartialEq, Eq)]
        struct RequestItem {
            file: String,
            name: String,
        }
        impl SearchableItem for RequestItem {
            fn search_text(&self) -> String {
                format!("{} {}", self.file, self.name)
            }
            fn cmp_tiebreak(&self, other: &Self) -> std::cmp::Ordering {
                self.file
                    .cmp(&other.file)
                    .then_with(|| self.name.cmp(&other.name))
            }
        }
        let mut finder = Finder::from_items(vec![
            RequestItem {
                file: "users.http".into(),
                name: "List users".into(),
            },
            RequestItem {
                file: "auth.http".into(),
                name: "Login".into(),
            },
        ]);
        finder.set_query("login".into());
        assert_eq!(finder.selected_item().unwrap().name, "Login");
    }
}
