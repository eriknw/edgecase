//! Shortest-path queries: single/multi-source distances and paths, path lengths, reachability,
//! and enumeration of every shortest path between two nodes.
//!
//! All functions follow the convention of `shortest_path()`: on a weighted graph
//! (`Graph(weighted=True)`) each step costs the edge's weight (the cheapest of any parallel
//! edges; a missing weight counts as 1.0) and Dijkstra's algorithm is used; on an unweighted
//! graph every step costs one hop. Directed graphs are followed in edge direction.

use crate::graph::{Graph, NodeSlots};
use pyo3::prelude::*;
use pyo3::types::PyDict;
use rustc_hash::{FxHashMap, FxHashSet};
use std::cmp::Ordering;
use std::collections::BinaryHeap;

/// Relative tolerance for treating two floating-point path costs as equal (ties).
const TIE_EPS: f64 = 1e-12;

/// Index-based view of a graph for path algorithms.
///
/// Nodes are sorted by ID so results (and tie-breaking) are deterministic. `out[i]` lists
/// `(neighbor, cost)`; `inn[i]` lists predecessors. Undirected edges appear in both directions
/// and `inn == out`. Self-loops are dropped.
pub(crate) struct IndexedGraph {
    pub ids: Vec<u64>,
    pub idx: FxHashMap<u64, usize>,
    pub out: Vec<Vec<(usize, f64)>>,
    pub inn: Vec<Vec<(usize, f64)>>,
    /// Whether every step costs exactly 1, so searches can go level by level
    pub unit: bool,
}

impl IndexedGraph {
    /// Build the view. With `use_weights`, costs come from edge weights (default 1.0).
    pub fn new(graph: &Graph, use_weights: bool) -> Self {
        let mut ids = graph.get_node_ids();
        ids.sort_unstable();
        let idx: FxHashMap<u64, usize> = ids.iter().enumerate().map(|(i, &id)| (id, i)).collect();
        let n = ids.len();
        // With compact IDs (the usual case), a table indexed by ID finds the edge ends faster
        // than the hash map
        let top = ids.last().map_or(0, |&id| id as usize);
        let table: Option<Vec<usize>> = (top <= 2 * n + 64).then(|| {
            let mut table = vec![usize::MAX; top + 1];
            for (i, &id) in ids.iter().enumerate() {
                table[id as usize] = i;
            }
            table
        });
        let position = |id: u64| match &table {
            Some(table) => table.get(id as usize).copied().filter(|&i| i != usize::MAX),
            None => idx.get(&id).copied(),
        };
        let steps: Vec<(usize, usize, f64)> = graph
            .get_edges_internal()
            .iter()
            .filter(|e| e.source != e.target)
            .filter_map(|e| {
                let w = if use_weights {
                    e.weight.unwrap_or(1.0)
                } else {
                    1.0
                };
                Some((position(e.source)?, position(e.target)?, w))
            })
            .collect();
        let undirected = !graph.is_directed();
        let (mut out_degree, mut in_degree) = (vec![0usize; n], vec![0usize; n]);
        for &(s, t, _) in &steps {
            out_degree[s] += 1;
            in_degree[t] += 1;
            if undirected {
                out_degree[t] += 1;
                in_degree[s] += 1;
            }
        }
        let mut out: Vec<Vec<(usize, f64)>> =
            out_degree.iter().map(|&d| Vec::with_capacity(d)).collect();
        for &(s, t, w) in &steps {
            out[s].push((t, w));
            if undirected {
                out[t].push((s, w));
            }
        }
        // undirected steps go both ways, so the lists into each node are the lists out of it
        let inn = if undirected {
            out.clone()
        } else {
            let mut inn: Vec<Vec<(usize, f64)>> =
                in_degree.iter().map(|&d| Vec::with_capacity(d)).collect();
            for &(s, t, w) in &steps {
                inn[t].push((s, w));
            }
            inn
        };
        let unit = !use_weights || steps.iter().all(|&(_, _, w)| w == 1.0);
        IndexedGraph {
            ids,
            idx,
            out,
            inn,
            unit,
        }
    }

    pub fn len(&self) -> usize {
        self.ids.len()
    }

