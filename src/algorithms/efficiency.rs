use crate::algorithms::csr::{levels_from_all, Csr};
use crate::graph::Graph;
use pyo3::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};
use std::collections::VecDeque;

/// Compute global efficiency of a graph.
///
/// The efficiency of a pair of nodes is the multiplicative inverse of the
/// shortest path distance between them (0 if the second node is unreachable).
/// Global efficiency is the average efficiency over all n(n-1) ordered pairs of
/// distinct nodes (Latora & Marchiori, 2001), so disconnected graphs score lower.
///
/// # Arguments
///
/// * `graph` - The input graph
///
/// # Returns
///
/// The global efficiency (float between 0 and 1)
#[pyfunction]
pub fn global_efficiency(graph: &Graph) -> PyResult<f64> {
    let nodes = graph.get_node_ids();
    let n = nodes.len();

    if n <= 1 {
        return Ok(0.0);
    }

    // How many ordered pairs are at each distance, from a breadth-first search from every
    // node; pairs that aren't joined contribute 0
    let csr = Csr::successors(graph);
    let mut pairs_at: Vec<u64> = Vec::new();
    for levels in levels_from_all(&csr, |levels| levels.to_vec()) {
        if pairs_at.len() < levels.len() {
            pairs_at.resize(levels.len(), 0);
        }
        for (d, count) in levels.into_iter().enumerate() {
            pairs_at[d] += count as u64;
        }
    }
    let total_efficiency: f64 = pairs_at
        .iter()
        .enumerate()
        .skip(1)
        .map(|(d, &count)| count as f64 / d as f64)
        .sum();

    // Average over all ordered pairs of distinct nodes, not just the reachable ones
    Ok(total_efficiency / ((n * (n - 1)) as f64))
}

/// Compute local efficiency of a graph.
///
/// The local efficiency of a node is the global efficiency of the subgraph
/// induced by the node's distinct neighbors (the node itself excluded). The
/// average local efficiency is the average of local efficiencies across all nodes.
///
/// # Arguments
///
/// * `graph` - The input graph
///
/// # Returns
///
/// The average local efficiency (float between 0 and 1)
#[pyfunction]
pub fn local_efficiency(graph: &Graph) -> PyResult<f64> {
    let nodes = graph.get_node_ids();
    let n = nodes.len();

    if n == 0 {
        return Ok(0.0);
    }

    let mut total_local_eff = 0.0;

    for &node in &nodes {
        // Distinct neighbors of this node, excluding the node itself: parallel edges must not
        // list a neighbor twice, and a self-loop must not put the node into its own
        // neighborhood (the measure is about routing *around* the node)
        let mut neighbors: Vec<u64> = graph.neighbors(node)?;
        neighbors.retain(|&nb| nb != node);
        neighbors.sort_unstable();
        neighbors.dedup();
        let neighbor_count = neighbors.len();

        if neighbor_count <= 1 {
            // Need at least 2 neighbors to have efficiency
            continue;
        }

        // Compute efficiency within the neighborhood subgraph
        let neighbor_set: FxHashSet<u64> = neighbors.iter().copied().collect();
        let mut subgraph_efficiency = 0.0;

        for &u in &neighbors {
            // BFS limited to neighborhood
            let mut distances: FxHashMap<u64, u64> = FxHashMap::default();
            let mut queue = VecDeque::new();
            queue.push_back(u);
            distances.insert(u, 0);

            while let Some(current) = queue.pop_front() {
                let current_dist = distances[&current];

                for neighbor in graph.neighbors(current)? {
                    // Only consider edges within the neighborhood
                    if neighbor_set.contains(&neighbor) && !distances.contains_key(&neighbor) {
                        distances.insert(neighbor, current_dist + 1);
                        queue.push_back(neighbor);
                    }
                }
            }

            // Efficiency from u to every other neighbor (unreachable ones contribute 0).
            // Ordered pairs: on directed graphs u -> v and v -> u can differ, and using only
            // one of them would make the result depend on the neighbors' storage order
            for (&v, &d) in &distances {
                if v != u && d > 0 {
                    subgraph_efficiency += 1.0 / (d as f64);
                }
            }
        }

        let ordered_pairs = (neighbor_count * (neighbor_count - 1)) as f64;
        total_local_eff += subgraph_efficiency / ordered_pairs;
    }

    Ok(total_local_eff / (n as f64))
}
