//! Autocomplete hints for the drawer's query editor: field prefixes and
//! graph-derived values for the token being typed.

use std::collections::HashMap;

use crate::data::Graph;

/// Maximum number of candidates offered at once.
const MAX_CANDIDATES: usize = 8;

/// Query field prefixes, in the order they are suggested.
const FIELDS: [&str; 6] = ["path:", "file:", "tag:", "group:", "kind:", "has:"];

/// Values accepted by `has:`.
const HAS_VALUES: [&str; 3] = ["error", "warning", "diagnostics"];

/// Completion state for the token at the end of a query buffer.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Completion {
    /// Byte offset where the token being completed starts.
    pub start: usize,
    /// Byte offset where that token ends (the next whitespace at or after
    /// the cursor), so accepting replaces the whole word.
    pub end: usize,
    /// Replacement texts for the token, best first.
    pub candidates: Vec<String>,
    /// Index of the highlighted candidate.
    pub selected: usize,
    /// Short syntax reminder for the field being typed.
    pub syntax: &'static str,
}

impl Completion {
    /// Moves the highlighted candidate by `delta`, wrapping around.
    pub fn step(&mut self, delta: isize) {
        let len = self.candidates.len() as isize;
        if len > 0 {
            let next = (self.selected as isize + delta).rem_euclid(len);
            self.selected = next as usize;
        }
    }

    /// Replaces the token in `buffer` with the highlighted candidate and
    /// returns the cursor position after it (past a separating space for
    /// complete values), or `None` when there is nothing to accept.
    pub fn accept(&self, buffer: &mut String) -> Option<usize> {
        let choice = self.candidates.get(self.selected)?;
        let end = self.end.min(buffer.len());
        buffer.replace_range(self.start..end, choice);
        let mut pos = self.start + choice.len();
        if !choice.ends_with(':') {
            if !buffer[pos..].starts_with(char::is_whitespace) {
                buffer.insert(pos, ' ');
            }
            pos += 1;
        }
        Some(pos)
    }
}

/// Returns the byte offset where the last token of `buffer` starts,
/// treating whitespace inside double quotes as part of the token.
fn token_start(buffer: &str) -> usize {
    let mut start = 0;
    let mut in_quotes = false;
    for (i, ch) in buffer.char_indices() {
        if ch == '"' {
            in_quotes = !in_quotes;
        } else if ch.is_whitespace() && !in_quotes {
            start = i + ch.len_utf8();
        }
    }
    start
}

/// Counts `values` and returns them most frequent first (ties by name).
fn ranked<'a>(values: impl Iterator<Item = &'a str>) -> Vec<&'a str> {
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for v in values.filter(|v| !v.is_empty()) {
        *counts.entry(v).or_default() += 1;
    }
    let mut out: Vec<(&str, usize)> = counts.into_iter().collect();
    out.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
    out.into_iter().map(|(v, _)| v).collect()
}

/// Graph values suggested for `field` (lowercase, without the colon).
fn field_values<'a>(graph: &'a Graph, field: &str) -> Vec<&'a str> {
    let nodes = graph.nodes.iter();
    match field {
        "kind" => graph.kinds.iter().map(String::as_str).collect(),
        "tag" => ranked(
            nodes
                .flat_map(|n| n.tags.iter().map(|t| t.trim_start_matches('#'))),
        ),
        "group" => ranked(nodes.filter_map(|n| n.group.as_deref())),
        "file" => ranked(nodes.map(|n| n.label.as_str())),
        "path" => ranked(nodes.filter_map(|n| n.parent.as_deref())),
        "has" => HAS_VALUES.to_vec(),
        _ => Vec::new(),
    }
}

/// Syntax reminder shown while typing a value for `field`.
fn field_syntax(field: Option<&str>) -> &'static str {
    match field {
        Some("path") => "path:text · path:/regex/",
        Some("file") => "file:name · file:/regex/",
        Some("tag") => "tag:name (# optional)",
        Some("group") => "group:name",
        Some("kind") => "kind:name",
        Some("has") => "has:error|warning|diagnostics",
        _ => "field:value · -not · OR · /re/",
    }
}

/// Keeps the `values` matching `typed` (prefix matches before substring
/// matches, ASCII case-insensitive), capped at [`MAX_CANDIDATES`].
fn filter_values<'a>(values: &[&'a str], typed: &str) -> Vec<&'a str> {
    let typed = typed.to_ascii_lowercase();
    let mut prefix = Vec::new();
    let mut inner = Vec::new();
    for &v in values {
        let lower = v.to_ascii_lowercase();
        if lower.starts_with(&typed) {
            prefix.push(v);
        } else if lower.contains(&typed) {
            inner.push(v);
        }
        if prefix.len() >= MAX_CANDIDATES {
            break;
        }
    }
    prefix.extend(inner);
    prefix.truncate(MAX_CANDIDATES);
    prefix
}

