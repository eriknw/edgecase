//! Exact (sub)graph isomorphism by VF2-style backtracking, and SimRank similarity.
//!
//! The matcher maps the nodes of a pattern graph into a target graph in one of three modes:
//! `"iso"` (bijection preserving adjacency both ways), `"induced"` (injective, pattern edges
//! and non-edges both preserved: an induced subgraph isomorphism) and `"mono"` (injective,
//! pattern edges preserved: a monomorphism). Parallel edges and self-loops are respected: an
//! edge "label" between an ordered pair is the sorted list of its edge colors, one entry per
//! parallel edge, which must be equal (iso, induced) or contained (mono). Node and edge colors
//! are integers computed by the caller from attributes (all zero to ignore attributes).
//!
//! Symmetry breaking follows ISMAGS (Houbraken et al., 2014) and Grochow and Kellis (2007): the
//! pattern's automorphism group is described by its cosets (for each node, the nodes it can be
//! swapped with while every smaller node stays fixed), and requiring each node to map below the
//! rest of its coset keeps exactly one mapping per class of symmetric equivalents. The same
//! constraints drive the ISMAGS largest common induced subgraph search.

use crate::graph::Graph;
use pyo3::prelude::*;
use rustc_hash::FxHashMap;
use std::cmp::Reverse;
use std::collections::BTreeSet;

fn value_err<T>(msg: impl Into<String>) -> PyResult<T> {
    Err(pyo3::exceptions::PyValueError::new_err(msg.into()))
}

type Label = Vec<i64>;

#[derive(Clone)]
struct Side {
    ids: Vec<u64>,
    color: Vec<i64>,
    out: Vec<FxHashMap<usize, Label>>,
    inn: Vec<FxHashMap<usize, Label>>,
    deg_out: Vec<usize>,
    deg_in: Vec<usize>,
    /// undirected neighbors in either direction (for ordering and candidate generation)
    any: Vec<Vec<usize>>,
    edges: usize,
    directed: bool,
}

impl Side {
    fn new(
        graph: &Graph,
        node_colors: &FxHashMap<u64, i64>,
        edge_colors: &FxHashMap<u64, i64>,
    ) -> Self {
        let mut ids = graph.get_node_ids();
        ids.sort_unstable();
        let idx: FxHashMap<u64, usize> = ids.iter().enumerate().map(|(i, &id)| (id, i)).collect();
        let n = ids.len();
        let directed = graph.is_directed();
        let mut out: Vec<FxHashMap<usize, Label>> = vec![FxHashMap::default(); n];
        let mut inn: Vec<FxHashMap<usize, Label>> = vec![FxHashMap::default(); n];
        for e in graph.get_edges_internal() {
            let (a, b) = (idx[&e.source], idx[&e.target]);
            let c = edge_colors.get(&e.id).copied().unwrap_or(0);
            out[a].entry(b).or_default().push(c);
            if directed {
                inn[b].entry(a).or_default().push(c);
            } else if a != b {
                out[b].entry(a).or_default().push(c);
            }
        }
        for map in out.iter_mut().chain(inn.iter_mut()) {
            for label in map.values_mut() {
                label.sort_unstable();
            }
        }
        let deg_out = out
            .iter()
            .map(|m| m.values().map(|l| l.len()).sum())
            .collect();
        let deg_in = if directed {
            inn.iter()
                .map(|m| m.values().map(|l| l.len()).sum())
                .collect()
        } else {
            vec![0; n]
        };
        let any = (0..n)
            .map(|u| {
                let mut v: Vec<usize> = out[u]
                    .keys()
                    .chain(inn[u].keys())
                    .copied()
                    .filter(|&w| w != u)
                    .collect();
                v.sort_unstable();
                v.dedup();
                v
            })
            .collect();
        let color = ids
            .iter()
            .map(|id| node_colors.get(id).copied().unwrap_or(0))
            .collect();
        let edges = graph.num_edges();
        Side {
            ids,
            color,
            out,
            inn,
            deg_out,
            deg_in,
            any,
            edges,
            directed,
        }
    }

