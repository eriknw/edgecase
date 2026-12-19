use crate::graph::{Graph, NodeSlots};
use rustc_hash::{FxHashMap, FxHashSet};

/// Count weakly connected components in a graph.
/// For undirected graphs, this is the same as regular connected components.
/// For directed graphs, ignores edge direction (treats as undirected).
#[inline]
pub fn count_weakly_connected_components(graph: &Graph) -> usize {
    let mut count = 0;
    weak_components(graph, |_| count += 1);
    count
}

/// Each weakly connected component's nodes, in the order of their first nodes in
/// `get_node_ids()`, and within one in the order of a depth-first search that takes each node's
/// successors and then its predecessors, those in the order of the edges. A directed graph's
/// predecessors are gathered once, in one pass over the edges: looking for them per node, by
/// scanning every edge, made this O(n·m)
fn weak_components(graph: &Graph, mut each: impl FnMut(Vec<u64>)) {
    let node_ids: Vec<u64> = graph.get_node_ids();
    let n = node_ids.len();
    if n == 0 {
        return;
    }

    let slots = NodeSlots::new(graph);
    let predecessors = graph
        .is_directed()
        .then(|| Predecessors::new(graph, &slots));
    let successors = graph.get_adjacency_list();

    let mut visited = vec![false; slots.len];
    let mut stack: Vec<u64> = Vec::new();
    for &node_id in &node_ids {
        if std::mem::replace(&mut visited[slots.slot(node_id)], true) {
            continue;
        }
        let mut component: Vec<u64> = Vec::new();
        stack.push(node_id);
        while let Some(current) = stack.pop() {
            component.push(current);
            let after = successors.get(&current).map_or(&[][..], Vec::as_slice);
            let before = predecessors
                .as_ref()
                .map_or(&[][..], |p| p.of(slots.slot(current)));
            for &next in after.iter().chain(before) {
                if !std::mem::replace(&mut visited[slots.slot(next)], true) {
                    stack.push(next);
                }
            }
        }
        each(component);
    }
}

/// Each node's predecessors (the sources of the edges into it, in the order of the edges),
/// laid end to end by node slot
struct Predecessors {
    start: Vec<usize>,
    sources: Vec<u64>,
}

impl Predecessors {
    fn new(graph: &Graph, slots: &NodeSlots) -> Self {
        let edges = graph.get_edges_internal();
        let mut start = vec![0usize; slots.len + 1];
        for edge in edges {
            start[slots.slot(edge.target) + 1] += 1;
        }
        for k in 0..slots.len {
            start[k + 1] += start[k];
        }
        let mut fill = start.clone();
        let mut sources = vec![0u64; edges.len()];
        for edge in edges {
            let at = &mut fill[slots.slot(edge.target)];
            sources[*at] = edge.source;
            *at += 1;
        }
        Predecessors { start, sources }
    }

    fn of(&self, slot: usize) -> &[u64] {
        &self.sources[self.start[slot]..self.start[slot + 1]]
    }
}

/// Kosaraju's algorithm on a directed graph, calling `each` on every strongly connected
/// component's nodes: the components in the order found by searching the transposed graph in
/// reverse finishing order, each in the order of that search
fn kosaraju(graph: &Graph, mut each: impl FnMut(Vec<u64>)) {
    let node_ids: Vec<u64> = graph.get_node_ids();
    let slots = NodeSlots::new(graph);
    let adj_list = graph.get_adjacency_list();
    let successors = |node: u64| adj_list.get(&node).map_or(&[][..], Vec::as_slice);

    // Step 1: every node in the order its depth-first search finishes
    let mut visited = vec![false; slots.len];
    let mut finished: Vec<u64> = Vec::with_capacity(node_ids.len());
    for &node_id in &node_ids {
        if !std::mem::replace(&mut visited[slots.slot(node_id)], true) {
            depth_first_slots(
                node_id,
                &successors,
                &slots,
                &mut visited,
                |_| {},
                |node| finished.push(node),
            );
        }
    }

    // Step 2: search the transposed graph in reverse finishing order
    let predecessors = Predecessors::new(graph, &slots);
    let predecessors = |node: u64| predecessors.of(slots.slot(node));
    visited.fill(false);
    while let Some(node) = finished.pop() {
        if !std::mem::replace(&mut visited[slots.slot(node)], true) {
            let mut component: Vec<u64> = Vec::new();
            depth_first_slots(
                node,
                &predecessors,
                &slots,
                &mut visited,
                |n| component.push(n),
                |_| {},
            );
            each(component);
        }
    }
}

