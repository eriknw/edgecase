//! Basic structural queries: biconnected components, local bridges, isolated nodes,
//! barycenters, and the node set of an ego graph.

use crate::algorithms::csr::{reach_from_all, Csr, Positions};
use crate::algorithms::path_queries::IndexedGraph;
use crate::graph::Graph;
use pyo3::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};
use std::collections::BinaryHeap;

fn require_undirected(graph: &Graph, what: &str) -> PyResult<()> {
    if graph.is_directed() {
        return Err(pyo3::exceptions::PyValueError::new_err(format!(
            "{} requires an undirected graph",
            what
        )));
    }
    Ok(())
}

/// Sorted node IDs and an undirected edge-labelled adjacency `adj[i] = [(j, edge_id)]`,
/// without self-loops.
fn edge_adjacency(graph: &Graph) -> (Vec<u64>, FxHashMap<u64, usize>, Vec<Vec<(usize, u64)>>) {
    let mut ids = graph.get_node_ids();
    ids.sort_unstable();
    let idx: FxHashMap<u64, usize> = ids.iter().enumerate().map(|(i, &id)| (id, i)).collect();
    let mut adj: Vec<Vec<(usize, u64)>> = vec![Vec::new(); ids.len()];
    for e in graph.get_edges_internal() {
        if e.source == e.target {
            continue;
        }
        let (Some(&s), Some(&t)) = (idx.get(&e.source), idx.get(&e.target)) else {
            continue;
        };
        adj[s].push((t, e.id));
        adj[t].push((s, e.id));
    }
    (ids, idx, adj)
}

/// Biconnected components (Hopcroft-Tarjan, iterative, on edges).
///
/// Each component is `(node_ids, edge_ids)`, both sorted. A bridge forms a two-node component;
/// isolated nodes and self-loops belong to no component; parallel edges stay together.
/// Components are ordered by their smallest node ID.
#[pyfunction]
pub fn biconnected_components(graph: &Graph) -> PyResult<Vec<(Vec<u64>, Vec<u64>)>> {
    require_undirected(graph, "biconnected_components()")?;
    let (ids, positions) = Positions::of_nodes(graph);
    let n = ids.len();
    let edges = graph.get_edges_internal();
    // The ends of each edge (by position in `edges`) other than a self-loop, and the
    // edge-labelled adjacency `(neighbor, edge)` of each node in `targets[offsets[i]..]`
    let ends: Vec<(u32, u32)> = edges
        .iter()
        .map(|e| (positions.get(e.source), positions.get(e.target)))
        .collect();
    let mut offsets = vec![0usize; n + 1];
    for &(s, t) in &ends {
        if s != t {
            offsets[s as usize + 1] += 1;
            offsets[t as usize + 1] += 1;
        }
    }
    for i in 0..n {
        offsets[i + 1] += offsets[i];
    }
    let mut fill = offsets.clone();
    let mut targets = vec![(0u32, 0u32); offsets[n]];
    for (k, &(s, t)) in ends.iter().enumerate() {
        if s != t {
            targets[fill[s as usize]] = (t, k as u32);
            fill[s as usize] += 1;
            targets[fill[t as usize]] = (s, k as u32);
            fill[t as usize] += 1;
        }
    }

    const NONE: u32 = u32::MAX;
    let mut disc = vec![usize::MAX; n];
    let mut low = vec![0usize; n];
    let mut timer = 0usize;
    let mut edge_stack: Vec<u32> = Vec::new();
    // `member[v] == c` once node v is in the c-th component
    let mut member = vec![usize::MAX; n];
    let mut out: Vec<(Vec<u64>, Vec<u64>)> = Vec::new();

    for root in 0..n {
        if disc[root] != usize::MAX || offsets[root] == offsets[root + 1] {
            continue;
        }
        disc[root] = timer;
        low[root] = timer;
        timer += 1;
        // (node, edge used to reach it, next position in `targets`)
        let mut frames: Vec<(usize, u32, usize)> = vec![(root, NONE, offsets[root])];
        while let Some(&mut (v, pe, ref mut i)) = frames.last_mut() {
            if *i < offsets[v + 1] {
                let (w, k) = targets[*i];
                let w = w as usize;
                *i += 1;
                if k == pe {
                    continue;
                }
                if disc[w] == usize::MAX {
                    edge_stack.push(k);
                    disc[w] = timer;
                    low[w] = timer;
                    timer += 1;
                    frames.push((w, k, offsets[w]));
                } else if disc[w] < disc[v] {
                    // back edge (or a parallel edge to the parent), recorded once
                    edge_stack.push(k);
                    low[v] = low[v].min(disc[w]);
                }
            } else {
                frames.pop();
                if let Some(&(u, _, _)) = frames.last() {
                    low[u] = low[u].min(low[v]);
                    if low[v] >= disc[u] {
                        // u separates v's subtree: everything since the tree edge u-v
                        let c = out.len();
                        let mut edge_ids = Vec::new();
                        let mut node_ids = Vec::new();
                        while let Some(k) = edge_stack.pop() {
                            let (a, b) = ends[k as usize];
                            for x in [a as usize, b as usize] {
                                if member[x] != c {
                                    member[x] = c;
                                    node_ids.push(ids[x]);
                                }
                            }
                            edge_ids.push(edges[k as usize].id);
                            if k == pe {
                                break;
                            }
                        }
                        node_ids.sort_unstable();
                        edge_ids.sort_unstable();
                        out.push((node_ids, edge_ids));
                    }
                }
            }
        }
    }
    out.sort_by(|a, b| a.0[0].cmp(&b.0[0]).then_with(|| a.0.cmp(&b.0)));
    Ok(out)
}

