//! Weisfeiler-Lehman relabeling, for the graph and subgraph hashes.
//!
//! Each round relabels every node with a hash of its label followed by its neighbors'
//! labels, sorted. Labels follow NetworkX's `weisfeiler_lehman_graph_hash()` exactly, so the
//! hashes match NetworkX's: parallel edges collapse to the one with the lowest ID, a
//! self-loop adds 2 to the degree, and the hash is the hex BLAKE2b digest (RFC 7693, written
//! out here) of the label's ASCII bytes.

use crate::graph::Graph;
use pyo3::prelude::*;
use rayon::prelude::*;
use rustc_hash::FxHashMap;

const IV: [u64; 8] = [
    0x6a09_e667_f3bc_c908,
    0xbb67_ae85_84ca_a73b,
    0x3c6e_f372_fe94_f82b,
    0xa54f_f53a_5f1d_36f1,
    0x510e_527f_ade6_82d1,
    0x9b05_688c_2b3e_6c1f,
    0x1f83_d9ab_fb41_bd6b,
    0x5be0_cd19_137e_2179,
];

/// The message word order of each of the 12 rounds
const SIGMA: [[usize; 16]; 12] = [
    [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15],
    [14, 10, 4, 8, 9, 15, 13, 6, 1, 12, 0, 2, 11, 7, 5, 3],
    [11, 8, 12, 0, 5, 2, 15, 13, 10, 14, 3, 6, 7, 1, 9, 4],
    [7, 9, 3, 1, 13, 12, 11, 14, 2, 6, 5, 10, 4, 0, 15, 8],
    [9, 0, 5, 7, 2, 4, 10, 15, 14, 1, 11, 12, 6, 8, 3, 13],
    [2, 12, 6, 10, 0, 11, 8, 3, 4, 13, 7, 5, 15, 14, 1, 9],
    [12, 5, 1, 15, 14, 13, 4, 10, 0, 7, 6, 3, 9, 2, 8, 11],
    [13, 11, 7, 14, 12, 1, 3, 9, 5, 0, 15, 4, 8, 6, 2, 10],
    [6, 15, 14, 9, 11, 3, 0, 8, 12, 2, 13, 7, 1, 4, 10, 5],
    [10, 2, 8, 4, 7, 6, 1, 5, 15, 11, 9, 14, 3, 12, 13, 0],
    [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15],
    [14, 10, 4, 8, 9, 15, 13, 6, 1, 12, 0, 2, 11, 7, 5, 3],
];

#[inline(always)]
fn mix(v: &mut [u64; 16], (a, b, c, d): (usize, usize, usize, usize), x: u64, y: u64) {
    v[a] = v[a].wrapping_add(v[b]).wrapping_add(x);
    v[d] = (v[d] ^ v[a]).rotate_right(32);
    v[c] = v[c].wrapping_add(v[d]);
    v[b] = (v[b] ^ v[c]).rotate_right(24);
    v[a] = v[a].wrapping_add(v[b]).wrapping_add(y);
    v[d] = (v[d] ^ v[a]).rotate_right(16);
    v[c] = v[c].wrapping_add(v[d]);
    v[b] = (v[b] ^ v[c]).rotate_right(63);
}

/// Fold a 128-byte block into the state; `count` is the bytes hashed so far, this block's
/// included
fn compress(h: &mut [u64; 8], block: &[u8; 128], count: u128, last: bool) {
    let mut m = [0u64; 16];
    for (i, word) in m.iter_mut().enumerate() {
        *word = u64::from_le_bytes(block[8 * i..8 * i + 8].try_into().unwrap());
    }
    let mut v = [0u64; 16];
    v[..8].copy_from_slice(h);
    v[8..].copy_from_slice(&IV);
    v[12] ^= count as u64;
    v[13] ^= (count >> 64) as u64;
    if last {
        v[14] = !v[14];
    }
    for s in &SIGMA {
        mix(&mut v, (0, 4, 8, 12), m[s[0]], m[s[1]]);
        mix(&mut v, (1, 5, 9, 13), m[s[2]], m[s[3]]);
        mix(&mut v, (2, 6, 10, 14), m[s[4]], m[s[5]]);
        mix(&mut v, (3, 7, 11, 15), m[s[6]], m[s[7]]);
        mix(&mut v, (0, 5, 10, 15), m[s[8]], m[s[9]]);
        mix(&mut v, (1, 6, 11, 12), m[s[10]], m[s[11]]);
        mix(&mut v, (2, 7, 8, 13), m[s[12]], m[s[13]]);
        mix(&mut v, (3, 4, 9, 14), m[s[14]], m[s[15]]);
    }
    for i in 0..8 {
        h[i] ^= v[i] ^ v[i + 8];
    }
}

