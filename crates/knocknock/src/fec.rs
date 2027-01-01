//! Reed–Solomon erasure coding over GF(2⁸) for the picture's datagrams
//! (ADR 0189).
//!
//! A systematic Cauchy code: `k` data shards go out unchanged, followed by
//! `m` parity shards, and any `k` of the `k + m` rebuild the data. Erasures
//! only: a datagram either arrived intact (QUIC authenticated it) or did not
//! arrive, so there is never a corrupted shard to locate.
//!
//! The parity matrix is Cauchy, `1 / (x_j + y_i)` with `y_i = i` for the data
//! shards and `x_j = k + j` for the parity ones. Every square submatrix of a
//! Cauchy matrix is invertible, so every choice of `k` surviving rows of
//! `[I; C]` is too, and that is the whole proof that any `k` shards suffice.
//! The distinct points need `k + m <= 256`.
//!
//! Written here rather than taken from a crate: it is two hundred lines, its
//! only input is the host's own frame on one side and authenticated datagrams
//! on the other, and the picture's hot path then has no dependency of its own
//! to audit (§2.3).

/// The most shards one block can have: the field has 256 distinct points.
pub const MAX_BLOCK_SHARDS: usize = 256;

/// The field's reduction polynomial, x⁸ + x⁴ + x³ + x² + 1.
const POLYNOMIAL: u16 = 0x11D;

/// `EXP[i] = α^i`, doubled so a sum of two logarithms needs no reduction.
const EXP: [u8; 512] = exp_table();
/// `LOG[α^i] = i`; `LOG[0]` is never read.
const LOG: [u8; 256] = log_table();

#[expect(
    clippy::cast_possible_truncation,
    reason = "x stays below 256 after the reduction, so the byte is exact"
)]
const fn exp_table() -> [u8; 512] {
    let mut table = [0u8; 512];
    let mut x: u16 = 1;
    let mut i = 0;
    while i < 255 {
        table[i] = x as u8;
        table[i + 255] = x as u8;
        x <<= 1;
        if x & 0x100 != 0 {
            x ^= POLYNOMIAL;
        }
        i += 1;
    }
    table[510] = table[0];
    table[511] = table[1];
    table
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "i counts below 255, so the byte is exact"
)]
const fn log_table() -> [u8; 256] {
    let exp = exp_table();
    let mut table = [0u8; 256];
    let mut i = 0;
    while i < 255 {
        table[exp[i] as usize] = i as u8;
        i += 1;
    }
    table
}

/// `a · b` in the field.
const fn mul(a: u8, b: u8) -> u8 {
    if a == 0 || b == 0 {
        return 0;
    }
    EXP[LOG[a as usize] as usize + LOG[b as usize] as usize]
}

/// `1 / a` in the field, for `a != 0`.
const fn inv(a: u8) -> u8 {
    EXP[255 - LOG[a as usize] as usize]
}

/// `dst += c · src`, element by element.
fn mul_add(dst: &mut [u8], src: &[u8], c: u8) {
    match c {
        0 => {}
        1 => {
            for (d, s) in dst.iter_mut().zip(src) {
                *d ^= s;
            }
        }
        _ => {
            let log_c = LOG[usize::from(c)] as usize;
            for (d, &s) in dst.iter_mut().zip(src) {
                if s != 0 {
                    *d ^= EXP[LOG[usize::from(s)] as usize + log_c];
                }
            }
        }
    }
}

/// The parity matrix's entry for parity shard `j` and data shard `i` of a
/// block with `k` data shards.
#[expect(
    clippy::cast_possible_truncation,
    reason = "k + m <= 256 is checked by every caller, so both points fit a byte"
)]
fn cauchy(k: usize, j: usize, i: usize) -> u8 {
    inv(((k + j) as u8) ^ (i as u8))
}

