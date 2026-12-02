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

/// Recovers missing data shards (test helper; the client does this in practice).
/// `shards[k]` is Some for received shards (data 0..ds, parity ds..ds+ps).
pub fn reconstruct(ds: usize, ps: usize, shards: &mut [Option<Vec<u8>>]) -> bool {
    let len = shards.iter().flatten().next().map(|s| s.len()).unwrap_or(0);
    // Rows of the full generator: identity for data, coef rows for parity.
    let row_of = |k: usize| -> Vec<u8> {
        (0..ds).map(|i| if k < ds { (k == i) as u8 } else { coef(ds, ps, k - ds, i) }).collect()
    };
    let avail: Vec<usize> = (0..ds + ps).filter(|&k| shards[k].is_some()).take(ds).collect();
    if avail.len() < ds {
        return false;
    }
    // Invert the ds x ds matrix of available rows (Gauss-Jordan over GF(256)).
    let mut m: Vec<Vec<u8>> = avail.iter().map(|&k| row_of(k)).collect();
    let mut inv: Vec<Vec<u8>> = (0..ds).map(|r| (0..ds).map(|c| (r == c) as u8).collect()).collect();
    for c in 0..ds {
        let Some(p) = (c..ds).find(|&r| m[r][c] != 0) else { return false };
        m.swap(c, p);
        inv.swap(c, p);
        let f = gf_inv(m[c][c]);
        for x in 0..ds {
            m[c][x] = gf_mul(m[c][x], f);
            inv[c][x] = gf_mul(inv[c][x], f);
        }
        for r in 0..ds {
            if r != c && m[r][c] != 0 {
                let f = m[r][c];
                for x in 0..ds {
                    m[r][x] ^= gf_mul(f, m[c][x]);
                    inv[r][x] ^= gf_mul(f, inv[c][x]);
                }
            }
        }
    }
    let inputs: Vec<Vec<u8>> = avail.iter().map(|&k| shards[k].clone().unwrap()).collect();
    for d in 0..ds {
        if shards[d].is_none() {
            let mut out = vec![0u8; len];
            for (r, input) in inputs.iter().enumerate() {
                let f = inv[d][r];
                for (o, b) in out.iter_mut().zip(input) {
                    *o ^= gf_mul(f, *b);
                }
            }
            shards[d] = Some(out);
        }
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
}
