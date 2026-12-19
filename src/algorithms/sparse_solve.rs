//! Iterative solvers for large sparse linear systems
//!
//! A dense LU or Cholesky solve costs O(n³) time and O(n²) memory whatever the
//! sparsity. The solvers here cost one pass over the stored entries per iteration.
//! Each takes an iteration cap and returns `None` on reaching it, so a caller can
//! set the cap with `dense_budget()` and fall back to the dense solve: a stalled
//! iteration then costs about as much again as the dense solve, never more.

/// Rows of a square sparse matrix, as `(column, value)` entries
pub type SparseRows = Vec<Vec<(usize, f64)>>;

fn row_dot(row: &[(usize, f64)], x: &[f64]) -> f64 {
    row.iter().map(|&(j, v)| v * x[j]).sum()
}

fn dot(x: &[f64], y: &[f64]) -> f64 {
    x.iter().zip(y).map(|(a, b)| a * b).sum()
}

/// Iterations that together take about as long as a dense factorization of an
/// `n × n` matrix (`n³ / 3` multiply-adds), at `per_iteration` sparse multiply-adds
/// each, and at least `floor`. A sparse multiply-add, with its indexed load, takes
/// about five times as long as a dense one.
pub fn dense_budget(n: usize, per_iteration: usize, floor: usize) -> usize {
    let dense = (n as f64).powi(3) / 15.0;
    ((dense / per_iteration.max(1) as f64) as usize).max(floor)
}

/// Solve `x = b + M x`, that is `(I - M) x = b`, by fixed-point sweeps
///
/// With `gauss_seidel` a sweep visits the rows in `order` and uses each new value at
/// once; otherwise every row is updated from the previous sweep (Jacobi). Jacobi
/// converges when M's spectral radius is below 1, and so does Gauss–Seidel when M
/// is also nonnegative, at least as fast (Stein–Rosenberg). For a triangular M, a
/// Gauss–Seidel sweep in dependency order is exact.
///
/// Sweeps stop once the change still to come, extrapolated from the last change and
/// the rate the changes shrink at, is within a few ulps of the largest entry.
/// Returns `None` after `max_sweeps` sweeps, once the iterates grow without bound, or
/// once 100 sweeps have shrunk the change by less than 1% (spectral radius 1 or more,
/// or rounding noise).
pub fn fixed_point(
    m: &[Vec<(usize, f64)>],
    b: &[f64],
    order: &[usize],
    gauss_seidel: bool,
    max_sweeps: usize,
) -> Option<Vec<f64>> {
    let mut x = b.to_vec();
    let mut old = x.clone();
    let mut last = f64::INFINITY;
    let mut first = None;
    let mut mark = f64::INFINITY;
    for sweep in 0..max_sweeps {
        old.copy_from_slice(&x);
        for &i in order {
            x[i] = b[i] + row_dot(&m[i], if gauss_seidel { &x } else { &old });
        }
        let (mut change, mut scale) = (0.0f64, 0.0f64);
        for (new, prev) in x.iter().zip(&old) {
            change = change.max((new - prev).abs());
            scale = scale.max(new.abs());
        }
        if !(change.is_finite() && scale.is_finite()) {
            return None;
        }
        if change == 0.0 {
            return Some(x);
        }
        let rate = change / last;
        if last.is_finite()
            && rate < 1.0
            && change * rate / (1.0 - rate) <= 4.0 * f64::EPSILON * scale
        {
            return Some(x);
        }
        if sweep % 100 == 99 {
            if change > 0.99 * mark {
                return None;
            }
            mark = change;
        }
        if change > 1e8 * *first.get_or_insert(change) {
            return None;
        }
        last = change;
    }
    None
}

/// Solve `A x = b` for a symmetric positive definite `A` by conjugate gradients with
/// a diagonal (Jacobi) preconditioner
///
/// Stops when the residual is below `rel_tol · ‖b‖`, or below the level rounding
/// error allows (a small multiple of `ε · ‖A‖ · ‖x‖`). Returns `None` after
/// `max_iter` iterations, or if A turns out not to be positive definite.
pub fn conjugate_gradient(
    a: &[Vec<(usize, f64)>],
    b: &[f64],
    rel_tol: f64,
    max_iter: usize,
) -> Option<Vec<f64>> {
    let n = b.len();
    let mut diag = vec![0.0f64; n];
    let mut a_norm = 0.0f64;
    for (i, row) in a.iter().enumerate() {
        for &(j, v) in row {
            if j == i {
                diag[i] += v;
            }
        }
        a_norm = a_norm.max(row.iter().map(|e| e.1.abs()).sum());
    }
    if diag.iter().any(|&d| d.is_nan() || d <= 0.0) {
        return None;
    }
    let b_norm = dot(b, b).sqrt();
    let mut x = vec![0.0f64; n];
    if b_norm == 0.0 {
        return Some(x);
    }
    let mut r = b.to_vec();
    let mut z: Vec<f64> = r.iter().zip(&diag).map(|(r, d)| r / d).collect();
    let mut p = z.clone();
    let mut rz = dot(&r, &z);
    let mut ap = vec![0.0f64; n];
    for _ in 0..max_iter {
        for (i, row) in a.iter().enumerate() {
            ap[i] = row_dot(row, &p);
        }
        let pap = dot(&p, &ap);
        if pap.is_nan() || pap <= 0.0 {
            return None;
        }
        let alpha = rz / pap;
        for i in 0..n {
            x[i] += alpha * p[i];
            r[i] -= alpha * ap[i];
        }
        let r_norm = dot(&r, &r).sqrt();
        let floor = 16.0 * f64::EPSILON * (a_norm * dot(&x, &x).sqrt() + b_norm);
        if r_norm <= rel_tol * b_norm || r_norm <= floor {
            return Some(x);
        }
        for i in 0..n {
            z[i] = r[i] / diag[i];
        }
        let rz_next = dot(&r, &z);
        let beta = rz_next / rz;
        rz = rz_next;
        for i in 0..n {
            p[i] = z[i] + beta * p[i];
        }
    }
    None
}

