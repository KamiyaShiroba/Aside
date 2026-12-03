//! Reed-Solomon parity, byte-compatible with nanors (sleepybishop/nanors, MIT) as used by
//! Sunshine and moonlight-common-c: GF(2^8) with polynomial 0x11D, systematic Cauchy matrix
//! where parity row j, column i = inv((parity_shards + i) ^ j).

use std::sync::OnceLock;

struct Gf {
    exp: [u8; 512],
    log: [u8; 256],
    /// mul[a][b]
    mul: Vec<[u8; 256]>,
}

fn gf() -> &'static Gf {
    static G: OnceLock<Gf> = OnceLock::new();
    G.get_or_init(|| {
        let mut exp = [0u8; 512];
        let mut log = [0u8; 256];
        let mut x: u16 = 1;
        for i in 0..255 {
            exp[i] = x as u8;
            log[x as usize] = i as u8;
            x <<= 1;
            if x & 0x100 != 0 {
                x ^= 0x11D;
            }
        }
        for i in 255..512 {
            exp[i] = exp[i - 255];
        }
        let mut mul = vec![[0u8; 256]; 256];
        for a in 1..256usize {
            for b in 1..256usize {
                mul[a][b] = exp[log[a] as usize + log[b] as usize];
            }
        }
        Gf { exp, log, mul }
    })
}

pub fn gf_mul(a: u8, b: u8) -> u8 {
    gf().mul[a as usize][b as usize]
}

pub fn gf_inv(a: u8) -> u8 {
    assert!(a != 0);
    let g = gf();
    g.exp[255 - g.log[a as usize] as usize]
}

/// Parity coefficient for parity row `j`, data column `i`.
pub fn coef(_data_shards: usize, parity_shards: usize, j: usize, i: usize) -> u8 {
    gf_inv(((parity_shards + i) ^ j) as u8)
}

/// Computes `parity.len()` parity shards over `data` (all shards the same length).
pub fn encode(data: &[&[u8]], parity: &mut [Vec<u8>]) {
    let (ds, ps) = (data.len(), parity.len());
    assert!(ds + ps <= 255, "too many shards");
    let g = gf();
    for (j, p) in parity.iter_mut().enumerate() {
        p.iter_mut().for_each(|b| *b = 0);
        for (i, d) in data.iter().enumerate() {
            let row = &g.mul[coef(ds, ps, j, i) as usize];
            for (pb, db) in p.iter_mut().zip(d.iter()) {
                *pb ^= row[*db as usize];
            }
        }
    }
}

