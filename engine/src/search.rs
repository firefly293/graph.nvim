//! Fuzzy node search and ranking over graph metadata.

use crate::data::Graph;

/// Bonus added when a search query matches a node's primary label.
const LABEL_MATCH_BONUS: i32 = 40;

/// Returns `true` if `ch` marks a word or path boundary in a target string.
fn is_separator(ch: char) -> bool {
    matches!(ch, '/' | '\\' | '_' | '-' | '.' | ' ' | ':')
}

/// Updates `best` with `candidate` when `candidate` is higher or `best` is
/// empty.
fn update_best(best: &mut Option<i32>, candidate: i32) {
    *best = Some(best.map_or(candidate, |cur| cur.max(candidate)));
}

/// Reusable fuzzy scorer holding a lowercased query and a scratch buffer, so
/// scoring many targets allocates nothing per target.
struct FuzzyMatcher {
    /// Lowercased query characters.
    query: Vec<char>,
    /// Scratch buffer for the lowercased target.
    target: Vec<char>,
}

impl FuzzyMatcher {
    /// Prepares a matcher for `query`.
    fn new(query: &str) -> Self {
        Self {
            query: query.chars().flat_map(char::to_lowercase).collect(),
            target: Vec::new(),
        }
    }

    /// Returns `true` when the query is a lowercase subsequence of `haystack`.
    fn is_subsequence(&self, haystack: &str) -> bool {
        let mut q = self.query.iter().peekable();
        for ch in haystack.chars().flat_map(char::to_lowercase) {
            if q.peek() == Some(&&ch) {
                q.next();
                if q.peek().is_none() {
                    return true;
                }
            }
        }
        q.peek().is_none()
    }

    /// Scores `haystack`; see [`fuzzy_score`].
    fn score(&mut self, haystack: &str) -> Option<i32> {
        if self.query.is_empty() {
            return Some(0);
        }
        // Most targets don't match: reject them before lowercasing into the
        // buffer and running the multi-start scoring pass.
        if !self.is_subsequence(haystack) {
            return None;
        }
        self.target.clear();
        self.target
            .extend(haystack.chars().flat_map(char::to_lowercase));
        score_chars(&self.query, &self.target)
    }
}

/// Scores lowercased `q_chars` against lowercased `t_chars`.
fn score_chars(q_chars: &[char], t_chars: &[char]) -> Option<i32> {
    if q_chars.len() > t_chars.len() {
        return None;
    }

    let mut best: Option<i32> = None;
    let target_len = t_chars.len() as i32;

    // Try starting from each occurrence of the first query character so a
    // late boundary/run (e.g. "app" in "a_app.rs") outranks an early scatter.
    for start in 0..t_chars.len() {
        if t_chars[start] != q_chars[0] {
            continue;
        }
        if t_chars.len() - start < q_chars.len() {
            break;
        }

        let mut score = 0i32;
        let mut q_idx = 0usize;
        let mut prev_match: Option<usize> = None;
        let mut consecutive = 0i32;

        for (t_idx, &t_ch) in t_chars.iter().enumerate().skip(start) {
            if t_ch != q_chars[q_idx] {
                continue;
            }

            score += 5;
            if t_idx == 0 {
                score += 12;
            } else if is_separator(t_chars[t_idx - 1]) {
                score += 10;
            }

            if prev_match.is_some_and(|prev| prev + 1 == t_idx) {
                consecutive += 1;
                score += 14 + consecutive * 2;
            } else {
                consecutive = 0;
            }

            prev_match = Some(t_idx);
            q_idx += 1;
            if q_idx == q_chars.len() {
                break;
            }
        }

        if q_idx == q_chars.len() {
            update_best(&mut best, score - target_len);
        } else {
            // No later start can complete the subsequence if this start failed.
            break;
        }
    }

    best
}

/// Computes a case-insensitive subsequence match score for `query` within
/// `haystack`.
///
/// Returns `Some(0)` when `query` is empty and `None` when `query` is not a
/// subsequence of `haystack`. Higher scores reward consecutive character runs,
/// matches at index `0`, and matches after separator characters,
/// with a mild penalty for longer target strings.
pub fn fuzzy_score(query: &str, haystack: &str) -> Option<i32> {
    FuzzyMatcher::new(query).score(haystack)
}

/// Searches all nodes in `graph` and returns matching node indices sorted by
/// descending `(best_score, node.degree)`, then ascending node index.
///
/// Returns an empty vector if `query` is empty or contains only whitespace.
pub fn search_nodes(graph: &Graph, query: &str) -> Vec<usize> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }

    let mut matcher = FuzzyMatcher::new(trimmed);
    let mut scored: Vec<(i32, usize, usize)> = Vec::new();

    for (idx, node) in graph.nodes.iter().enumerate() {
        let mut best: Option<i32> = None;

        if let Some(score) = matcher.score(&node.label) {
            update_best(&mut best, score + LABEL_MATCH_BONUS);
        }
        // The subtitle defaults to the ID; scoring it twice can't change
        // the best score.
        if !node.subtitle.is_empty()
            && node.subtitle != node.id
            && let Some(score) = matcher.score(&node.subtitle)
        {
            update_best(&mut best, score);
        }
        if let Some(score) = matcher.score(&node.id) {
            update_best(&mut best, score);
        }
        for tag in &node.tags {
            if let Some(score) = matcher.score(tag) {
                update_best(&mut best, score);
            }
        }

        if let Some(score) = best {
            scored.push((score, node.degree, idx));
        }
    }

    scored.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| b.1.cmp(&a.1))
            .then_with(|| a.2.cmp(&b.2))
    });

    scored.into_iter().map(|(_, _, idx)| idx).collect()
}

