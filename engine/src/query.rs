//! Obsidian-style query DSL, view filtering, local-graph BFS, and group
//! color rule evaluation.

use std::collections::VecDeque;

use ratatui::style::Color;
use regex_lite::{Regex, RegexBuilder};

use crate::data::{FilterConfig, Graph, GroupRule, Node};
use crate::theme::parse_hex_color;

/// One whitespace-separated query token.
struct Token {
    /// Token text with quotes removed.
    text: String,
    /// Whether any part of the token was double-quoted.
    quoted: bool,
}

/// Splits `query` into whitespace-separated tokens, respecting double-quoted
/// substrings (e.g. `path:"my notes/file"`).
fn tokenize_query(query: &str) -> Vec<Token> {
    let mut tokens = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    let mut in_quotes = false;

    for ch in query.chars() {
        match ch {
            '"' => {
                in_quotes = !in_quotes;
                quoted = true;
            }
            c if c.is_whitespace() && !in_quotes => {
                if !cur.is_empty() {
                    tokens.push(Token {
                        text: std::mem::take(&mut cur),
                        quoted,
                    });
                }
                quoted = false;
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() {
        tokens.push(Token { text: cur, quoted });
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
    /// `has:` — node state (`error`, `warning`, `diagnostics`).
    Has,
    /// `degree:` — total incident edge count.
    Degree,
    /// `in:` — incoming (and undirected) edge count.
    InDegree,
    /// `out:` — outgoing (and undirected) edge count.
    OutDegree,
    /// `edge:` — semantic kind of any incident edge.
    Edge,
    /// `component:` — 1-based connected component rank (largest first).
    Component,
    /// Bare token — any searchable field.
    Any,
}

/// Numeric comparison predicate for topology fields (`degree:`, `in:`,
/// `out:`, `component:`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NumFilter {
    /// Exact equality (`N` or `=N`).
    Eq(usize),
    /// Strictly greater (`>N`).
    Gt(usize),
    /// Greater or equal (`>=N`).
    Ge(usize),
    /// Strictly less (`<N`).
    Lt(usize),
    /// Less or equal (`<=N`).
    Le(usize),
    /// Inclusive range (`A..B` or `A..=B`).
    Range(usize, usize),
}

impl NumFilter {
    /// Parses a comparison like `0`, `=3`, `>5`, `>=2`, `<4`, `<=1`, `2..5`.
    fn parse(raw: &str) -> Option<Self> {
        let s = raw.trim();
        if s.is_empty() {
            return None;
        }
        if let Some(rest) = s.strip_prefix(">=") {
            return rest.parse().ok().map(Self::Ge);
        }
        if let Some(rest) = s.strip_prefix("<=") {
            return rest.parse().ok().map(Self::Le);
        }
        if let Some(rest) = s.strip_prefix('>') {
            return rest.parse().ok().map(Self::Gt);
        }
        if let Some(rest) = s.strip_prefix('<') {
            return rest.parse().ok().map(Self::Lt);
        }
        if let Some(rest) = s.strip_prefix('=') {
            return rest.parse().ok().map(Self::Eq);
        }
        if let Some((lo, hi)) = s.split_once("..=") {
            let a = lo.parse().ok()?;
            let b = hi.parse().ok()?;
            return Some(Self::Range(a, b));
        }
        if let Some((lo, hi)) = s.split_once("..") {
            let a = lo.parse().ok()?;
            let b = hi.parse().ok()?;
            return Some(Self::Range(a, b));
        }
        s.parse().ok().map(Self::Eq)
    }

    /// Returns `true` when `value` satisfies this numeric predicate.
    fn matches(self, value: usize) -> bool {
        match self {
            Self::Eq(n) => value == n,
            Self::Gt(n) => value > n,
            Self::Ge(n) => value >= n,
            Self::Lt(n) => value < n,
            Self::Le(n) => value <= n,
            Self::Range(lo, hi) => value >= lo && value <= hi,
        }
    }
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
    /// Compiled pattern for `/regex/` values (matched instead of `needle`).
    regex: Option<Regex>,
    /// Parsed numeric predicate for topology count fields.
    num: Option<NumFilter>,
}

/// Splits an unquoted `/pattern/` or `/pattern/c` value into its pattern
/// and whether it is case-sensitive.
fn regex_literal(raw: &str) -> Option<(&str, bool)> {
    let body = raw.strip_prefix('/')?;
    if let Some(pat) = body.strip_suffix("/c") {
        return Some((pat, true));
    }
    body.strip_suffix('/').map(|pat| (pat, false))
}

impl Term {
    /// Parses one raw token (with any `-` prefix already removed). Unquoted
    /// `/pattern/` values become regexes; an invalid pattern is reported
    /// through `Err` with a short message.
    fn parse(token: &str, negated: bool, quoted: bool) -> Result<Self, String> {
        let field_of = |prefix: &str| match prefix {
            "path" => Some(Field::Path),
            "file" => Some(Field::File),
            "tag" => Some(Field::Tag),
            "group" => Some(Field::Group),
            "kind" => Some(Field::Kind),
            "has" => Some(Field::Has),
            "degree" | "deg" => Some(Field::Degree),
            "in" => Some(Field::InDegree),
            "out" => Some(Field::OutDegree),
            "edge" => Some(Field::Edge),
            "component" | "comp" => Some(Field::Component),
            _ => None,
        };
        let (field, raw) = token
            .split_once(':')
            .and_then(|(prefix, val)| {
                field_of(&prefix.to_ascii_lowercase()).map(|f| (f, val))
            })
            .unwrap_or((Field::Any, token));
        let regex = match regex_literal(raw).filter(|_| !quoted) {
            Some((pattern, case_sensitive)) => Some(
                RegexBuilder::new(pattern)
                    .case_insensitive(!case_sensitive)
                    .build()
                    .map_err(|_| format!("invalid regex {raw}"))?,
            ),
            None => None,
        };
        let num = matches!(
            field,
            Field::Degree
                | Field::InDegree
                | Field::OutDegree
                | Field::Component
        )
        .then(|| NumFilter::parse(raw))
        .flatten();
        let mut needle = raw.to_ascii_lowercase();
        if field == Field::Tag {
            needle = needle.trim_start_matches('#').to_string();
        }
        Ok(Self {
            negated,
            field,
            needle,
            regex,
            num,
        })
    }

    /// Returns `true` when the (non-negated) term matches `node`.
    fn matches(&self, node: &Node) -> bool {
        let n = self.needle.as_str();
        let tag_needle = n.trim_start_matches('#');
        let hit = |text: &str, needle: &str| match &self.regex {
            Some(re) => re.is_match(text),
            None => contains_ci(text, needle),
        };
        let group = || node.group.as_deref().is_some_and(|g| hit(g, n));
        match self.field {
            Field::Path => {
                hit(&node.id, n)
                    || hit(&node.subtitle, n)
                    || node.parent.as_deref().is_some_and(|p| hit(p, n))
            }
            Field::File => hit(&node.label, n) || hit(&node.id, n),
            Field::Tag => node.tags.iter().any(|t| hit(t, n)),
            Field::Group => group(),
            Field::Kind => hit(&node.kind, n),
            Field::Has if self.regex.is_some() => false,
            Field::Has => {
                let d = node.diagnostics;
                let g = node.git_status;
                match n {
                    "error" | "errors" => d.errors > 0,
                    "warning" | "warnings" | "warn" => d.warnings > 0,
                    "diagnostic" | "diagnostics" | "problem" | "problems" => {
                        d.errors + d.warnings > 0
                    }
                    "changed" | "dirty" | "git" => g.is_changed(),
                    "modified" => g.modified,
                    "staged" => g.staged,
                    "untracked" => g.untracked,
                    "conflict" | "conflicts" => g.conflict,
                    _ => false,
                }
            }
            Field::Degree => self.num.is_some_and(|f| f.matches(node.degree)),
            Field::InDegree => {
                self.num.is_some_and(|f| f.matches(node.in_degree))
            }
            Field::OutDegree => {
                self.num.is_some_and(|f| f.matches(node.out_degree))
            }
            Field::Edge => node.edge_kinds.iter().any(|k| hit(k, n)),
            Field::Component => {
                self.num.is_some_and(|f| f.matches(node.component))
            }
            Field::Any => {
                hit(&node.id, n)
                    || hit(&node.label, n)
                    || hit(&node.subtitle, n)
                    || hit(&node.kind, n)
                    || group()
                    || node.tags.iter().any(|t| hit(t, tag_needle))
            }
        }
    }
}

/// A query parsed once and evaluated against many nodes.
///
/// Supports `path:`, `file:`, `tag:`, `group:`, `kind:`, `has:` (`error`,
/// `warning`, `diagnostics`), topology predicates (`degree:`, `in:`, `out:`,
/// `edge:`, `component:`), unquoted `/regex/` (case-insensitive) or `/regex/c`
/// (case-sensitive) values, bare substring tokens, double-quoted values, and
/// `-` negation prefixes. Space-separated tokens must all match (negated tokens
/// must not); a standalone, unquoted, uppercase `OR` separates alternatives,
/// binding looser than AND, so `a b OR c` means `(a AND b) OR c`.
#[derive(Debug, Clone, Default)]
pub struct Query {
    /// `OR`-separated alternatives, each a list of AND-ed terms.
    alternatives: Vec<Vec<Term>>,
    /// First parse error (an invalid `/regex/`); the query then matches
    /// nothing.
    error: Option<String>,
}

impl Query {
    /// Parses `query` into alternatives of terms. Empty alternatives (from
    /// leading, trailing, or repeated `OR`) are dropped.
    pub fn parse(query: &str) -> Self {
        let mut alternatives = Vec::new();
        let mut current = Vec::new();
        let mut error = None;
        for token in tokenize_query(query.trim()) {
            if token.text == "OR" && !token.quoted {
                if !current.is_empty() {
                    alternatives.push(std::mem::take(&mut current));
                }
                continue;
            }
            let term = match token.text.strip_prefix('-') {
                Some(rest) if !rest.is_empty() => {
                    Term::parse(rest, true, token.quoted)
                }
                _ => Term::parse(&token.text, false, token.quoted),
            };
            match term {
                Ok(term) => current.push(term),
                Err(msg) => {
                    error.get_or_insert(msg);
                }
            }
        }
        if !current.is_empty() {
            alternatives.push(current);
        }
        Self {
            alternatives,
            error,
        }
    }

    /// Returns the first parse error (an invalid `/regex/`), if any.
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// Returns `true` when the query has no terms (matches everything).
    pub fn is_empty(&self) -> bool {
        self.alternatives.is_empty() && self.error.is_none()
    }

    /// Returns `true` when `node` satisfies every term of any alternative
    /// (or the query is empty).
    pub fn matches(&self, node: &Node) -> bool {
        if self.error.is_some() {
            return false;
        }
        self.alternatives.is_empty()
            || self
                .alternatives
                .iter()
                .any(|terms| terms.iter().all(|t| t.matches(node) != t.negated))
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

    /// Verifies `OR` alternatives, AND-over-OR precedence, and that quoted or
    /// lowercase `or` stays a literal term.
    #[test]
    fn matches_or_alternatives() {
        let g = sample_graph();
        let (own, png, life, orphan) =
            (&g.nodes[0], &g.nodes[1], &g.nodes[2], &g.nodes[3]);

        let q = "kind:attachment OR tag:archive";
        assert!(!matches_query(own, q));
        assert!(matches_query(png, q));
        assert!(matches_query(life, q));
        assert!(!matches_query(orphan, q));

        // AND binds tighter: (tag:rust -tag:archive) OR file:orphan.
        let q = "tag:rust -tag:archive OR file:orphan";
        assert!(matches_query(own, q));
        assert!(!matches_query(life, q));
        assert!(matches_query(orphan, q));

        // Leading/trailing/repeated OR are ignored; bare OR matches all.
        assert!(matches_query(png, "OR OR kind:attachment OR"));
        assert!(matches_query(png, "OR"));

        // Quoted or lowercase `or` is a literal substring term.
        assert!(matches_query(orphan, "\"OR\""));
        assert!(!matches_query(png, "\"OR\""));
        assert!(!matches_query(png, "kind:attachment or tag:archive"));
    }

    /// Verifies `/regex/` terms per field, case handling, negation, OR,
    /// quoted literals, and that invalid patterns match nothing.
    #[test]
    fn matches_regex_terms() {
        let g = sample_graph();
        let (own, png, life, orphan) =
            (&g.nodes[0], &g.nodes[1], &g.nodes[2], &g.nodes[3]);

        // Anchored per-field patterns.
        assert!(matches_query(own, r"path:/^notes\/rust\/.*\.md$/"));
        assert!(!matches_query(png, r"path:/^notes\//"));
        assert!(matches_query(png, r"file:/\.(png|jpe?g)$/"));
        assert!(matches_query(life, "/^life/"), "bare regex hits the label");
        assert!(
            matches_query(own, "tag:/^mem/")
                && !matches_query(life, "tag:/^mem/")
        );

        // Case-insensitive by default; `/.../c` is case-sensitive.
        assert!(matches_query(own, "file:/^OWNER/"));
        assert!(!matches_query(own, "file:/^OWNER/c"));
        assert!(matches_query(own, "file:/^owner/c"));

        // Combines with negation and OR.
        assert!(matches_query(png, r"-/\.md$/"));
        assert!(!matches_query(own, r"-/\.md$/"));
        assert!(matches_query(orphan, r"/^orph/ OR kind:attachment"));

        // Quoted values stay literal substrings (a slash-wrapped path).
        assert!(!matches_query(own, "path:\"/notes/rust/\""));
        assert!(matches_query(own, "path:/notes\\/rust/"));

        // Invalid patterns: the whole query matches nothing and reports it.
        let bad = Query::parse("kind:note /([/");
        assert_eq!(bad.error(), Some("invalid regex /([/"));
        assert!(!bad.matches(own) && !bad.matches(png));
        assert!(Query::parse(r"/^ok$/").error().is_none());
    }

    /// Verifies `has:` matches nodes by their diagnostics.
    #[test]
    fn matches_has_diagnostics() {
        let mut g = sample_graph();
        g.nodes[0].diagnostics.errors = 2;
        g.nodes[2].diagnostics.warnings = 1;
        let (own, png, life) = (&g.nodes[0], &g.nodes[1], &g.nodes[2]);

        assert!(matches_query(own, "has:error"));
        assert!(!matches_query(life, "has:errors"));
        assert!(
            matches_query(life, "has:warning")
                && !matches_query(own, "has:warn")
        );
        assert!(matches_query(own, "has:diagnostics"));
        assert!(matches_query(life, "has:problems"));
        assert!(!matches_query(png, "has:diagnostics"));
        assert!(matches_query(png, "-has:diagnostics"));
        assert!(matches_query(life, "has:error OR has:warning"));
        assert!(!matches_query(own, "has:nonsense"));
    }

    /// Verifies `has:` matches nodes by their git working-tree status.
    #[test]
    fn matches_has_git_status() {
        let mut g = sample_graph();
        g.nodes[0].git_status.modified = true;
        g.nodes[1].git_status.staged = true;
        g.nodes[2].git_status.untracked = true;
        g.nodes[3].git_status.conflict = true;
        let (own, png, life, orphan) =
            (&g.nodes[0], &g.nodes[1], &g.nodes[2], &g.nodes[3]);

        assert!(matches_query(own, "has:modified"));
        assert!(matches_query(own, "has:changed"));
        assert!(matches_query(own, "has:dirty"));
        assert!(matches_query(own, "has:git"));
        assert!(!matches_query(own, "has:staged"));

        assert!(matches_query(png, "has:staged"));
        assert!(matches_query(png, "has:changed"));
        assert!(matches_query(life, "has:untracked"));
        assert!(matches_query(orphan, "has:conflict"));
        assert!(matches_query(orphan, "has:conflicts"));

        g.nodes[0].git_status = crate::data::GitStatus::default();
        assert!(!matches_query(&g.nodes[0], "has:changed"));
        assert!(matches_query(&g.nodes[0], "-has:changed"));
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

    /// Verifies `degree:`, `in:`, `out:`, `edge:`, and `component:` predicates.
    #[test]
    fn matches_topology_predicates() {
        let input: GraphInput = serde_json::from_value(json!({
            "nodes": [
                { "id": "entry" },
                { "id": "mid" },
                { "id": "leaf" },
                { "id": "solo" }
            ],
            "edges": [
                {
                    "source": "entry",
                    "target": "mid",
                    "kind": "import",
                    "directed": true
                },
                {
                    "source": "mid",
                    "target": "leaf",
                    "kind": "calls",
                    "directed": true
                }
            ]
        }))
        .expect("valid graph");
        let g = Graph::from_input(input).0;
        let (entry, mid, leaf, solo) =
            (&g.nodes[0], &g.nodes[1], &g.nodes[2], &g.nodes[3]);

        // Degree comparisons and ranges.
        assert!(matches_query(mid, "degree:2"));
        assert!(matches_query(mid, "degree:=2"));
        assert!(matches_query(mid, "degree:>1"));
        assert!(!matches_query(entry, "degree:>1"));
        assert!(matches_query(entry, "deg:>=1 deg:<=2"));
        assert!(matches_query(solo, "degree:0"));
        assert!(matches_query(entry, "degree:1..2"));
        assert!(!matches_query(solo, "degree:1..2"));

        // Directed in/out degree: entry has in=0 out=1, leaf has in=1 out=0.
        assert!(matches_query(entry, "in:0 out:>0"));
        assert!(!matches_query(mid, "in:0"));
        assert!(matches_query(leaf, "out:0 in:1"));
        assert!(matches_query(solo, "in:0 out:0"));

        // Incident edge kinds (substring and regex).
        assert!(matches_query(entry, "edge:import -edge:calls"));
        assert!(matches_query(mid, "edge:import edge:calls"));
        assert!(matches_query(leaf, "edge:/^call/"));
        assert!(!matches_query(solo, "edge:import"));

        // Connected components ranked largest-first: {entry, mid, leaf} = 1.
        assert_eq!(g.component_count, 2);
        assert!(matches_query(entry, "component:1"));
        assert!(matches_query(mid, "comp:1"));
        assert!(matches_query(solo, "component:2"));
        assert!(!matches_query(solo, "component:1"));
        assert!(matches_query(solo, "component:>1"));

        // Incomplete numeric token matches nothing without flagging regex err.
        let partial = Query::parse("degree:>");
        assert!(partial.error().is_none());
        assert!(!partial.matches(mid));
    }
}