    /// Resolve a node ID, raising `KeyError` if it is not in the graph.
    pub fn index_of(&self, id: u64) -> PyResult<usize> {
        self.idx.get(&id).copied().ok_or_else(|| {
            pyo3::exceptions::PyKeyError::new_err(format!("Node {} does not exist", id))
        })
    }
}

/// A heap entry; `node` is an index, or a node ID in the searches between two nodes.
#[derive(Copy, Clone, PartialEq)]
struct State<N = usize> {
    cost: f64,
    node: N,
}

impl<N: Ord> Eq for State<N> {}

impl<N: Ord> Ord for State<N> {
    fn cmp(&self, other: &Self) -> Ordering {
        // Min-heap on cost, ties broken by node index for determinism
        other
            .cost
            .partial_cmp(&self.cost)
            .unwrap_or(Ordering::Equal)
            .then_with(|| other.node.cmp(&self.node))
    }
}

impl<N: Ord> PartialOrd for State<N> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

fn same_cost(a: f64, b: f64) -> bool {
    if !a.is_finite() || !b.is_finite() {
        return a == b;
    }
    (a - b).abs() <= TIE_EPS * a.abs().max(b.abs()).max(1.0)
}

/// Raise if `use_weights` and an edge has a negative weight
fn reject_negative_weights(graph: &Graph, use_weights: bool) -> PyResult<()> {
    if !use_weights {
        return Ok(());
    }
    if let Some(e) = graph
        .get_edges_internal()
        .iter()
        .find(|e| e.weight.is_some_and(|w| w < 0.0))
    {
        return Err(pyo3::exceptions::PyValueError::new_err(format!(
            "Shortest paths require non-negative edge weights, but edge {} ({} -> {}) has \
             weight {}. Use bellman_ford_shortest_path() for graphs with negative weights.",
            e.id,
            e.source,
            e.target,
            e.weight.unwrap_or_default()
        )));
    }
    Ok(())
}

/// Result of a (multi-)source shortest-path search.
struct Search {
    dist: Vec<f64>,
    /// First predecessor found on a shortest path (None for sources and unreached nodes)
    pred: Vec<Option<usize>>,
    /// Every predecessor on some shortest path (only filled when `all_preds`)
    preds: Vec<Vec<usize>>,
}

/// Dijkstra from a set of sources (all at distance 0).
///
/// Stops early once `target` is settled. Nodes farther than `cutoff` are not reached.
fn dijkstra(
    g: &IndexedGraph,
    sources: &[usize],
    target: Option<usize>,
    cutoff: Option<f64>,
    all_preds: bool,
) -> Search {
    if g.unit {
        return level_search(g, sources, target, cutoff, all_preds);
    }
    let n = g.len();
    let mut dist = vec![f64::INFINITY; n];
    let mut pred: Vec<Option<usize>> = vec![None; n];
    let mut preds: Vec<Vec<usize>> = if all_preds {
        vec![Vec::new(); n]
    } else {
        Vec::new()
    };
    let mut done = vec![false; n];
    let mut heap = BinaryHeap::new();
    for &s in sources {
        if dist[s] != 0.0 {
            dist[s] = 0.0;
            heap.push(State { cost: 0.0, node: s });
        }
    }
    while let Some(State { cost, node }) = heap.pop() {
        if done[node] || cost > dist[node] {
            continue;
        }
        done[node] = true;
        if Some(node) == target {
            break;
        }
        for &(w, c) in &g.out[node] {
            let nc = cost + c;
            if let Some(cut) = cutoff {
                if nc > cut && !same_cost(nc, cut) {
                    continue;
                }
            }
            if done[w] {
                continue;
            }
            if nc < dist[w] && !same_cost(nc, dist[w]) {
                dist[w] = nc;
                pred[w] = Some(node);
                if all_preds {
                    preds[w].clear();
                    preds[w].push(node);
                }
                heap.push(State { cost: nc, node: w });
            } else if all_preds && same_cost(nc, dist[w]) && !preds[w].contains(&node) {
                preds[w].push(node);
            }
        }
    }
    Search { dist, pred, preds }
}