/// Local bridges: edges whose endpoints share no neighbor (so the edge is not in any triangle).
///
/// Returns `(edge_id, span)` sorted by edge ID, where span is the shortest-path distance between
/// the endpoints once that edge is removed (hops, or total weight when `weighted`), or infinity
/// if the edge is a bridge. Self-loops are never local bridges. With `with_span=false` the
/// spans aren't computed and each is reported as NaN.
#[pyfunction]
#[pyo3(signature = (graph, weighted=false, with_span=true))]
pub fn local_bridges(graph: &Graph, weighted: bool, with_span: bool) -> PyResult<Vec<(u64, f64)>> {
    require_undirected(graph, "local_bridges()")?;
    let (ids, idx, adj) = edge_adjacency(graph);
    let n = ids.len();
    let weight: FxHashMap<u64, f64> = graph
        .get_edges_internal()
        .iter()
        .map(|e| {
            (
                e.id,
                if weighted {
                    e.weight.unwrap_or(1.0)
                } else {
                    1.0
                },
            )
        })
        .collect();
    if weighted && weight.values().any(|&w| w < 0.0) {
        return Err(pyo3::exceptions::PyValueError::new_err(
            "local_bridges() spans require non-negative edge weights",
        ));
    }
    let nbrs: Vec<FxHashSet<usize>> = adj
        .iter()
        .enumerate()
        .map(|(v, a)| a.iter().map(|&(w, _)| w).filter(|&w| w != v).collect())
        .collect();
    let mut out = Vec::new();
    let mut edges: Vec<_> = graph
        .get_edges_internal()
        .iter()
        .filter(|e| e.source != e.target)
        .map(|e| (e.id, idx[&e.source], idx[&e.target]))
        .collect();
    edges.sort_unstable_by_key(|e| e.0);
    // A bridge's span is infinite without searching for it (that search would cover the whole
    // component), so they're found once up front
    let bridges: FxHashSet<u64> = if with_span {
        crate::algorithms::bridges::find_bridges_undirected(graph)?
            .into_iter()
            .collect()
    } else {
        FxHashSet::default()
    };
    let mut search = SpanSearch::new(n);
    for (eid, u, v) in edges {
        let (small, big) = if nbrs[u].len() <= nbrs[v].len() {
            (u, v)
        } else {
            (v, u)
        };
        if nbrs[small].iter().any(|w| nbrs[big].contains(w)) {
            continue;
        }
        if !with_span {
            out.push((eid, f64::NAN));
            continue;
        }
        if bridges.contains(&eid) {
            out.push((eid, f64::INFINITY));
            continue;
        }
        // Distance u -> v avoiding this one edge
        let span = if weighted {
            search.weighted(&adj, &weight, u, v, eid)
        } else {
            search.hops(&adj, u, v, eid)
        };
        out.push((eid, span));
    }
    Ok(out)
}

