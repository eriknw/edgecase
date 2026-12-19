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

/// The dominator tree of one source's shortest-path DAG, numbered in preorder so the nodes a
/// node dominates are a range of it
struct Dominators {
    idom: Vec<usize>,
    depth: Vec<u32>,
    child_start: Vec<usize>,
    cursor: Vec<usize>,
    children: Vec<usize>,
    tin: Vec<u32>,
    tout: Vec<u32>,
    tour: Vec<usize>,
    stack: Vec<(usize, usize)>,
}

impl Dominators {
    fn new(n: usize) -> Self {
        Dominators {
            idom: vec![0; n],
            depth: vec![0; n],
            child_start: vec![0; n + 1],
            cursor: vec![0; n],
            children: vec![0; n],
            tin: vec![UNREACHED; n],
            tout: vec![0; n],
            tour: Vec::with_capacity(n),
            stack: Vec::new(),
        }
    }

    /// Start a tree rooted at `s`, forgetting the nodes of the last one
    fn start(&mut self, s: usize, last: &[usize]) {
        for &t in last {
            self.tin[t] = UNREACHED;
        }
        self.idom[s] = s;
        self.depth[s] = 0;
    }

    /// Place `t` under the nearest common dominator of its predecessors in the DAG, all
    /// already placed
    fn place(&mut self, t: usize, predecessors: impl Iterator<Item = usize>) {
        let mut dom = usize::MAX;
        for w in predecessors {
            if dom == usize::MAX {
                dom = w;
                continue;
            }
            let mut b = w;
            while dom != b {
                if self.depth[dom] >= self.depth[b] {
                    dom = self.idom[dom];
                } else {
                    b = self.idom[b];
                }
            }
        }
        self.idom[t] = dom;
        self.depth[t] = self.depth[dom] + 1;
    }

    /// Number the tree in preorder, given its nodes with the root first and each node after
    /// its dominator
    fn number(&mut self, order: &[usize]) {
        let n = self.cursor.len();
        let s = order[0];
        self.child_start.fill(0);
        for &t in &order[1..] {
            self.child_start[self.idom[t] + 1] += 1;
        }
        for i in 0..n {
            self.child_start[i + 1] += self.child_start[i];
        }
        self.cursor.copy_from_slice(&self.child_start[..n]);
        for &t in &order[1..] {
            let parent = self.idom[t];
            self.children[self.cursor[parent]] = t;
            self.cursor[parent] += 1;
        }
        self.tour.clear();
        self.stack.clear();
        self.stack.push((s, 0));
        self.tin[s] = 0;
        self.tour.push(s);
        while let Some(top) = self.stack.len().checked_sub(1) {
            let (u, k) = self.stack[top];
            let slot = self.child_start[u] + k;
            if slot < self.child_start[u + 1] {
                let c = self.children[slot];
                self.stack[top].1 += 1;
                self.tin[c] = self.tour.len() as u32;
                self.tour.push(c);
                self.stack.push((c, 0));
            } else {
                self.tout[u] = self.tour.len() as u32 - 1;
                self.stack.pop();
            }
        }
    }

    /// The nodes `v` strictly dominates
    fn below(&self, v: usize) -> &[usize] {
        &self.tour[self.tin[v] as usize + 1..=self.tout[v] as usize]
    }

    /// Whether `v` strictly dominates `x`
    fn dominates(&self, v: usize, x: usize) -> bool {
        self.tin[x] > self.tin[v] && self.tin[x] <= self.tout[v]
    }
}

/// Buffers for one source's pass in `hop_vitalities`
struct SourcePass {
    dist: Vec<u32>,
    order: Vec<usize>,
    dom: Dominators,
    seeds: Vec<(u32, usize)>,
    queue: VecDeque<(u32, usize)>,
    repaired: Vec<u32>,
}

