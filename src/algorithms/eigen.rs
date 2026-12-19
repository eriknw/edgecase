//! Eigenvalues of general (non-symmetric) real matrices
//!
//! nalgebra's `Schur` decomposition uses a purely relative deflation test and no
//! exceptional shifts, so it never converges on matrices that are common in graph
//! analysis: the adjacency matrix of a directed cycle (a permutation matrix) or of a
//! DAG (nilpotent, zero diagonal). This module follows the classic EISPACK pipeline
//! instead:
//!
//! 1. Isolate eigenvalues exposed by zero rows/columns (sources and sinks). For DAGs
//!    this peels away the whole matrix and yields exact zeros.
//! 2. Balance the remaining block with power-of-two diagonal scaling (`balanc`).
//! 3. Reduce to upper Hessenberg form (Householder, via nalgebra).
//! 4. Run the Francis double-shift QR iteration with exceptional shifts (`hqr`).
//!
//! It also has `symmetric_eigen()` and `symmetric_eigenvalues()`, replacements for
//! nalgebra's symmetric eigendecomposition, which can mismatch eigenvalues and
//! eigenvectors and is several times slower than LAPACK's.

use nalgebra::{Complex, DMatrix, DVector, Dyn, SymmetricEigen, ViewStorage, ViewStorageMut};
use rayon::prelude::*;

/// Maximum QR iterations spent on a single eigenvalue before giving up
const MAX_ITERATIONS_PER_EIGENVALUE: usize = 60;

/// Compute all eigenvalues of a square real matrix
///
/// Returns `None` if the QR iteration fails to converge. The eigenvalues are returned
/// in no particular order; complex eigenvalues appear in conjugate pairs.
pub fn general_eigenvalues(matrix: &DMatrix<f64>) -> Option<Vec<Complex<f64>>> {
    let n = matrix.nrows();
    assert_eq!(n, matrix.ncols(), "matrix must be square");

    let mut eigenvalues = Vec::with_capacity(n);
    let active = isolate_eigenvalues(matrix, &mut eigenvalues);
    if active.is_empty() {
        return Some(eigenvalues);
    }

    let m = active.len();
    let mut block = DMatrix::<f64>::from_fn(m, m, |i, j| matrix[(active[i], active[j])]);
    balance(&mut block);
    let hessenberg = nalgebra::linalg::Hessenberg::new(block).h();

    eigenvalues.extend(hessenberg_eigenvalues(&hessenberg)?);
    Some(eigenvalues)
}

/// Peel off indices whose row or column is zero off the diagonal
///
/// Removing such an index from the principal submatrix leaves a block-triangular
/// structure, so its diagonal entry is an exact eigenvalue. Returns the indices of
/// the block that still needs an iterative solve.
fn isolate_eigenvalues(matrix: &DMatrix<f64>, eigenvalues: &mut Vec<Complex<f64>>) -> Vec<usize> {
    let mut active: Vec<usize> = (0..matrix.nrows()).collect();

    loop {
        let isolated = active.iter().position(|&i| {
            let row_zero = active.iter().all(|&j| j == i || matrix[(i, j)] == 0.0);
            let col_zero = active.iter().all(|&j| j == i || matrix[(j, i)] == 0.0);
            row_zero || col_zero
        });

        match isolated {
            Some(pos) => {
                let i = active.remove(pos);
                eigenvalues.push(Complex::new(matrix[(i, i)], 0.0));
            }
            None => return active,
        }
    }
}

/// Balance a matrix in place with power-of-two diagonal similarity scaling
///
/// Port of EISPACK `balanc` (without the permutation step, handled by
/// `isolate_eigenvalues`). Scaling by powers of two introduces no rounding error and
/// improves the accuracy of the subsequent QR iteration.
fn balance(a: &mut DMatrix<f64>) {
    const RADIX: f64 = 2.0;
    let n = a.nrows();
    let radix_sq = RADIX * RADIX;

    let mut done = false;
    while !done {
        done = true;
        for i in 0..n {
            let mut c = 0.0;
            let mut r = 0.0;
            for j in 0..n {
                if j != i {
                    c += a[(j, i)].abs();
                    r += a[(i, j)].abs();
                }
            }
            if c == 0.0 || r == 0.0 {
                continue;
            }

            let s = c + r;
            let mut f = 1.0;
            let mut g = r / RADIX;
            while c < g {
                f *= RADIX;
                c *= radix_sq;
            }
            g = r * RADIX;
            while c > g {
                f /= RADIX;
                c /= radix_sq;
            }

            if (c + r) / f < 0.95 * s {
                done = false;
                let g = 1.0 / f;
                for j in 0..n {
                    a[(i, j)] *= g;
                }
                for j in 0..n {
                    a[(j, i)] *= f;
                }
            }
        }
    }
}