/// Computes completions for the token ending at byte offset `cursor` of
/// `buffer` against `graph`; only the text before the cursor filters.
///
/// A bare token suggests matching field prefixes (and `OR`); a `field:`
/// token suggests that field's values from the graph. Regex values
/// (`/…`) only get a syntax reminder.
pub fn complete(graph: &Graph, buffer: &str, cursor: usize) -> Completion {
    let cursor = cursor.min(buffer.len());
    let start = token_start(&buffer[..cursor]);
    let end = buffer[cursor..]
        .find(char::is_whitespace)
        .map_or(buffer.len(), |i| cursor + i);
    let token = &buffer[start..cursor];
    let (neg, rest) = match token.strip_prefix('-') {
        Some(rest) => ("-", rest),
        None => ("", token),
    };

    let field = rest.split_once(':').and_then(|(prefix, value)| {
        let prefix = prefix.to_ascii_lowercase();
        FIELDS
            .iter()
            .any(|f| f.strip_suffix(':') == Some(prefix.as_str()))
            .then_some((prefix, value))
    });

    let Some((field, value)) = field else {
        let typed = rest.to_ascii_lowercase();
        let mut candidates: Vec<String> = FIELDS
            .iter()
            .filter(|f| f.starts_with(&typed) && **f != typed)
            .map(|f| format!("{neg}{f}"))
            .collect();
        if neg.is_empty() && !rest.is_empty() && "OR".starts_with(rest) {
            candidates.push("OR".to_string());
        }
        return Completion {
            start,
            end,
            candidates,
            selected: 0,
            syntax: field_syntax(None),
        };
    };

    let syntax = field_syntax(Some(&field));
    let typed = value.trim_start_matches('"');
    if typed.starts_with('/') {
        return Completion {
            start,
            end,
            candidates: Vec::new(),
            selected: 0,
            syntax: "/regex/ · /regex/c case-sensitive",
        };
    }
    let typed = if field == "tag" {
        typed.trim_start_matches('#')
    } else {
        typed
    };
    let values = field_values(graph, &field);
    let candidates = filter_values(&values, typed)
        .into_iter()
        .map(|v| {
            if v.chars().any(char::is_whitespace) {
                format!("{neg}{field}:\"{v}\"")
            } else {
                format!("{neg}{field}:{v}")
            }
        })
        .collect();
    Completion {
        start,
        end,
        candidates,
        selected: 0,
        syntax,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::GraphInput;

    fn graph() -> Graph {
        let input: GraphInput = serde_json::from_value(serde_json::json!({
            "nodes": [
                { "id": "a", "label": "main.rs", "kind": "file",
                  "tags": ["#core", "rust"], "parent": "src" },
                { "id": "b", "label": "my notes", "kind": "note",
                  "tags": ["core"], "group": "docs" },
                { "id": "c", "label": "app.rs", "kind": "file",
                  "tags": ["rust", "core"], "parent": "src" }
            ],
            "edges": []
        }))
        .expect("valid graph");
        Graph::from_input(input).0
    }

    fn at_end(g: &Graph, buffer: &str) -> Completion {
        complete(g, buffer, buffer.len())
    }

    /// Verifies bare tokens suggest field prefixes and `OR`.
    #[test]
    fn suggests_fields_for_bare_tokens() {
        let g = graph();
        assert_eq!(at_end(&g, "").candidates.len(), FIELDS.len());
        let c = at_end(&g, "foo -ta");
        assert_eq!(c.start, 4);
        assert_eq!(c.candidates, ["-tag:"]);
        assert_eq!(at_end(&g, "a O").candidates, ["OR"]);
        assert!(at_end(&g, "zzz").candidates.is_empty());
    }

    /// Verifies field values come from the graph, ranked and quoted.
    #[test]
    fn suggests_graph_values_for_fields() {
        let g = graph();
        assert_eq!(at_end(&g, "kind:").candidates, ["kind:file", "kind:note"]);
        assert_eq!(at_end(&g, "tag:#ru").candidates, ["tag:rust"]);
        assert_eq!(at_end(&g, "tag:").candidates[0], "tag:core");
        assert_eq!(at_end(&g, "file:not").candidates, ["file:\"my notes\""]);
        assert_eq!(at_end(&g, "has:w").candidates, ["has:warning"]);
        assert_eq!(at_end(&g, "-path:").candidates, ["-path:src"]);
        let re = at_end(&g, "path:/src");
        assert!(re.candidates.is_empty());
        assert!(re.syntax.contains("regex"));
    }

    /// Verifies accepting and cycling replace only the last token.
    #[test]
    fn accepts_and_cycles_candidates() {
        let g = graph();
        let mut buf = String::from("tag:core ki");
        let c = at_end(&g, &buf);
        assert_eq!(c.accept(&mut buf), Some(14));
        assert_eq!(buf, "tag:core kind:");
        let mut c = at_end(&g, &buf);
        c.step(1);
        assert_eq!(c.accept(&mut buf), Some(19));
        assert_eq!(buf, "tag:core kind:note ");
        let mut c = at_end(&g, "\"a b");
        c.step(-1);
        assert_eq!(c.start, 0);
        assert!(Completion::default().accept(&mut buf).is_none());
    }

    /// Verifies completing mid-buffer filters by the text before the
    /// cursor, replaces the whole word, and keeps the rest.
    #[test]
    fn completes_word_under_cursor() {
        let g = graph();
        let mut buf = String::from("kind:no tag:core");
        let c = complete(&g, &buf, 6);
        assert_eq!(c.candidates, ["kind:note"]);
        assert_eq!(c.accept(&mut buf), Some(10));
        assert_eq!(buf, "kind:note tag:core");
        let mut buf = String::from("ki tag:core");
        let c = complete(&g, &buf, 1);
        assert_eq!(c.candidates, ["kind:"]);
        assert_eq!(c.accept(&mut buf), Some(5));
        assert_eq!(buf, "kind: tag:core");
    }
}
