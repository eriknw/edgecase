use crate::graph::Graph;
use crate::utils::Seed;
use pyo3::prelude::*;
use pyo3::types::{IntoPyDict, PyDict};
use rustc_hash::{FxHashMap, FxHashSet};
use std::collections::BTreeMap;

/// Node indices in ID order, with each node's neighbors either way (`nbrs`, for connectivity)
/// and its out-neighbors (`out`, for the arcs that classify a subgraph), sorted, without
/// self-loops or repeats.
struct MotifAdjacency {
    nbrs: Vec<Vec<u32>>,
    out: Vec<Vec<u32>>,
}

impl MotifAdjacency {
    fn new(graph: &Graph) -> Self {
        let directed = graph.is_directed();
        let mut ids = graph.get_node_ids();
        ids.sort_unstable();
        let index: FxHashMap<u64, u32> = ids
            .iter()
            .enumerate()
            .map(|(i, &id)| (id, i as u32))
            .collect();
        let mut nbrs = vec![Vec::new(); ids.len()];
        let mut out = vec![Vec::new(); ids.len()];
        for &(_, s, t) in graph.edges().iter() {
            let (s, t) = (index[&s], index[&t]);
            if s == t {
                continue;
            }
            out[s as usize].push(t);
            nbrs[s as usize].push(t);
            nbrs[t as usize].push(s);
            if !directed {
                out[t as usize].push(s);
            }
        }
        for list in nbrs.iter_mut().chain(out.iter_mut()) {
            list.sort_unstable();
            list.dedup();
        }
        MotifAdjacency { nbrs, out }
    }

    fn adjacent(&self, a: u32, b: u32) -> bool {
        self.nbrs[a as usize].binary_search(&b).is_ok()
    }

    /// The arcs among `sub` as a bitmask, bit by bit over the ordered pairs `(i, j)`, `i != j`,
    /// in the order `canonical_key()` reads them.
    fn arc_mask(&self, sub: &[u32]) -> usize {
        let mut mask = 0;
        let mut bit = 0;
        for &a in sub {
            for &b in sub {
                if a != b {
                    if self.out[a as usize].binary_search(&b).is_ok() {
                        mask |= 1 << bit;
                    }
                    bit += 1;
                }
            }
        }
        mask
    }
}

/// Visit every connected induced subgraph of `k` nodes once, by ESU (Wernicke, "Efficient
/// detection of network motifs", 2006): a subgraph grows from its lowest node `v` only by
/// nodes above `v` that neighbor the newest node and no earlier one.
fn for_each_connected_subgraph(adj: &MotifAdjacency, k: usize, visit: &mut impl FnMut(&[u32])) {
    fn extend(
        adj: &MotifAdjacency,
        k: usize,
        v: u32,
        sub: &mut Vec<u32>,
        mut ext: Vec<u32>,
        visit: &mut impl FnMut(&[u32]),
    ) {
        while let Some(w) = ext.pop() {
            sub.push(w);
            if sub.len() == k {
                visit(sub);
            } else {
                let mut next = ext.clone();
                for &u in &adj.nbrs[w as usize] {
                    if u > v
                        && !sub.contains(&u)
                        && !sub[..sub.len() - 1].iter().any(|&s| adj.adjacent(s, u))
                    {
                        next.push(u);
                    }
                }
                extend(adj, k, v, sub, next, visit);
            }
            sub.pop();
        }
    }
    for v in 0..adj.nbrs.len() as u32 {
        let ext: Vec<u32> = adj.nbrs[v as usize]
            .iter()
            .copied()
            .filter(|&u| u > v)
            .collect();
        let mut sub = vec![v];
        extend(adj, k, v, &mut sub, ext, visit);
    }
}

/// The canonical code of the `k`-node subgraph whose arcs are `mask` (see `arc_mask()`).
fn canonical_key(mask: usize, k: usize, perms: &[Vec<usize>], directed: bool) -> u64 {
    let mut mat = vec![vec![false; k]; k];
    let mut bit = 0;
    for (i, row) in mat.iter_mut().enumerate() {
        for (j, cell) in row.iter_mut().enumerate() {
            if i != j {
                *cell = (mask >> bit) & 1 == 1;
                bit += 1;
            }
        }
    }

    // Try all permutations and pick the smallest bitmask as the canonical form
    let mut min_key = u64::MAX;
    for perm in perms {
        let mut key: u64 = 0;
        let mut bit = 0;
        for i in 0..k {
            for j in 0..k {
                if i != j {
                    if mat[perm[i]][perm[j]] {
                        key |= 1 << bit;
                    }
                    bit += 1;
                }
            }
        }
        if !directed {
            // For undirected, also consider the transpose as equivalent
            let mut key_t: u64 = 0;
            bit = 0;
            for i in 0..k {
                for j in 0..k {
                    if i != j {
                        if mat[perm[j]][perm[i]] {
                            key_t |= 1 << bit;
                        }
                        bit += 1;
                    }
                }
            }
            key = key.min(key_t);
        }
        min_key = min_key.min(key);
    }
    min_key
}

fn permutations(n: usize) -> Vec<Vec<usize>> {
    if n == 0 {
        return vec![vec![]];
    }
    let mut result = Vec::new();
    let mut items: Vec<usize> = (0..n).collect();
    generate_perms(&mut items, n, &mut result);
    result
}

fn generate_perms(items: &mut Vec<usize>, k: usize, result: &mut Vec<Vec<usize>>) {
    if k == 1 {
        result.push(items.clone());
        return;
    }
    for i in 0..k {
        generate_perms(items, k - 1, result);
        if k % 2 == 0 {
            items.swap(i, k - 1);
        } else {
            items.swap(0, k - 1);
        }
    }
}