/// Eigenvalues of an upper Hessenberg matrix via Francis double-shift QR
///
/// Port of EISPACK `hqr`. Indices are 1-based internally to mirror the reference
/// algorithm exactly.
// Index loops mirror the published 1-based hqr algorithm, which addresses several
// rows at once; iterator rewrites would obscure it.
#[allow(clippy::needless_range_loop)]
fn hessenberg_eigenvalues(h: &DMatrix<f64>) -> Option<Vec<Complex<f64>>> {
    let n = h.nrows();
    let mut a = vec![vec![0.0_f64; n + 1]; n + 1];
    for i in 1..=n {
        for j in 1..=n {
            a[i][j] = h[(i - 1, j - 1)];
        }
    }
    let mut wr = vec![0.0_f64; n + 1];
    let mut wi = vec![0.0_f64; n + 1];

    let mut anorm = 0.0;
    for i in 1..=n {
        for j in i.saturating_sub(1).max(1)..=n {
            anorm += a[i][j].abs();
        }
    }

    let mut nn = n as isize;
    let mut t = 0.0;
    while nn >= 1 {
        let mut its = 0;
        loop {
            let nu = nn as usize;

            // Look for a single small subdiagonal element
            let mut l = nu;
            while l >= 2 {
                let mut s = a[l - 1][l - 1].abs() + a[l][l].abs();
                if s == 0.0 {
                    s = anorm;
                }
                if a[l][l - 1].abs() + s == s {
                    a[l][l - 1] = 0.0;
                    break;
                }
                l -= 1;
            }

            let mut x = a[nu][nu];
            if l == nu {
                // One root found
                wr[nu] = x + t;
                wi[nu] = 0.0;
                nn -= 1;
            } else {
                let mut y = a[nu - 1][nu - 1];
                let mut w = a[nu][nu - 1] * a[nu - 1][nu];
                if l == nu - 1 {
                    // Two roots found
                    let p = 0.5 * (y - x);
                    let q = p * p + w;
                    let mut z = q.abs().sqrt();
                    x += t;
                    if q >= 0.0 {
                        z = p + z.copysign(p);
                        wr[nu - 1] = x + z;
                        wr[nu] = x + z;
                        if z != 0.0 {
                            wr[nu] = x - w / z;
                        }
                        wi[nu - 1] = 0.0;
                        wi[nu] = 0.0;
                    } else {
                        wr[nu - 1] = x + p;
                        wr[nu] = x + p;
                        wi[nu - 1] = -z;
                        wi[nu] = z;
                    }
                    nn -= 2;
                } else {
                    // No roots found yet; continue iterating
                    if its == MAX_ITERATIONS_PER_EIGENVALUE {
                        return None;
                    }
                    if its > 0 && its % 10 == 0 {
                        // Exceptional shift to break cycles (e.g. permutation matrices)
                        t += x;
                        for i in 1..=nu {
                            a[i][i] -= x;
                        }
                        let s = a[nu][nu - 1].abs() + a[nu - 1][nu - 2].abs();
                        x = 0.75 * s;
                        y = x;
                        w = -0.4375 * s * s;
                    }
                    its += 1;

                    // Form shift and look for two consecutive small subdiagonal elements
                    let (mut p, mut q, mut r);
                    let mut m = nu - 2;
                    loop {
                        let z = a[m][m];
                        r = x - z;
                        let s = y - z;
                        p = (r * s - w) / a[m + 1][m] + a[m][m + 1];
                        q = a[m + 1][m + 1] - z - r - s;
                        r = a[m + 2][m + 1];
                        let s = p.abs() + q.abs() + r.abs();
                        p /= s;
                        q /= s;
                        r /= s;
                        if m == l {
                            break;
                        }
                        let u = a[m][m - 1].abs() * (q.abs() + r.abs());
                        let v = p.abs() * (a[m - 1][m - 1].abs() + z.abs() + a[m + 1][m + 1].abs());
                        if u + v == v {
                            break;
                        }
                        m -= 1;
                    }

                    for i in (m + 2)..=nu {
                        a[i][i - 2] = 0.0;
                        if i != m + 2 {
                            a[i][i - 3] = 0.0;
                        }
                    }

                    // Double QR step on rows l..nn and columns m..nn
                    for k in m..nu {
                        if k != m {
                            p = a[k][k - 1];
                            q = a[k + 1][k - 1];
                            r = 0.0;
                            if k != nu - 1 {
                                r = a[k + 2][k - 1];
                            }
                            x = p.abs() + q.abs() + r.abs();
                            if x != 0.0 {
                                p /= x;
                                q /= x;
                                r /= x;
                            }
                        }
                        let s = (p * p + q * q + r * r).sqrt().copysign(p);
                        if s != 0.0 {
                            if k == m {
                                if l != m {
                                    a[k][k - 1] = -a[k][k - 1];
                                }
                            } else {
                                a[k][k - 1] = -s * x;
                            }
                            p += s;
                            x = p / s;
                            y = q / s;
                            let z = r / s;
                            q /= p;
                            r /= p;
                            for j in k..=nu {
                                let mut p = a[k][j] + q * a[k + 1][j];
                                if k != nu - 1 {
                                    p += r * a[k + 2][j];
                                    a[k + 2][j] -= p * z;
                                }
                                a[k + 1][j] -= p * y;
                                a[k][j] -= p * x;
                            }
                            let mmin = nu.min(k + 3);
                            for i in l..=mmin {
                                let mut p = x * a[i][k] + y * a[i][k + 1];
                                if k != nu - 1 {
                                    p += z * a[i][k + 2];
                                    a[i][k + 2] -= p * r;
                                }
                                a[i][k + 1] -= p * q;
                                a[i][k] -= p;
                            }
                        }
                    }
                }
            }

            if nn < 1 || (l as isize) >= nn - 1 {
                break;
            }
        }
    }

    Some((1..=n).map(|i| Complex::new(wr[i], wi[i])).collect())
}

/// Most QL sweeps spent on a single eigenvalue before falling back to nalgebra
const MAX_QL_SWEEPS_PER_EIGENVALUE: usize = 60;

/// Columns reduced together in a panel of the tridiagonalization, and reflectors applied
/// together when forming its orthogonal factor
const BLOCK: usize = 32;

/// Matrix order from which the blocked steps run on several threads
const PARALLEL_ORDER: usize = 128;

/// Trailing size from which the symmetric matrix-vector product runs on several threads,
/// and the fixed number of parts it is split into (so the sums don't depend on the
/// machine's thread count)
const PARALLEL_PRODUCT: usize = 768;
const PRODUCT_PARTS: usize = 8;

/// Columns of Q updated together when applying a block of reflectors
const Q_COLUMNS: usize = 64;