    /// The subgraph induced by `keep` (sorted node indices), reindexed in that order.
    fn induced(&self, keep: &[usize]) -> Side {
        let mut new = vec![NONE; self.ids.len()];
        for (i, &u) in keep.iter().enumerate() {
            new[u] = i;
        }
        let restrict = |maps: &[FxHashMap<usize, Label>]| -> Vec<FxHashMap<usize, Label>> {
            keep.iter()
                .map(|&u| {
                    maps[u]
                        .iter()
                        .filter(|(&w, _)| new[w] != NONE)
                        .map(|(&w, l)| (new[w], l.clone()))
                        .collect()
                })
                .collect()
        };
        let out = restrict(&self.out);
        let inn = restrict(&self.inn);
        let deg_out: Vec<usize> = out
            .iter()
            .map(|m| m.values().map(|l| l.len()).sum())
            .collect();
        let deg_in: Vec<usize> = inn
            .iter()
            .map(|m| m.values().map(|l| l.len()).sum())
            .collect();
        let any = keep
            .iter()
            .map(|&u| {
                self.any[u]
                    .iter()
                    .filter(|&&w| new[w] != NONE)
                    .map(|&w| new[w])
                    .collect()
            })
            .collect();
        // Each edge is counted once: at its source, or (undirected) at its smaller end
        let directed = self.directed;
        let edges = (0..keep.len())
            .map(|a| {
                out[a]
                    .iter()
                    .filter(|(&b, _)| directed || b >= a)
                    .map(|(_, l)| l.len())
                    .sum::<usize>()
            })
            .sum();
        Side {
            ids: keep.iter().map(|&u| self.ids[u]).collect(),
            color: keep.iter().map(|&u| self.color[u]).collect(),
            out,
            inn,
            deg_out,
            deg_in,
            any,
            edges,
            directed,
        }
    }
}

/// Multiset inclusion of sorted lists.
fn contains(big: &[i64], small: &[i64]) -> bool {
    let mut i = 0;
    for &x in small {
        while i < big.len() && big[i] < x {
            i += 1;
        }
        if i == big.len() || big[i] != x {
            return false;
        }
        i += 1;
    }
    true
}

/// 1-dimensional Weisfeiler-Leman color refinement run jointly on both sides, so that equal
/// colors mean equal refined classes across the two graphs.
fn refine(p: &Side, t: &Side, directed: bool) -> (Vec<i64>, Vec<i64>) {
    // Each node's arcs as (direction, other end, label number), equal labels numbered alike
    fn arcs<'a>(
        side: &'a Side,
        directed: bool,
        numbers: &mut FxHashMap<&'a Label, i64>,
    ) -> Vec<Vec<(i64, usize, i64)>> {
        (0..side.ids.len())
            .map(|u| {
                let maps = [&side.out[u], &side.inn[u]];
                let maps = &maps[..if directed { 2 } else { 1 }];
                let mut arcs = Vec::with_capacity(maps.iter().map(|m| m.len()).sum());
                for (dir, map) in maps.iter().enumerate() {
                    for (&w, l) in map.iter() {
                        let next = numbers.len() as i64;
                        arcs.push((dir as i64, w, *numbers.entry(l).or_insert(next)));
                    }
                }
                arcs
            })
            .collect()
    }
    let mut numbers = FxHashMap::default();
    let arcs_p = arcs(p, directed, &mut numbers);
    let arcs_t = arcs(t, directed, &mut numbers);
    let mut cp = p.color.clone();
    let mut ct = t.color.clone();
    let classes = |a: &[i64], b: &[i64]| {
        let mut all: Vec<i64> = a.iter().chain(b.iter()).copied().collect();
        all.sort_unstable();
        all.dedup();
        all.len()
    };
    let mut count = classes(&cp, &ct);
    // A node's signature: its color, then its arcs' (direction, end color, label) sorted
    let mut parts: Vec<(i64, i64, i64)> = Vec::new();
    let mut key: Vec<i64> = Vec::new();
    loop {
        // Colors numbered by first appearance, pattern nodes first
        let mut table: FxHashMap<Vec<i64>, i64> = FxHashMap::default();
        let mut sig = |arcs: &[Vec<(i64, usize, i64)>], col: &[i64]| -> Vec<i64> {
            arcs.iter()
                .enumerate()
                .map(|(u, arcs)| {
                    parts.clear();
                    parts.extend(arcs.iter().map(|&(dir, w, l)| (dir, col[w], l)));
                    parts.sort_unstable();
                    key.clear();
                    key.push(col[u]);
                    key.extend(parts.iter().flat_map(|&(dir, c, l)| [dir, c, l]));
                    if let Some(&color) = table.get(key.as_slice()) {
                        return color;
                    }
                    let next = table.len() as i64;
                    table.insert(key.clone(), next);
                    next
                })
                .collect()
        };
        let np = sig(&arcs_p, &cp);
        let nt = sig(&arcs_t, &ct);
        let new_count = classes(&np, &nt);
        cp = np;
        ct = nt;
        if new_count == count {
            break;
        }
        count = new_count;
    }
    (cp, ct)
}

