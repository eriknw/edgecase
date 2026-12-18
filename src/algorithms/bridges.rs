//! Bridge detection algorithms.
//!
//! A bridge (or cut edge) is an edge whose removal increases the number of
//! connected components in the graph. Bridges are critical for network connectivity.

use crate::graph::{Graph, NodeSlots};
use pyo3::prelude::*;
use rustc_hash::FxHashMap;

/// Find all bridges (cut edges) in the graph.
///
/// Uses Tarjan's bridge-finding algorithm with DFS.
/// Time complexity: O(V + E)
///
/// # Arguments
/// * `graph` - The graph to analyze
///
/// # Returns
/// List of edge IDs that are bridges
#[pyfunction]
pub fn bridges(graph: &Graph) -> PyResult<Vec<u64>> {
    if graph.is_directed() {
        // For directed graphs, we need to check strongly connected components
        // An edge is a bridge if removing it increases the number of SCCs
        return find_bridges_directed(graph);
    }

    // For undirected graphs, use Tarjan's algorithm
    find_bridges_undirected(graph)
}

/// Check if the graph has any bridges.
///
/// More efficient than bridges() when you only need to know if bridges exist.
///
/// # Arguments
/// * `graph` - The graph to check
///
/// # Returns
/// True if the graph has at least one bridge, False otherwise
#[pyfunction]
pub fn has_bridges(graph: &Graph) -> PyResult<bool> {
    if graph.is_directed() {
        return Ok(!find_bridges_directed(graph)?.is_empty());
    }

    Ok(!find_bridges_undirected(graph)?.is_empty())
}

/// Find bridges in an undirected graph.
///
/// Tarjan's low-link test on an iterative DFS: the tree edge into `v` is a bridge when nothing
/// in `v`'s subtree reaches back above `v`. The search steps over edges, not node pairs, and
/// only skips the very edge it arrived by, so a doubled edge is never a bridge (removing one
/// copy leaves the other); self-loops are never bridges. Returns edge IDs sorted ascending.
pub(crate) fn find_bridges_undirected(graph: &Graph) -> PyResult<Vec<u64>> {
    let slots = NodeSlots::new(graph);
    let n = slots.len;
    let edges = graph.get_edges_internal();

    // Adjacency in compressed rows: node v's `(neighbor, edge ID)` pairs are
    // `adj[start[v]..start[v + 1]]`, with each edge listed from both ends
    let mut start = vec![0usize; n + 1];
    for e in edges.iter().filter(|e| e.source != e.target) {
        start[slots.slot(e.source) + 1] += 1;
        start[slots.slot(e.target) + 1] += 1;
    }
    for v in 0..n {
        start[v + 1] += start[v];
    }
    let mut next = start.clone();
    let mut adj = vec![(0usize, 0u64); start[n]];
    for e in edges.iter().filter(|e| e.source != e.target) {
        let (s, t) = (slots.slot(e.source), slots.slot(e.target));
        adj[next[s]] = (t, e.id);
        next[s] += 1;
        adj[next[t]] = (s, e.id);
        next[t] += 1;
    }

    let mut disc = vec![usize::MAX; n];
    let mut low = vec![0usize; n];
    let mut timer = 0usize;
    let mut bridges = Vec::new();
    // (node, edge used to reach it, position of its next neighbor in `adj`)
    let mut frames: Vec<(usize, u64, usize)> = Vec::new();
    for root in 0..n {
        if disc[root] != usize::MAX || start[root] == start[root + 1] {
            continue;
        }
        disc[root] = timer;
        low[root] = timer;
        timer += 1;
        frames.push((root, u64::MAX, start[root]));
        while let Some(&mut (v, pe, ref mut i)) = frames.last_mut() {
            if *i < start[v + 1] {
                let (w, eid) = adj[*i];
                *i += 1;
                if eid == pe {
                    continue;
                }
                if disc[w] == usize::MAX {
                    disc[w] = timer;
                    low[w] = timer;
                    timer += 1;
                    frames.push((w, eid, start[w]));
                } else {
                    low[v] = low[v].min(disc[w]);
                }
            } else {
                frames.pop();
                if let Some(&(u, _, _)) = frames.last() {
                    low[u] = low[u].min(low[v]);
                    if low[v] > disc[u] {
                        bridges.push(pe);
                    }
                }
            }
        }
    }
    bridges.sort_unstable();
    Ok(bridges)
}

/// Find bridges in directed graph.
///
/// For directed graphs, an edge u -> v is a bridge if it lies on no cycle, i.e. there is no path
/// from v back to u. Such a path can never use u -> v itself (it would have to reach u first),
/// so this is exactly the edges whose ends lie in different strongly connected components; a
/// self-loop is a cycle on its own and never a bridge. One SCC pass makes this O(V + E).
/// Returns edge IDs in edge order.
fn find_bridges_directed(graph: &Graph) -> PyResult<Vec<u64>> {
    let components = crate::algorithms::connectivity::strongly_connected_components(graph)
        .map_err(pyo3::exceptions::PyValueError::new_err)?;
    let mut component_of: FxHashMap<u64, usize> = FxHashMap::default();
    for (i, component) in components.iter().enumerate() {
        for &node in component {
            component_of.insert(node, i);
        }
    }
    Ok(graph
        .get_edges_internal()
        .iter()
        .filter(|edge| component_of.get(&edge.source) != component_of.get(&edge.target))
        .map(|edge| edge.id)
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_bridges_empty_graph() {
        let graph = Graph::new_rust(false, false);
        let result = bridges(&graph).unwrap();
        assert!(result.is_empty());
    }

    #[test]
    fn test_has_bridges_cycle() {
        let mut graph = Graph::new_rust(false, false);
        // Create a cycle - no bridges
        let n1 = graph.add_test_node("n1");
        let n2 = graph.add_test_node("n2");
        let n3 = graph.add_test_node("n3");

        graph.add_test_edge(n1, n2, None);
        graph.add_test_edge(n2, n3, None);
        graph.add_test_edge(n3, n1, None);

        assert!(!has_bridges(&graph).unwrap());
    }
}