/// Rows of the eigenvector matrix rotated together, and the rotations recorded before
/// they are applied
const ROTATED_ROWS: usize = 16;
const ROTATION_BATCH: usize = 1 << 20;

pub(crate) type View<'a> =
    nalgebra::Matrix<f64, Dyn, Dyn, ViewStorage<'a, f64, Dyn, Dyn, Dyn, Dyn>>;
pub(crate) type ViewMut<'a> =
    nalgebra::Matrix<f64, Dyn, Dyn, ViewStorageMut<'a, f64, Dyn, Dyn, Dyn, Dyn>>;

/// A `rows × cols` view of `data` with the given row and column strides
pub(crate) fn view(
    data: &[f64],
    rows: usize,
    cols: usize,
    row_stride: usize,
    col_stride: usize,
) -> View<'_> {
    View::from_slice_with_strides_generic(
        data,
        Dyn(rows),
        Dyn(cols),
        Dyn(row_stride),
        Dyn(col_stride),
    )
}

pub(crate) fn view_mut(
    data: &mut [f64],
    rows: usize,
    cols: usize,
    row_stride: usize,
    col_stride: usize,
) -> ViewMut<'_> {
    ViewMut::from_slice_with_strides_generic(
        data,
        Dyn(rows),
        Dyn(cols),
        Dyn(row_stride),
        Dyn(col_stride),
    )
}

/// `c += alpha a b`. nalgebra hands products whose sides all exceed 5 to matrixmultiply;
/// its own loop for the others misreads views whose rows aren't contiguous, so those are
/// done here.
pub(crate) fn add_product(c: &mut ViewMut, alpha: f64, a: &View, b: &View) {
    let (rows, inner, cols) = (a.nrows(), a.ncols(), b.ncols());
    if rows > 5 && inner > 5 && cols > 5 {
        c.gemm(alpha, a, b, 1.0);
        return;
    }
    for j in 0..cols {
        for l in 0..inner {
            let factor = alpha * b[(l, j)];
            for i in 0..rows {
                c[(i, j)] += a[(i, l)] * factor;
            }
        }
    }
}

/// Run `f` on each `size`-element chunk of `data` (with its index), on several threads
/// when `parallel`
fn for_each_chunk<F>(data: &mut [f64], size: usize, parallel: bool, f: F)
where
    F: Fn(usize, &mut [f64]) + Send + Sync,
{
    if parallel {
        data.par_chunks_mut(size)
            .enumerate()
            .for_each(|(i, chunk)| f(i, chunk));
    } else {
        data.chunks_mut(size)
            .enumerate()
            .for_each(|(i, chunk)| f(i, chunk));
    }
}

fn dot(x: &[f64], y: &[f64]) -> f64 {
    // Four running sums, so the loop vectorizes
    let mut acc = [0.0; 4];
    let (xs, ys) = (x.chunks_exact(4), y.chunks_exact(4));
    let (x_rest, y_rest) = (xs.remainder(), ys.remainder());
    for (a, b) in xs.zip(ys) {
        for t in 0..4 {
            acc[t] += a[t] * b[t];
        }
    }
    let mut sum = (acc[0] + acc[2]) + (acc[1] + acc[3]);
    for (a, b) in x_rest.iter().zip(y_rest) {
        sum += a * b;
    }
    sum
}

/// Columns `lo..hi` of `y = A x`, where `A` is the trailing block of the column-major `a`
/// from row and column `start`, read from its lower triangle. `y` holds rows `lo..` and is
/// added to.
// The four-column kernel indexes several columns at the same rows
#[allow(clippy::needless_range_loop)]
fn symmetric_product_columns(
    a: &[f64],
    n: usize,
    start: usize,
    x: &[f64],
    (lo, hi): (usize, usize),
    y: &mut [f64],
) {
    let m = n - start;
    let column = |j: usize| &a[(start + j) * n + start..(start + j) * n + n];
    let mut j = lo;
    // Four columns at a time, so each entry of y is loaded and stored once for four
    while j + 4 <= hi {
        let cols = [column(j), column(j + 1), column(j + 2), column(j + 3)];
        let xs = [x[j], x[j + 1], x[j + 2], x[j + 3]];
        let mut sums = [0.0; 4];
        for c in 0..4 {
            for r in j + c..j + 4 {
                let v = cols[c][r];
                y[r - lo] += v * xs[c];
                if r > j + c {
                    sums[c] += v * x[r];
                }
            }
        }
        let first = j + 4;
        let body = (m - first) / 4 * 4;
        let mut acc = [[0.0; 4]; 4];
        for r in (first..first + body).step_by(4) {
            let yr = &mut y[r - lo..r - lo + 4];
            let xr = &x[r..r + 4];
            let b = [
                &cols[0][r..r + 4],
                &cols[1][r..r + 4],
                &cols[2][r..r + 4],
                &cols[3][r..r + 4],
            ];
            for t in 0..4 {
                yr[t] += b[0][t] * xs[0] + b[1][t] * xs[1] + b[2][t] * xs[2] + b[3][t] * xs[3];
                for c in 0..4 {
                    acc[c][t] += b[c][t] * xr[t];
                }
            }
        }
        for r in first + body..m {
            let mut yv = 0.0;
            for c in 0..4 {
                let v = cols[c][r];
                yv += v * xs[c];
                sums[c] += v * x[r];
            }
            y[r - lo] += yv;
        }
        for c in 0..4 {
            y[j + c - lo] += sums[c] + (acc[c][0] + acc[c][2]) + (acc[c][1] + acc[c][3]);
        }
        j += 4;
    }
    for j in j..hi {
        let col = column(j);
        let xj = x[j];
        let mut sum = col[j] * xj;
        for r in j + 1..m {
            y[r - lo] += col[r] * xj;
            sum += col[r] * x[r];
        }
        y[j - lo] += sum;
    }
}

