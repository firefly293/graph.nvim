//! Shortest paths between two nodes for the `P` path view.

use std::collections::VecDeque;

use serde::{Deserialize, Serialize};

use crate::data::{Graph, PathDirection};

/// How one hop of a path relates to its edge's direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Hop {
    /// Undirected edge.
    Undirected,
    /// Traversed along the edge's direction.
    Forward,
    /// Traversed against the edge's direction.
    Backward,
}

/// A shortest path between two nodes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Path {
    /// Node indices from source to target (inclusive).
    pub nodes: Vec<usize>,
    /// How each hop `nodes[i] -> nodes[i + 1]` follows its edge.
    pub hops: Vec<Hop>,
    /// Whether direction was ignored because no directed path exists.
    pub ignored_direction: bool,
}

/// Direction of hop `u -> v` along the edge between them, or `None` when
/// they are not adjacent.
fn hop(graph: &Graph, u: usize, v: usize) -> Option<Hop> {
    let key = (u.min(v), u.max(v));
    let pos = graph
        .edges
        .binary_search_by_key(&key, |e| (e.a, e.b))
        .ok()?;
    let edge = &graph.edges[pos];
    Some(match edge.dir_from {
        Some(from) if edge.directed && from == u => Hop::Forward,
        Some(_) if edge.directed => Hop::Backward,
        _ => Hop::Undirected,
    })
}

/// Breadth-first search to `to` from the nearest of `sources` over visible
/// nodes, never taking hops of the `refused` kind.
fn bfs(
    graph: &Graph,
    visible: &[bool],
    sources: &[usize],
    to: usize,
    refused: Option<Hop>,
) -> Option<Vec<usize>> {
    let shown = |i: usize| visible.get(i).copied().unwrap_or(true);
    let mut parent = vec![usize::MAX; graph.nodes.len()];
    let mut queue = VecDeque::new();
    for &source in sources {
        if parent[source] == usize::MAX {
            parent[source] = source;
            queue.push_back(source);
        }
    }
    while let Some(u) = queue.pop_front() {
        if u == to {
            let mut nodes = vec![to];
            let mut cur = to;
            while parent[cur] != cur {
                cur = parent[cur];
                nodes.push(cur);
            }
            nodes.reverse();
            return Some(nodes);
        }
        for &v in &graph.neighbors[u] {
            if parent[v] != usize::MAX || !shown(v) {
                continue;
            }
            if refused.is_some() && hop(graph, u, v) == refused {
                continue;
            }
            parent[v] = u;
            queue.push_back(v);
        }
    }
    None
}

/// Finds a shortest path from `from` to `to` through visible nodes under
/// `direction`, or `None` when they are not connected.
pub fn shortest_path(
    graph: &Graph,
    visible: &[bool],
    from: usize,
    to: usize,
    direction: PathDirection,
) -> Option<Path> {
    if from == to {
        return None;
    }
    search(graph, visible, &[from], to, direction, Hop::Backward)
}

/// Finds how the nearest of `changed` reaches `to`: a change affects what
/// depends on it, so directed edges are followed from target to source. The
/// path is just `to` when it changed itself. Unlike [`shortest_path`],
/// [`PathDirection::Auto`] never ignores direction, as being connected some
/// other way does not mean being affected.
pub fn impact_path(
    graph: &Graph,
    visible: &[bool],
    changed: &[usize],
    to: usize,
    direction: PathDirection,
) -> Option<Path> {
    let direction = match direction {
        PathDirection::Any => PathDirection::Any,
        _ => PathDirection::Directed,
    };
    search(graph, visible, changed, to, direction, Hop::Forward)
}

