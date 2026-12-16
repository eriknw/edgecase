use crate::graph::Graph;
use crate::utils::Seed;
use pyo3::prelude::*;
use rand::seq::SliceRandom;
use rand::SeedableRng;
use rand_chacha::ChaCha8Rng;
use rustc_hash::FxHashMap;

fn find(root: &mut [usize], mut x: usize) -> usize {
    while root[x] != x {
        root[x] = root[root[x]];
        x = root[x];
    }
    x
}

fn build_undirected_adj(graph: &Graph) -> FxHashMap<u64, Vec<u64>> {
    let mut adj: FxHashMap<u64, Vec<u64>> = FxHashMap::default();
    for &nid in &graph.get_node_ids() {
        adj.insert(nid, Vec::new());
    }
    for edge in graph.get_edges_internal() {
        adj.entry(edge.source).or_default().push(edge.target);
        adj.entry(edge.target).or_default().push(edge.source);
    }
    adj
}

#[pyfunction]
#[pyo3(signature = (graph, strategy="degree", steps=None, seed=None))]
pub fn network_robustness(
    graph: &Graph,
    strategy: &str,
    steps: Option<usize>,
    seed: Option<Seed>,
) -> PyResult<Vec<(f64, f64)>> {
    let seed = seed.map(u64::from);
    let node_ids = graph.get_node_ids();
    let n = node_ids.len();
    if n == 0 {
        return Ok(vec![(0.0, 0.0)]);
    }

    let adj = build_undirected_adj(graph);
    let num_steps = steps.unwrap_or(n);

    let removal_order: Vec<u64> = match strategy {
        "random" => {
            let mut rng = match seed {
                Some(s) => ChaCha8Rng::seed_from_u64(s),
                None => ChaCha8Rng::from_entropy(),
            };
            let mut order = node_ids.clone();
            order.shuffle(&mut rng);
            order
        }
        "degree" => {
            let mut degrees: Vec<(u64, usize)> = node_ids
                .iter()
                .map(|&nid| (nid, adj.get(&nid).map_or(0, |v| v.len())))
                .collect();
            degrees.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
            degrees.into_iter().map(|(nid, _)| nid).collect()
        }
        "betweenness" => {
            let bc = crate::algorithms::centrality::betweenness_centrality(graph)?;
            let mut scored: Vec<(u64, f64)> = bc.into_iter().collect();
            scored.sort_by(|a, b| {
                b.1.partial_cmp(&a.1)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then(a.0.cmp(&b.0))
            });
            scored.into_iter().map(|(nid, _)| nid).collect()
        }
        other => {
            return Err(PyErr::new::<pyo3::exceptions::PyValueError, _>(format!(
                "Unknown strategy '{}'. Use 'random', 'degree', or 'betweenness'.",
                other
            )));
        }
    };

    // The largest component after each removal, found by adding the nodes back in reverse
    // order with union-find (Newman and Ziff): components only grow as nodes come back
    let removed = &removal_order[..num_steps.min(n)];
    let index: FxHashMap<u64, usize> = node_ids
        .iter()
        .enumerate()
        .map(|(i, &id)| (id, i))
        .collect();
    let neighbors: Vec<Vec<usize>> = node_ids
        .iter()
        .map(|id| {
            adj.get(id).map_or_else(Vec::new, |list| {
                list.iter().filter_map(|x| index.get(x).copied()).collect()
            })
        })
        .collect();
    let mut alive = vec![true; n];
    for id in removed {
        if let Some(&v) = index.get(id) {
            alive[v] = false;
        }
    }
    let mut root: Vec<usize> = (0..n).collect();
    let mut size = vec![1usize; n];
    // Join `v` to its neighbors that are present, returning the size of its component
    let mut join = |v: usize, alive: &[bool]| -> usize {
        for &w in &neighbors[v] {
            if !alive[w] {
                continue;
            }
            let (a, b) = (find(&mut root, v), find(&mut root, w));
            if a != b {
                let (big, small) = if size[a] >= size[b] { (a, b) } else { (b, a) };
                root[small] = big;
                size[big] += size[small];
            }
        }
        size[find(&mut root, v)]
    };
    let mut largest = 0;
    for v in 0..n {
        if alive[v] {
            largest = largest.max(join(v, &alive));
        }
    }
    let mut sizes = vec![largest];
    for id in removed.iter().rev() {
        if let Some(&v) = index.get(id) {
            alive[v] = true;
            largest = largest.max(join(v, &alive));
        }
        sizes.push(largest);
    }
    sizes.reverse();
    let curve = sizes
        .into_iter()
        .enumerate()
        .map(|(i, size)| (i as f64 / n as f64, size as f64 / n as f64))
        .collect();

    Ok(curve)
}