/// Nodes `0..n` of the graph with out-neighbors `out`, strongly connected component
/// by component, with every component before the components it points to
/// (Kosaraju's algorithm with explicit stacks)
///
/// Within a component the nodes follow the edges, in reverse postorder of a
/// depth-first search, so a Gauss–Seidel sweep in this order solves acyclic parts
/// exactly and carries values around a cycle in one sweep.
pub fn components_in_dependency_order(out: &[Vec<usize>]) -> Vec<usize> {
    let n = out.len();
    let mut back = vec![Vec::new(); n];
    for (u, targets) in out.iter().enumerate() {
        for &v in targets {
            back[v].push(u);
        }
    }
    // Finish order of a depth-first search; the last node to finish lies in a source
    // component
    let mut finished = Vec::with_capacity(n);
    let mut seen = vec![false; n];
    for start in 0..n {
        if seen[start] {
            continue;
        }
        seen[start] = true;
        let mut stack = vec![(start, 0usize)];
        while let Some(top) = stack.last_mut() {
            let u = top.0;
            if let Some(&v) = out[u].get(top.1) {
                top.1 += 1;
                if !seen[v] {
                    seen[v] = true;
                    stack.push((v, 0));
                }
            } else {
                finished.push(u);
                stack.pop();
            }
        }
    }
    // Searching the reversed graph in reverse finish order collects one component at
    // a time, sources first
    let mut component = vec![usize::MAX; n];
    let mut count = 0;
    for &start in finished.iter().rev() {
        if component[start] != usize::MAX {
            continue;
        }
        component[start] = count;
        let mut stack = vec![start];
        while let Some(u) = stack.pop() {
            for &v in &back[u] {
                if component[v] == usize::MAX {
                    component[v] = count;
                    stack.push(v);
                }
            }
        }
        count += 1;
    }
    let mut order: Vec<usize> = finished.into_iter().rev().collect();
    order.sort_by_key(|&u| component[u]);
    order
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dependency_order_puts_components_first() {
        // 0 -> {1, 2} cycle -> 3, and an isolated 4
        let out = vec![vec![1], vec![2], vec![1, 3], vec![], vec![]];
        let order = components_in_dependency_order(&out);
        let pos = |v: usize| order.iter().position(|&u| u == v).unwrap();
        assert_eq!(order.len(), 5);
        assert!(pos(0) < pos(1) && pos(0) < pos(2));
        assert!(pos(1) < pos(3) && pos(2) < pos(3));
        // A cycle entered at 0 is listed along its edges
        let out = vec![vec![1], vec![2], vec![3], vec![1]];
        assert_eq!(components_in_dependency_order(&out), vec![0, 1, 2, 3]);
    }

    #[test]
    fn fixed_point_solves_both_ways() {
        // x = b + M x with M = [[0, .5], [.25, 0]], b = [1, 1]: x = [12/7, 10/7]
        let m = vec![vec![(1, 0.5)], vec![(0, 0.25)]];
        for gs in [false, true] {
            let x = fixed_point(&m, &[1.0, 1.0], &[0, 1], gs, 1000).unwrap();
            assert!((x[0] - 12.0 / 7.0).abs() < 1e-14 && (x[1] - 10.0 / 7.0).abs() < 1e-14);
        }
        // Spectral radius 2: the iterates blow up
        let m = vec![vec![(1, 2.0)], vec![(0, 2.0)]];
        assert!(fixed_point(&m, &[1.0, 1.0], &[0, 1], false, 10_000).is_none());
    }

    #[test]
    fn conjugate_gradient_solves_a_path_laplacian() {
        // Path 0-1-2-3 grounded at 3: x_0 is the resistance 3
        let a = vec![
            vec![(0, 1.0), (1, -1.0)],
            vec![(0, -1.0), (1, 2.0), (2, -1.0)],
            vec![(1, -1.0), (2, 2.0)],
        ];
        let x = conjugate_gradient(&a, &[1.0, 0.0, 0.0], 1e-14, 100).unwrap();
        assert!((x[0] - 3.0).abs() < 1e-13);
    }
}
