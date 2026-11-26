//! Obsidian-style query DSL, view filtering, local-graph BFS, and group
//! color rule evaluation.

use std::collections::VecDeque;

use ratatui::style::Color;

use crate::data::{FilterConfig, Graph, GroupRule, Node};
use crate::theme::parse_hex_color;

/// Splits `query` into whitespace-separated tokens, respecting double-quoted
/// substrings (e.g. `path:"my notes/file"`).
fn tokenize_query(query: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;

    for ch in query.chars() {
        match ch {
            '"' => {
                in_quotes = !in_quotes;
            }
            c if c.is_whitespace() && !in_quotes => {
                if !cur.is_empty() {
                    tokens.push(std::mem::take(&mut cur));
                }
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() {
        tokens.push(cur);
    }
    tokens
}

/// Case-insensitive substring check (`needle` expected already lowercased).
fn contains_ci(haystack: &str, needle_lower: &str) -> bool {
    if needle_lower.is_empty() {
        return true;
    }
    haystack.to_ascii_lowercase().contains(needle_lower)
}

/// Evaluates one non-negated token against `node`.
fn match_token(node: &Node, token: &str) -> bool {
    if let Some((raw_prefix, raw_val)) = token.split_once(':') {
        let prefix = raw_prefix.to_ascii_lowercase();
        let val = raw_val.to_ascii_lowercase();
        match prefix.as_str() {
            "path" => {
                return contains_ci(&node.id, &val)
                    || contains_ci(&node.subtitle, &val)
                    || node
                        .parent
                        .as_deref()
                        .is_some_and(|p| contains_ci(p, &val));
            }
            "file" => {
                return contains_ci(&node.label, &val)
                    || contains_ci(&node.id, &val);
            }
            "tag" => {
                let tag_q = val.trim_start_matches('#');
                return node.tags.iter().any(|t| contains_ci(t, tag_q));
            }
            "group" => {
                return node
                    .group
                    .as_deref()
                    .is_some_and(|g| contains_ci(g, &val));
            }
            "kind" => {
                return contains_ci(&node.kind, &val);
            }
            _ => {}
        }
    }

    let needle = token.to_ascii_lowercase();
    let tag_needle = needle.trim_start_matches('#');
    contains_ci(&node.id, &needle)
        || contains_ci(&node.label, &needle)
        || contains_ci(&node.subtitle, &needle)
        || contains_ci(&node.kind, &needle)
        || node
            .group
            .as_deref()
            .is_some_and(|g| contains_ci(g, &needle))
        || node.tags.iter().any(|t| contains_ci(t, tag_needle))
}

/// Returns `true` when `node` satisfies every token in `query`.
///
/// Supports `path:`, `file:`, `tag:`, `group:`, `kind:`, bare substring
/// tokens, double-quoted values, and `-` negation prefixes.
pub fn matches_query(node: &Node, query: &str) -> bool {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return true;
    }

    for raw_token in tokenize_query(trimmed) {
        let (negated, token) = match raw_token.strip_prefix('-') {
            Some(rest) if !rest.is_empty() => (true, rest),
            _ => (false, raw_token.as_str()),
        };
        let matched = match_token(node, token);
        if negated && matched {
            return false;
        }
        if !negated && !matched {
            return false;
        }
    }
    true
}

/// Evaluates ordered [`GroupRule`] entries and returns the color of the first
/// enabled rule matching `node`.
pub fn resolve_group_color(node: &Node, rules: &[GroupRule]) -> Option<Color> {
    for rule in rules {
        if !rule.enabled || rule.query.trim().is_empty() {
            continue;
        }
        if matches_query(node, &rule.query)
            && let Some(color) = parse_hex_color(&rule.color)
        {
            return Some(color);
        }
    }
    None
}

/// Computes the non-destructive node visibility mask for `graph` under
/// `filters` and an optional `local_anchor` node index.
pub fn compute_visibility(
    graph: &Graph,
    filters: &FilterConfig,
    local_anchor: Option<usize>,
) -> Vec<bool> {
    let len = graph.nodes.len();
    let mut visible = vec![true; len];
    let hidden_kinds: Vec<String> = filters
        .hidden_kinds
        .iter()
        .map(|k| k.trim().to_ascii_lowercase())
        .filter(|k| !k.is_empty())
        .collect();
    let has_query = !filters.query.trim().is_empty();

    for (idx, node) in graph.nodes.iter().enumerate() {
        if !filters.show_orphans && node.degree == 0 {
            visible[idx] = false;
            continue;
        }
        if hidden_kinds
            .iter()
            .any(|k| k == &node.kind.to_ascii_lowercase())
        {
            visible[idx] = false;
            continue;
        }
        if has_query && !matches_query(node, &filters.query) {
            visible[idx] = false;
        }
    }

    if filters.local_graph
        && let Some(anchor) = local_anchor
        && anchor < len
    {
        let max_depth = filters.local_depth.clamp(1, 6);
        let mut in_local = vec![false; len];
        let mut queue = VecDeque::new();
        in_local[anchor] = true;
        queue.push_back((anchor, 0usize));

        while let Some((u, depth)) = queue.pop_front() {
            if depth >= max_depth {
                continue;
            }
            for &v in &graph.neighbors[u] {
                if !in_local[v] && visible[v] {
                    in_local[v] = true;
                    queue.push_back((v, depth + 1));
                }
            }
        }

        // Keep the anchor visible even when orphans are hidden so local view
        // on an isolated file never renders an unexpected blank canvas.
        visible[anchor] = true;
        for idx in 0..len {
            if !in_local[idx] {
                visible[idx] = false;
            }
        }
    }

    visible
}

#[cfg(test)]
/// Unit tests for query DSL matching, group colors, and local visibility.
mod tests {
    use serde_json::json;

    use super::*;
    use crate::data::GraphInput;

    /// Builds a sample [`Graph`] from JSON for filter and query tests.
    fn sample_graph() -> Graph {
        let input: GraphInput = serde_json::from_value(json!({
            "nodes": [
                {
                    "id": "notes/rust/ownership.md",
                    "label": "ownership",
                    "subtitle": "notes/rust/ownership.md",
                    "group": "md",
                    "kind": "note",
                    "tags": ["rust", "memory"]
                },
                {
                    "id": "assets/diagram.png",
                    "label": "diagram.png",
                    "subtitle": "assets/diagram.png",
                    "group": "png",
                    "kind": "attachment",
                    "tags": []
                },
                {
                    "id": "notes/rust/lifetimes.md",
                    "label": "lifetimes",
                    "subtitle": "notes/rust/lifetimes.md",
                    "group": "md",
                    "kind": "note",
                    "tags": ["rust", "archive"]
                },
                {
                    "id": "orphan.md",
                    "label": "orphan",
                    "kind": "note",
                    "tags": []
                }
            ],
            "edges": [
                {
                    "source": "notes/rust/ownership.md",
                    "target": "assets/diagram.png"
                },
                {
                    "source": "notes/rust/ownership.md",
                    "target": "notes/rust/lifetimes.md"
                }
            ]
        }))
        .expect("valid graph");
        Graph::from_input(input).0
    }

    /// Verifies prefix matchers, negation, and quoted phrases.
    #[test]
    fn matches_prefixes_negation_and_quotes() {
        let g = sample_graph();
        let own = &g.nodes[0];
        let life = &g.nodes[2];

        assert!(matches_query(own, "path:notes/rust tag:#rust -tag:archive"));
        assert!(!matches_query(
            life,
            "path:notes/rust tag:#rust -tag:archive"
        ));
        assert!(matches_query(own, "kind:note group:md file:owner"));
        assert!(matches_query(own, "\"notes/rust/ownership\""));
        assert!(!matches_query(own, "-kind:note"));
    }

    /// Verifies ordered `GroupRule` evaluation and disabled rule skipping.
    #[test]
    fn resolves_first_matching_enabled_group_rule() {
        let g = sample_graph();
        let rules = vec![
            GroupRule {
                query: "kind:note".into(),
                color: "#111111".into(),
                label: None,
                enabled: false,
            },
            GroupRule {
                query: "tag:memory".into(),
                color: "#ff0000".into(),
                label: None,
                enabled: true,
            },
            GroupRule {
                query: "kind:note".into(),
                color: "#00ff00".into(),
                label: None,
                enabled: true,
            },
        ];

        assert_eq!(
            resolve_group_color(&g.nodes[0], &rules),
            Some(Color::Rgb(255, 0, 0)),
        );
        assert_eq!(
            resolve_group_color(&g.nodes[2], &rules),
            Some(Color::Rgb(0, 255, 0)),
        );
        assert_eq!(resolve_group_color(&g.nodes[1], &rules), None);
    }

    /// Verifies orphan hiding, kind hiding, and local-graph BFS depth.
    #[test]
    fn computes_visibility_for_orphans_kinds_and_local_hops() {
        let g = sample_graph();
        let mut filters = FilterConfig {
            show_orphans: false,
            hidden_kinds: vec!["attachment".into()],
            ..FilterConfig::default()
        };

        let vis = compute_visibility(&g, &filters, None);
        assert_eq!(vis, vec![true, false, true, false]);

        // Local depth 1 from `lifetimes` (idx 2) reaches `ownership` (idx 0).
        filters.local_graph = true;
        filters.local_depth = 1;
        let local_vis = compute_visibility(&g, &filters, Some(2));
        assert_eq!(local_vis, vec![true, false, true, false]);
    }
}