impl SourcePass {
    fn new(n: usize) -> Self {
        SourcePass {
            dist: vec![UNREACHED; n],
            order: Vec::with_capacity(n),
            dom: Dominators::new(n),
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
    // Breadth-first search, and the immediate dominator of each node in the shortest-path DAG:
    // the nearest common dominator of its predecessors there, all already placed
    p.dom.start(s, &p.order);
    for &t in &p.order {
        p.dist[t] = UNREACHED;
    }
    p.order.clear();
    p.dist[s] = 0;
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
        let dist = &p.dist;
        let tight = hops
            .inn(t)
            .iter()
            .copied()
            .filter(|&w| dist[w] != UNREACHED && dist[w] + 1 == dist[t]);
        p.dom.place(t, tight);
    }

    // Distances from s, to the rest and as each node's distance from s
    let row: i64 = p.order.iter().map(|&t| p.dist[t] as i64).sum();
    vitality[s] += row;
    for &t in &p.order[1..] {
        vitality[t] += p.dist[t] as i64;
    }
    p.dom.number(&p.order);

    // Re-solve the distances to the nodes each v dominates, with v removed
    for &v in &p.order[1..] {
        if only.is_some_and(|x| x != v) {
            continue;
        }
        if p.dom.below(v).is_empty() {
            continue;
        }
        p.seeds.clear();
        for &t in p.dom.below(v) {
            let best = hops
                .inn(t)
                .iter()
                .filter(|&&w| w != v && p.dist[w] != UNREACHED && !p.dom.dominates(v, w))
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
                if p.repaired[x] == UNREACHED && p.dom.dominates(v, x) {
                    p.queue.push_back((d + 1, x));
                }
            }
        }
        for &t in p.dom.below(v) {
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
    let weights = WeightedGraph::new(graph, &node_ids)?;
    if !weights.finite {
        // Infinite or NaN weights break the comparisons the dominator trees rest on, so each
        // node's removal is solved from scratch
        let adj = weighted_adjacency(graph)?;
        let total = weighted_sum_of_distances(&adj, &node_ids, None);
        return Ok(node_ids
            .par_iter()
            .map(|&v| {
                (
                    v,
                    total - weighted_sum_of_distances(&adj, &node_ids, Some(v)),
                )
            })
            .collect());
    }
    Ok(node_ids
        .iter()
        .copied()
        .zip(weighted_vitalities(&weights))
        .collect())
}

/// Out- and in-neighbors of every node by index with the edge weights (`1.0` when unset), one
/// entry per edge, as compressed rows (both the same on undirected graphs). Self-loops are
/// skipped since they never shorten a path. Negative weights raise `ValueError`.
struct WeightedGraph {
    out_start: Vec<usize>,
    out: Vec<(usize, f64)>,
    in_start: Vec<usize>,
    inn: Vec<(usize, f64)>,
    /// Whether every weight is finite
    finite: bool,
}

impl WeightedGraph {
    fn new(graph: &Graph, node_ids: &[u64]) -> PyResult<Self> {
        let n = node_ids.len();
        let idx: FxHashMap<u64, usize> = node_ids
            .iter()
            .enumerate()
            .map(|(i, &id)| (id, i))
            .collect();
        let mut arcs: Vec<(usize, usize, f64)> = Vec::new();
        let mut finite = true;
        for edge in graph.get_edges_internal() {
            let w = edge.weight.unwrap_or(1.0);
            if w < 0.0 {
                return Err(pyo3::exceptions::PyValueError::new_err(format!(
                    "Weighted vitality requires non-negative edge weights, but edge {} ({} -> {}) \
                     has weight {}",
                    edge.id, edge.source, edge.target, w
                )));
            }
            finite &= w.is_finite();
            if edge.source != edge.target {
                let (u, v) = (idx[&edge.source], idx[&edge.target]);
                arcs.push((u, v, w));
                if !graph.is_directed() {
                    arcs.push((v, u, w));
                }
            }
        }
        let rows = |key: fn(&(usize, usize, f64)) -> (usize, usize, f64)| {
            let mut start = vec![0usize; n + 1];
            for a in &arcs {
                start[key(a).0 + 1] += 1;
            }
            for i in 0..n {
                start[i + 1] += start[i];
            }
            let mut fill = start.clone();
            let mut col = vec![(0usize, 0.0); arcs.len()];
            for a in &arcs {
                let (r, c, w) = key(a);
                col[fill[r]] = (c, w);
                fill[r] += 1;
            }
            (start, col)
        };
        let (out_start, out) = rows(|&(u, v, w)| (u, v, w));
        let (in_start, inn) = rows(|&(u, v, w)| (v, u, w));
        Ok(WeightedGraph {
            out_start,
            out,
            in_start,
            inn,
            finite,
        })
    }

    fn out(&self, u: usize) -> &[(usize, f64)] {
        &self.out[self.out_start[u]..self.out_start[u + 1]]
    }

    fn inn(&self, u: usize) -> &[(usize, f64)] {
        &self.inn[self.in_start[u]..self.in_start[u + 1]]
    }
}

/// A distance for a heap of nodes, ordered by `f64::total_cmp`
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

/// Buffers for one source's pass in `weighted_vitalities`
struct WeightedPass {
    dist: Vec<f64>,
    settled: Vec<bool>,
    order: Vec<usize>,
    heap: std::collections::BinaryHeap<std::cmp::Reverse<(Cost, usize)>>,
    dom: Dominators,
    repaired: Vec<f64>,
    done: Vec<bool>,
}

impl WeightedPass {
    fn new(n: usize) -> Self {
        WeightedPass {
            dist: vec![f64::INFINITY; n],
            settled: vec![false; n],
            order: Vec::with_capacity(n),
            heap: std::collections::BinaryHeap::new(),
            dom: Dominators::new(n),
            repaired: vec![f64::INFINITY; n],
            done: vec![false; n],
        }
    }
}

/// Closeness vitality of every node with weighted distances, as `hop_vitalities` finds it:
/// one Dijkstra search per source, and a search confined to the nodes each `v` dominates to
/// re-solve their distances without `v`. The sources are split into a fixed set of runs, summed
/// in order, so the result doesn't depend on how the threads are scheduled.
fn weighted_vitalities(weights: &WeightedGraph) -> Vec<f64> {
    use rayon::prelude::*;
    let n = weights.out_start.len() - 1;
    let size = n.div_ceil(64).max(1);
    let runs: Vec<Vec<f64>> = (0..n.div_ceil(size))
        .into_par_iter()
        .map(|run| {
            let mut pass = WeightedPass::new(n);
            let mut vitality = vec![0.0; n];
            for s in run * size..n.min((run + 1) * size) {
                weighted_source_pass(weights, s, &mut pass, &mut vitality);
            }
            vitality
        })
        .collect();
    let mut vitality = vec![0.0; n];
    for run in runs {
        vitality.iter_mut().zip(run).for_each(|(x, y)| *x += y);
    }
    vitality
}

/// Add source `s`'s terms to `vitality`, as `source_pass` does with hop counts. The DAG holds
/// the edges along which a node's distance is its predecessor's plus the edge's weight (as
/// computed, so a cheapest path runs over them), from predecessors settled before it, so that
/// zero-weight cycles leave it acyclic.
fn weighted_source_pass(
    weights: &WeightedGraph,
    s: usize,
    p: &mut WeightedPass,
    vitality: &mut [f64],
) {
    use std::cmp::Reverse;

    // Dijkstra, placing each node in the dominator tree as it's settled
    p.dom.start(s, &p.order);
    for &t in &p.order {
        p.dist[t] = f64::INFINITY;
        p.settled[t] = false;
    }
    p.order.clear();
    p.dist[s] = 0.0;
    p.heap.push(Reverse((Cost(0.0), s)));
    while let Some(Reverse((Cost(d), u))) = p.heap.pop() {
        if p.settled[u] || d > p.dist[u] {
            continue;
        }
        if u != s {
            let (dist, settled) = (&p.dist, &p.settled);
            let tight = weights
                .inn(u)
                .iter()
                .filter(|&&(w, weight)| settled[w] && dist[w] + weight == d)
                .map(|&(w, _)| w);
            p.dom.place(u, tight);
        }
        p.settled[u] = true;
        p.order.push(u);
        for &(x, weight) in weights.out(u) {
            let nd = d + weight;
            if nd < p.dist[x] {
                p.dist[x] = nd;
                p.heap.push(Reverse((Cost(nd), x)));
            }
        }
    }

    // Distances from s, to the rest and as each node's distance from s
    let row: f64 = p.order.iter().map(|&t| p.dist[t]).sum();
    vitality[s] += row;
    for &t in &p.order[1..] {
        vitality[t] += p.dist[t];
    }
    p.dom.number(&p.order);

    // Re-solve the distances to the nodes each v dominates, with v removed: Dijkstra over them,
    // seeded from their in-neighbors outside, whose distances stand
    for &v in &p.order[1..] {
        if p.dom.below(v).is_empty() {
            continue;
        }
        for &t in p.dom.below(v) {
            let best = weights
                .inn(t)
                .iter()
                .filter(|&&(w, _)| w != v && p.settled[w] && !p.dom.dominates(v, w))
                .map(|&(w, weight)| p.dist[w] + weight)
                .min_by(f64::total_cmp);
            if let Some(d) = best {
                p.repaired[t] = d;
                p.heap.push(Reverse((Cost(d), t)));
            }
        }
        let mut found = 0.0;
        while let Some(Reverse((Cost(d), u))) = p.heap.pop() {
            if p.done[u] || d > p.repaired[u] {
                continue;
            }
            p.done[u] = true;
            found += d;
            for &(x, weight) in weights.out(u) {
                let nd = d + weight;
                if !p.done[x] && p.dom.dominates(v, x) && nd < p.repaired[x] {
                    p.repaired[x] = nd;
                    p.heap.push(Reverse((Cost(nd), x)));
                }
            }
        }
        let mut lost = 0.0;
        for &t in p.dom.below(v) {
            lost += p.dist[t];
            p.repaired[t] = f64::INFINITY;
            p.done[t] = false;
        }
        vitality[v] += lost - found;
    }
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