/// `depth_first()` with each node's neighbors from `next` and `visited` a table by node slot
fn depth_first_slots<'a>(
    start: u64,
    next: &impl Fn(u64) -> &'a [u64],
    slots: &NodeSlots,
    visited: &mut [bool],
    mut enter: impl FnMut(u64),
    mut exit: impl FnMut(u64),
) {
    enter(start);
    let mut path: Vec<(u64, &[u64])> = vec![(start, next(start))];
    while let Some((node, rest)) = path.last_mut() {
        match rest.split_first() {
            Some((&neighbor, tail)) => {
                *rest = tail;
                if !std::mem::replace(&mut visited[slots.slot(neighbor)], true) {
                    enter(neighbor);
                    path.push((neighbor, next(neighbor)));
                }
            }
            None => {
                exit(*node);
                path.pop();
            }
        }
    }
}

/// Count strongly connected components.
///
/// For directed graphs: Uses Kosaraju's algorithm to find maximal sets where
/// every node is reachable from every other node following directed edges.
///
/// For undirected graphs: Returns the same result as weakly connected components,
/// since strong connectivity equals regular connectivity in undirected graphs.
/// This matches igraph's behavior.
///
/// Uses Kosaraju's algorithm for directed graphs:
/// 1. Fill order by finishing times (DFS)
/// 2. Transpose the graph
/// 3. DFS on transposed graph in reverse finish order
#[inline]
pub fn count_strongly_connected_components(graph: &Graph) -> Result<usize, String> {
    // For undirected graphs, strong connectivity = regular connectivity
    if !graph.is_directed() {
        return Ok(count_weakly_connected_components(graph));
    }

    let mut component_count = 0;
    kosaraju(graph, |_| component_count += 1);
    Ok(component_count)
}

/// Get all weakly connected components as sets of node IDs.
/// For undirected graphs, this is the same as regular connected components.
/// For directed graphs, ignores edge direction (treats as undirected).
///
/// Returns a vector of vectors, where each inner vector contains the node IDs
/// in a single component. Components are returned in no particular order.
#[inline]
pub fn weakly_connected_components(graph: &Graph) -> Vec<Vec<u64>> {
    let mut components: Vec<Vec<u64>> = Vec::new();
    weak_components(graph, |component| components.push(component));
    components
}

/// A depth-first search from `start` (already in `visited`) along `adj_list`, calling `enter` on
/// each node as it's reached and `exit` once all its successors are done, in the order that a
/// recursive search would. The stack is explicit, as recursion overflows the thread's stack on
/// long paths (millions of nodes deep in a large social network).
fn depth_first(
    start: u64,
    adj_list: &FxHashMap<u64, Vec<u64>>,
    visited: &mut FxHashSet<u64>,
    mut enter: impl FnMut(u64),
    mut exit: impl FnMut(u64),
) {
    let successors = |node: u64| adj_list.get(&node).map_or(&[][..], Vec::as_slice);
    enter(start);
    let mut path: Vec<(u64, &[u64])> = vec![(start, successors(start))];
    while let Some((node, rest)) = path.last_mut() {
        match rest.split_first() {
            Some((&next, tail)) => {
                *rest = tail;
                if visited.insert(next) {
                    enter(next);
                    path.push((next, successors(next)));
                }
            }
            None => {
                exit(*node);
                path.pop();
            }
        }
    }
}

/// Get all strongly connected components as sets of node IDs.
///
/// For directed graphs: Uses Kosaraju's algorithm to find maximal sets where
/// every node is reachable from every other node following directed edges.
///
/// For undirected graphs: Returns the same result as weakly connected components,
/// since strong connectivity equals regular connectivity in undirected graphs.
///
/// Returns a vector of vectors, where each inner vector contains the node IDs
/// in a single strongly connected component.
#[inline]
pub fn strongly_connected_components(graph: &Graph) -> Result<Vec<Vec<u64>>, String> {
    // For undirected graphs, strong connectivity = regular connectivity
    if !graph.is_directed() {
        return Ok(weakly_connected_components(graph));
    }

    let mut components: Vec<Vec<u64>> = Vec::new();
    kosaraju(graph, |component| components.push(component));
    Ok(components)
}