/// `y = A x` for the trailing block `A` of the column-major `a` from row and column
/// `start`, read from its lower triangle
fn symmetric_product(a: &[f64], n: usize, start: usize, x: &[f64], y: &mut [f64]) {
    let m = n - start;
    y[..m].fill(0.0);
    if m < PARALLEL_PRODUCT {
        symmetric_product_columns(a, n, start, x, (0, m), y);
        return;
    }
    // Split the columns into parts of about equal area of the triangle
    let total = (m * (m + 1) / 2) as f64;
    let mut bounds = vec![0];
    for p in 1..PRODUCT_PARTS {
        let after = total * (1.0 - p as f64 / PRODUCT_PARTS as f64);
        let j = m - ((2.0 * after).sqrt() as usize).min(m);
        bounds.push(j.max(bounds[p - 1]));
    }
    bounds.push(m);
    let partials: Vec<Vec<f64>> = (0..PRODUCT_PARTS)
        .into_par_iter()
        .map(|p| {
            let (lo, hi) = (bounds[p], bounds[p + 1]);
            let mut part = vec![0.0; m - lo];
            symmetric_product_columns(a, n, start, x, (lo, hi), &mut part);
            part
        })
        .collect();
    for (p, part) in partials.iter().enumerate() {
        for (yv, pv) in y[bounds[p]..m].iter_mut().zip(part) {
            *yv += pv;
        }
    }
}

/// Householder reduction of the symmetric column-major `a` (lower triangle read) to
/// tridiagonal form, as LAPACK's `dsytrd`: each panel of `BLOCK` columns is reduced with
/// matrix-vector products, then the rest of the matrix is updated with two matrix
/// products. Returns the diagonal, the off-diagonal and the reflectors' scale factors;
/// reflector `c` is left in `a[c + 2.., c]`, with an implicit 1 at row `c + 1`.
fn tridiagonalize(a: &mut [f64], n: usize) -> (Vec<f64>, Vec<f64>, Vec<f64>) {
    let mut d = vec![0.0; n];
    let mut e = vec![0.0; n.saturating_sub(1)];
    let mut tau = vec![0.0; n.saturating_sub(1)];
    // Column p holds w_p, with which the panel's reflectors update the matrix by
    // A - V Wᵀ - W Vᵀ
    let mut w = vec![0.0; n * BLOCK];
    let (mut wv, mut vv) = ([0.0; BLOCK], [0.0; BLOCK]);
    let mut k = 0;
    while k < n {
        let nb = BLOCK.min(n - k);
        for i in 0..nb {
            let c = k + i;
            // Bring column c up to date with the panel's earlier reflectors
            {
                let (left, right) = a.split_at_mut(c * n);
                let col = &mut right[..n];
                for p in 0..i {
                    let v = &left[(k + p) * n..(k + p) * n + n];
                    let wp = &w[p * n..p * n + n];
                    let (wc, vc) = (wp[c], v[c]);
                    for r in c..n {
                        col[r] -= v[r] * wc + wp[r] * vc;
                    }
                }
            }
            d[c] = a[c + c * n];
            if c + 1 == n {
                break;
            }
            // The reflector that zeroes the column below the subdiagonal
            let col = &mut a[c * n..c * n + n];
            let alpha = col[c + 1];
            let norm = dot(&col[c + 2..], &col[c + 2..]).sqrt();
            let (beta, t) = if norm == 0.0 {
                (alpha, 0.0)
            } else {
                let beta = -alpha.hypot(norm).copysign(alpha);
                let scale = 1.0 / (alpha - beta);
                for x in &mut col[c + 2..] {
                    *x *= scale;
                }
                (beta, (beta - alpha) / beta)
            };
            e[c] = beta;
            tau[c] = t;
            col[c + 1] = 1.0;
            let s = c + 1;
            let (w_done, w_rest) = w.split_at_mut(i * n);
            let wi = &mut w_rest[s..n];
            if t == 0.0 {
                wi.fill(0.0);
                continue;
            }
            // w = t (A v - V Wᵀ v - W Vᵀ v), then w -= (t/2)(wᵀv) v
            let v = &a[c * n + s..c * n + n];
            symmetric_product(a, n, s, v, wi);
            for p in 0..i {
                wv[p] = dot(&w_done[p * n + s..p * n + n], v);
                vv[p] = dot(&a[(k + p) * n + s..(k + p) * n + n], v);
            }
            for p in 0..i {
                let vp = &a[(k + p) * n + s..(k + p) * n + n];
                let wp = &w_done[p * n + s..p * n + n];
                for ((y, vr), wr) in wi.iter_mut().zip(vp).zip(wp) {
                    *y -= vr * wv[p] + wr * vv[p];
                }
            }
            for y in wi.iter_mut() {
                *y *= t;
            }
            let shift = -0.5 * t * dot(wi, v);
            for (y, vr) in wi.iter_mut().zip(v) {
                *y += shift * vr;
            }
        }
        // Update the lower triangle of the rest, a block of columns at a time
        let s = k + nb;
        if s < n {
            let (left, right) = a.split_at_mut(s * n);
            let (left, w) = (&*left, &w);
            for_each_chunk(right, BLOCK * n, n >= PARALLEL_ORDER, |bi, block| {
                let j0 = s + bi * BLOCK;
                let (rows, cols) = (n - j0, block.len() / n);
                let v = view(&left[k * n + j0..], rows, nb, 1, n);
                let wr = view(&w[j0..], rows, nb, 1, n);
                let w_top = view(&w[j0..], nb, cols, n, 1);
                let v_top = view(&left[k * n + j0..], nb, cols, n, 1);
                let mut target = view_mut(&mut block[j0..], rows, cols, 1, n);
                add_product(&mut target, -1.0, &v, &w_top);
                add_product(&mut target, -1.0, &wr, &v_top);
            });
        }
        for c in k..(k + nb).min(n - 1) {
            a[c + 1 + c * n] = e[c];
        }
        k += nb;
    }
    (d, e, tau)
}

