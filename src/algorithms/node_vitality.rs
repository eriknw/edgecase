//! Node vitality computation - measuring the impact of removing a node
//!
//! Node vitality measures the importance of a node by quantifying how much
//! the graph's total distance increases when the node is removed.

use crate::graph::Graph;
use pyo3::prelude::*;
use rustc_hash::FxHashMap;
use std::collections::VecDeque;

/// Compute vitality for a single node
///
/// Node vitality is defined as:
/// vitality(v) = sum_distances(G) - sum_distances(G - v)
///
/// This measures how much removing the node increases total path lengths.
/// Higher values indicate more important nodes whose removal would significantly
/// impact graph connectivity.
///
/// # Arguments
///
/// * `graph` - The graph to analyze
/// * `node` - The node ID to compute vitality for
///
/// # Returns
///
/// The vitality score for the node (change in sum of distances)
///
/// # Complexity
///
/// O(V * E) where V is number of vertices and E is number of edges
#[pyfunction]
#[pyo3(signature = (graph, node, weighted=false))]
pub fn node_vitality(graph: &Graph, node: u64, weighted: bool) -> PyResult<f64> {
    // Verify node exists
    let node_ids = graph.get_node_ids();
    if !node_ids.contains(&node) {
        return Err(pyo3::exceptions::PyValueError::new_err(format!(
            "Node {} does not exist in graph",
            node
        )));
    }

    // If graph has only one node, vitality is 0
    if node_ids.len() == 1 {
        return Ok(0.0);
    }

    if weighted {
        let adj = weighted_adjacency(graph)?;
        return Ok(weighted_sum_of_distances(&adj, &node_ids, None)
            - weighted_sum_of_distances(&adj, &node_ids, Some(node)));
    }

    let hops = HopGraph::new(graph, &node_ids);
    let target = node_ids.iter().position(|&id| id == node);
    Ok(hop_vitalities(&hops, target)[target.unwrap()] as f64)
}

/// Closeness vitality of every node with distances counted in hops, keyed by node ID.
pub(crate) fn hop_closeness_vitality(graph: &Graph) -> FxHashMap<u64, f64> {
    let node_ids = graph.get_node_ids();
    let hops = HopGraph::new(graph, &node_ids);
    node_ids
        .iter()
        .zip(hop_vitalities(&hops, None))
        .map(|(&id, v)| (id, v as f64))
        .collect()
}

/// Out- and in-neighbors of every node by index, one entry per edge, as compressed rows (both
/// the same on undirected graphs). Self-loops are skipped since they never shorten a path.
struct HopGraph {
    out_start: Vec<usize>,
    out: Vec<usize>,
    in_start: Vec<usize>,
    inn: Vec<usize>,
}

impl HopGraph {
    fn new(graph: &Graph, node_ids: &[u64]) -> Self {
        let n = node_ids.len();
        let idx: FxHashMap<u64, usize> = node_ids
            .iter()
            .enumerate()
            .map(|(i, &id)| (id, i))
            .collect();
        let mut arcs: Vec<(usize, usize)> = Vec::new();
        for edge in graph.get_edges_internal() {
            if edge.source != edge.target {
                let (u, v) = (idx[&edge.source], idx[&edge.target]);
                arcs.push((u, v));
                if !graph.is_directed() {
                    arcs.push((v, u));
                }
            }
        }
        let rows = |key: fn(&(usize, usize)) -> (usize, usize)| {
            let mut start = vec![0usize; n + 1];
            for a in &arcs {
                start[key(a).0 + 1] += 1;
            }
            for i in 0..n {
                start[i + 1] += start[i];
            }
            let mut fill = start.clone();
            let mut col = vec![0usize; arcs.len()];
            for a in &arcs {
                let (r, c) = key(a);
                col[fill[r]] = c;
                fill[r] += 1;
            }
            (start, col)
        };
        let (out_start, out) = rows(|&(u, v)| (u, v));
        let (in_start, inn) = rows(|&(u, v)| (v, u));
        HopGraph {
            out_start,
            out,
            in_start,
            inn,
        }
    }

    fn out(&self, u: usize) -> &[usize] {
        &self.out[self.out_start[u]..self.out_start[u + 1]]
    }