/// `dijkstra()` when every step costs 1: a breadth-first search that takes each level in node
/// order, which is the order Dijkstra settles them in, so the result is the same without a heap.
fn level_search(
    g: &IndexedGraph,
    sources: &[usize],
    target: Option<usize>,
    cutoff: Option<f64>,
    all_preds: bool,
) -> Search {
    let n = g.len();
    let mut dist = vec![f64::INFINITY; n];
    let mut pred: Vec<Option<usize>> = vec![None; n];
    let mut preds: Vec<Vec<usize>> = if all_preds {
        vec![Vec::new(); n]
    } else {
        Vec::new()
    };
    let mut level: Vec<usize> = Vec::new();
    for &s in sources {
        if dist[s] != 0.0 {
            dist[s] = 0.0;
            level.push(s);
        }
    }
    let mut depth = 0.0;
    while !level.is_empty() {
        level.sort_unstable();
        let nc = depth + 1.0;
        let beyond = cutoff.is_some_and(|cut| nc > cut && !same_cost(nc, cut));
        let mut next = Vec::new();
        for &node in &level {
            if Some(node) == target {
                return Search { dist, pred, preds };
            }
            if beyond {
                continue;
            }
            for &(w, _) in &g.out[node] {
                if dist[w].is_infinite() {
                    dist[w] = nc;
                    pred[w] = Some(node);
                    if all_preds {
                        preds[w].push(node);
                    }
                    next.push(w);
                } else if all_preds && dist[w] == nc && !preds[w].contains(&node) {
                    preds[w].push(node);
                }
            }
        }
        level = next;
        depth = nc;
    }
    Search { dist, pred, preds }
}

fn path_to(search: &Search, g: &IndexedGraph, t: usize) -> Vec<u64> {
    let mut path = vec![g.ids[t]];
    let mut cur = t;
    while let Some(p) = search.pred[cur] {
        path.push(g.ids[p]);
        cur = p;
    }
    path.reverse();
    path
}

fn resolve_sources(g: &IndexedGraph, sources: &[u64]) -> PyResult<Vec<usize>> {
    if sources.is_empty() {
        return Err(pyo3::exceptions::PyValueError::new_err(
            "At least one source node is required",
        ));
    }
    sources.iter().map(|&s| g.index_of(s)).collect()
}

/// Shortest-path distance from the nearest of `sources` to every reachable node, by node ID.
///
/// Nodes beyond `cutoff` (or unreachable) are omitted. Sources map to 0. Distances are floats
/// on a weighted graph and whole numbers of hops (ints) otherwise.
#[pyfunction]
#[pyo3(signature = (graph, sources, cutoff=None))]
pub fn multi_source_distances<'py>(
    py: Python<'py>,
    graph: &Graph,
    sources: Vec<u64>,
    cutoff: Option<f64>,
) -> PyResult<Bound<'py, PyDict>> {
    reject_negative_weights(graph, graph.is_weighted())?;
    if !graph.is_weighted() {
        let out = PyDict::new(py);
        for (id, d) in hop_distances(graph, &sources, cutoff)? {
            out.set_item(id, d)?;
        }
        return Ok(out);
    }
    let g = IndexedGraph::new(graph, graph.is_weighted());
    let src = resolve_sources(&g, &sources)?;
    let s = dijkstra(&g, &src, None, cutoff, false);
    let out = PyDict::new(py);
    for (i, &d) in s.dist.iter().enumerate() {
        if !d.is_finite() {
            continue;
        }
        if graph.is_weighted() {
            out.set_item(g.ids[i], d)?;
        } else {
            out.set_item(g.ids[i], d as u64)?;
        }
    }
    Ok(out)
}