/// Shared search behind [`shortest_path`] and [`impact_path`], where
/// `against` is the hop kind that goes the wrong way.
fn search(
    graph: &Graph,
    visible: &[bool],
    sources: &[usize],
    to: usize,
    direction: PathDirection,
    against: Hop,
) -> Option<Path> {
    let len = graph.nodes.len();
    if to >= len || sources.iter().any(|&s| s >= len) {
        return None;
    }
    let find = |refused| bfs(graph, visible, sources, to, refused);
    let (nodes, ignored_direction) = match direction {
        PathDirection::Any => (find(None)?, false),
        PathDirection::Directed => (find(Some(against))?, false),
        PathDirection::Auto => match find(Some(against)) {
            Some(nodes) => (nodes, false),
            None => (find(None)?, true),
        },
    };
    let hops = nodes
        .windows(2)
        .map(|w| hop(graph, w[0], w[1]).unwrap_or(Hop::Undirected))
        .collect();
    Some(Path {
        nodes,
        hops,
        ignored_direction,
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::data::GraphInput;

    /// `a -> b -> c -> d`, plus `a — x — d` undirected and `e -> d`.
    fn graph() -> Graph {
        let nodes: Vec<_> = ["a", "b", "c", "d", "x", "e"]
            .map(|id| json!({ "id": id }))
            .to_vec();
        let input: GraphInput = serde_json::from_value(json!({
            "nodes": nodes,
            "edges": [
                { "source": "a", "target": "b", "directed": true },
                { "source": "b", "target": "c", "directed": true },
                { "source": "c", "target": "d", "directed": true },
                { "source": "a", "target": "x" },
                { "source": "x", "target": "d" },
                { "source": "e", "target": "d", "directed": true },
            ]
        }))
        .expect("valid graph");
        Graph::from_input(input).0
    }

    fn ids(g: &Graph, path: &Path) -> Vec<String> {
        path.nodes.iter().map(|&i| g.nodes[i].id.clone()).collect()
    }

    /// Verifies impact paths start at the nearest changed node, follow
    /// dependents (against edge direction), and handle a changed target.
    #[test]
    fn finds_how_changes_reach_a_node() {
        let g = graph();
        let idx = |id: &str| g.id_to_index[id];
        let mut vis = vec![true; g.nodes.len()];
        vis[idx("x")] = false;
        let find = |changed: &[&str], to: &str, dir: PathDirection| {
            let changed: Vec<_> = changed.iter().map(|c| idx(c)).collect();
            impact_path(&g, &vis, &changed, idx(to), dir)
        };
        let auto = PathDirection::Auto;
        // `a` depends on `b` depends on `c`; `d` is further away.
        let p = find(&["d", "c"], "a", auto).expect("dependents");
        assert_eq!(ids(&g, &p), ["c", "b", "a"]);
        assert_eq!(p.hops, [Hop::Backward; 2]);
        assert!(!p.ignored_direction);

        // `a` changing does not affect what it uses, only relates to it.
        assert!(find(&["a"], "b", PathDirection::Directed).is_none());
        assert!(find(&["a"], "b", auto).is_none());
        assert!(find(&["a"], "b", PathDirection::Any).is_some());

        let own = find(&["b", "c"], "b", auto).expect("changed itself");
        assert_eq!((ids(&g, &own), own.hops.len()), (vec!["b".into()], 0));
        assert!(find(&[], "a", auto).is_none());
    }

    /// Verifies BFS finds the fewest hops, reports hop directions, and
    /// respects each direction mode.
    #[test]
    fn finds_shortest_paths_by_direction() {
        let g = graph();
        let idx = |id: &str| g.id_to_index[id];
        let all = vec![true; g.nodes.len()];
        let p =
            shortest_path(&g, &all, idx("a"), idx("d"), PathDirection::Auto)
                .expect("path");
        assert_eq!(ids(&g, &p), ["a", "x", "d"]);
        assert_eq!(p.hops, [Hop::Undirected, Hop::Undirected]);

        // d -> e only exists against the edge direction.
        let dir = PathDirection::Directed;
        assert!(shortest_path(&g, &all, idx("d"), idx("e"), dir).is_none());
        let p =
            shortest_path(&g, &all, idx("d"), idx("e"), PathDirection::Auto)
                .expect("fallback");
        assert!(p.ignored_direction);
        assert_eq!(p.hops, [Hop::Backward]);

        // Hiding `x` forces the directed chain.
        let mut vis = all.clone();
        vis[idx("x")] = false;
        let p = shortest_path(&g, &vis, idx("a"), idx("d"), dir)
            .expect("directed chain");
        assert_eq!(ids(&g, &p), ["a", "b", "c", "d"]);
        assert_eq!(p.hops, [Hop::Forward; 3]);
        let any = PathDirection::Any;
        assert!(shortest_path(&g, &all, idx("a"), idx("a"), any).is_none());
    }
}