/// The orthogonal factor `Q = H_0 H_1 ... H_{n-2}` of `tridiagonalize`, column-major, as
/// LAPACK's `dorgtr`: blocks of reflectors are applied together as `I - V T Vᵀ`
fn tridiagonal_factor(a: &[f64], tau: &[f64], n: usize) -> Vec<f64> {
    let mut q = vec![0.0; n * n];
    for i in 0..n {
        q[i + i * n] = 1.0;
    }
    let mut v = vec![0.0; n * (BLOCK + 6)];
    let mut b1 = n.saturating_sub(1);
    while b1 > 0 {
        // The last block applied takes up any remainder, as tiny blocks multiply slowly
        let b0 = if b1 < BLOCK + 6 { 0 } else { b1 - BLOCK };
        let (b, m) = (b1 - b0, n - b0 - 1);
        // V holds the block's reflectors on rows b0 + 1..
        for j in 0..b {
            let c = b0 + j;
            let col = &mut v[j * m..j * m + m];
            col[..j].fill(0.0);
            col[j] = 1.0;
            col[j + 1..].copy_from_slice(&a[c * n + c + 2..c * n + n]);
        }
        // The upper triangular T, as LAPACK's `dlarft`
        let mut t = vec![0.0; b * b];
        for j in 0..b {
            let tj = tau[b0 + j];
            t[j + j * b] = tj;
            let vj = &v[j * m..j * m + m];
            let g: Vec<f64> = (0..j)
                .map(|l| -tj * dot(&v[l * m..l * m + m], vj))
                .collect();
            for r in 0..j {
                t[r + j * b] = (r..j).map(|l| t[r + l * b] * g[l]).sum();
            }
        }
        // Only rows and columns b0 + 1.. of Q change; update them a block of columns at a time
        let (v, t) = (&v, &t);
        for_each_chunk(
            &mut q[(b0 + 1) * n..],
            Q_COLUMNS * n,
            n >= PARALLEL_ORDER,
            |_, block| {
                let cols = block.len() / n;
                let vm = view(v, m, b, 1, m);
                let vt = view(v, b, m, m, 1);
                let mut qs = view_mut(&mut block[b0 + 1..], m, cols, 1, n);
                let mut x = vec![0.0; b * cols];
                add_product(
                    &mut view_mut(&mut x, b, cols, 1, b),
                    1.0,
                    &vt,
                    &qs.as_view(),
                );
                let mut y = vec![0.0; b * cols];
                let tm = view(t, b, b, 1, b);
                add_product(
                    &mut view_mut(&mut y, b, cols, 1, b),
                    1.0,
                    &tm,
                    &view(&x, b, cols, 1, b),
                );
                add_product(&mut qs, -1.0, &vm, &view(&y, b, cols, 1, b));
            },
        );
        b1 = b0;
    }
    q
}

/// The length of `(a, b)`; `hypot` is slow, so only where squaring could overflow or
/// underflow
#[inline]
fn pythag(a: f64, b: f64) -> f64 {
    let h = (a * a + b * b).sqrt();
    if h > 1e-150 && h < 1e150 {
        h
    } else {
        a.hypot(b)
    }
}

/// The plane rotations of the QL iteration, recorded sweep by sweep and applied to the
/// rows of the eigenvector matrix in batches
struct Rotations<'a> {
    /// The eigenvector matrix, row-major
    rows: &'a mut [f64],
    n: usize,
    /// For each sweep, the column of its first rotation and where its rotations start
    sweeps: Vec<(usize, usize)>,
    /// Each rotation's cosine and sine
    cs: Vec<(f64, f64)>,
}

impl Rotations<'_> {
    fn begin_sweep(&mut self, top: usize) {
        self.sweeps.push((top, self.cs.len()));
    }

    fn end_sweep(&mut self) {
        if self.cs.len() >= ROTATION_BATCH {
            self.apply();
        }
    }

    /// Apply the recorded rotations. Rows are rotated independently, so each block of
    /// `ROTATED_ROWS` rows takes all of them while it sits in cache, with the rows
    /// interleaved so the work runs across them.
    fn apply(&mut self) {
        if self.cs.is_empty() {
            return;
        }
        let (n, sweeps, cs) = (self.n, &self.sweeps, &self.cs);
        for_each_chunk(
            self.rows,
            ROTATED_ROWS * n,
            n >= PARALLEL_ORDER,
            |_, rows| {
                let count = rows.len() / n;
                let mut buf = vec![0.0; n * ROTATED_ROWS];
                for r in 0..count {
                    for col in 0..n {
                        buf[col * ROTATED_ROWS + r] = rows[r * n + col];
                    }
                }
                for (idx, &(top, start)) in sweeps.iter().enumerate() {
                    let end = sweeps.get(idx + 1).map_or(cs.len(), |s| s.1);
                    if end == start {
                        continue;
                    }
                    // A sweep rotates columns (i, i + 1) for i = top, top - 1, ...; column i + 1
                    // is final after its rotation, so the new column i is carried along
                    let mut x = [0.0; ROTATED_ROWS];
                    x.copy_from_slice(&buf[(top + 1) * ROTATED_ROWS..(top + 2) * ROTATED_ROWS]);
                    let mut i = top + 1;
                    for &(c, s) in &cs[start..end] {
                        i -= 1;
                        let (before, after) = buf.split_at_mut((i + 1) * ROTATED_ROWS);
                        let zi = &before[i * ROTATED_ROWS..];
                        let zj = &mut after[..ROTATED_ROWS];
                        for t in 0..ROTATED_ROWS {
                            let v = zi[t];
                            zj[t] = s.mul_add(v, c * x[t]);
                            x[t] = c.mul_add(v, -s * x[t]);
                        }
                    }
                    buf[i * ROTATED_ROWS..(i + 1) * ROTATED_ROWS].copy_from_slice(&x);
                }
                for r in 0..count {
                    for col in 0..n {
                        rows[r * n + col] = buf[col * ROTATED_ROWS + r];
                    }
                }
            },
        );
        self.sweeps.clear();
        self.cs.clear();
    }
}