    fn inn(&self, u: usize) -> &[usize] {
        &self.inn[self.in_start[u]..self.in_start[u + 1]]
    }
}

const UNREACHED: u32 = u32::MAX;

/// Buffers for one source's pass in `hop_vitalities`
struct SourcePass {
    dist: Vec<u32>,
    order: Vec<usize>,
    idom: Vec<usize>,
    depth: Vec<u32>,
    child_start: Vec<usize>,
    cursor: Vec<usize>,
    children: Vec<usize>,
    tin: Vec<u32>,
    tout: Vec<u32>,
    tour: Vec<usize>,
    stack: Vec<(usize, usize)>,
    seeds: Vec<(u32, usize)>,
    queue: VecDeque<(u32, usize)>,
    repaired: Vec<u32>,
}

impl SourcePass {
    fn new(n: usize) -> Self {
        SourcePass {
            dist: vec![UNREACHED; n],
            order: Vec::with_capacity(n),
            idom: vec![0; n],
            depth: vec![0; n],
            child_start: vec![0; n + 1],
            cursor: vec![0; n],
            children: vec![0; n],
            tin: vec![UNREACHED; n],
            tout: vec![0; n],
            tour: Vec::with_capacity(n),
            stack: Vec::new(),
            seeds: Vec::new(),
            queue: VecDeque::new(),
            repaired: vec![UNREACHED; n],
        }
    }
}

/// Closeness vitality `W(G) - W(G - v)` of every node `v` (or just of `only`), where `W` sums
/// the finite hop distances over ordered pairs, as exact integers.
///
/// Rather than one breadth-first search per source in each `G - v`, this does one per source
/// `s` in `G`, then finds the dominator tree of its shortest-path DAG: the nodes `t` all of
/// whose shortest paths from `s` pass through `v` are those below `v` in that tree, and only
/// their distances change when `v` goes. They're re-solved by a search confined to them,
/// seeded from the in-neighbors outside, whose distances stand.
fn hop_vitalities(hops: &HopGraph, only: Option<usize>) -> Vec<i64> {
    use rayon::prelude::*;
    let n = hops.out_start.len() - 1;
    (0..n)
        .into_par_iter()
        .fold(
            || (SourcePass::new(n), vec![0i64; n]),
            |(mut pass, mut vitality), s| {
                source_pass(hops, s, only, &mut pass, &mut vitality);
                (pass, vitality)
            },
        )
        .map(|(_, vitality)| vitality)
        .reduce(
            || vec![0i64; n],
            |mut a, b| {
                a.iter_mut().zip(b).for_each(|(x, y)| *x += y);
                a
            },
        )
}