/// The `m` parity shards of one block of equal-length data shards.
///
/// `None` when the block is not one this code can make: no data, shards of
/// different lengths, or more than [`MAX_BLOCK_SHARDS`] in all.
#[must_use]
pub fn parity(data: &[&[u8]], m: usize) -> Option<Vec<Vec<u8>>> {
    let k = data.len();
    let len = data.first()?.len();
    if data.iter().any(|shard| shard.len() != len) || k + m > MAX_BLOCK_SHARDS {
        return None;
    }
    Some(
        (0..m)
            .map(|j| {
                let mut out = vec![0u8; len];
                for (i, shard) in data.iter().enumerate() {
                    mul_add(&mut out, shard, cauchy(k, j, i));
                }
                out
            })
            .collect(),
    )
}

/// Fills in every missing data shard of one block from the shards that
/// arrived, and says whether it could.
///
/// `shards` holds the block's `k` data shards then its parity shards, `None`
/// for each that never arrived. Parity shards are not rebuilt: nothing reads
/// them once the data is whole. `false` — and `shards` untouched — when fewer
/// than `k` arrived, when they differ in length, or when the block is not one
/// [`parity`] could have made.
#[must_use]
pub fn reconstruct(shards: &mut [Option<Vec<u8>>], k: usize) -> bool {
    let total = shards.len();
    if k == 0 || k > total || total > MAX_BLOCK_SHARDS {
        return false;
    }
    let missing: Vec<usize> = (0..k).filter(|&i| shards[i].is_none()).collect();
    if missing.is_empty() {
        return true;
    }
    // The first `k` that arrived, data shards first: each one already present
    // is a row of the identity, which keeps the inversion cheap.
    let rows: Vec<usize> = (0..total)
        .filter(|&r| shards[r].is_some())
        .take(k)
        .collect();
    if rows.len() < k {
        return false;
    }
    let len = shards[rows[0]].as_ref().map_or(0, Vec::len);
    if rows
        .iter()
        .any(|&r| shards[r].as_ref().map_or(0, Vec::len) != len)
    {
        return false;
    }

    // The k × k matrix taking the data to the chosen rows, then its inverse.
    let mut matrix: Vec<Vec<u8>> = rows
        .iter()
        .map(|&r| {
            (0..k)
                .map(|i| {
                    if r < k {
                        u8::from(r == i)
                    } else {
                        cauchy(k, r - k, i)
                    }
                })
                .collect()
        })
        .collect();
    let Some(inverse) = invert(&mut matrix) else {
        return false;
    };

    // Each missing data shard is its row of the inverse applied to the rows.
    let rebuilt: Vec<(usize, Vec<u8>)> = missing
        .iter()
        .map(|&i| {
            let mut out = vec![0u8; len];
            for (t, &r) in rows.iter().enumerate() {
                if let Some(shard) = shards[r].as_ref() {
                    mul_add(&mut out, shard, inverse[i][t]);
                }
            }
            (i, out)
        })
        .collect();
    for (i, shard) in rebuilt {
        shards[i] = Some(shard);
    }
    true
}