/// Diagonalize the symmetric tridiagonal matrix with diagonal `d` and off-diagonal `e`
/// (`e[i]` couples `d[i]` and `d[i + 1]`; `e` has a trailing zero) by the implicit QL
/// iteration (EISPACK's `tql2`), leaving the eigenvalues in `d`. The rotations are
/// recorded in `rotations` if given. Returns `false` if it fails to converge.
fn tridiagonal_ql(d: &mut [f64], e: &mut [f64], mut rotations: Option<&mut Rotations>) -> bool {
    let n = d.len();
    let norm = (0..n).fold(0.0f64, |acc, i| acc.max(d[i].abs() + e[i].abs()));
    let tol = f64::EPSILON * norm;

    for l in 0..n {
        let mut sweeps = 0;
        loop {
            // Find the first negligible coupling at or after l
            let mut m = l;
            while m + 1 < n && e[m].abs() > tol {
                m += 1;
            }
            if m == l {
                break;
            }
            sweeps += 1;
            if sweeps > MAX_QL_SWEEPS_PER_EIGENVALUE {
                return false;
            }
            if let Some(rot) = rotations.as_deref_mut() {
                rot.begin_sweep(m - 1);
            }
            // Wilkinson-style shift from the leading 2x2 block
            let mut g = (d[l + 1] - d[l]) / (2.0 * e[l]);
            let mut r = pythag(g, 1.0);
            g = d[m] - d[l] + e[l] / (g + r.copysign(g));
            let (mut s, mut c, mut p) = (1.0, 1.0, 0.0);
            let mut split = false;
            for i in (l..m).rev() {
                let f = s * e[i];
                let b = c * e[i];
                r = pythag(f, g);
                e[i + 1] = r;
                if r == 0.0 {
                    // The block split during the sweep; start over on the smaller one
                    d[i + 1] -= p;
                    e[m] = 0.0;
                    split = true;
                    break;
                }
                s = f / r;
                c = g / r;
                g = d[i + 1] - p;
                r = (d[i] - g) * s + 2.0 * c * b;
                p = s * r;
                d[i + 1] = g + p;
                g = c * r - b;
                if let Some(rot) = rotations.as_deref_mut() {
                    rot.cs.push((c, s));
                }
            }
            if let Some(rot) = rotations.as_deref_mut() {
                rot.end_sweep();
            }
            if split {
                continue;
            }
            d[l] -= p;
            e[l] = g;
            e[m] = 0.0;
        }
    }
    true
}

/// Eigenvalues and eigenvectors of a real symmetric matrix
///
/// A drop-in for `nalgebra::SymmetricEigen::new` wherever the eigenvectors are used.
/// nalgebra 0.33 can pair a 2x2 block's eigenvalues with each other's eigenvectors
/// (its issue #1109, fixed in 0.34, which needs a newer Rust than our MSRV): on the
/// football Laplacian, `λ₂` came back with the constant eigenvector. Its reduction to
/// tridiagonal form is also unblocked, and several times slower than LAPACK's. This
/// reduces the matrix in blocks (as LAPACK's `dsytrd`), forms the orthogonal factor in
/// blocks, and diagonalizes the tridiagonal matrix with the implicit QL iteration
/// (EISPACK's `tql2`), applying its rotations to the eigenvectors in batches.
/// Eigenvalues are in no particular order, column `j` of `eigenvectors` belonging to
/// `eigenvalues[j]`.
pub fn symmetric_eigen(matrix: DMatrix<f64>) -> SymmetricEigen<f64, Dyn> {
    let n = matrix.nrows();
    assert_eq!(n, matrix.ncols(), "matrix must be square");
    if n <= 1 {
        return SymmetricEigen {
            eigenvectors: DMatrix::identity(n, n),
            eigenvalues: matrix.diagonal(),
        };
    }
    let mut a = matrix.as_slice().to_vec();
    let (mut d, e, tau) = tridiagonalize(&mut a, n);
    let q = tridiagonal_factor(&a, &tau, n);
    drop(a);
    // The rotations act on rows of Q, so lay it out by rows
    let mut rows = vec![0.0; n * n];
    for c in 0..n {
        for r in 0..n {
            rows[c + r * n] = q[r + c * n];
        }
    }
    drop(q);
    let mut e: Vec<f64> = e.into_iter().chain(std::iter::once(0.0)).collect();
    let mut rotations = Rotations {
        rows: &mut rows,
        n,
        sweeps: Vec::new(),
        cs: Vec::new(),
    };
    if !tridiagonal_ql(&mut d, &mut e, Some(&mut rotations)) {
        return SymmetricEigen::new(matrix);
    }
    rotations.apply();
    SymmetricEigen {
        eigenvectors: DMatrix::from_row_slice(n, n, &rows),
        eigenvalues: DVector::from_vec(d),
    }
}