struct Matcher<'a> {
    p: &'a Side,
    t: &'a Side,
    mode: u8, // 0 iso, 1 induced, 2 mono
    directed: bool,
    pc: Vec<i64>,
    tc: Vec<i64>,
    order: Vec<usize>,
    map: Vec<usize>,
    inv: Vec<usize>,
    /// number of mapped neighbors (either direction) of every node, per side
    touch_p: Vec<usize>,
    touch_t: Vec<usize>,
    /// symmetry constraints: `below[u]` lists the pattern nodes that must map above `u`, and
    /// `above[u]` those that must map below it (in target node order)
    below: Vec<Vec<usize>>,
    above: Vec<Vec<usize>>,
    limit: usize,
    results: Vec<Vec<usize>>,
}

const NONE: usize = usize::MAX;

impl<'a> Matcher<'a> {
    fn label_ok(&self, lp: Option<&Label>, lt: Option<&Label>) -> bool {
        match self.mode {
            2 => match lp {
                None => true,
                Some(lp) => lt.is_some_and(|lt| contains(lt, lp)),
            },
            _ => lp == lt,
        }
    }

    fn feasible(&self, u: usize, x: usize) -> bool {
        let (p, t) = (self.p, self.t);
        if self.pc[u] != self.tc[x] {
            return false;
        }
        if self.below[u]
            .iter()
            .any(|&w| self.map[w] != NONE && self.map[w] <= x)
            || self.above[u]
                .iter()
                .any(|&w| self.map[w] != NONE && self.map[w] >= x)
        {
            return false;
        }
        if self.mode == 0 {
            if p.deg_out[u] != t.deg_out[x] || p.deg_in[u] != t.deg_in[x] {
                return false;
            }
        } else if p.deg_out[u] > t.deg_out[x] || p.deg_in[u] > t.deg_in[x] {
            return false;
        }
        // self-loops
        if !self.label_ok(p.out[u].get(&u), t.out[x].get(&x)) {
            return false;
        }
        for (dir, pm, tm) in [(0, &p.out, &t.out), (1, &p.inn, &t.inn)] {
            if dir == 1 && !self.directed {
                continue;
            }
            let mut mapped_p = 0;
            for (&w, lp) in &pm[u] {
                if w == u || self.map[w] == NONE {
                    continue;
                }
                mapped_p += 1;
                if !self.label_ok(Some(lp), tm[x].get(&self.map[w])) {
                    return false;
                }
            }
            if self.mode != 2 {
                let mapped_t = tm[x]
                    .keys()
                    .filter(|&&y| y != x && self.inv[y] != NONE)
                    .count();
                if mapped_t != mapped_p {
                    return false;
                }
            }
        }
        self.lookahead(u, x)
    }

    /// VF2++-style cutting rule: compare how the unmapped neighbors of `u` and `x` split between
    /// the search frontier (adjacent to the mapping) and the untouched rest, by refined color.
    fn lookahead(&self, u: usize, x: usize) -> bool {
        if self.mode == 2 {
            return true;
        }
        let split =
            |any: &[usize], col: &[i64], touch: &[usize], mapped: &dyn Fn(usize) -> bool| {
                let mut front = Vec::new();
                let mut rest = Vec::new();
                for &w in any {
                    if mapped(w) {
                        continue;
                    }
                    if touch[w] > 0 {
                        front.push(col[w])
                    } else {
                        rest.push(col[w])
                    }
                }
                front.sort_unstable();
                rest.sort_unstable();
                (front, rest)
            };
        let (fp, rp) = split(&self.p.any[u], &self.pc, &self.touch_p, &|w| {
            self.map[w] != NONE
        });
        let (ft, rt) = split(&self.t.any[x], &self.tc, &self.touch_t, &|y| {
            self.inv[y] != NONE
        });
        if self.mode == 0 {
            fp == ft && rp == rt
        } else {
            ft.len() >= fp.len() && ft.len() + rt.len() >= fp.len() + rp.len()
        }
    }