/// Check if a directed graph is strongly connected.
///
/// A directed graph is strongly connected if there is a path from every vertex
/// to every other vertex following directed edges.
///
/// For undirected graphs, this is the same as checking regular connectivity.
#[inline]
pub fn is_strongly_connected(graph: &Graph) -> Result<bool, String> {
    if graph.get_node_ids().is_empty() {
        // Empty graph is considered connected (vacuously true)
        return Ok(true);
    }

    // A graph is strongly connected iff it has exactly one SCC
    Ok(count_strongly_connected_components(graph)? == 1)
}

/// Check if a directed graph is weakly connected.
///
/// A directed graph is weakly connected if the underlying undirected graph
/// (ignoring edge directions) is connected.
///
/// For undirected graphs, this is the same as checking regular connectivity.
#[inline]
pub fn is_weakly_connected(graph: &Graph) -> bool {
    if graph.get_node_ids().is_empty() {
        // Empty graph is considered connected (vacuously true)
        return true;
    }

    // A graph is weakly connected iff it has exactly one WCC
    count_weakly_connected_components(graph) == 1
}

/// Find k-components of a graph (directed or undirected).
///
/// A k-component is a maximal subset of nodes such that every pair of nodes
/// in the subset has node connectivity at least k. The result is a mapping
/// from k to the list of k-components for that level.
///
/// For directed graphs, k-connectivity means that removing any fewer than k
/// nodes keeps the subgraph strongly connected.
///
/// Uses the Moody-White cohesive blocking approach:
/// 1. Find base components (SCCs for directed, CCs for undirected)
/// 2. Recursively find higher-connectivity subsets using minimum separators
#[pyo3::pyfunction]
pub fn k_components(graph: &Graph) -> pyo3::PyResult<FxHashMap<usize, Vec<Vec<u64>>>> {
    let mut result: FxHashMap<usize, Vec<Vec<u64>>> = FxHashMap::default();

    let node_ids = graph.get_node_ids();
    if node_ids.is_empty() {
        return Ok(result);
    }

    // Undirected k-components are the maximal cohesive blocks of cohesion at least k
    if !graph.is_directed() {
        let (blocks, cohesions, _) =
            crate::algorithms::connectivity_extras::cohesive_blocks_of(graph, &node_ids);
        for (block, cohesion) in blocks.into_iter().zip(cohesions) {
            if block.len() < 2 {
                continue;
            }
            for k in 1..=cohesion {
                result.entry(k).or_default().push(block.clone());
            }
        }
        keep_maximal(&mut result);
        return Ok(result);
    }

    // k=1: SCCs for directed, CCs for undirected
    let base_components = if graph.is_directed() {
        strongly_connected_components(graph).map_err(pyo3::exceptions::PyRuntimeError::new_err)?
    } else {
        weakly_connected_components_list(graph)
    };

    // Filter to components with >= 2 nodes
    let base_nontrivial: Vec<Vec<u64>> = base_components
        .into_iter()
        .filter(|c| c.len() >= 2)
        .collect();

    if base_nontrivial.is_empty() {
        return Ok(result);
    }

    result
        .entry(1)
        .or_default()
        .extend(base_nontrivial.iter().cloned());

    // For each base component, recursively find higher-k components
    for component in &base_nontrivial {
        find_k_components_recursive(graph, component, 1, &mut result)?;
    }

    keep_maximal(&mut result);
    Ok(result)
}

/// Different separator choices can reach the same node set, or a subset of
/// another set at the same level; k-components are the *maximal* sets.
fn keep_maximal(result: &mut FxHashMap<usize, Vec<Vec<u64>>>) {
    for comps in result.values_mut() {
        for c in comps.iter_mut() {
            c.sort_unstable();
        }
        comps.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
        comps.dedup();
        let mut kept: Vec<Vec<u64>> = Vec::with_capacity(comps.len());
        for c in comps.drain(..) {
            let is_subset = kept
                .iter()
                .any(|k: &Vec<u64>| c.iter().all(|x| k.binary_search(x).is_ok()));
            if !is_subset {
                kept.push(c);
            }
        }
        *comps = kept;
    }
}