/// Searches between the two ends of an edge with that edge left out, from both ends at once so
/// that each covers only about the square root of what a search from one end would. The
/// buffers are shared by every search and marked with the search's number, so a short search
/// stays cheap.
struct SpanSearch {
    run: Vec<u32>,
    dist: [Vec<f64>; 2],
    // For the weighted search, the node each node was reached from and the edge's weight
    pred: [Vec<(usize, f64)>; 2],
    current: u32,
}

impl SpanSearch {
    fn new(n: usize) -> Self {
        SpanSearch {
            run: vec![0; n],
            dist: [vec![0.0; n], vec![0.0; n]],
            pred: [vec![(0, 0.0); n], vec![(0, 0.0); n]],
            current: 0,
        }
    }

    /// Start a search; afterwards `dist(side, x)` is infinite for every node
    fn start(&mut self) {
        self.current += 1;
    }

    fn dist(&self, side: usize, x: usize) -> f64 {
        if self.run[x] == self.current {
            self.dist[side][x]
        } else {
            f64::INFINITY
        }
    }

    fn set(&mut self, side: usize, x: usize, d: f64) {
        if self.run[x] != self.current {
            self.run[x] = self.current;
            self.dist[0][x] = f64::INFINITY;
            self.dist[1][x] = f64::INFINITY;
        }
        self.dist[side][x] = d;
    }

    /// Hops from u to v. Each round takes the smaller frontier one full level further, and the
    /// first edge to reach a node the other search has reached closes a shortest path: had a
    /// shorter one existed, the searches would have met in an earlier round.
    fn hops(&mut self, adj: &[Vec<(usize, u64)>], u: usize, v: usize, eid: u64) -> f64 {
        self.start();
        self.set(0, u, 0.0);
        self.set(1, v, 0.0);
        let mut frontier = [vec![u], vec![v]];
        let mut depth = [0.0, 0.0];
        let mut next = Vec::new();
        while !frontier[0].is_empty() && !frontier[1].is_empty() {
            let side = usize::from(frontier[1].len() < frontier[0].len());
            for &x in &frontier[side] {
                for &(y, e) in &adj[x] {
                    if e == eid {
                        continue;
                    }
                    let other = self.dist(1 - side, y);
                    if other.is_finite() {
                        return depth[0] + depth[1] + 1.0;
                    }
                    if self.dist(side, y).is_infinite() {
                        self.set(side, y, depth[side] + 1.0);
                        next.push(y);
                    }
                }
            }
            std::mem::swap(&mut frontier[side], &mut next);
            next.clear();
            depth[side] += 1.0;
        }
        f64::INFINITY
    }