/// The unkeyed BLAKE2b digest of `data`, `size` bytes long (1 to 64), in lowercase hex, as
/// Python's `hashlib.blake2b(data, digest_size=size).hexdigest()`
fn blake2b_hex(data: &[u8], size: usize) -> String {
    let mut h = IV;
    h[0] ^= 0x0101_0000 ^ size as u64;
    let mut block = [0u8; 128];
    let mut done = 0;
    // The last block is flagged, so it may be full but not empty (unless the data is)
    while data.len() - done > 128 {
        block.copy_from_slice(&data[done..done + 128]);
        done += 128;
        compress(&mut h, &block, done as u128, false);
    }
    let rest = &data[done..];
    block = [0u8; 128];
    block[..rest.len()].copy_from_slice(rest);
    compress(&mut h, &block, data.len() as u128, true);
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(2 * size);
    for byte in h.iter().flat_map(|w| w.to_le_bytes()).take(size) {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 15) as usize] as char);
    }
    out
}

fn value_err<T>(msg: impl Into<String>) -> PyResult<T> {
    Err(pyo3::exceptions::PyValueError::new_err(msg.into()))
}

/// Each node's distinct neighbors, as positions in the node IDs, with the edge (the one with
/// the lowest ID among parallel edges) to each
fn collapse(lists: Vec<Vec<(usize, u64)>>) -> Vec<Vec<(usize, u64)>> {
    lists
        .into_iter()
        .map(|mut list| {
            list.sort_unstable();
            list.dedup_by_key(|entry| entry.0);
            list
        })
        .collect()
}

/// The neighbor part of a node's new label: its neighbors' labels, each after `prefix` and
/// (with edge labels) the edge's label, sorted and joined
fn neighbor_part(
    out: &mut String,
    nbrs: &[(usize, u64)],
    labels: &[String],
    edge_labels: Option<&FxHashMap<u64, String>>,
    prefix: &str,
) -> PyResult<()> {
    match edge_labels {
        None => {
            // Every entry has the same prefix, so it doesn't change their order
            let mut parts: Vec<&str> = nbrs.iter().map(|&(w, _)| labels[w].as_str()).collect();
            parts.sort_unstable();
            for part in parts {
                out.push_str(prefix);
                out.push_str(part);
            }
        }
        Some(values) => {
            let mut parts = Vec::with_capacity(nbrs.len());
            for &(w, eid) in nbrs {
                let Some(value) = values.get(&eid) else {
                    return value_err(format!("edge {eid} has no label"));
                };
                parts.push(format!("{prefix}{value}{}", labels[w]));
            }
            parts.sort_unstable();
            for part in parts {
                out.push_str(&part);
            }
        }
    }
    Ok(())
}

/// The hash of a label, as NetworkX's
fn digest(label: &str, size: usize) -> PyResult<String> {
    if !label.is_ascii() {
        return value_err(format!(
            "Weisfeiler-Lehman labels must be ASCII, got {label:?}"
        ));
    }
    Ok(blake2b_hex(label.as_bytes(), size))
}

/// The node IDs, the initial labels and each of `rounds` rounds' labels, as described at
/// `weisfeiler_lehman_rounds()`
fn relabel(
    graph: &Graph,
    rounds: usize,
    digest_size: usize,
    node_labels: Option<FxHashMap<u64, String>>,
    edge_labels: Option<FxHashMap<u64, String>>,
) -> PyResult<(Vec<u64>, Vec<String>, Vec<Vec<String>>)> {
    if !(1..=64).contains(&digest_size) {
        return value_err("digest_size must be between 1 and 64 bytes");
    }
    let ids = graph.get_node_ids();
    let index: FxHashMap<u64, usize> = ids.iter().enumerate().map(|(i, &id)| (id, i)).collect();
    let directed = graph.is_directed();
    let n = ids.len();
    let mut succ: Vec<Vec<(usize, u64)>> = vec![Vec::new(); n];
    let mut pred: Vec<Vec<(usize, u64)>> = vec![Vec::new(); n];
    for e in graph.get_edges_internal() {
        let (s, t) = (index[&e.source], index[&e.target]);
        succ[s].push((t, e.id));
        if directed {
            pred[t].push((s, e.id));
        } else if s != t {
            succ[t].push((s, e.id));
        }
    }
    let (succ, pred) = (collapse(succ), collapse(pred));

    let labels: Vec<String> = match (&node_labels, &edge_labels) {
        (Some(values), _) => {
            let mut labels = Vec::with_capacity(n);
            for id in &ids {
                let Some(value) = values.get(id) else {
                    return value_err(format!("node {id} has no label"));
                };
                labels.push(value.clone());
            }
            labels
        }
        (None, Some(_)) => vec![String::new(); n],
        (None, None) if directed => (0..n)
            .map(|i| format!("{}_{}", pred[i].len(), succ[i].len()))
            .collect(),
        (None, None) => (0..n)
            .map(|i| {
                let self_loop = succ[i].iter().any(|&(w, _)| w == i);
                (succ[i].len() + usize::from(self_loop)).to_string()
            })
            .collect(),
    };

    let edge_labels = edge_labels.as_ref();
    let mut history: Vec<Vec<String>> = Vec::with_capacity(rounds);
    for _ in 0..rounds {
        let labels = history.last().unwrap_or(&labels);
        let next = (0..n)
            .into_par_iter()
            .map(|i| {
                let mut label = labels[i].clone();
                if directed {
                    // The direction prefix is kept with edge labels too, as in NetworkX
                    // #8946 (earlier NetworkX dropped it, so an in-star and an out-star
                    // collided)
                    neighbor_part(&mut label, &succ[i], labels, edge_labels, "s_")?;
                    neighbor_part(&mut label, &pred[i], labels, edge_labels, "p_")?;
                } else {
                    neighbor_part(&mut label, &succ[i], labels, edge_labels, "")?;
                }
                digest(&label, digest_size)
            })
            .collect::<PyResult<Vec<String>>>()?;
        history.push(next);
    }
    Ok((ids, labels, history))
}