/// Hop distances from the nearest of `sources` to every reachable node, as `(ID, hops)` in ID
/// order, found by a breadth-first search over the graph's own lists. Same results as
/// `level_search()`, without building the indexed view.
fn hop_distances(graph: &Graph, sources: &[u64], cutoff: Option<f64>) -> PyResult<Vec<(u64, u32)>> {
    if sources.is_empty() {
        return Err(pyo3::exceptions::PyValueError::new_err(
            "At least one source node is required",
        ));
    }
    let slots = NodeSlots::new(graph);
    let adjacency = graph.get_adjacency_list();
    let mut dist = vec![u32::MAX; slots.len];
    let mut queue: Vec<u64> = Vec::new();
    for &s in sources {
        if !graph.has_node_id(s) {
            return Err(pyo3::exceptions::PyKeyError::new_err(format!(
                "Node {} does not exist",
                s
            )));
        }
        if dist[slots.slot(s)] != 0 {
            dist[slots.slot(s)] = 0;
            queue.push(s);
        }
    }
    let beyond = |d: u32| {
        let d = d as f64;
        cutoff.is_some_and(|cut| d > cut && !same_cost(d, cut))
    };
    let mut head = 0;
    while head < queue.len() {
        let u = queue[head];
        head += 1;
        let next = dist[slots.slot(u)] + 1;
        // Nodes come off the queue in order of distance, so the rest are beyond it too
        if beyond(next) {
            break;
        }
        for &v in adjacency.get(&u).map_or(&[][..], Vec::as_slice) {
            let slot = slots.slot(v);
            if dist[slot] == u32::MAX {
                dist[slot] = next;
                queue.push(v);
            }
        }
    }
    queue.sort_unstable();
    Ok(queue
        .into_iter()
        .map(|id| (id, dist[slots.slot(id)]))
        .collect())
}

/// One shortest path from the nearest of `sources` to every reachable node.
///
/// Each path starts at the source it was reached from and ends at the key node.
#[pyfunction]
#[pyo3(signature = (graph, sources, cutoff=None))]
pub fn multi_source_paths(
    graph: &Graph,
    sources: Vec<u64>,
    cutoff: Option<f64>,
) -> PyResult<FxHashMap<u64, Vec<u64>>> {
    reject_negative_weights(graph, graph.is_weighted())?;
    let g = IndexedGraph::new(graph, graph.is_weighted());
    let src = resolve_sources(&g, &sources)?;
    let s = dijkstra(&g, &src, None, cutoff, false);
    Ok((0..g.len())
        .filter(|&i| s.dist[i].is_finite())
        .map(|i| (g.ids[i], path_to(&s, &g, i)))
        .collect())
}

type NodeLists = FxHashMap<u64, Vec<u64>>;

/// The steps a search between two nodes takes, by node ID. Where it can, the search reads the
/// graph's own lists, so it costs only what it visits rather than a pass over the whole graph.
enum PairSteps<'a> {
    /// Steps of one hop over the adjacency lists. `back` lists the nodes a step before each
    /// node: the adjacency lists again on an undirected graph, the edge index's predecessors
    /// on a directed one, or None on a directed graph whose edge index isn't built, in which
    /// case the search only goes forward.
    Hops {
        after: &'a NodeLists,
        back: Option<&'a NodeLists>,
    },
    /// Steps over the same lists, costed by the edge index's cheapest edge for each step
    Costs {
        after: &'a NodeLists,
        back: &'a NodeLists,
        cost: &'a FxHashMap<(u64, u64), f64>,
    },
    /// Steps over a view built for the search, when the edge index isn't there to cost them
    Built(IndexedGraph),
}

