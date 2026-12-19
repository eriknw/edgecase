//! Cholesky factorization of dense symmetric positive definite matrices, and their inverses
//!
//! nalgebra's `Cholesky` works a column at a time on one thread, so it runs at the speed of
//! memory rather than of arithmetic. These work a block of columns at a time, as LAPACK's
//! `dpotrf`, `dtrtri` and `dpotri` do, so most of the work is matrix products, split
//! between threads by fixed blocks of columns (so the results don't depend on the machine's
//! thread count).

use crate::algorithms::eigen::{add_product, view, view_mut};
use nalgebra::DMatrix;
use rayon::prelude::*;

/// Columns factored, inverted or multiplied together
const BLOCK: usize = 128;

/// Rows of a panel solved together on one thread
const PANEL_ROWS: usize = 64;

/// The lower Cholesky factor `L` of `a` (so `a = L Lᵀ`), with zeros above the diagonal, or
/// `None` when `a` isn't positive definite. Only the lower triangle of `a` is read.
pub(crate) fn cholesky(mut a: DMatrix<f64>) -> Option<DMatrix<f64>> {
    let n = a.nrows();
    assert_eq!(n, a.ncols(), "cholesky() needs a square matrix");
    let data = a.as_mut_slice();
    if !factor(data, n) {
        return None;
    }
    for j in 1..n {
        data[j * n..j * n + j].fill(0.0);
    }
    Some(a)
}

/// `L⁻¹` for a lower triangular `l` with a nonzero diagonal
pub(crate) fn lower_inverse(l: &DMatrix<f64>) -> DMatrix<f64> {
    let n = l.nrows();
    let l = l.as_slice();
    let mut y = vec![0.0; n * n];
    // Each block of columns of Y solves L Y = I for those columns of I, by blocks of rows
    // from the diagonal down
    y.par_chunks_mut(BLOCK * n)
        .enumerate()
        .for_each(|(bj, slab)| {
            let j0 = bj * BLOCK;
            let w = slab.len() / n;
            for c in 0..w {
                slab[c * n + j0 + c] = 1.0;
            }
            let mut solved = vec![0.0; BLOCK * w];
            let mut i0 = j0;
            while i0 < n {
                let ib = BLOCK.min(n - i0);
                // L_II Y_IJ = (I - L_I,<I Y_<I,J)_IJ, the right side already in place
                for c in 0..w {
                    let col = &mut slab[c * n..c * n + n];
                    for p in i0..i0 + ib {
                        let x = col[p] / l[p + p * n];
                        col[p] = x;
                        if x != 0.0 {
                            let lp = &l[p * n..p * n + n];
                            for i in p + 1..i0 + ib {
                                col[i] -= lp[i] * x;
                            }
                        }
                    }
                    solved[c * ib..c * ib + ib].copy_from_slice(&col[i0..i0 + ib]);
                }
                let i1 = i0 + ib;
                if i1 < n {
                    let mut below = view_mut(&mut slab[i1..], n - i1, w, 1, n);
                    let l_below = view(&l[i0 * n + i1..], n - i1, ib, 1, n);
                    add_product(&mut below, -1.0, &l_below, &view(&solved, ib, w, 1, ib));
                }
                i0 = i1;
            }
        });
    DMatrix::from_vec(n, n, y)
}

/// `(L Lᵀ)⁻¹ = L⁻ᵀ L⁻¹` from `y = L⁻¹` (lower triangular), exactly symmetric
pub(crate) fn inverse_from_lower_inverse(y: &DMatrix<f64>) -> DMatrix<f64> {
    let n = y.nrows();
    let y = y.as_slice();
    let mut x = vec![0.0; n * n];
    // X_IJ = Σ_{k ≥ i0} Y_kIᵀ Y_kJ for the blocks I at or below J, as Y is zero above its
    // diagonal
    x.par_chunks_mut(BLOCK * n)
        .enumerate()
        .for_each(|(bj, slab)| {
            let j0 = bj * BLOCK;
            let w = slab.len() / n;
            let mut i0 = j0;
            while i0 < n {
                let ib = BLOCK.min(n - i0);
                let mut tile = view_mut(&mut slab[i0..], ib, w, 1, n);
                let y_i = view(&y[i0 * n + i0..], ib, n - i0, n, 1);
                let y_j = view(&y[j0 * n + i0..], n - i0, w, 1, n);
                add_product(&mut tile, 1.0, &y_i, &y_j);
                i0 += ib;
            }
        });
    for j in 0..n {
        for i in j + 1..n {
            x[j + i * n] = x[i + j * n];
        }
    }
    DMatrix::from_vec(n, n, x)
}

/// The inverse of a symmetric positive definite `a`, or `None` when it isn't positive
/// definite. Only the lower triangle of `a` is read.
pub(crate) fn spd_inverse(a: DMatrix<f64>) -> Option<DMatrix<f64>> {
    let l = cholesky(a)?;
    Some(inverse_from_lower_inverse(&lower_inverse(&l)))
}