fn motif_class_name(key: u64, size: usize, directed: bool) -> String {
    if !directed && size == 3 {
        // Undirected 3-node motifs: triangle (3 edges) or path/wedge (2 edges)
        let edge_count = key.count_ones();
        // In undirected encoding, each edge appears in both directions in the bitmask
        // k=3, k*(k-1)=6 bits. Each undirected edge sets 2 bits.
        let undirected_edges = edge_count / 2;
        return match undirected_edges {
            3 => "triangle".to_string(),
            2 => "path".to_string(),
            _ => format!("motif_3_{}", key),
        };
    }
    if !directed && size == 4 {
        let edge_count = key.count_ones() / 2; // undirected edges
        return match edge_count {
            6 => "clique_4".to_string(),
            5 => "near_clique_4".to_string(),
            4 => {
                // Could be cycle, star, or other 4-edge patterns
                format!("motif_4e{}_k{}", edge_count, key)
            }
            3 => format!("motif_4e{}_k{}", edge_count, key),
            _ => format!("motif_4e{}_k{}", edge_count, key),
        };
    }
    // For directed or fallback, use generic naming
    format!("motif_{}_{}", size, key)
}

/// Count occurrences of all non-isomorphic connected subgraphs of a given size, keyed by
/// class name in sorted order so the result doesn't depend on hashing.
#[pyfunction]
#[pyo3(signature = (graph, size))]
pub fn motif_census(graph: &Graph, size: usize) -> PyResult<BTreeMap<String, u64>> {
    if !(3..=4).contains(&size) {
        return Err(pyo3::exceptions::PyValueError::new_err(
            "Motif size must be 3 or 4",
        ));
    }

    let node_ids = graph.get_node_ids();
    if node_ids.len() < size {
        return Ok(BTreeMap::new());
    }

    let directed = graph.is_directed();
    let adj = MotifAdjacency::new(graph);

    // Tally the subgraphs by their arcs as found, and classify each arc pattern once
    let mut by_mask = vec![0u64; 1 << (size * (size - 1))];
    for_each_connected_subgraph(&adj, size, &mut |sub| by_mask[adj.arc_mask(sub)] += 1);

    let perms = permutations(size);
    let mut counts: FxHashMap<u64, u64> = FxHashMap::default();
    for (mask, &count) in by_mask.iter().enumerate() {
        if count > 0 {
            *counts
                .entry(canonical_key(mask, size, &perms, directed))
                .or_insert(0) += count;
        }
    }

    let mut result = BTreeMap::new();
    for (key, count) in &counts {
        let name = motif_class_name(*key, size, directed);
        *result.entry(name).or_insert(0) += count;
    }

    Ok(result)
}

/// Compare motif counts against degree-preserving random graphs to find significant motifs.
/// Classes come in sorted order, each with its statistics in a fixed order.
#[pyfunction]
#[pyo3(signature = (graph, size, n_random=100, seed=None))]
pub fn motif_significance<'py>(
    py: Python<'py>,
    graph: &Graph,
    size: usize,
    n_random: usize,
    seed: Option<Seed>,
) -> PyResult<BTreeMap<String, Bound<'py, PyDict>>> {
    let seed = seed.map(u64::from);
    use crate::algorithms::null_models::degree_preserving_rewire;

    if !(3..=4).contains(&size) {
        return Err(pyo3::exceptions::PyValueError::new_err(
            "Motif size must be 3 or 4",
        ));
    }

    if n_random == 0 {
        return Err(pyo3::exceptions::PyValueError::new_err(
            "n_random must be at least 1",
        ));
    }

    // Get observed counts
    let observed = motif_census(graph, size)?;

    // Collect all motif classes found in the observed graph
    let mut all_classes: FxHashSet<String> = observed.keys().cloned().collect();

    // Generate random graphs and count motifs
    let mut random_counts: Vec<BTreeMap<String, u64>> = Vec::with_capacity(n_random);
    for i in 0..n_random {
        let rand_seed = seed.map(|s| s.wrapping_add(i as u64));
        let random_graph = degree_preserving_rewire(graph, None, rand_seed.map(Seed::from))?;
        let rc = motif_census(&random_graph, size)?;
        for k in rc.keys() {
            all_classes.insert(k.clone());
        }
        random_counts.push(rc);
    }

    // Compute z-scores for each motif class
    let mut result = BTreeMap::new();
    let n_f = n_random as f64;

    for class in &all_classes {
        let obs = *observed.get(class).unwrap_or(&0) as f64;

        // Mean and std of random counts
        let rand_vals: Vec<f64> = random_counts
            .iter()
            .map(|rc| *rc.get(class).unwrap_or(&0) as f64)
            .collect();

        let mean: f64 = rand_vals.iter().sum::<f64>() / n_f;
        let variance: f64 = rand_vals.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / n_f;
        let std_dev = variance.sqrt();

        let z_score = if std_dev > 1e-10 {
            (obs - mean) / std_dev
        } else if (obs - mean).abs() < 1e-10 {
            0.0
        } else if obs > mean {
            f64::INFINITY
        } else {
            f64::NEG_INFINITY
        };

        // p-value: fraction of random graphs with count >= observed
        let p_value = rand_vals.iter().filter(|&&v| v >= obs).count() as f64 / n_f;

        let entry = [
            ("count", obs),
            ("mean_random", mean),
            ("std_random", std_dev),
            ("z_score", z_score),
            ("p_value", p_value),
        ]
        .into_py_dict(py)?;
        result.insert(class.clone(), entry);
    }

    Ok(result)
}
