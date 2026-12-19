//! Link prediction algorithms
//!
//! This module implements common link prediction methods for predicting
//! the likelihood of future connections between nodes in a graph.
//!
//! Implemented methods:
//! - Common neighbors
//! - Jaccard coefficient
//! - Adamic-Adar index
//! - Resource allocation index
//! - Preferential attachment

use crate::algorithms::csr::Csr;
use crate::graph::Graph;
use pyo3::prelude::*;
use rayon::prelude::*;
use rustc_hash::FxHashSet;

/// Each node's distinct neighbors (successors, when directed), a self-loop making a node its
/// own neighbor
fn neighbor_sets(graph: &Graph) -> Csr {
    Csr::successors_with_loops(graph)
}

/// The values two ascending slices have in common, in ascending order
fn common<'a>(a: &'a [u32], b: &'a [u32]) -> impl Iterator<Item = u32> + 'a {
    let (mut i, mut j) = (0, 0);
    std::iter::from_fn(move || {
        while i < a.len() && j < b.len() {
            match a[i].cmp(&b[j]) {
                std::cmp::Ordering::Less => i += 1,
                std::cmp::Ordering::Greater => j += 1,
                std::cmp::Ordering::Equal => {
                    i += 1;
                    j += 1;
                    return Some(a[i - 1]);
                }
            }
        }
        None
    })
}

/// `score(neighbors of u, neighbors of v)` for each pair, in parallel, in the given order
fn score_pairs<T: Send>(
    graph: &Graph,
    ebunch: Option<Vec<(u64, u64)>>,
    score: impl Fn(&Csr, &[u32], &[u32]) -> T + Sync,
) -> PyResult<Vec<(u64, u64, T)>> {
    let pairs = get_node_pairs(graph, ebunch)?;
    let sets = neighbor_sets(graph);
    let of = |id: u64| sets.neighbors(sets.positions.get(id) as usize);
    Ok(pairs
        .into_par_iter()
        .with_min_len(256)
        .map(|(u, v)| (u, v, score(&sets, of(u), of(v))))
        .collect())
}

/// Compute the common neighbors count for pairs of nodes.
///
/// The common neighbors of two nodes is the number of nodes that are
/// neighbors of both. This is a simple link prediction heuristic based
/// on the intuition that two nodes are more likely to be connected if
/// they share many common neighbors.
///
/// # Arguments
/// * `graph` - The input graph (should be undirected for meaningful results)
/// * `ebunch` - List of (u, v) node pairs to compute scores for.
///              If None, computes for all non-adjacent node pairs.
///
/// # Returns
/// List of (u, v, score) tuples where score is the number of common neighbors.
///
/// # References
/// D. Liben-Nowell, J. Kleinberg. "The Link Prediction Problem for Social Networks"
/// CIKM, 2003.
#[pyfunction]
#[pyo3(signature = (graph, ebunch=None))]
pub fn common_neighbors(
    graph: &Graph,
    ebunch: Option<Vec<(u64, u64)>>,
) -> PyResult<Vec<(u64, u64, usize)>> {
    score_pairs(graph, ebunch, |_, a, b| common(a, b).count())
}

/// Compute the Jaccard coefficient for pairs of nodes.
///
/// The Jaccard coefficient is the ratio of common neighbors to the union
/// of neighbors: |N(u) ∩ N(v)| / |N(u) ∪ N(v)|
///
/// Values range from 0 (no common neighbors) to 1 (identical neighborhoods).
///
/// # Arguments
/// * `graph` - The input graph (should be undirected for meaningful results)
/// * `ebunch` - List of (u, v) node pairs to compute scores for.
///              If None, computes for all non-adjacent node pairs.
///
/// # Returns
/// List of (u, v, score) tuples where score is the Jaccard coefficient.
///
/// # References
/// D. Liben-Nowell, J. Kleinberg. "The Link Prediction Problem for Social Networks"
/// CIKM, 2003.
#[pyfunction]
#[pyo3(signature = (graph, ebunch=None))]
pub fn jaccard_coefficient(
    graph: &Graph,
    ebunch: Option<Vec<(u64, u64)>>,
) -> PyResult<Vec<(u64, u64, f64)>> {
    score_pairs(graph, ebunch, |_, a, b| {
        let intersection = common(a, b).count();
        let union = a.len() + b.len() - intersection;
        if union == 0 {
            0.0
        } else {
            intersection as f64 / union as f64
        }
    })
}