#[cfg(test)]
/// Unit tests for fuzzy scoring and node search ranking.
mod tests {
    use super::*;
    use crate::data::GraphInput;
    use serde_json::json;

    /// Builds a test [`Graph`] from a JSON literal.
    fn graph_from_json(value: serde_json::Value) -> Graph {
        let input: GraphInput =
            serde_json::from_value(value).expect("valid graph input json");
        Graph::from_input(input).0
    }

    /// Verifies that an empty query scores `Some(0)` and whitespace searches
    /// yield no matches.
    #[test]
    fn empty_query_returns_zero_and_search_returns_empty() {
        assert_eq!(fuzzy_score("", "anything"), Some(0));
        assert_eq!(fuzzy_score("", ""), Some(0));

        let graph = graph_from_json(json!({
            "nodes": [
                { "id": "a", "label": "alpha" }
            ],
            "edges": []
        }));
        assert!(search_nodes(&graph, "").is_empty());
        assert!(search_nodes(&graph, "   \t ").is_empty());
    }

    /// Verifies that non-subsequence queries return `None`.
    #[test]
    fn non_match_returns_none() {
        assert_eq!(fuzzy_score("xyz", "alpha"), None);
        assert_eq!(fuzzy_score("ba", "ab"), None);
        assert_eq!(fuzzy_score("longer", "long"), None);
    }

    /// Verifies that matching is case-insensitive.
    #[test]
    fn case_insensitive_matching() {
        let lower = fuzzy_score("app", "App.rs");
        let upper = fuzzy_score("APP", "app.rs");
        assert!(lower.is_some());
        assert_eq!(lower, upper);
    }

    /// Verifies that exact and separator-boundary matches outrank scattered
    /// matches.
    #[test]
    fn exact_and_boundary_matches_outrank_scattered() {
        let exact = fuzzy_score("app", "app.rs").unwrap();
        let boundary = fuzzy_score("app", "src/app.rs").unwrap();
        let boundary_scattered = fuzzy_score("app", "a_x_p_y_p").unwrap();
        let scattered = fuzzy_score("app", "axpyp").unwrap();

        assert!(exact > boundary);
        assert!(boundary > boundary_scattered);
        assert!(boundary_scattered > scattered);

        let sep_boundary = fuzzy_score("fb", "foo_bar").unwrap();
        let non_boundary = fuzzy_score("fb", "fxby").unwrap();
        assert!(sep_boundary > non_boundary);
    }

    /// Verifies that `search_nodes` prioritizes label bonus, tags, subtitle,
    /// and degree tie-breaking.
    #[test]
    fn search_ranks_label_bonus_tags_subtitle_and_degree() {
        let graph = graph_from_json(json!({
            "nodes": [
                {
                    "id": "n0",
                    "label": "other",
                    "subtitle": "physics",
                    "tags": []
                },
                {
                    "id": "n1",
                    "label": "physics",
                    "tags": []
                },
                {
                    "id": "n2",
                    "label": "render",
                    "tags": ["physics"]
                },
                {
                    "id": "physics",
                    "label": "engine",
                    "tags": []
                }
            ],
            "edges": [
                { "source": "n2", "target": "n0" },
                { "source": "n2", "target": "physics" }
            ]
        }));

        let results = search_nodes(&graph, "physics");
        // Label match ("physics") must rank first due to the +40 bonus.
        assert_eq!(results.first().copied(), Some(1));
        assert!(results.contains(&0));
        assert!(results.contains(&2));
        assert!(results.contains(&3));
        // Node 2 has degree 2, outranking degree-1 node 0 and node 3 on ties.
        let pos_2 = results.iter().position(|&i| i == 2).unwrap();
        let pos_0 = results.iter().position(|&i| i == 0).unwrap();
        assert!(pos_2 < pos_0);
    }

    /// Verifies that tag-only matches are surfaced by `search_nodes`.
    #[test]
    fn search_matches_tags_only_when_other_fields_differ() {
        let graph = graph_from_json(json!({
            "nodes": [
                {
                    "id": "alpha",
                    "label": "Alpha",
                    "tags": ["core", "graph-layout"]
                },
                {
                    "id": "beta",
                    "label": "Beta",
                    "tags": ["ui"]
                }
            ],
            "edges": []
        }));

        assert_eq!(search_nodes(&graph, "layout"), vec![0]);
        assert_eq!(search_nodes(&graph, "ui"), vec![1]);
    }
}
