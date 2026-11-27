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

/// ASCII case-insensitive substring check without allocating (`needle_lower`
/// expected already ASCII-lowercased). Byte-wise matching of a valid UTF-8
/// needle only succeeds on character boundaries, so it agrees with
/// `haystack.to_ascii_lowercase().contains(needle_lower)`.
fn contains_ci(haystack: &str, needle_lower: &str) -> bool {
    let needle = needle_lower.as_bytes();
    if needle.is_empty() {
        return true;
    }
    let hay = haystack.as_bytes();
    if needle.len() > hay.len() {
        return false;
    }
    hay.windows(needle.len()).any(|window| {
        window
            .iter()
            .zip(needle)
            .all(|(h, n)| h.to_ascii_lowercase() == *n)
    })
}

/// Node field a query term is restricted to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Field {
    /// `path:` — ID, subtitle, or parent.
    Path,
    /// `file:` — label or ID.
    File,
    /// `tag:` — any tag.
    Tag,
    /// `group:` — group name.
    Group,
    /// `kind:` — semantic kind.
    Kind,
    /// Bare token — any searchable field.
    Any,
}

/// One parsed query token.
#[derive(Debug, Clone)]
struct Term {
    /// Whether the token was prefixed with `-`.
    negated: bool,
    /// Field the token applies to.
    field: Field,
    /// ASCII-lowercased value (leading `#` stripped for tag matches).
    needle: String,
}

impl Term {
    /// Parses one raw token (with any `-` prefix already removed).
    fn parse(token: &str, negated: bool) -> Self {
        let field_of = |prefix: &str| match prefix {
            "path" => Some(Field::Path),
            "file" => Some(Field::File),
            "tag" => Some(Field::Tag),
            "group" => Some(Field::Group),
            "kind" => Some(Field::Kind),
            _ => None,
        };
        let (field, raw) = token
            .split_once(':')
            .and_then(|(prefix, val)| {
                field_of(&prefix.to_ascii_lowercase()).map(|f| (f, val))
            })
            .unwrap_or((Field::Any, token));
        let mut needle = raw.to_ascii_lowercase();
        if field == Field::Tag {
            needle = needle.trim_start_matches('#').to_string();
        }
        Self {
            negated,
            field,
            needle,
        }
    }

    /// Returns `true` when the (non-negated) term matches `node`.
    fn matches(&self, node: &Node) -> bool {
        let n = self.needle.as_str();
        let group = || node.group.as_deref().is_some_and(|g| contains_ci(g, n));
        match self.field {
            Field::Path => {
                contains_ci(&node.id, n)
                    || contains_ci(&node.subtitle, n)
                    || node.parent.as_deref().is_some_and(|p| contains_ci(p, n))
            }
            Field::File => {
                contains_ci(&node.label, n) || contains_ci(&node.id, n)
            }
            Field::Tag => node.tags.iter().any(|t| contains_ci(t, n)),
            Field::Group => group(),
            Field::Kind => contains_ci(&node.kind, n),
            Field::Any => {
                let tag_needle = n.trim_start_matches('#');
                contains_ci(&node.id, n)
                    || contains_ci(&node.label, n)
                    || contains_ci(&node.subtitle, n)
                    || contains_ci(&node.kind, n)
                    || group()
                    || node.tags.iter().any(|t| contains_ci(t, tag_needle))
            }
        }
    }
}

/// A query parsed once and evaluated against many nodes.
///
/// Supports `path:`, `file:`, `tag:`, `group:`, `kind:`, bare substring
/// tokens, double-quoted values, and `-` negation prefixes; every token must
/// match (negated tokens must not).
#[derive(Debug, Clone, Default)]
pub struct Query {
    /// Parsed tokens, all of which must hold.
    terms: Vec<Term>,
}

impl Query {
    /// Parses `query` into terms.
    pub fn parse(query: &str) -> Self {
        let terms = tokenize_query(query.trim())
            .iter()
            .map(|raw| match raw.strip_prefix('-') {
                Some(rest) if !rest.is_empty() => Term::parse(rest, true),
                _ => Term::parse(raw, false),
            })
            .collect();
        Self { terms }
    }

    /// Returns `true` when the query has no terms (matches everything).
    pub fn is_empty(&self) -> bool {
        self.terms.is_empty()
    }

    /// Returns `true` when `node` satisfies every term.
    pub fn matches(&self, node: &Node) -> bool {
        self.terms.iter().all(|t| t.matches(node) != t.negated)
    }
}

/// Returns `true` when `node` satisfies every token in `query`.
///
/// Parses `query` on every call; use [`Query`] to evaluate many nodes.
pub fn matches_query(node: &Node, query: &str) -> bool {
    Query::parse(query).matches(node)
}

/// Enabled [`GroupRule`]s parsed once for per-node evaluation.
pub struct CompiledGroups {
    /// `(query, color)` pairs in rule order.
    rules: Vec<(Query, Color)>,
}

impl CompiledGroups {
    /// Parses enabled rules with a non-empty query and a valid color.
    pub fn new(rules: &[GroupRule]) -> Self {
        let rules = rules
            .iter()
            .filter(|r| r.enabled && !r.query.trim().is_empty())
            .filter_map(|r| {
                parse_hex_color(&r.color).map(|c| (Query::parse(&r.query), c))
            })
            .collect();
        Self { rules }
    }

    /// Returns the color of the first rule matching `node`.
    pub fn resolve(&self, node: &Node) -> Option<Color> {
        self.rules
            .iter()
            .find(|(query, _)| query.matches(node))
            .map(|&(_, color)| color)
    }
}

/// Evaluates ordered [`GroupRule`] entries and returns the color of the first
/// enabled rule matching `node`.
///
/// Parses every rule on each call; use [`CompiledGroups`] for many nodes.
pub fn resolve_group_color(node: &Node, rules: &[GroupRule]) -> Option<Color> {
    CompiledGroups::new(rules).resolve(node)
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
    let hidden_kinds: Vec<&str> = filters
        .hidden_kinds
        .iter()
        .map(|k| k.trim())
        .filter(|k| !k.is_empty())
        .collect();
    let query = Query::parse(&filters.query);

    for (idx, node) in graph.nodes.iter().enumerate() {
        if !filters.show_orphans && node.degree == 0 {
            visible[idx] = false;
            continue;
        }
        if hidden_kinds
            .iter()
            .any(|k| k.eq_ignore_ascii_case(&node.kind))
        {
            visible[idx] = false;
            continue;
        }
        if !query.is_empty() && !query.matches(node) {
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