/// Recovers missing data shards. `shards[k]` is Some for received shards (data 0..ds, parity
/// ds..ds+ps). Solves only for the k missing data shards with k parity shards (a k x k system),
/// so the cost is O(k * ds * len) instead of inverting the whole ds x ds matrix: one or two lost
/// packets in a 200-packet block take well under a millisecond on a phone.
pub fn reconstruct(ds: usize, ps: usize, shards: &mut [Option<Vec<u8>>]) -> bool {
    let missing: Vec<usize> = (0..ds).filter(|&i| shards[i].is_none()).collect();
    let k = missing.len();
    if k == 0 {
        return true;
    }
    let parity: Vec<usize> = (0..ps).filter(|&j| shards[ds + j].is_some()).take(k).collect();
    if parity.len() < k {
        return false;
    }
    let g = gf();
    // Syndromes: parity_j minus the contribution of the data shards we have
    // = sum over missing m of coef(j, m) * d_m   (GF(2^8): minus is xor).
    let mut syn: Vec<Vec<u8>> = parity.iter().map(|&j| shards[ds + j].clone().unwrap()).collect();
    for (r, &j) in parity.iter().enumerate() {
        for i in 0..ds {
            if let Some(d) = &shards[i] {
                let row = &g.mul[coef(ds, ps, j, i) as usize];
                for (s, b) in syn[r].iter_mut().zip(d.iter()) {
                    *s ^= row[*b as usize];
                }
            }
        }
    }
    // Invert the k x k matrix A[r][c] = coef(parity_r, missing_c) (Gauss-Jordan).
    let mut a: Vec<Vec<u8>> = parity.iter().map(|&j| missing.iter().map(|&m| coef(ds, ps, j, m)).collect()).collect();
    let mut inv: Vec<Vec<u8>> = (0..k).map(|r| (0..k).map(|c| (r == c) as u8).collect()).collect();
    for c in 0..k {
        let Some(p) = (c..k).find(|&r| a[r][c] != 0) else { return false };
        a.swap(c, p);
        inv.swap(c, p);
        let f = gf_inv(a[c][c]);
        for x in 0..k {
            a[c][x] = gf_mul(a[c][x], f);
            inv[c][x] = gf_mul(inv[c][x], f);
        }
        for r in 0..k {
            if r != c && a[r][c] != 0 {
                let f = a[r][c];
                for x in 0..k {
                    a[r][x] ^= gf_mul(f, a[c][x]);
                    inv[r][x] ^= gf_mul(f, inv[c][x]);
                }
            }
        }
    }
    // d_missing[c] = sum over r of inv[c][r] * syn[r].
    let len = syn[0].len();
    for (c, &m) in missing.iter().enumerate() {
        let mut out = vec![0u8; len];
        for (r, sy) in syn.iter().enumerate() {
            let row = &g.mul[inv[c][r] as usize];
            for (o, b) in out.iter_mut().zip(sy.iter()) {
                *o ^= row[*b as usize];
            }
        }
        shards[m] = Some(out);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exp_table_matches_nanors() {
        // GF2_8_EXP in nanors starts 1,2,4,8,16,32,64,128,29,58,...
        let g = gf();
        assert_eq!(&g.exp[..10], &[1, 2, 4, 8, 16, 32, 64, 128, 29, 58]);
        for a in 1..=255u8 {
            assert_eq!(gf_mul(a, gf_inv(a)), 1);
        }
        // nanors gf2_8_tables.h: GF2_8_INV[] = { 0, 1, 142, 244, 71, 167, 122, 186, 173, 157, 221, 152, ...
        let expect = [1u8, 142, 244, 71, 167, 122, 186, 173, 157, 221, 152];
        for (k, e) in expect.iter().enumerate() {
            assert_eq!(gf_inv(k as u8 + 1), *e);
        }
    }

    #[test]
    fn recover_lost_data_shards() {
        let ds = 10;
        let ps = 3;
        let data: Vec<Vec<u8>> = (0..ds).map(|i| (0..1408).map(|b| (i * 31 + b * 7) as u8).collect()).collect();
        let refs: Vec<&[u8]> = data.iter().map(|d| d.as_slice()).collect();
        let mut parity = vec![vec![0u8; 1408]; ps];
        encode(&refs, &mut parity);
        let mut shards: Vec<Option<Vec<u8>>> = data.iter().cloned().map(Some).chain(parity.into_iter().map(Some)).collect();
        shards[0] = None;
        shards[4] = None;
        shards[9] = None;
        assert!(reconstruct(ds, ps, &mut shards));
        for i in 0..ds {
            assert_eq!(shards[i].as_ref().unwrap(), &data[i]);
        }
    }

    #[test]
    fn recovers_any_losses_up_to_parity_count() {
        for &(ds, ps) in &[(1usize, 2usize), (10, 3), (60, 12), (200, 40)] {
            let data: Vec<Vec<u8>> = (0..ds).map(|i| (0..64).map(|b| (i * 31 + b * 7) as u8).collect()).collect();
            let mut parity = vec![vec![0u8; 64]; ps];
            let refs: Vec<&[u8]> = data.iter().map(|d| d.as_slice()).collect();
            encode(&refs, &mut parity);
            for trial in 0..20u64 {
                let mut shards: Vec<Option<Vec<u8>>> = data.iter().cloned().chain(parity.iter().cloned()).map(Some).collect();
                // Lose `ps` shards at pseudo-random positions (data and parity mixed).
                let mut x = trial.wrapping_mul(0x9E3779B97F4A7C15) ^ (ds as u64);
                let mut lost = 0;
                while lost < ps {
                    x ^= x << 13;
                    x ^= x >> 7;
                    x ^= x << 17;
                    let k = (x % (ds + ps) as u64) as usize;
                    if shards[k].take().is_some() {
                        lost += 1;
                    }
                }
                assert!(reconstruct(ds, ps, &mut shards), "ds={ds} ps={ps} trial={trial}");
                for i in 0..ds {
                    assert_eq!(shards[i].as_ref().unwrap(), &data[i], "ds={ds} ps={ps} shard {i}");
                }
            }
        }
    }
}