/// Add source `s`'s terms to `vitality`: its distances to and from the rest, and for each node
/// `v` the change in its distances to the nodes `v` dominates when `v` is removed
fn source_pass(
    hops: &HopGraph,
    s: usize,
    only: Option<usize>,
    p: &mut SourcePass,
    vitality: &mut [i64],
) {
    let n = p.dist.len();
    // Breadth-first search, and the immediate dominator of each node in the shortest-path DAG:
    // the nearest common dominator of its predecessors there, all already placed
    for &t in &p.order {
        p.dist[t] = UNREACHED;
        p.tin[t] = UNREACHED;
    }
    p.order.clear();
    p.dist[s] = 0;
    p.depth[s] = 0;
    p.idom[s] = s;
    p.order.push(s);
    let mut head = 0;
    while head < p.order.len() {
        let u = p.order[head];
        head += 1;
        for &x in hops.out(u) {
            if p.dist[x] == UNREACHED {
                p.dist[x] = p.dist[u] + 1;
                p.order.push(x);
            }
        }
    }
    for &t in &p.order[1..] {
        let mut dom = usize::MAX;
        for &w in hops.inn(t) {
            if p.dist[w] == UNREACHED || p.dist[w] + 1 != p.dist[t] {
                continue;
            }
            if dom == usize::MAX {
                dom = w;
                continue;
            }
            let mut b = w;
            while dom != b {
                if p.depth[dom] >= p.depth[b] {
                    dom = p.idom[dom];
                } else {
                    b = p.idom[b];
                }
            }
        }
        p.idom[t] = dom;
        p.depth[t] = p.depth[dom] + 1;
    }

    // Distances from s, to the rest and as each node's distance from s
    let row: i64 = p.order.iter().map(|&t| p.dist[t] as i64).sum();
    vitality[s] += row;
    for &t in &p.order[1..] {
        vitality[t] += p.dist[t] as i64;
    }

    // The dominator tree's children lists, then preorder entry and exit numbers, so the nodes
    // a node dominates are a range of the preorder
    p.child_start.fill(0);
    for &t in &p.order[1..] {
        p.child_start[p.idom[t] + 1] += 1;
    }
    for i in 0..n {
        p.child_start[i + 1] += p.child_start[i];
    }
    p.cursor.copy_from_slice(&p.child_start[..n]);
    for &t in &p.order[1..] {
        let parent = p.idom[t];
        p.children[p.cursor[parent]] = t;
        p.cursor[parent] += 1;
    }
    p.tour.clear();
    p.stack.clear();
    p.stack.push((s, 0));
    p.tin[s] = 0;
    p.tour.push(s);
    while let Some(top) = p.stack.len().checked_sub(1) {
        let (u, k) = p.stack[top];
        let slot = p.child_start[u] + k;
        if slot < p.child_start[u + 1] {
            let c = p.children[slot];
            p.stack[top].1 += 1;
            p.tin[c] = p.tour.len() as u32;
            p.tour.push(c);
            p.stack.push((c, 0));
        } else {
            p.tout[u] = p.tour.len() as u32 - 1;
            p.stack.pop();
        }
    }

    // Re-solve the distances to the nodes each v dominates, with v removed
    for &v in &p.order[1..] {
        if only.is_some_and(|x| x != v) {
            continue;
        }
        let (lo, hi) = (p.tin[v], p.tout[v]);
        if hi == lo {
            continue;
        }
        let inside = |p: &SourcePass, x: usize| p.tin[x] > lo && p.tin[x] <= hi;
        p.seeds.clear();
        for &t in &p.tour[lo as usize + 1..=hi as usize] {
            let best = hops
                .inn(t)
                .iter()
                .filter(|&&w| w != v && p.dist[w] != UNREACHED && !inside(p, w))
                .map(|&w| p.dist[w] + 1)
                .min();
            if let Some(d) = best {
                p.seeds.push((d, t));
            }
        }
        p.seeds.sort_unstable();
        // Breadth-first from seeds at different distances: take whichever of the next seed and
        // the queue's front is nearer, so nodes come out in order of distance
        p.queue.clear();
        let mut next_seed = 0;
        let mut change: i64 = 0;
        loop {
            let from_seed = match (p.seeds.get(next_seed), p.queue.front()) {
                (Some(a), Some(b)) => a.0 <= b.0,
                (Some(_), None) => true,
                (None, Some(_)) => false,
                (None, None) => break,
            };
            let (d, u) = if from_seed {
                next_seed += 1;
                p.seeds[next_seed - 1]
            } else {
                p.queue.pop_front().unwrap()
            };
            if p.repaired[u] != UNREACHED {
                continue;
            }
            p.repaired[u] = d;
            change -= d as i64;
            for &x in hops.out(u) {
                if p.repaired[x] == UNREACHED && inside(p, x) {
                    p.queue.push_back((d + 1, x));
                }
            }
        }
        for &t in &p.tour[lo as usize + 1..=hi as usize] {
            change += p.dist[t] as i64;
            p.repaired[t] = UNREACHED;
        }
        vitality[v] += change;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_node_vitality_single_node() {
        let mut graph = Graph::new_rust(false, false);
        graph.add_test_node("A");
        let node_id = graph.id_from_label("A").unwrap();

        let vitality = node_vitality(&graph, node_id, false).unwrap();
        assert_eq!(vitality, 0.0);
    }

    #[test]
    fn test_node_vitality_path() {
        let mut graph = Graph::new_rust(false, false);
        let nodes = graph.add_test_path(3);

        // Middle node is most vital (connects the path)
        let middle_vitality = node_vitality(&graph, nodes[1], false).unwrap();
        let end_vitality = node_vitality(&graph, nodes[0], false).unwrap();

        // Removing middle node disconnects graph (infinite distances)
        // Removing end node just removes 2 paths
        assert!(middle_vitality.is_infinite() || middle_vitality > end_vitality);
    }

    #[test]
    fn test_node_vitality_star() {
        let mut graph = Graph::new_rust(false, false);
        let nodes = graph.add_test_star(4);

        // First node is hub in star graph
        let hub_vitality = node_vitality(&graph, nodes[0], false).unwrap();
        let leaf_vitality = node_vitality(&graph, nodes[1], false).unwrap();

        // Hub is most vital (removal disconnects all leaves)
        assert!(hub_vitality.is_infinite() || hub_vitality > leaf_vitality);
    }
}

/// Closeness vitality of every node with distances summed over edge weights.
///
/// Same definition as the hop-count version, `sum_distances(G) - sum_distances(G - v)` over
/// ordered pairs with a finite distance, but each distance is a Dijkstra path cost.
#[pyfunction]
pub fn closeness_vitality_weighted(graph: &Graph) -> PyResult<FxHashMap<u64, f64>> {
    use rayon::prelude::*;

    let node_ids = graph.get_node_ids();
    let adj = weighted_adjacency(graph)?;
    let total = weighted_sum_of_distances(&adj, &node_ids, None);
    Ok(node_ids
        .par_iter()
        .map(|&v| {
            (
                v,
                total - weighted_sum_of_distances(&adj, &node_ids, Some(v)),
            )
        })
        .collect())
}

/// `(neighbor, weight)` lists from the edge weight field (`1.0` when unset), following edge
/// direction on directed graphs. Self-loops are skipped; parallel edges are all kept, and
/// Dijkstra uses the cheapest. Negative weights raise `ValueError`.
fn weighted_adjacency(graph: &Graph) -> PyResult<FxHashMap<u64, Vec<(u64, f64)>>> {
    let mut adj: FxHashMap<u64, Vec<(u64, f64)>> = FxHashMap::default();
    for edge in graph.get_edges_internal() {
        let w = edge.weight.unwrap_or(1.0);
        if w < 0.0 {
            return Err(pyo3::exceptions::PyValueError::new_err(format!(
                "Weighted vitality requires non-negative edge weights, but edge {} ({} -> {}) \
                 has weight {}",
                edge.id, edge.source, edge.target, w
            )));
        }
        if edge.source == edge.target {
            continue;
        }
        adj.entry(edge.source).or_default().push((edge.target, w));
        if !graph.is_directed() {
            adj.entry(edge.target).or_default().push((edge.source, w));
        }
    }
    Ok(adj)
}

/// Sum of all finite weighted shortest-path distances over ordered pairs, with `exclude` (if
/// any) removed from the graph.
fn weighted_sum_of_distances(
    adj: &FxHashMap<u64, Vec<(u64, f64)>>,
    node_ids: &[u64],
    exclude: Option<u64>,
) -> f64 {
    use std::cmp::Reverse;
    use std::collections::BinaryHeap;

    #[derive(PartialEq)]
    struct Cost(f64);
    impl Eq for Cost {}
    impl Ord for Cost {
        fn cmp(&self, other: &Self) -> std::cmp::Ordering {
            self.0.total_cmp(&other.0)
        }
    }
    impl PartialOrd for Cost {
        fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
            Some(self.cmp(other))
        }
    }

    let mut total = 0.0;
    for &source in node_ids {
        if Some(source) == exclude {
            continue;
        }
        let mut dist: FxHashMap<u64, f64> = FxHashMap::default();
        let mut heap = BinaryHeap::new();
        dist.insert(source, 0.0);
        heap.push(Reverse((Cost(0.0), source)));
        while let Some(Reverse((Cost(d), v))) = heap.pop() {
            if d > dist[&v] {
                continue;
            }
            for &(w, weight) in adj.get(&v).map(Vec::as_slice).unwrap_or(&[]) {
                if Some(w) == exclude {
                    continue;
                }
                let nd = d + weight;
                if dist.get(&w).is_none_or(|&old| nd < old) {
                    dist.insert(w, nd);
                    heap.push(Reverse((Cost(nd), w)));
                }
            }
        }
        total += dist
            .iter()
            .filter(|(&t, _)| t != source)
            .map(|(_, &d)| d)
            .sum::<f64>();
    }
    total
}