    fn assign(&mut self, u: usize, x: usize, on: bool) {
        if on {
            self.map[u] = x;
            self.inv[x] = u;
        } else {
            self.map[u] = NONE;
            self.inv[x] = NONE;
        }
        for &w in &self.p.any[u] {
            if on {
                self.touch_p[w] += 1
            } else {
                self.touch_p[w] -= 1
            }
        }
        for &y in &self.t.any[x] {
            if on {
                self.touch_t[y] += 1
            } else {
                self.touch_t[y] -= 1
            }
        }
    }

    /// Target nodes to try for pattern node `u`: the neighbors of the image of an already
    /// mapped neighbor, else everything.
    fn candidates(&self, u: usize) -> Vec<usize> {
        let parent = self.p.any[u].iter().copied().find(|&w| self.map[w] != NONE);
        match parent {
            Some(w) => {
                let img = self.map[w];
                let mut c: Vec<usize> = Vec::new();
                if self.p.out[w].contains_key(&u) {
                    c.extend(self.t.out[img].keys().copied());
                } else if self.p.inn[w].contains_key(&u) {
                    c.extend(self.t.inn[img].keys().copied());
                } else {
                    c.extend(self.t.any[img].iter().copied());
                }
                c.sort_unstable();
                c
            }
            None => (0..self.t.ids.len()).collect(),
        }
    }

    /// Depth-first search over partial mappings, mapping `order[depth]` at each depth, until
    /// `limit` mappings are found. Each depth's candidates, how many have been tried and the one
    /// now assigned live on the heap, so a pattern of millions of nodes can't overflow the stack.
    fn search(&mut self) {
        if self.order.is_empty() {
            self.results.push(self.map.clone());
            return;
        }
        let mut stack: Vec<(Vec<usize>, usize, Option<usize>)> =
            vec![(self.candidates(self.order[0]), 0, None)];
        while !stack.is_empty() {
            let depth = stack.len() - 1;
            let u = self.order[depth];
            let (candidates, tried, current) = &mut stack[depth];
            if let Some(x) = current.take() {
                self.assign(u, x, false);
            }
            let next = candidates[*tried..]
                .iter()
                .position(|&x| self.inv[x] == NONE && self.feasible(u, x));
            let Some(offset) = next else {
                stack.pop();
                continue;
            };
            let x = candidates[*tried + offset];
            *tried += offset + 1;
            *current = Some(x);
            self.assign(u, x, true);
            if depth + 1 < self.order.len() {
                stack.push((self.candidates(self.order[depth + 1]), 0, None));
                continue;
            }
            self.results.push(self.map.clone());
            if self.results.len() >= self.limit {
                // Undo the mapping, as backtracking all the way out would have
                for (depth, (_, _, current)) in stack.iter().enumerate().rev() {
                    if let Some(x) = *current {
                        self.assign(self.order[depth], x, false);
                    }
                }
                return;
            }
        }
    }
}

/// Mappings `(pattern node ID, target node ID)` from `pattern` into `target`.
///
/// With `symmetry`, only one mapping is kept per class of mappings that differ by an
/// automorphism of the pattern (ISMAGS symmetry breaking).
#[pyfunction]
#[pyo3(signature = (pattern, target, mode, node_colors_p, node_colors_t, edge_colors_p, edge_colors_t, limit=None, symmetry=false))]
#[allow(clippy::too_many_arguments)]
pub fn match_graphs(
    pattern: &Graph,
    target: &Graph,
    mode: &str,
    node_colors_p: FxHashMap<u64, i64>,
    node_colors_t: FxHashMap<u64, i64>,
    edge_colors_p: FxHashMap<u64, i64>,
    edge_colors_t: FxHashMap<u64, i64>,
    limit: Option<usize>,
    symmetry: bool,
) -> PyResult<Vec<Vec<(u64, u64)>>> {
    let mode = match mode {
        "iso" => 0u8,
        "induced" => 1,
        "mono" => 2,
        _ => return value_err(format!("unknown mode {mode:?}")),
    };
    if pattern.is_directed() != target.is_directed() {
        return value_err("both graphs must be directed, or both undirected");
    }
    let directed = pattern.is_directed();
    let p = Side::new(pattern, &node_colors_p, &edge_colors_p);
    let t = Side::new(target, &node_colors_t, &edge_colors_t);
    let constraints = if symmetry {
        coset_constraints(&p, directed)
    } else {
        Vec::new()
    };
    let found = run_matcher(
        &p,
        &t,
        mode,
        directed,
        limit.unwrap_or(usize::MAX),
        &constraints,
    );
    Ok(found
        .into_iter()
        .map(|map| {
            (0..p.ids.len())
                .map(|u| (p.ids[u], t.ids[map[u]]))
                .collect()
        })
        .collect())
}