impl PairSteps<'_> {
    /// The steps between `source` and `target`, raising `KeyError` if either isn't a node
    fn new(graph: &Graph, use_weights: bool, source: u64, target: u64) -> PyResult<PairSteps<'_>> {
        for id in [source, target] {
            if !graph.has_node_id(id) {
                return Err(pyo3::exceptions::PyKeyError::new_err(format!(
                    "Node {} does not exist",
                    id
                )));
            }
        }
        let after = graph.adjacency();
        let index = graph.built_step_index();
        let back = if graph.is_directed() {
            index.map(|(_, predecessors)| predecessors)
        } else {
            Some(after)
        };
        Ok(match (use_weights, index, back) {
            (false, _, _) => PairSteps::Hops { after, back },
            (true, Some((cost, _)), Some(back)) => PairSteps::Costs { after, back, cost },
            _ => PairSteps::Built(IndexedGraph::new(graph, true)),
        })
    }

    fn goes_back(&self) -> bool {
        !matches!(self, PairSteps::Hops { back: None, .. })
    }

    /// Call `f(w, cost)` for each step from `v` (`forward`), or into `v` from `w`
    fn each(&self, forward: bool, v: u64, f: &mut impl FnMut(u64, f64)) {
        fn near(lists: &NodeLists, v: u64) -> &[u64] {
            lists.get(&v).map_or(&[][..], Vec::as_slice)
        }
        match self {
            PairSteps::Hops { after, back } => {
                let lists = if forward { Some(*after) } else { *back };
                for &w in lists.map_or(&[][..], |lists| near(lists, v)) {
                    f(w, 1.0);
                }
            }
            PairSteps::Costs { after, back, cost } => {
                let step = |a: u64, b: u64| cost.get(&(a, b)).copied().unwrap_or(1.0);
                if forward {
                    for &w in near(after, v) {
                        f(w, step(v, w));
                    }
                } else {
                    for &w in near(back, v) {
                        f(w, step(w, v));
                    }
                }
            }
            PairSteps::Built(_) => unreachable!("built views are searched by index"),
        }
    }

    /// Hops from `s` to `t`, or None if `t` can't be reached. Breadth-first searches go out
    /// from both ends, each round taking the smaller frontier one level further; the round in
    /// which they first meet holds the shortest connection. Without `back` lists only the
    /// search from `s` runs.
    fn hops(&self, s: u64, t: u64) -> Option<f64> {
        if s == t {
            return Some(0.0);
        }
        let both = self.goes_back();
        // each search's depth for the nodes it has reached
        let mut reached: [FxHashMap<u64, u64>; 2] = Default::default();
        reached[0].insert(s, 0);
        reached[1].insert(t, 0);
        let mut frontier = [vec![s], vec![t]];
        let mut depth = [0u64; 2];
        while !frontier[0].is_empty() && !frontier[1].is_empty() {
            let k = usize::from(both && frontier[1].len() < frontier[0].len());
            let [from_s, from_t] = &mut reached;
            let (mine, theirs) = if k == 0 {
                (from_s, &*from_t)
            } else {
                (from_t, &*from_s)
            };
            let d = depth[k] + 1;
            let mut best: Option<u64> = None;
            let mut next = Vec::new();
            for &v in &frontier[k] {
                self.each(k == 0, v, &mut |w, _| {
                    if let Some(&o) = theirs.get(&w) {
                        best = Some(best.map_or(d + o, |b| b.min(d + o)));
                    }
                    if let std::collections::hash_map::Entry::Vacant(e) = mine.entry(w) {
                        e.insert(d);
                        next.push(w);
                    }
                });
            }
            if let Some(b) = best {
                return Some(b as f64);
            }
            frontier[k] = next;
            depth[k] = d;
        }
        None
    }

    /// The lowest total cost from `s` to `t`, or None if `t` can't be reached, by Dijkstra
    /// searches from both ends (each step settling the nearer of the two next nodes) until the
    /// best connection found can't be beaten. The cost is summed along the path from `s`, as
    /// a search from `s` alone sums it.
    fn cost(&self, s: u64, t: u64) -> Option<f64> {
        if s == t {
            return Some(0.0);
        }
        if let PairSteps::Built(g) = self {
            let (s, t) = (g.idx[&s], g.idx[&t]);
            let (_, path) = meet_by_cost(g, s, t)?;
            return Some(path.iter().fold(0.0, |total, &(_, c)| total + c));
        }
        // each search's distance to the nodes it has reached, and the step it reached them by
        type Reached = FxHashMap<u64, (f64, Option<(u64, f64)>)>;
        let mut reached: [Reached; 2] = Default::default();
        let mut settled: [FxHashSet<u64>; 2] = Default::default();
        let mut heaps = [BinaryHeap::new(), BinaryHeap::new()];
        for (k, v) in [(0, s), (1, t)] {
            reached[k].insert(v, (0.0, None));
            heaps[k].push(State { cost: 0.0, node: v });
        }
        let mut best = f64::INFINITY;
        let mut meet: Option<u64> = None;
        loop {
            for k in 0..2 {
                while let Some(top) = heaps[k].peek() {
                    if settled[k].contains(&top.node) || top.cost > reached[k][&top.node].0 {
                        heaps[k].pop();
                    } else {
                        break;
                    }
                }
            }
            let (Some(tf), Some(tb)) = (heaps[0].peek(), heaps[1].peek()) else {
                break;
            };
            if tf.cost + tb.cost >= best {
                break;
            }
            let k = usize::from(tb.cost < tf.cost);
            let State { cost, node: v } = heaps[k].pop().unwrap();
            settled[k].insert(v);
            let [from_s, from_t] = &mut reached;
            let (mine, theirs) = if k == 0 {
                (from_s, &*from_t)
            } else {
                (from_t, &*from_s)
            };
            let heap = &mut heaps[k];
            self.each(k == 0, v, &mut |w, c| {
                let nd = cost + c;
                let here = mine.get(&w).map_or(f64::INFINITY, |r| r.0);
                let here = if nd < here && !same_cost(nd, here) {
                    mine.insert(w, (nd, Some((v, c))));
                    heap.push(State { cost: nd, node: w });
                    nd
                } else {
                    here
                };
                if let Some(&(other, _)) = theirs.get(&w) {
                    if here + other < best {
                        best = here + other;
                        meet = Some(w);
                    }
                }
            });
        }
        let mid = meet?;
        let mut costs = Vec::new();
        let mut cur = mid;
        while let Some((p, c)) = reached[0][&cur].1 {
            costs.push(c);
            cur = p;
        }
        costs.reverse();
        cur = mid;
        while let Some((n, c)) = reached[1][&cur].1 {
            costs.push(c);
            cur = n;
        }
        Some(costs.into_iter().fold(0.0, |total, c| total + c))
    }
}