/// Eigenvalues of a real symmetric matrix, in no particular order
///
/// The eigenvalue half of `symmetric_eigen()`, for callers that need no eigenvectors:
/// those are most of its work.
pub fn symmetric_eigenvalues(matrix: DMatrix<f64>) -> Vec<f64> {
    let n = matrix.nrows();
    assert_eq!(n, matrix.ncols(), "matrix must be square");
    if n <= 1 {
        return matrix.diagonal().iter().copied().collect();
    }
    let mut a = matrix.as_slice().to_vec();
    let (mut d, e, _) = tridiagonalize(&mut a, n);
    let mut e: Vec<f64> = e.into_iter().chain(std::iter::once(0.0)).collect();
    if tridiagonal_ql(&mut d, &mut e, None) {
        d
    } else {
        matrix.symmetric_eigenvalues().iter().copied().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Match computed eigenvalues to expected ones as multisets
    fn assert_spectrum(actual: &[Complex<f64>], expected: &[Complex<f64>], tol: f64) {
        assert_eq!(actual.len(), expected.len());
        let mut remaining: Vec<Complex<f64>> = expected.to_vec();
        for value in actual {
            let (idx, dist) = remaining
                .iter()
                .enumerate()
                .map(|(i, e)| (i, (value - e).norm()))
                .min_by(|a, b| a.1.total_cmp(&b.1))
                .unwrap();
            assert!(
                dist < tol,
                "{} not in expected spectrum {:?}",
                value,
                expected
            );
            remaining.remove(idx);
        }
    }

    fn real(values: &[f64]) -> Vec<Complex<f64>> {
        values.iter().map(|&v| Complex::new(v, 0.0)).collect()
    }

    fn cycle(n: usize) -> DMatrix<f64> {
        DMatrix::from_fn(n, n, |i, j| if j == (i + 1) % n { 1.0 } else { 0.0 })
    }

    #[test]
    fn test_one_by_one() {
        let m = DMatrix::from_row_slice(1, 1, &[4.5]);
        assert_spectrum(&general_eigenvalues(&m).unwrap(), &real(&[4.5]), 1e-12);
    }

    #[test]
    fn test_zero_matrix() {
        let m = DMatrix::<f64>::zeros(4, 4);
        assert_spectrum(&general_eigenvalues(&m).unwrap(), &real(&[0.0; 4]), 1e-12);
    }

    #[test]
    fn test_rotation_has_complex_pair() {
        let m = DMatrix::from_row_slice(2, 2, &[0.0, -1.0, 1.0, 0.0]);
        let expected = vec![Complex::new(0.0, 1.0), Complex::new(0.0, -1.0)];
        assert_spectrum(&general_eigenvalues(&m).unwrap(), &expected, 1e-12);
    }

    #[test]
    fn test_directed_cycles_are_roots_of_unity() {
        for n in 2..=12 {
            let expected: Vec<Complex<f64>> = (0..n)
                .map(|k| Complex::from_polar(1.0, 2.0 * std::f64::consts::PI * k as f64 / n as f64))
                .collect();
            let values = general_eigenvalues(&cycle(n)).expect("cycle should converge");
            assert_spectrum(&values, &expected, 1e-9);
        }
    }

    #[test]
    fn test_nilpotent_jordan_block_is_exact() {
        // Shift matrix: isolated by zero rows/columns, so eigenvalues are exact zeros
        let n = 20;
        let m = DMatrix::from_fn(n, n, |i, j| if j == i + 1 { 1.0 } else { 0.0 });
        for v in general_eigenvalues(&m).unwrap() {
            assert_eq!(v, Complex::new(0.0, 0.0));
        }
    }

    #[test]
    fn test_triangular_reads_diagonal() {
        let m = DMatrix::from_row_slice(3, 3, &[1.0, 2.0, 3.0, 0.0, -4.0, 5.0, 0.0, 0.0, 6.0]);
        assert_spectrum(
            &general_eigenvalues(&m).unwrap(),
            &real(&[1.0, -4.0, 6.0]),
            1e-12,
        );
    }

    #[test]
    fn test_companion_matrix_roots() {
        // (x - 1)(x + 2)(x - 3)(x^2 + 1) = x^5 - 2x^4 - 4x^3 + 4x^2 - 5x + 6
        let coeffs = [-2.0, -4.0, 4.0, -5.0, 6.0];
        let n = coeffs.len();
        let m = DMatrix::from_fn(n, n, |i, j| {
            if i == 0 {
                -coeffs[j]
            } else if j == i - 1 {
                1.0
            } else {
                0.0
            }
        });
        let expected = vec![
            Complex::new(1.0, 0.0),
            Complex::new(-2.0, 0.0),
            Complex::new(3.0, 0.0),
            Complex::new(0.0, 1.0),
            Complex::new(0.0, -1.0),
        ];
        assert_spectrum(&general_eigenvalues(&m).unwrap(), &expected, 1e-9);
    }

    #[test]
    fn test_symmetric_matches_symmetric_solver() {
        let n = 12;
        let m = DMatrix::from_fn(n, n, |i, j| ((i * 7 + j * 7 + i * j) % 5) as f64 - 2.0);
        let expected: Vec<f64> = nalgebra::SymmetricEigen::new(m.clone())
            .eigenvalues
            .iter()
            .copied()
            .collect();
        assert_spectrum(&general_eigenvalues(&m).unwrap(), &real(&expected), 1e-8);
    }

    #[test]
    fn test_badly_scaled_matrix() {
        // Similar to diag(1, 2, 3) under a wildly scaled diagonal similarity
        let d = [1e-6, 1.0, 1e6];
        let base = DMatrix::from_row_slice(3, 3, &[1.0, 1.0, 1.0, 0.0, 2.0, 1.0, 0.0, 1e-3, 3.0]);
        let expected: Vec<Complex<f64>> = general_eigenvalues(&base).unwrap();
        let scaled = DMatrix::from_fn(3, 3, |i, j| base[(i, j)] * d[i] / d[j]);
        assert_spectrum(&general_eigenvalues(&scaled).unwrap(), &expected, 1e-8);
    }

    #[test]
    fn test_trace_and_determinant_preserved() {
        // Pseudo-random dense matrix: sum of eigenvalues = trace, product = determinant
        let n = 15;
        let mut state: u64 = 12345;
        let m = DMatrix::from_fn(n, n, |_, _| {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((state >> 33) as f64 / (1u64 << 31) as f64) - 0.5
        });
        let values = general_eigenvalues(&m).unwrap();
        let sum: Complex<f64> = values.iter().sum();
        let product: Complex<f64> = values.iter().product();
        assert!((sum.re - m.trace()).abs() < 1e-9 && sum.im.abs() < 1e-9);
        let det = m.clone().determinant();
        assert!((product.re - det).abs() < 1e-8 * det.abs().max(1.0) && product.im.abs() < 1e-8);
    }

    /// Largest entries of `M V - V Λ` and `VᵀV - I`
    fn symmetric_errors(m: &DMatrix<f64>) -> (f64, f64) {
        let n = m.nrows();
        let eig = symmetric_eigen(m.clone());
        let v = &eig.eigenvectors;
        let residual = (m * v - v * DMatrix::from_diagonal(&eig.eigenvalues)).amax();
        let orthogonality = (v.transpose() * v - DMatrix::<f64>::identity(n, n)).amax();
        (residual, orthogonality)
    }

    #[test]
    fn test_symmetric_eigen_pairs_values_with_vectors() {
        // nalgebra issue #1109: SymmetricEigen mismatches eigenvalues and eigenvectors
        let m = DMatrix::from_row_slice(
            4,
            4,
            &[
                -19884.07, -10.07188, 11.277279, -188560.63, -10.07188, 12.518197, 1.3770627,
                -102.97504, 11.277279, 1.3770627, 14.587362, 113.26099, -188560.63, -102.97504,
                113.26099, -1788112.3,
            ],
        );
        let (residual, orthogonality) = symmetric_errors(&m);
        assert!(residual < 1e-8 * 1788112.3, "residual {}", residual);
        assert!(orthogonality < 1e-12);

        for n in [1, 2, 3, 8, 40] {
            let a = DMatrix::from_fn(n, n, |i, j| ((i * 7 + j * 3 + i * j) % 11) as f64 - 5.0);
            let (residual, orthogonality) = symmetric_errors(&(&a + a.transpose()));
            assert!(residual < 1e-11 && orthogonality < 1e-12, "n = {}", n);
        }
        // Repeated eigenvalues: the complete graph K6 (5, then -1 five times)
        let k = DMatrix::from_fn(6, 6, |i, j| if i == j { 0.0 } else { 1.0 });
        let (residual, orthogonality) = symmetric_errors(&k);
        assert!(residual < 1e-12 && orthogonality < 1e-12);
        assert_eq!(symmetric_eigen(DMatrix::zeros(0, 0)).eigenvalues.len(), 0);
    }

    /// A random sparse graph's adjacency matrix with a few heavier weights, so the
    /// spectrum has both clusters and outliers
    fn random_graph(n: usize, seed: u64) -> DMatrix<f64> {
        let mut state = seed;
        let mut next = || {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (state >> 33) as f64 / (1u64 << 31) as f64
        };
        let mut a = DMatrix::zeros(n, n);
        for i in 0..n {
            for j in 0..i {
                if next() < 8.0 / n as f64 {
                    let w = if next() < 0.1 {
                        1.0 + 9.0 * next()
                    } else {
                        1.0
                    };
                    a[(i, j)] = w;
                    a[(j, i)] = w;
                }
            }
        }
        a
    }

    fn sorted(mut values: Vec<f64>) -> Vec<f64> {
        values.sort_by(|a, b| a.total_cmp(b));
        values
    }

    #[test]
    fn test_symmetric_eigen_blocked_sizes() {
        // Sizes around the panel width, and ones large enough for the threaded steps
        for n in [31, 32, 33, 37, 38, 39, 70, 129, 300, 800] {
            let a = random_graph(n, n as u64);
            let scale = a.amax().max(1.0) * n as f64;
            let (residual, orthogonality) = symmetric_errors(&a);
            assert!(residual < 1e-13 * scale, "n = {}: residual {}", n, residual);
            assert!(
                orthogonality < 1e-12,
                "n = {}: orthogonality {}",
                n,
                orthogonality
            );
        }
        // A star: one reflector does all the work, the rest are trivial
        let n = 200;
        let star = DMatrix::from_fn(n, n, |i, j| if (i == 0) != (j == 0) { 1.0 } else { 0.0 });
        let (residual, orthogonality) = symmetric_errors(&star);
        assert!(residual < 1e-12 && orthogonality < 1e-12);
    }

    #[test]
    fn test_symmetric_eigenvalues_match_eigen() {
        for n in [0, 1, 2, 5, 40, 129, 300] {
            let a = random_graph(n, 7 + n as u64);
            let values = sorted(symmetric_eigenvalues(a.clone()));
            let with_vectors = sorted(
                symmetric_eigen(a.clone())
                    .eigenvalues
                    .iter()
                    .copied()
                    .collect(),
            );
            // nalgebra panics on an empty matrix
            let reference = match n {
                0 => Vec::new(),
                _ => sorted(a.symmetric_eigenvalues().iter().copied().collect()),
            };
            assert_eq!(values.len(), n);
            for ((x, y), z) in values.iter().zip(&with_vectors).zip(&reference) {
                assert!((x - y).abs() < 1e-11 && (x - z).abs() < 1e-11, "n = {}", n);
            }
        }
        // The path P_n: 2 cos(πk / (n + 1))
        let n = 100;
        let path = DMatrix::from_fn(n, n, |i, j| if i.abs_diff(j) == 1 { 1.0 } else { 0.0 });
        let values = sorted(symmetric_eigenvalues(path));
        for (k, v) in values.iter().enumerate() {
            let expected = -2.0 * (std::f64::consts::PI * (k + 1) as f64 / (n + 1) as f64).cos();
            assert!((v - expected).abs() < 1e-12);
        }
    }
}