fn rarity_of(rarity: &FxHashMap<i64, i64>, c: i64) -> i64 {
    rarity.get(&c).copied().unwrap_or(0)
}

/// The nodes of a BFS layer still to be ordered, grouped by (ordered neighbors, degree,
/// color). `best` holds one entry per group, `(Reverse(used), Reverse(degree), rarity,
/// smallest member, color)`, so its first entry names the next node, and a color's rarity
/// changing re-keys one entry per group of that color.
#[derive(Default)]
struct Layer {
    members: FxHashMap<(usize, usize, i64), BTreeSet<usize>>,
    best: BTreeSet<(Reverse<usize>, Reverse<usize>, i64, usize, i64)>,
    of_color: FxHashMap<i64, BTreeSet<(usize, usize)>>,
}

type Group = (usize, usize, i64);

impl Layer {
    fn entry(
        &self,
        key: Group,
        rarity: i64,
    ) -> Option<(Reverse<usize>, Reverse<usize>, i64, usize, i64)> {
        let first = self.members.get(&key).and_then(|set| set.first());
        first.map(|&u| (Reverse(key.0), Reverse(key.1), rarity, u, key.2))
    }

    fn add(&mut self, key: Group, u: usize, rarity: i64) {
        if let Some(e) = self.entry(key, rarity) {
            self.best.remove(&e);
        }
        self.members.entry(key).or_default().insert(u);
        self.of_color
            .entry(key.2)
            .or_default()
            .insert((key.0, key.1));
        if let Some(e) = self.entry(key, rarity) {
            self.best.insert(e);
        }
    }

    fn remove(&mut self, key: Group, u: usize, rarity: i64) {
        if let Some(e) = self.entry(key, rarity) {
            self.best.remove(&e);
        }
        if let Some(set) = self.members.get_mut(&key) {
            set.remove(&u);
            if set.is_empty() {
                self.members.remove(&key);
                if let Some(groups) = self.of_color.get_mut(&key.2) {
                    groups.remove(&(key.0, key.1));
                    if groups.is_empty() {
                        self.of_color.remove(&key.2);
                    }
                }
            }
        }
        if let Some(e) = self.entry(key, rarity) {
            self.best.insert(e);
        }
    }

    fn rerate(&mut self, c: i64, old: i64, new: i64) {
        let Some(groups) = self.of_color.get(&c) else {
            return;
        };
        for &(used, degree) in groups {
            if let Some(&u) = self
                .members
                .get(&(used, degree, c))
                .and_then(|set| set.first())
            {
                self.best
                    .remove(&(Reverse(used), Reverse(degree), old, u, c));
                self.best
                    .insert((Reverse(used), Reverse(degree), new, u, c));
            }
        }
    }
}

/// VF2++ matching order: BFS layers from a root of rarest color and highest degree; within a
/// layer, most already-ordered neighbors first, then highest degree, then rarest color. Ties go
/// to the smallest index. Rarity counts a color's target nodes less the pattern nodes ordered so
/// far. Both choices come from ordered sets that are updated as keys change, not rescanned.
fn matching_order(p: &Side, pc: &[i64], tc: &[i64]) -> Vec<usize> {
    let np = p.ids.len();
    let mut rarity: FxHashMap<i64, i64> = FxHashMap::default();
    for &c in tc {
        *rarity.entry(c).or_default() += 1;
    }
    let degree = |u: usize| p.deg_out[u] + p.deg_in[u];
    // Roots: each color's unordered nodes by (higher degree, index), and the first of each
    // color keyed by its rarity
    let mut by_color: FxHashMap<i64, BTreeSet<(Reverse<usize>, usize)>> = FxHashMap::default();
    for u in 0..np {
        by_color
            .entry(pc[u])
            .or_default()
            .insert((Reverse(degree(u)), u));
    }
    let mut roots: BTreeSet<(i64, Reverse<usize>, usize)> = by_color
        .iter()
        .filter_map(|(&c, set)| set.first().map(|&(d, u)| (rarity_of(&rarity, c), d, u)))
        .collect();
    let mut order = Vec::with_capacity(np);
    let mut used = vec![0usize; np];
    let mut seen = vec![false; np];
    let mut in_layer = vec![false; np];
    let mut todo = Layer::default();
    while let Some(&(_, _, root)) = roots.first() {
        seen[root] = true;
        let mut layer = vec![root];
        while !layer.is_empty() {
            for &u in &layer {
                in_layer[u] = true;
                todo.add((used[u], degree(u), pc[u]), u, rarity_of(&rarity, pc[u]));
            }
            while let Some(&(_, _, _, u, c)) = todo.best.first() {
                let old = rarity_of(&rarity, c);
                todo.remove((used[u], degree(u), c), u, old);
                in_layer[u] = false;
                order.push(u);
                let new = old - 1;
                rarity.insert(c, new);
                todo.rerate(c, old, new);
                if let Some(set) = by_color.get_mut(&c) {
                    if let Some(&(d, first)) = set.first() {
                        roots.remove(&(old, d, first));
                    }
                    set.remove(&(Reverse(degree(u)), u));
                    if let Some(&(d, first)) = set.first() {
                        roots.insert((new, d, first));
                    }
                }
                for &w in &p.any[u] {
                    if in_layer[w] {
                        let r = rarity_of(&rarity, pc[w]);
                        todo.remove((used[w], degree(w), pc[w]), w, r);
                        used[w] += 1;
                        todo.add((used[w], degree(w), pc[w]), w, r);
                    } else {
                        used[w] += 1;
                    }
                }
            }
            let mut next = Vec::new();
            for &u in &layer {
                for &w in &p.any[u] {
                    if !seen[w] {
                        seen[w] = true;
                        next.push(w);
                    }
                }
            }
            layer = next;
        }
    }
    order
}