/// Weisfeiler-Lehman relabeling of `graph`, `rounds` times
///
/// The initial labels are `node_labels` (by node ID) if given, else empty strings if
/// `edge_labels` (by edge ID) is given, else the degrees (`"in_out"` when directed). With
/// `edge_labels`, each neighbor's label is prefixed with its edge's. Returns the node IDs in
/// storage order, the digests of their initial labels, and each round's labels.
#[pyfunction]
#[pyo3(signature = (graph, rounds, digest_size, node_labels=None, edge_labels=None))]
pub fn weisfeiler_lehman_rounds(
    graph: &Graph,
    rounds: usize,
    digest_size: usize,
    node_labels: Option<FxHashMap<u64, String>>,
    edge_labels: Option<FxHashMap<u64, String>>,
) -> PyResult<(Vec<u64>, Vec<String>, Vec<Vec<String>>)> {
    let (ids, labels, history) = relabel(graph, rounds, digest_size, node_labels, edge_labels)?;
    let initial = labels
        .par_iter()
        .map(|label| digest(label, digest_size))
        .collect::<PyResult<Vec<String>>>()?;
    Ok((ids, initial, history))
}

/// Each round's distinct labels with their counts, sorted by label, for the arguments of
/// `weisfeiler_lehman_rounds()`
#[pyfunction]
#[pyo3(signature = (graph, rounds, digest_size, node_labels=None, edge_labels=None))]
pub fn weisfeiler_lehman_counts(
    graph: &Graph,
    rounds: usize,
    digest_size: usize,
    node_labels: Option<FxHashMap<u64, String>>,
    edge_labels: Option<FxHashMap<u64, String>>,
) -> PyResult<Vec<Vec<(String, usize)>>> {
    let (_, _, history) = relabel(graph, rounds, digest_size, node_labels, edge_labels)?;
    Ok(history
        .into_iter()
        .map(|mut labels| {
            labels.par_sort_unstable();
            let mut counts: Vec<(String, usize)> = Vec::new();
            for label in labels {
                match counts.last_mut() {
                    Some((last, count)) if *last == label => *count += 1,
                    _ => counts.push((label, 1)),
                }
            }
            counts
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_blake2b_matches_reference_digests() {
        // RFC 7693, Appendix A
        assert_eq!(
            blake2b_hex(b"abc", 64),
            "ba80a53f981c4d0d6a2797b69f12f6e94c212f14685ac4b74b12bb6fdbffa2d1\
             7d87c5392aab792dc252d5de4533cc9518d38aa8dbf1925ab92386edd4009923"
        );
        // Python's hashlib.blake2b
        assert_eq!(blake2b_hex(b"", 16), "cae66941d9efbd404e4d88758ea67670");
        assert_eq!(blake2b_hex(b"abc", 16), "cf4ab791c62b8d2b2109c90275287816");
        // Exactly one block, just over one, and several
        assert_eq!(blake2b_hex(&[b'a'; 128], 8), "f06643fe9c7e18da");
        assert_eq!(blake2b_hex(&[b'a'; 129], 8), "e462535bb0c5a299");
        assert_eq!(blake2b_hex(&[b'a'; 300], 1), "77");
    }
}