fn find_k_components_recursive(
    graph: &Graph,
    nodes: &[u64],
    current_k: usize,
    result: &mut FxHashMap<usize, Vec<Vec<u64>>>,
) -> pyo3::PyResult<()> {
    if nodes.len() <= current_k {
        return Ok(());
    }

    // Compute the connectivity of this subgraph
    let connectivity = if graph.is_directed() {
        directed_subgraph_connectivity(graph, nodes)?
    } else {
        graph.induced_subgraph_connectivity(nodes)?
    };

    // Register this component at all levels from current_k+1 up to its connectivity
    for k in (current_k + 1)..=connectivity {
        result.entry(k).or_default().push(nodes.to_vec());
    }

    // A candidate (component + separator) can be disconnected; look inside each piece.
    if connectivity == 0 {
        let pieces = if graph.is_directed() {
            find_directed_components_in_subgraph(graph, nodes)
        } else {
            graph.find_components_in_subgraph(nodes)
        };
        if pieces.len() > 1 {
            for piece in pieces {
                if piece.len() > current_k {
                    find_k_components_recursive(graph, &piece, current_k, result)?;
                }
            }
        }
        return Ok(());
    }

    // Even when this set is *only* `connectivity`-connected (no better than the
    // level we arrived at), denser subsets may hide behind its minimum
    // separators, so always split there and recurse (Moody-White). Stopping at
    // `connectivity <= current_k` meant a graph with a cut vertex never got past k=1.
    let level = current_k.max(connectivity);
    let separators = graph.find_minimal_separators(nodes, connectivity)?;

    if separators.is_empty() {
        return Ok(());
    }

    let mut processed = FxHashSet::default();

    for separator in &separators {
        let sep_set: FxHashSet<u64> = separator.iter().copied().collect();

        let remaining: Vec<u64> = nodes
            .iter()
            .filter(|&&n| !sep_set.contains(&n))
            .copied()
            .collect();

        if remaining.is_empty() {
            continue;
        }

        let components = if graph.is_directed() {
            find_directed_components_in_subgraph(graph, &remaining)
        } else {
            graph.find_components_in_subgraph(&remaining)
        };

        for comp in components {
            if comp.len() <= 1 {
                continue;
            }

            // Form candidate: component + separator
            let mut candidate: Vec<u64> = comp;
            candidate.extend(separator.iter().copied());
            candidate.sort_unstable();
            candidate.dedup();

            let sig = format!("{:?}", candidate);
            if processed.contains(&sig) {
                continue;
            }
            processed.insert(sig);

            // candidate is a strict subset of `nodes` (the separator splits it),
            // so the recursion terminates
            if candidate.len() <= level || candidate.len() >= nodes.len() {
                continue;
            }

            find_k_components_recursive(graph, &candidate, level, result)?;
        }
    }

    Ok(())
}

/// Compute directed node connectivity of a subgraph.
///
/// For directed graphs, connectivity κ means the graph remains strongly
/// connected after removing any fewer than κ vertices. We compute this as
/// the minimum over all ordered pairs (u,v) of the directed node connectivity.
fn directed_subgraph_connectivity(graph: &Graph, nodes: &[u64]) -> pyo3::PyResult<usize> {
    let n = nodes.len();

    if n <= 1 {
        return Ok(0);
    }

    if n == 2 {
        let has_fwd = graph.has_edge(nodes[0], nodes[1]);
        let has_bwd = graph.has_edge(nodes[1], nodes[0]);
        return Ok(if has_fwd && has_bwd { 1 } else { 0 });
    }

    let node_set: FxHashSet<u64> = nodes.iter().copied().collect();

    // Check if the subgraph is strongly connected
    if !is_subgraph_strongly_connected(graph, &node_set) {
        return Ok(0);
    }

    // Compute min pairwise directed connectivity (both directions)
    let mut min_conn = usize::MAX;

    for i in 0..n {
        for j in (i + 1)..n {
            let u = nodes[i];
            let v = nodes[j];

            // Check u -> v connectivity
            let conn_uv = graph.node_connectivity_between_in_subgraph(u, v, &node_set)?;
            min_conn = min_conn.min(conn_uv);

            if min_conn == 0 {
                return Ok(0);
            }

            // Check v -> u connectivity
            let conn_vu = graph.node_connectivity_between_in_subgraph(v, u, &node_set)?;
            min_conn = min_conn.min(conn_vu);

            if min_conn <= 1 {
                return Ok(min_conn);
            }
        }
    }

    if min_conn == usize::MAX {
        Ok(n - 1)
    } else {
        Ok(min_conn)
    }
}