/// All mappings (as pattern index -> target index vectors) of `p` into `t`, up to `limit`,
/// honoring the `(low, high)` constraints `map[low] < map[high]`.
fn run_matcher(
    p: &Side,
    t: &Side,
    mode: u8,
    directed: bool,
    limit: usize,
    constraints: &[(usize, usize)],
) -> Vec<Vec<usize>> {
    let (np, nt) = (p.ids.len(), t.ids.len());
    let limit = limit.max(1);
    if np > nt || (mode == 0 && (np != nt || p.edges != t.edges)) {
        return Vec::new();
    }
    let (pc, tc) = if mode == 0 {
        let (pc, tc) = refine(p, t, directed);
        let mut a = pc.clone();
        let mut b = tc.clone();
        a.sort_unstable();
        b.sort_unstable();
        if a != b {
            return Vec::new();
        }
        (pc, tc)
    } else {
        (p.color.clone(), t.color.clone())
    };
    let order = matching_order(p, &pc, &tc);
    let mut below = vec![Vec::new(); np];
    let mut above = vec![Vec::new(); np];
    for &(low, high) in constraints {
        below[low].push(high);
        above[high].push(low);
    }
    let mut m = Matcher {
        p,
        t,
        mode,
        directed,
        pc,
        tc,
        order,
        map: vec![NONE; np],
        inv: vec![NONE; nt],
        touch_p: vec![0; np],
        touch_t: vec![0; nt],
        below,
        above,
        limit,
        results: Vec::new(),
    };
    m.search();
    m.results
}