/// Compute the Adamic-Adar index for pairs of nodes.
///
/// The Adamic-Adar index is defined as:
/// sum(1 / log(degree(w))) for w in common_neighbors(u, v)
///
/// It gives more weight to common neighbors with lower degrees, based on
/// the intuition that rare features are more informative than common ones.
///
/// # Arguments
/// * `graph` - The input graph (should be undirected for meaningful results)
/// * `ebunch` - List of (u, v) node pairs to compute scores for.
///              If None, computes for all non-adjacent node pairs.
///
/// # Returns
/// List of (u, v, score) tuples where score is the Adamic-Adar index.
///
/// # References
/// L. Adamic and E. Adar. "Friends and neighbors on the Web"
/// Social Networks, 2003.
#[pyfunction]
#[pyo3(signature = (graph, ebunch=None))]
pub fn adamic_adar_index(
    graph: &Graph,
    ebunch: Option<Vec<(u64, u64)>>,
) -> PyResult<Vec<(u64, u64, f64)>> {
    score_pairs(graph, ebunch, |sets, a, b| {
        // A common neighbor of degree 1 has a log of 0, so it's skipped
        common(a, b)
            .map(|w| sets.neighbors(w as usize).len())
            .filter(|&degree| degree > 1)
            .map(|degree| 1.0 / (degree as f64).ln())
            .sum()
    })
}

/// Compute the resource allocation index for pairs of nodes.
///
/// The resource allocation index is defined as:
/// sum(1 / degree(w)) for w in common_neighbors(u, v)
///
/// It can be seen as a diffusion process where resources flow from u to v
/// through common neighbors. Each common neighbor w transmits 1/degree(w)
/// of the resources it receives.
///
/// # Arguments
/// * `graph` - The input graph (should be undirected for meaningful results)
/// * `ebunch` - List of (u, v) node pairs to compute scores for.
///              If None, computes for all non-adjacent node pairs.
///
/// # Returns
/// List of (u, v, score) tuples where score is the resource allocation index.
///
/// # References
/// T. Zhou, L. Lu, Y.-C. Zhang. "Network-based resource allocation"
/// Physical Review E, 2009.
#[pyfunction]
#[pyo3(signature = (graph, ebunch=None))]
pub fn resource_allocation_index(
    graph: &Graph,
    ebunch: Option<Vec<(u64, u64)>>,
) -> PyResult<Vec<(u64, u64, f64)>> {
    score_pairs(graph, ebunch, |sets, a, b| {
        common(a, b)
            .map(|w| 1.0 / sets.neighbors(w as usize).len() as f64)
            .sum()
    })
}

/// Compute the preferential attachment score for pairs of nodes.
///
/// The preferential attachment score is simply the product of the degrees
/// of the two nodes: degree(u) * degree(v)
///
/// Based on the preferential attachment model where high-degree nodes
/// are more likely to attract new connections.
///
/// # Arguments
/// * `graph` - The input graph (should be undirected for meaningful results)
/// * `ebunch` - List of (u, v) node pairs to compute scores for.
///              If None, computes for all non-adjacent node pairs.
///
/// # Returns
/// List of (u, v, score) tuples where score is the preferential attachment value.
///
/// # References
/// A.-L. Barabasi and R. Albert. "Emergence of scaling in random networks"
/// Science, 1999.
#[pyfunction]
#[pyo3(signature = (graph, ebunch=None))]
pub fn preferential_attachment(
    graph: &Graph,
    ebunch: Option<Vec<(u64, u64)>>,
) -> PyResult<Vec<(u64, u64, usize)>> {
    score_pairs(graph, ebunch, |_, a, b| a.len() * b.len())
}