/// Gauss–Jordan inversion of a square matrix, which it consumes as scratch.
/// `None` for a singular one, which a Cauchy-derived matrix never is.
fn invert(matrix: &mut [Vec<u8>]) -> Option<Vec<Vec<u8>>> {
    let n = matrix.len();
    let mut inverse: Vec<Vec<u8>> = (0..n)
        .map(|r| (0..n).map(|c| u8::from(r == c)).collect())
        .collect();
    for col in 0..n {
        let pivot = (col..n).find(|&r| matrix[r][col] != 0)?;
        matrix.swap(col, pivot);
        inverse.swap(col, pivot);
        let scale = inv(matrix[col][col]);
        for c in 0..n {
            matrix[col][c] = mul(matrix[col][c], scale);
            inverse[col][c] = mul(inverse[col][c], scale);
        }
        for r in 0..n {
            let factor = matrix[r][col];
            if r == col || factor == 0 {
                continue;
            }
            for c in 0..n {
                matrix[r][c] ^= mul(factor, matrix[col][c]);
                inverse[r][c] ^= mul(factor, inverse[col][c]);
            }
        }
    }
    Some(inverse)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(k: usize, len: usize, seed: u8) -> Vec<Vec<u8>> {
        (0..k)
            .map(|i| {
                (0..len)
                    .map(|b| u8::try_from((i * 31 + b * 7) % 251).unwrap_or(0) ^ seed)
                    .collect()
            })
            .collect()
    }

    fn all_shards(data: &[Vec<u8>], m: usize) -> Vec<Option<Vec<u8>>> {
        let refs: Vec<&[u8]> = data.iter().map(Vec::as_slice).collect();
        let parity = parity(&refs, m).unwrap_or_default();
        data.iter().cloned().chain(parity).map(Some).collect()
    }

    #[test]
    fn the_field_tables_are_consistent() {
        for a in 1..=255u8 {
            assert_eq!(mul(a, inv(a)), 1, "a = {a}");
            assert_eq!(mul(a, 1), a);
            assert_eq!(mul(a, 0), 0);
        }
        // Distributive over the field's addition, on a sample.
        for a in [3u8, 29, 200] {
            for b in [5u8, 77, 255] {
                for c in [1u8, 128, 254] {
                    assert_eq!(mul(a, b ^ c), mul(a, b) ^ mul(a, c));
                }
            }
        }
    }

    #[test]
    fn any_k_of_k_plus_m_rebuild_the_data() {
        let (k, m) = (6, 3);
        let data = block(k, 40, 0x5a);
        let full = all_shards(&data, m);
        // Every way of losing exactly m shards.
        for a in 0..k + m {
            for b in a + 1..k + m {
                for c in b + 1..k + m {
                    let mut shards = full.clone();
                    shards[a] = None;
                    shards[b] = None;
                    shards[c] = None;
                    assert!(reconstruct(&mut shards, k), "lost {a} {b} {c}");
                    for (shard, want) in shards.iter().zip(&data) {
                        assert_eq!(shard.as_deref(), Some(want.as_slice()));
                    }
                }
            }
        }
    }

    #[test]
    fn one_loss_too_many_is_refused_and_leaves_the_shards_alone() {
        let (k, m) = (4, 2);
        let data = block(k, 16, 1);
        let mut shards = all_shards(&data, m);
        shards[0] = None;
        shards[1] = None;
        shards[5] = None;
        let before = shards.clone();
        assert!(!reconstruct(&mut shards, k));
        assert_eq!(shards, before);
    }

    #[test]
    fn a_full_size_block_rebuilds_from_parity_alone() {
        // The largest block a frame uses: 64 data shards, 32 parity.
        let (k, m) = (64, 32);
        let data = block(k, 1200, 0x33);
        let mut shards = all_shards(&data, m);
        for shard in shards.iter_mut().take(32) {
            *shard = None;
        }
        assert!(reconstruct(&mut shards, k));
        for (shard, want) in shards.iter().zip(&data) {
            assert_eq!(shard.as_deref(), Some(want.as_slice()));
        }
    }

    #[test]
    fn a_single_shard_block_is_a_copy() {
        let data = block(1, 10, 9);
        let mut shards = all_shards(&data, 1);
        assert_eq!(shards[1], shards[0]);
        shards[0] = None;
        assert!(reconstruct(&mut shards, 1));
        assert_eq!(shards[0].as_deref(), Some(data[0].as_slice()));
    }

    #[test]
    fn malformed_blocks_are_refused() {
        assert!(parity(&[], 2).is_none());
        assert!(parity(&[&[1, 2][..], &[3][..]], 1).is_none());
        let wide: Vec<Vec<u8>> = block(200, 4, 0);
        let refs: Vec<&[u8]> = wide.iter().map(Vec::as_slice).collect();
        assert!(parity(&refs, 57).is_none());
        assert!(parity(&refs, 56).is_some());

        let mut mixed = vec![Some(vec![1u8, 2]), None, Some(vec![3u8])];
        assert!(!reconstruct(&mut mixed, 2));
        assert!(!reconstruct(&mut [], 1));
    }
}