/// The cosets of the automorphism group of `p` (preserving node and edge colors): for each
/// node `v`, in index order, the nodes `u >= v` that some automorphism fixing every node below
/// `v` maps `v` to (`v` itself first). A candidate is tested with an isomorphism search of `p`
/// onto itself in which the fixed nodes, and `v` and `u`, get matching unique colors.
///
/// Only candidates with `v`'s color after refinement can be in its orbit. Going down from the
/// last node, every automorphism found so far fixes the nodes below `v`, so their orbits (kept
/// in a union-find) lie within `v`'s stabilizer's orbits: a node joined to `v` needs no search,
/// and a failed search rules out the failed node's whole orbit.
fn cosets(p: &Side) -> Vec<Vec<usize>> {
    let n = p.ids.len();
    // Compact the colors so that fresh unique colors can follow them
    let mut palette: Vec<i64> = p.color.clone();
    palette.sort_unstable();
    palette.dedup();
    let base: Vec<i64> = p
        .color
        .iter()
        .map(|c| palette.binary_search(c).unwrap() as i64)
        .collect();
    let fresh = palette.len() as i64;
    let (stable, _) = refine(p, p, p.directed);
    // Every node starts fixed, and each is freed just before its turn
    let fixed: Vec<i64> = (0..n).map(|i| fresh + i as i64).collect();
    let mut a = p.clone();
    let mut b = p.clone();
    a.color = fixed.clone();
    b.color = fixed;
    let tag = fresh + n as i64;
    let mut parent: Vec<usize> = (0..n).collect();
    fn find(parent: &mut [usize], mut x: usize) -> usize {
        while parent[x] != x {
            parent[x] = parent[parent[x]];
            x = parent[x];
        }
        x
    }
    let mut out = vec![Vec::new(); n];
    for v in (0..n).rev() {
        a.color[v] = base[v];
        b.color[v] = base[v];
        // Refined again with the nodes below v fixed, if any candidate is left to test
        let root = find(&mut parent, v);
        if (v + 1..n).any(|u| stable[u] == stable[v] && find(&mut parent, u) != root) {
            let local = refine(&a, &a, p.directed).0;
            let mut failed: Vec<usize> = Vec::new();
            for u in v + 1..n {
                if stable[u] != stable[v] || local[u] != local[v] {
                    continue;
                }
                let root = find(&mut parent, u);
                if root == find(&mut parent, v)
                    || failed.iter().any(|&f| find(&mut parent, f) == root)
                {
                    continue;
                }
                a.color[v] = tag;
                b.color[u] = tag;
                let found = run_matcher(&a, &b, 0, p.directed, 1, &[]);
                a.color[v] = base[v];
                b.color[u] = base[u];
                match found.first() {
                    Some(map) => {
                        for (x, &y) in map.iter().enumerate() {
                            let (rx, ry) = (find(&mut parent, x), find(&mut parent, y));
                            parent[rx] = ry;
                        }
                    }
                    None => failed.push(u),
                }
            }
        }
        let root = find(&mut parent, v);
        out[v] = std::iter::once(v)
            .chain((v + 1..n).filter(|&u| find(&mut parent, u) == root))
            .collect();
    }
    out
}

/// ISMAGS symmetry constraints `(low, high)`, meaning `map[low] < map[high]`, from the cosets,
/// sorted.
fn coset_constraints(p: &Side, _directed: bool) -> Vec<(usize, usize)> {
    let mut constraints: Vec<(usize, usize)> = cosets(p)
        .into_iter()
        .enumerate()
        .flat_map(|(v, orbit)| {
            orbit
                .into_iter()
                .filter(move |&u| u != v)
                .map(move |u| (v, u))
        })
        .collect();
    constraints.sort_unstable();
    constraints
}

/// The automorphism cosets of a graph (see `cosets`), as `(node ID, coset node IDs)` in node ID
/// order, the node itself first.
#[pyfunction]
#[pyo3(signature = (graph, node_colors, edge_colors))]
pub fn automorphism_cosets(
    graph: &Graph,
    node_colors: FxHashMap<u64, i64>,
    edge_colors: FxHashMap<u64, i64>,
) -> Vec<(u64, Vec<u64>)> {
    let p = Side::new(graph, &node_colors, &edge_colors);
    cosets(&p)
        .into_iter()
        .enumerate()
        .map(|(v, orbit)| (p.ids[v], orbit.into_iter().map(|u| p.ids[u]).collect()))
        .collect()
}

/// `nodes` without `node`, except that when a constraint `(node, high)` has `high` in `nodes`,
/// `high` (followed further the same way) is removed instead, as ISMAGS does to skip subsets
/// that are symmetric to ones already tried.
fn remove_node(mut node: usize, nodes: &[usize], constraints: &[(usize, usize)]) -> Vec<usize> {
    while let Some(&(_, high)) = constraints
        .iter()
        .find(|&&(low, high)| low == node && nodes.binary_search(&high).is_ok())
    {
        node = high;
    }
    nodes.iter().copied().filter(|&w| w != node).collect()
}