/// Get node pairs to compute link prediction scores for.
///
/// If ebunch is provided, validates and returns those pairs.
/// Otherwise, returns all non-adjacent node pairs.
fn get_node_pairs(graph: &Graph, ebunch: Option<Vec<(u64, u64)>>) -> PyResult<Vec<(u64, u64)>> {
    match ebunch {
        Some(pairs) => {
            // Validate that all nodes exist
            for (u, v) in &pairs {
                if !graph.has_node_id(*u) {
                    return Err(pyo3::exceptions::PyValueError::new_err(format!(
                        "Node {} does not exist in the graph",
                        u
                    )));
                }
                if !graph.has_node_id(*v) {
                    return Err(pyo3::exceptions::PyValueError::new_err(format!(
                        "Node {} does not exist in the graph",
                        v
                    )));
                }
            }
            Ok(pairs)
        }
        None => {
            // Generate all non-adjacent pairs, in node ID order (get_node_ids() follows the
            // node map's hash order, which put pairs like (11, 3) first)
            let mut node_ids: Vec<u64> = graph.get_node_ids();
            node_ids.sort_unstable();
            let n = node_ids.len();
            let mut pairs = Vec::new();

            // Build adjacency set for quick lookup
            let mut adj: FxHashSet<(u64, u64)> = FxHashSet::default();
            for edge in graph.get_edges_internal() {
                adj.insert((edge.source, edge.target));
                if !graph.is_directed() {
                    adj.insert((edge.target, edge.source));
                }
            }

            for i in 0..n {
                for j in (i + 1)..n {
                    let u = node_ids[i];
                    let v = node_ids[j];
                    // Only include non-adjacent pairs
                    if !adj.contains(&(u, v)) && !adj.contains(&(v, u)) {
                        pairs.push((u, v));
                    }
                }
            }

            Ok(pairs)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn create_test_graph() -> Graph {
        // Create a simple test graph:
        //   1 -- 2 -- 3
        //   |    |
        //   4 -- 5
        let mut g = Graph::new_rust(false, false); // undirected, unweighted

        // Add nodes (ids start at 1; id 0 is reserved for auto-assignment)
        for i in 1..=5 {
            g.add_test_node_with_id(i);
        }

        // Add edges
        g.add_test_edge(1, 2, None);
        g.add_test_edge(2, 3, None);
        g.add_test_edge(1, 4, None);
        g.add_test_edge(2, 5, None);
        g.add_test_edge(4, 5, None);

        g
    }

    #[test]
    fn test_common_neighbors() {
        let g = create_test_graph();
        // Nodes 1 and 5 have common neighbor 2 and 4
        let result = common_neighbors(&g, Some(vec![(1, 5)])).unwrap();
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].2, 2); // 2 common neighbors
    }

    #[test]
    fn test_jaccard_coefficient() {
        let g = create_test_graph();
        let result = jaccard_coefficient(&g, Some(vec![(1, 5)])).unwrap();
        assert_eq!(result.len(), 1);
        // N(1) = {2, 4}, N(5) = {2, 4}
        // Intersection = {2, 4}, Union = {2, 4}
        // Jaccard = 2/2 = 1.0
        assert!((result[0].2 - 1.0).abs() < 1e-10);
    }

    #[test]
    fn test_preferential_attachment() {
        let g = create_test_graph();
        let result = preferential_attachment(&g, Some(vec![(1, 3)])).unwrap();
        assert_eq!(result.len(), 1);
        // degree(1) = 2, degree(3) = 1
        assert_eq!(result[0].2, 2);
    }

    #[test]
    fn test_resource_allocation() {
        let g = create_test_graph();
        let result = resource_allocation_index(&g, Some(vec![(1, 3)])).unwrap();
        assert_eq!(result.len(), 1);
        // Common neighbor is 2, degree(2) = 3
        // RA = 1/3
        assert!((result[0].2 - 1.0 / 3.0).abs() < 1e-10);
    }

    #[test]
    fn test_adamic_adar() {
        let g = create_test_graph();
        let result = adamic_adar_index(&g, Some(vec![(1, 3)])).unwrap();
        assert_eq!(result.len(), 1);
        // Common neighbor is 2, degree(2) = 3
        // AA = 1/ln(3)
        assert!((result[0].2 - 1.0 / 3.0_f64.ln()).abs() < 1e-10);
    }
}