/// Check if a subgraph is strongly connected (all nodes can reach all others via directed edges).
fn is_subgraph_strongly_connected(graph: &Graph, node_set: &FxHashSet<u64>) -> bool {
    if node_set.len() <= 1 {
        return true;
    }

    let start = *node_set.iter().next().unwrap();
    let adj = graph.get_adjacency_list();

    // Forward reachability
    let mut visited = FxHashSet::default();
    let mut queue = std::collections::VecDeque::new();
    visited.insert(start);
    queue.push_back(start);

    while let Some(u) = queue.pop_front() {
        if let Some(neighbors) = adj.get(&u) {
            for &v in neighbors {
                if node_set.contains(&v) && !visited.contains(&v) {
                    visited.insert(v);
                    queue.push_back(v);
                }
            }
        }
    }

    if visited.len() != node_set.len() {
        return false;
    }

    // Backward reachability (reverse edges)
    let mut visited = FxHashSet::default();
    let mut queue = std::collections::VecDeque::new();
    visited.insert(start);
    queue.push_back(start);

    // Build reverse adjacency restricted to node_set
    let edges = graph.get_edges_internal();
    let mut reverse_adj: FxHashMap<u64, Vec<u64>> = FxHashMap::default();
    for edge in edges {
        if node_set.contains(&edge.source) && node_set.contains(&edge.target) {
            reverse_adj
                .entry(edge.target)
                .or_default()
                .push(edge.source);
        }
    }

    while let Some(u) = queue.pop_front() {
        if let Some(preds) = reverse_adj.get(&u) {
            for &v in preds {
                if !visited.contains(&v) {
                    visited.insert(v);
                    queue.push_back(v);
                }
            }
        }
    }

    visited.len() == node_set.len()
}

/// Find strongly connected components within a subgraph (restricted to node_set).
fn find_directed_components_in_subgraph(graph: &Graph, nodes: &[u64]) -> Vec<Vec<u64>> {
    let node_set: FxHashSet<u64> = nodes.iter().copied().collect();
    let adj = graph.get_adjacency_list();

    // Kosaraju's within the subgraph, along its edges in both directions
    let mut forward_adj: FxHashMap<u64, Vec<u64>> = FxHashMap::default();
    for &node in nodes {
        if let Some(neighbors) = adj.get(&node) {
            let inside = neighbors.iter().copied().filter(|v| node_set.contains(v));
            forward_adj.insert(node, inside.collect());
        }
    }
    let mut reverse_adj: FxHashMap<u64, Vec<u64>> = FxHashMap::default();
    for edge in graph.get_edges_internal() {
        if node_set.contains(&edge.source) && node_set.contains(&edge.target) {
            reverse_adj
                .entry(edge.target)
                .or_default()
                .push(edge.source);
        }
    }

    // Step 1: forward DFS to get finish order
    let mut visited = FxHashSet::default();
    let mut stack = Vec::new();
    for &node in nodes {
        if visited.insert(node) {
            depth_first(node, &forward_adj, &mut visited, |_| {}, |n| stack.push(n));
        }
    }

    // Step 2: DFS on transposed in reverse finish order
    visited.clear();
    let mut components = Vec::new();
    while let Some(node) = stack.pop() {
        if visited.insert(node) {
            let mut component = Vec::new();
            depth_first(
                node,
                &reverse_adj,
                &mut visited,
                |n| component.push(n),
                |_| {},
            );
            components.push(component);
        }
    }

    components
}

/// Get weakly connected components as a list of node ID vectors.
fn weakly_connected_components_list(graph: &Graph) -> Vec<Vec<u64>> {
    let node_ids = graph.get_node_ids();
    let n = node_ids.len();

    if n == 0 {
        return Vec::new();
    }

    let adj = graph.get_adjacency_list();
    let mut visited = FxHashSet::with_capacity_and_hasher(n, Default::default());
    let mut components = Vec::new();

    // For undirected graphs, adjacency_list has both directions
    // For directed, we need to ignore direction
    let mut undirected_adj: FxHashMap<u64, Vec<u64>> = FxHashMap::default();
    if graph.is_directed() {
        for (&node, neighbors) in adj.iter() {
            for &nbr in neighbors {
                undirected_adj.entry(node).or_default().push(nbr);
                undirected_adj.entry(nbr).or_default().push(node);
            }
        }
    }

    let effective_adj = if graph.is_directed() {
        &undirected_adj
    } else {
        adj
    };

    for &node in &node_ids {
        if visited.contains(&node) {
            continue;
        }

        let mut component = Vec::new();
        let mut queue = std::collections::VecDeque::new();
        visited.insert(node);
        queue.push_back(node);

        while let Some(current) = queue.pop_front() {
            component.push(current);
            if let Some(neighbors) = effective_adj.get(&current) {
                for &nbr in neighbors {
                    if !visited.contains(&nbr) {
                        visited.insert(nbr);
                        queue.push_back(nbr);
                    }
                }
            }
        }

        components.push(component);
    }

    components
}