/// Overwrite the lower triangle of the column-major `n × n` matrix `a` with its Cholesky
/// factor, a block of columns at a time: factor the diagonal block, solve the panel below it,
/// then subtract the panel's product with itself from the rest. `false` when a pivot isn't
/// positive (or is NaN).
fn factor(a: &mut [f64], n: usize) -> bool {
    let mut diag = vec![0.0; BLOCK * BLOCK];
    let mut panel: Vec<f64> = Vec::new();
    let mut k = 0;
    while k < n {
        let nb = BLOCK.min(n - k);
        // The diagonal block, a column at a time
        for j in k..k + nb {
            let mut d = a[j + j * n];
            for p in k..j {
                let v = a[j + p * n];
                d -= v * v;
            }
            if d.is_nan() || d <= 0.0 {
                return false;
            }
            let d = d.sqrt();
            a[j + j * n] = d;
            for i in j + 1..k + nb {
                let mut s = a[i + j * n];
                for p in k..j {
                    s -= a[i + p * n] * a[j + p * n];
                }
                a[i + j * n] = s / d;
            }
        }
        let s = k + nb;
        if s == n {
            break;
        }
        // The panel below: X L_kkᵀ = A, solved by rows, in row-major order
        for j in 0..nb {
            for p in 0..=j {
                diag[j * nb + p] = a[k + j + (k + p) * n];
            }
        }
        let rows = n - s;
        panel.clear();
        panel.resize(rows * nb, 0.0);
        for j in 0..nb {
            let col = &a[(k + j) * n + s..(k + j) * n + n];
            for (r, &v) in col.iter().enumerate() {
                panel[r * nb + j] = v;
            }
        }
        let diag = &diag;
        panel.par_chunks_mut(PANEL_ROWS * nb).for_each(|chunk| {
            for x in chunk.chunks_mut(nb) {
                for j in 0..nb {
                    let lj = &diag[j * nb..j * nb + j];
                    let sum: f64 = x[..j].iter().zip(lj).map(|(a, b)| a * b).sum();
                    x[j] = (x[j] - sum) / diag[j * nb + j];
                }
            }
        });
        for j in 0..nb {
            let col = &mut a[(k + j) * n + s..(k + j) * n + n];
            for (r, v) in col.iter_mut().enumerate() {
                *v = panel[r * nb + j];
            }
        }
        // The rest, lower triangle (and the diagonal tiles whole), a block of columns at a time
        let (left, right) = a.split_at_mut(s * n);
        let left = &*left;
        right
            .par_chunks_mut(BLOCK * n)
            .enumerate()
            .for_each(|(bi, block)| {
                let j0 = s + bi * BLOCK;
                let cols = block.len() / n;
                let p = view(&left[k * n + j0..], n - j0, nb, 1, n);
                let p_top = view(&left[k * n + j0..], nb, cols, n, 1);
                let mut target = view_mut(&mut block[j0..], n - j0, cols, 1, n);
                add_product(&mut target, -1.0, &p, &p_top);
            });
        k = s;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A symmetric positive definite matrix: a path Laplacian plus a random diagonal shift
    fn spd(n: usize) -> DMatrix<f64> {
        let mut a = DMatrix::<f64>::zeros(n, n);
        for i in 0..n {
            a[(i, i)] = 1.0 + (i % 7) as f64 / 3.0;
            if i + 1 < n {
                a[(i, i)] += 1.0;
                a[(i + 1, i + 1)] += 1.0;
                a[(i, i + 1)] -= 1.0;
                a[(i + 1, i)] -= 1.0;
            }
            if i + 37 < n {
                a[(i, i)] += 0.5;
                a[(i + 37, i + 37)] += 0.5;
                a[(i, i + 37)] -= 0.5;
                a[(i + 37, i)] -= 0.5;
            }
        }
        a
    }

    #[test]
    fn test_factor_and_inverse_match_nalgebra() {
        // Sizes below, at and across block boundaries
        for n in [1, 5, 127, 128, 129, 300] {
            let a = spd(n);
            let l = cholesky(a.clone()).unwrap();
            let reference = a.clone().cholesky().unwrap();
            assert!((&l - reference.l()).amax() < 1e-12, "factor, n = {n}");
            let inv = spd_inverse(a.clone()).unwrap();
            assert!(
                (&inv - reference.inverse()).amax() < 1e-12,
                "inverse, n = {n}"
            );
            assert_eq!(inv, inv.transpose());
            let y = lower_inverse(&l);
            assert!((&l * &y - DMatrix::identity(n, n)).amax() < 1e-12);
        }
    }

    #[test]
    fn test_not_positive_definite() {
        let mut a = spd(200);
        a[(150, 150)] = -1.0;
        assert!(cholesky(a).is_none());
        let mut a = spd(10);
        a[(3, 3)] = f64::NAN;
        assert!(spd_inverse(a).is_none());
    }
}