/// Shortest-path distance from `source` to `target`, or None if there is no path.
///
/// `weighted` overrides the graph's own setting.
#[pyfunction]
#[pyo3(signature = (graph, source, target, weighted=None))]
pub fn shortest_path_length(
    graph: &Graph,
    source: u64,
    target: u64,
    weighted: Option<bool>,
) -> PyResult<Option<f64>> {
    let use_weights = weighted.unwrap_or(graph.is_weighted());
    reject_negative_weights(graph, use_weights)?;
    let steps = PairSteps::new(graph, use_weights, source, target)?;
    Ok(match steps {
        PairSteps::Hops { .. } => steps.hops(source, target),
        _ => steps.cost(source, target),
    })
}

/// Whether `target` can be reached from `source` (following edge directions).
#[pyfunction]
pub fn has_path(graph: &Graph, source: u64, target: u64) -> PyResult<bool> {
    let steps = PairSteps::new(graph, false, source, target)?;
    Ok(steps.hops(source, target).is_some())
}

/// Every shortest path from `source` to `target`, in lexicographic order of node IDs.
///
/// Returns an empty list if there is no path. `max_paths` caps the enumeration (the number of
/// shortest paths can grow exponentially, e.g. on grids).
#[pyfunction]
#[pyo3(signature = (graph, source, target, max_paths=None))]
pub fn all_shortest_paths(
    graph: &Graph,
    source: u64,
    target: u64,
    max_paths: Option<usize>,
) -> PyResult<Vec<Vec<u64>>> {
    reject_negative_weights(graph, graph.is_weighted())?;
    let g = IndexedGraph::new(graph, graph.is_weighted());
    let s = g.index_of(source)?;
    let t = g.index_of(target)?;
    let mut res = dijkstra(&g, &[s], Some(t), None, true);
    if !res.dist[t].is_finite() {
        return Ok(Vec::new());
    }
    for p in res.preds.iter_mut() {
        p.sort_unstable();
    }
    // Walk the predecessor DAG backward from target with an explicit stack
    let limit = max_paths.unwrap_or(usize::MAX);
    let mut out: Vec<Vec<u64>> = Vec::new();
    let mut stack: Vec<(usize, usize)> = vec![(t, 0)]; // (node, next predecessor to try)
    while let Some(&mut (node, ref mut k)) = stack.last_mut() {
        if node == s {
            let mut path: Vec<u64> = stack.iter().rev().map(|&(v, _)| g.ids[v]).collect();
            path.shrink_to_fit();
            out.push(path);
            stack.pop();
            if out.len() >= limit {
                break;
            }
            continue;
        }
        if *k < res.preds[node].len() {
            let p = res.preds[node][*k];
            *k += 1;
            stack.push((p, 0));
        } else {
            stack.pop();
        }
    }
    out.sort();
    Ok(out)
}

