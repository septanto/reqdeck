use fuzzy_matcher::{FuzzyMatcher, skim::SkimMatcherV2};
use std::path::{Path, PathBuf};

pub const MAX_RESULTS: usize = 200;

#[derive(Debug, PartialEq, Eq)]
pub enum FinderAction {
    Open(PathBuf),
    Cancel,
}

pub struct FileFinder {
    query: String,
    paths: Vec<PathBuf>,
    matches: Vec<(i64, usize)>,
    selected: usize,
    pub error: Option<String>,
}

impl FileFinder {
    pub fn new(mut paths: Vec<PathBuf>) -> Self {
        paths.sort();
        paths.dedup();
        let mut finder = Self {
            query: String::new(),
            paths,
            matches: Vec::new(),
            selected: 0,
            error: None,
        };
        finder.rebuild();
        finder
    }

    fn rebuild(&mut self) {
        let matcher = SkimMatcherV2::default().ignore_case();
        let query = self.query.trim().replace('\\', "/");
        self.matches = self
            .paths
            .iter()
            .enumerate()
            .filter_map(|(index, path)| {
                let score = if query.is_empty() {
                    Some(0)
                } else {
                    let normalized = path.to_string_lossy().replace('\\', "/");
                    matcher.fuzzy_match(&normalized, &query)
                }?;
                Some((score, index))
            })
            .collect();
        self.matches.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then_with(|| self.paths[a.1].cmp(&self.paths[b.1]))
        });
        self.matches.truncate(MAX_RESULTS);
        self.selected = 0;
        self.error = None;
    }

    pub fn query(&self) -> &str {
        &self.query
    }

    pub fn set_query(&mut self, query: String) {
        if self.query != query {
            self.query = query;
            self.rebuild();
        }
    }

    pub fn paths(&self) -> &[PathBuf] {
        &self.paths
    }

    pub fn matched_paths(&self) -> impl ExactSizeIterator<Item = &Path> {
        self.matches
            .iter()
            .map(|&(_, index)| self.paths[index].as_path())
    }

    pub fn selected_index(&self) -> usize {
        self.selected
    }

    pub fn selected_path(&self) -> Option<&Path> {
        self.matches
            .get(self.selected)
            .map(|&(_, index)| self.paths[index].as_path())
    }

    pub fn move_selection(&mut self, delta: isize) {
        self.selected = self
            .selected
            .saturating_add_signed(delta)
            .min(self.matches.len().saturating_sub(1));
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
        assert!(finder.paths.iter().all(|path| !path.is_absolute()));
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
}