/// The largest common induced subgraphs of `pattern` and `target`, by the ISMAGS search: the
/// whole pattern is matched (as an induced subgraph) into the target, then every subset with
/// one node fewer, and so on, until some subset matches; every mapping at that size is
/// returned, as `(pattern node ID, target node ID)` pairs. With `symmetry`, mappings and
/// subsets that are symmetric (under the pattern's automorphisms) to others are skipped.
#[pyfunction]
#[pyo3(signature = (pattern, target, node_colors_p, node_colors_t, edge_colors_p, edge_colors_t, symmetry=true))]
#[allow(clippy::too_many_arguments)]
pub fn largest_common_subgraph(
    pattern: &Graph,
    target: &Graph,
    node_colors_p: FxHashMap<u64, i64>,
    node_colors_t: FxHashMap<u64, i64>,
    edge_colors_p: FxHashMap<u64, i64>,
    edge_colors_t: FxHashMap<u64, i64>,
    symmetry: bool,
) -> PyResult<Vec<Vec<(u64, u64)>>> {
    if pattern.is_directed() != target.is_directed() {
        return value_err("both graphs must be directed, or both undirected");
    }
    let directed = pattern.is_directed();
    let p = Side::new(pattern, &node_colors_p, &edge_colors_p);
    let t = Side::new(target, &node_colors_t, &edge_colors_t);
    let (np, nt) = (p.ids.len(), t.ids.len());
    if np == 0 {
        return Ok(vec![Vec::new()]);
    }
    if nt == 0 {
        return Ok(Vec::new());
    }
    let constraints = if symmetry {
        coset_constraints(&p, directed)
    } else {
        Vec::new()
    };
    let mut family: BTreeSet<Vec<usize>> = BTreeSet::new();
    family.insert((0..np).collect());
    loop {
        let size = family.iter().next().map_or(0, |s| s.len());
        let mut found = Vec::new();
        if size <= nt {
            for nodes in &family {
                let sub = p.induced(nodes);
                let mut local = vec![NONE; np];
                for (i, &u) in nodes.iter().enumerate() {
                    local[u] = i;
                }
                let cons: Vec<(usize, usize)> = constraints
                    .iter()
                    .filter(|&&(a, b)| local[a] != NONE && local[b] != NONE)
                    .map(|&(a, b)| (local[a], local[b]))
                    .collect();
                for map in run_matcher(&sub, &t, 1, directed, usize::MAX, &cons) {
                    found.push(
                        (0..nodes.len())
                            .map(|i| (sub.ids[i], t.ids[map[i]]))
                            .collect(),
                    );
                }
            }
        }
        if !found.is_empty() || size <= 1 {
            return Ok(found);
        }
        let mut next = BTreeSet::new();
        for nodes in &family {
            for &u in nodes {
                next.insert(remove_node(u, nodes, &constraints));
            }
        }
        family = next;
    }
}

/// SimRank similarity (Jeh and Widom), iterated as in NetworkX:
/// `S = c * Wᵀ S W` with column-normalized adjacency `W`, diagonal reset to 1, until
/// `|S_new - S_old| <= tolerance + 1e-5 * |S_new|` everywhere. Returns `(node IDs, matrix)`.
#[pyfunction]
#[pyo3(signature = (graph, importance_factor=0.9, max_iterations=1000, tolerance=1e-4, weighted=false))]
pub fn simrank(
    graph: &Graph,
    importance_factor: f64,
    max_iterations: usize,
    tolerance: f64,
    weighted: bool,
) -> PyResult<(Vec<u64>, Vec<Vec<f64>>)> {
    use nalgebra::DMatrix;
    let mut ids = graph.get_node_ids();
    ids.sort_unstable();
    let idx: FxHashMap<u64, usize> = ids.iter().enumerate().map(|(i, &id)| (id, i)).collect();
    let n = ids.len();
    let mut a = DMatrix::<f64>::zeros(n, n);
    for e in graph.get_edges_internal() {
        let (u, v) = (idx[&e.source], idx[&e.target]);
        let w = if weighted {
            e.weight.unwrap_or(1.0)
        } else {
            1.0
        };
        a[(u, v)] += w;
        if !graph.is_directed() && u != v {
            a[(v, u)] += w;
        }
    }
    for j in 0..n {
        let s: f64 = a.column(j).sum();
        if s != 0.0 {
            a.column_mut(j).scale_mut(1.0 / s);
        }
    }
    let at = a.transpose();
    let mut sim = DMatrix::<f64>::identity(n, n);
    let mut converged = false;
    for _ in 0..max_iterations {
        let mut next = (&at * &sim) * &a * importance_factor;
        for i in 0..n {
            next[(i, i)] = 1.0;
        }
        let close = sim
            .iter()
            .zip(next.iter())
            .all(|(&old, &new)| (old - new).abs() <= tolerance + 1e-5 * new.abs());
        sim = next;
        if close {
            converged = true;
            break;
        }
    }
    if !converged && n > 0 {
        return value_err(format!(
            "SimRank did not converge after {max_iterations} iterations"
        ));
    }
    let rows = (0..n)
        .map(|i| (0..n).map(|j| sim[(i, j)]).collect())
        .collect();
    Ok((ids, rows))
}