    /// Total weight from u to v by Dijkstra from both ends. Every edge that reaches a node the
    /// other search has reached offers a path; the search stops once the two nearest unsettled
    /// distances add up to no less than the best path offered. That path's weights are then
    /// added up from u to v, to round as a search from u alone would.
    fn weighted(
        &mut self,
        adj: &[Vec<(usize, u64)>],
        weight: &FxHashMap<u64, f64>,
        u: usize,
        v: usize,
        eid: u64,
    ) -> f64 {
        use std::cmp::Reverse;
        self.start();
        self.set(0, u, 0.0);
        self.set(1, v, 0.0);
        let mut heaps = [
            BinaryHeap::from([(Reverse(OrdF64(0.0)), u)]),
            BinaryHeap::from([(Reverse(OrdF64(0.0)), v)]),
        ];
        let (mut best, mut meet) = (f64::INFINITY, u);
        loop {
            let top = |h: &BinaryHeap<(Reverse<OrdF64>, usize)>| {
                h.peek().map_or(f64::INFINITY, |(Reverse(OrdF64(d)), _)| *d)
            };
            let (forward, backward) = (top(&heaps[0]), top(&heaps[1]));
            if forward + backward >= best {
                break;
            }
            let side = usize::from(backward < forward);
            let (Reverse(OrdF64(d)), x) = heaps[side].pop().unwrap();
            if d > self.dist(side, x) {
                continue;
            }
            for &(y, e) in &adj[x] {
                if e == eid {
                    continue;
                }
                let w = weight[&e];
                let nd = d + w;
                if nd < self.dist(side, y) {
                    self.set(side, y, nd);
                    self.pred[side][y] = (x, w);
                    heaps[side].push((Reverse(OrdF64(nd)), y));
                    let through = nd + self.dist(1 - side, y);
                    if through < best {
                        (best, meet) = (through, y);
                    }
                }
            }
        }
        if best.is_infinite() {
            return best;
        }
        let mut first_half = Vec::new();
        let mut x = meet;
        while x != u {
            let (p, w) = self.pred[0][x];
            first_half.push(w);
            x = p;
        }
        let mut total = first_half.iter().rev().fold(0.0, |t, &w| t + w);
        let mut x = meet;
        while x != v {
            let (p, w) = self.pred[1][x];
            total += w;
            x = p;
        }
        total
    }
}

#[derive(PartialEq, PartialOrd, Clone, Copy)]
struct OrdF64(f64);
impl Eq for OrdF64 {}
#[allow(clippy::derive_ord_xor_partial_ord)]
impl Ord for OrdF64 {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.0
            .partial_cmp(&other.0)
            .unwrap_or(std::cmp::Ordering::Equal)
    }
}

/// Nodes with no incident edges (in either direction), sorted. A self-loop makes a node
/// non-isolated.
#[pyfunction]
pub fn isolates(graph: &Graph) -> Vec<u64> {
    let touched: FxHashSet<u64> = graph
        .get_edges_internal()
        .iter()
        .flat_map(|e| [e.source, e.target])
        .collect();
    let mut out: Vec<u64> = graph
        .get_node_ids()
        .into_iter()
        .filter(|id| !touched.contains(id))
        .collect();
    out.sort_unstable();
    out
}