/// Bidirectional Dijkstra: search forward from `source` and backward from `target` at the same
/// time, stopping once the two frontiers prove no shorter connection exists. Returns
/// `(length, path)`, or None if `target` is unreachable. Uses weights on weighted graphs and
/// hop counts otherwise, like `shortest_path()`.
#[pyfunction]
pub fn bidirectional_dijkstra(
    graph: &Graph,
    source: u64,
    target: u64,
) -> PyResult<Option<(f64, Vec<u64>)>> {
    reject_negative_weights(graph, graph.is_weighted())?;
    let g = IndexedGraph::new(graph, graph.is_weighted());
    let s = g.index_of(source)?;
    let t = g.index_of(target)?;
    if s == t {
        return Ok(Some((0.0, vec![source])));
    }
    Ok(meet_by_cost(&g, s, t)
        .map(|(best, path)| (best, path.iter().map(|&(v, _)| g.ids[v]).collect())))
}

/// Dijkstra searches over `g` from `s` forward and from `t` backward (`s != t`), each step
/// settling the nearer of the two next nodes, until the best connection found can't be beaten.
/// Returns that connection's length and its path, each node with the cost of the step into it
/// (0 for `s`), or None if `t` can't be reached.
fn meet_by_cost(g: &IndexedGraph, s: usize, t: usize) -> Option<(f64, Vec<(usize, f64)>)> {
    let n = g.len();
    // index 0 = forward (from source along out-edges), 1 = backward (from target along in-edges)
    let mut dist = [vec![f64::INFINITY; n], vec![f64::INFINITY; n]];
    // the node each was reached from and the cost of that step
    let mut pred: [Vec<Option<(usize, f64)>>; 2] = [vec![None; n], vec![None; n]];
    let mut done = [vec![false; n], vec![false; n]];
    let mut heaps = [BinaryHeap::new(), BinaryHeap::new()];
    dist[0][s] = 0.0;
    dist[1][t] = 0.0;
    heaps[0].push(State { cost: 0.0, node: s });
    heaps[1].push(State { cost: 0.0, node: t });
    let mut best = f64::INFINITY;
    let mut meet: Option<usize> = None;

    loop {
        // Drop stale entries so each heap's top is a real tentative distance
        for k in 0..2 {
            while let Some(top) = heaps[k].peek() {
                if done[k][top.node] || top.cost > dist[k][top.node] {
                    heaps[k].pop();
                } else {
                    break;
                }
            }
        }
        let top = [
            heaps[0].peek().map(|x| x.cost),
            heaps[1].peek().map(|x| x.cost),
        ];
        let (Some(tf), Some(tb)) = (top[0], top[1]) else {
            break;
        };
        if tf + tb >= best {
            break;
        }
        let k = if tf <= tb { 0 } else { 1 };
        let State { cost, node: v } = heaps[k].pop().unwrap();
        done[k][v] = true;
        let edges = if k == 0 { &g.out[v] } else { &g.inn[v] };
        for &(w, c) in edges {
            let nd = cost + c;
            if nd < dist[k][w] && !same_cost(nd, dist[k][w]) {
                dist[k][w] = nd;
                pred[k][w] = Some((v, c));
                heaps[k].push(State { cost: nd, node: w });
            }
            let other = dist[1 - k][w];
            if other.is_finite() && dist[k][w] + other < best {
                best = dist[k][w] + other;
                meet = Some(w);
            }
        }
    }

    let mid = meet?;
    let mut path = Vec::new();
    let mut cur = mid;
    while let Some((p, c)) = pred[0][cur] {
        path.push((cur, c));
        cur = p;
    }
    path.push((s, 0.0));
    path.reverse();
    cur = mid;
    while let Some((p, c)) = pred[1][cur] {
        path.push((p, c));
        cur = p;
    }
    Some((best, path))
}