/// Barycenter: the nodes minimizing the total shortest-path distance to all other nodes.
///
/// Returns `(node_ids, min_total)`. Distances follow edge direction and use weights when
/// `weighted`. Raises `ValueError` unless every node can reach every other node.
#[pyfunction]
#[pyo3(signature = (graph, weighted=false))]
pub fn barycenter(graph: &Graph, weighted: bool) -> PyResult<(Vec<u64>, f64)> {
    use rayon::prelude::*;
    let disconnected = || {
        let what = if graph.is_directed() {
            "strongly connected"
        } else {
            "connected"
        };
        pyo3::exceptions::PyValueError::new_err(format!(
            "The barycenter is only defined for a {} graph",
            what
        ))
    };
    if !weighted {
        // Hop distances: a breadth-first search from every node
        let csr = Csr::successors(graph);
        let n = csr.len();
        if n == 0 {
            return Ok((Vec::new(), 0.0));
        }
        let reach = reach_from_all(&csr);
        if reach.iter().any(|r| r.reached < n) {
            return Err(disconnected());
        }
        let best = reach.iter().map(|r| r.total).min().unwrap();
        let nodes = (0..n)
            .filter(|&i| reach[i].total == best)
            .map(|i| csr.ids[i])
            .collect();
        return Ok((nodes, best as f64));
    }
    let g = IndexedGraph::new(graph, weighted);
    let n = g.len();
    if n == 0 {
        return Ok((Vec::new(), 0.0));
    }
    if graph
        .get_edges_internal()
        .iter()
        .any(|e| e.weight.is_some_and(|w| w < 0.0))
    {
        return Err(pyo3::exceptions::PyValueError::new_err(
            "Barycenter requires non-negative edge weights",
        ));
    }
    let totals: Vec<Option<f64>> = (0..n)
        .into_par_iter()
        .map(|s| {
            let mut dist = vec![f64::INFINITY; n];
            dist[s] = 0.0;
            let mut heap = BinaryHeap::new();
            heap.push((std::cmp::Reverse(OrdF64(0.0)), s));
            let mut reached = 0usize;
            let mut total = 0.0;
            while let Some((std::cmp::Reverse(OrdF64(d)), x)) = heap.pop() {
                if d > dist[x] {
                    continue;
                }
                reached += 1;
                total += d;
                for &(y, c) in &g.out[x] {
                    let nd = d + c;
                    if nd < dist[y] {
                        dist[y] = nd;
                        heap.push((std::cmp::Reverse(OrdF64(nd)), y));
                    }
                }
            }
            (reached == n).then_some(total)
        })
        .collect();
    if totals.iter().any(|t| t.is_none()) {
        return Err(disconnected());
    }
    let totals: Vec<f64> = totals.into_iter().map(|t| t.unwrap()).collect();
    let best = totals.iter().copied().fold(f64::INFINITY, f64::min);
    let tol = 1e-12 * best.abs().max(1.0);
    let nodes = (0..n)
        .filter(|&i| (totals[i] - best).abs() <= tol)
        .map(|i| g.ids[i])
        .collect();
    Ok((nodes, best))
}

/// Nodes within `radius` of `center` (inclusive), sorted, with their distances.
///
/// `mode` is "out" (follow edges), "in" (follow edges backward) or "all" (ignore direction);
/// it only matters on directed graphs. Distances are hops, or total weight when `weighted`.
#[pyfunction]
#[pyo3(signature = (graph, center, radius, mode="out", weighted=false))]
pub fn nodes_within(
    graph: &Graph,
    center: u64,
    radius: f64,
    mode: &str,
    weighted: bool,
) -> PyResult<Vec<(u64, f64)>> {
    let (use_out, use_in) = match mode {
        "out" => (true, false),
        "in" => (false, true),
        "all" | "total" => (true, true),
        _ => {
            return Err(pyo3::exceptions::PyValueError::new_err(format!(
                "Invalid mode '{}'. Must be 'out', 'in', or 'all'",
                mode
            )))
        }
    };
    if weighted
        && graph
            .get_edges_internal()
            .iter()
            .any(|e| e.weight.is_some_and(|w| w < 0.0))
    {
        return Err(pyo3::exceptions::PyValueError::new_err(
            "Distances require non-negative edge weights",
        ));
    }
    let g = IndexedGraph::new(graph, weighted);
    let s = g.index_of(center)?;
    let n = g.len();
    let mut dist = vec![f64::INFINITY; n];
    dist[s] = 0.0;
    let mut heap = BinaryHeap::new();
    heap.push((std::cmp::Reverse(OrdF64(0.0)), s));
    let tol = 1e-12 * radius.abs().max(1.0);
    while let Some((std::cmp::Reverse(OrdF64(d)), x)) = heap.pop() {
        if d > dist[x] {
            continue;
        }
        let lists = [
            if use_out { Some(&g.out[x]) } else { None },
            if use_in { Some(&g.inn[x]) } else { None },
        ];
        for list in lists.into_iter().flatten() {
            for &(y, c) in list {
                let nd = d + c;
                if nd <= radius + tol && nd < dist[y] {
                    dist[y] = nd;
                    heap.push((std::cmp::Reverse(OrdF64(nd)), y));
                }
            }
        }
    }
    Ok((0..n)
        .filter(|&i| dist[i].is_finite())
        .map(|i| (g.ids[i], dist[i]))
        .collect())
}
