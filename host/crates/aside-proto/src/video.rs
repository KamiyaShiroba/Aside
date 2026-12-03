//! GameStream video packetizer (unencrypted): RTP + NV_VIDEO_PACKET headers, 8-byte frame
//! header, multi-block Reed-Solomon FEC. Reference: Sunshine src/stream.cpp videoBroadcastThread,
//! moonlight-common-c RtpVideoQueue.c / VideoDepacketizer.c.

use crate::fec;

pub const RTP_HEADER: usize = 16; // 12 RTP + 4 reserved
pub const NV_HEADER: usize = 16;
pub const FLAG_CONTAINS_PIC_DATA: u8 = 0x1;
pub const FLAG_EOF: u8 = 0x2;
pub const FLAG_SOF: u8 = 0x4;
pub const MAX_FEC_BLOCKS: usize = 4;

pub const FRAME_TYPE_P: u8 = 1;
pub const FRAME_TYPE_IDR: u8 = 2;

pub struct Packetizer {
    /// `packetSize` from ANNOUNCE (e.g. 1392). Datagram = packet_size + 16.
    packet_size: usize,
    fec_percentage: u32,
    min_parity: u32,
    next_seq: u16,
    /// streamPacketIndex counter. The client compares it as a 24-bit number, so it must not
    /// wrap with the 16-bit RTP sequence number (doing so froze the stream after 65536 packets).
    next_index: u32,
    next_frame: u32,
}

impl Packetizer {
    pub fn new(packet_size: u32, fec_percentage: u32, min_parity: u32) -> Self {
        Self { packet_size: packet_size as usize, fec_percentage, min_parity, next_seq: 0, next_index: 0, next_frame: 1 }
    }

    fn block_size(&self) -> usize {
        self.packet_size + RTP_HEADER
    }

    fn payload_per_packet(&self) -> usize {
        self.packet_size - NV_HEADER
    }

    /// Splits one encoded frame (Annex-B access unit) into datagrams, data + parity, in send order.
    /// `timestamp_90k`: RTP timestamp; `latency_100us`: capture->send in 0.1 ms units.
    pub fn packetize(&mut self, bitstream: &[u8], keyframe: bool, timestamp_90k: u32, latency_100us: u16) -> Vec<Vec<u8>> {
        let bs = self.block_size();
        let ppp = self.payload_per_packet();
        let frame_index = self.next_frame;
        self.next_frame = self.next_frame.wrapping_add(1);

        // 8-byte short frame header + bitstream, split into packet payloads.
        let total = 8 + bitstream.len();
        let mut last_len = (total % ppp) as u16;
        if last_len == 0 {
            last_len = ppp as u16;
        }
        let mut payload = Vec::with_capacity(total);
        payload.push(0x01);
        payload.extend_from_slice(&latency_100us.to_le_bytes());
        payload.push(if keyframe { FRAME_TYPE_IDR } else { FRAME_TYPE_P });
        payload.extend_from_slice(&last_len.to_le_bytes());
        payload.extend_from_slice(&[0, 0]);
        payload.extend_from_slice(bitstream);
        let chunks: Vec<&[u8]> = payload.chunks(ppp).collect();
        let n = chunks.len();

        // Split into FEC blocks (each <= 255 shards incl. parity, at most 4 blocks).
        let mut pct = self.fec_percentage;
        let max_data = if pct == 0 { 255 } else { (255 * 100 / (100 + pct)) as usize };
        let mut blocks = n.div_ceil(max_data).max(1);
        if blocks > MAX_FEC_BLOCKS {
            blocks = MAX_FEC_BLOCKS;
            pct = 0;
        }
        let per_block = n.div_ceil(blocks);

        let mut out = Vec::new();
        for b in 0..blocks {
            let start = b * per_block;
            let end = ((b + 1) * per_block).min(n);
            if start >= end {
                break;
            }
            let ds = end - start;
            let (ps, block_pct) = parity_for(ds, pct, self.min_parity);
            let seq_base = self.next_seq;
            let index_base = self.next_index;
            let multi_fec_blocks = ((b as u8) << 4) | (((blocks - 1) as u8) << 6);

            // Data shards: NV header + payload; RTP bytes and fecInfo still zero for encoding.
            let mut shards: Vec<Vec<u8>> = Vec::with_capacity(ds + ps);
            for x in 0..ds {
                let mut p = vec![0u8; bs];
                let spi = (index_base.wrapping_add(x as u32) & 0x00FF_FFFF) << 8;
                p[16..20].copy_from_slice(&spi.to_le_bytes());
                p[20..24].copy_from_slice(&frame_index.to_le_bytes());
                let mut flags = FLAG_CONTAINS_PIC_DATA;
                if x == 0 {
                    flags |= FLAG_SOF;
                }
                if x == ds - 1 {
                    flags |= FLAG_EOF;
                }
                p[24] = flags;
                p[25] = 0;
                p[26] = 0x10;
                p[27] = multi_fec_blocks;
                let c = chunks[start + x];
                p[32..32 + c.len()].copy_from_slice(c);
                shards.push(p);
            }
            if ps > 0 {
                let mut parity = vec![vec![0u8; bs]; ps];
                {
                    let refs: Vec<&[u8]> = shards.iter().map(|s| s.as_slice()).collect();
                    fec::encode(&refs, &mut parity);
                }
                shards.extend(parity);
            }
            // Fill RTP header, frameIndex, multiFecBlocks and fecInfo on every shard.
            for (x, p) in shards.iter_mut().enumerate() {
                p[0] = 0x90;
                p[1] = 0;
                p[2..4].copy_from_slice(&seq_base.wrapping_add(x as u16).to_be_bytes());
                p[4..8].copy_from_slice(&timestamp_90k.to_be_bytes());
                p[8..12].copy_from_slice(&[0; 4]);
                p[20..24].copy_from_slice(&frame_index.to_le_bytes());
                p[27] = multi_fec_blocks;
                let fec_info: u32 = ((x as u32) << 12) | ((ds as u32) << 22) | (block_pct << 4);
                p[28..32].copy_from_slice(&fec_info.to_le_bytes());
            }
            self.next_seq = seq_base.wrapping_add((ds + ps) as u16);
            self.next_index = index_base.wrapping_add((ds + ps) as u32);
            out.extend(shards);
        }
        out
    }
}

/// Parity shard count and the percentage to signal, so that the client's
/// `(data * pct + 99) / 100` reproduces the parity count.
pub fn parity_for(ds: usize, pct: u32, min_parity: u32) -> (usize, u32) {
    if pct == 0 {
        return (0, 0);
    }
    let mut ps = (ds as u32 * pct + 99) / 100;
    let mut p = pct;
    if ps < min_parity {
        ps = min_parity;
        p = 100 * ps / ds as u32;
    }
    // fecInfo has 8 bits for the percentage, and data + parity must fit in 255 shards.
    while p > 255 || ds as u32 + ps > 255 {
        ps -= 1;
        p = 100 * ps / ds as u32;
    }
    while ps > 0 && (ds as u32 * p + 99) / 100 != ps {
        // Keep signalled percentage consistent with the parity count actually sent.
        ps = (ds as u32 * p + 99) / 100;
    }
    (ps as usize, p)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parity_counts_match_client_formula() {
        for ds in 1..=212 {
            for &(pct, minp) in &[(20u32, 2u32), (20, 0), (0, 2), (50, 1)] {
                let (ps, p) = parity_for(ds, pct, minp);
                if pct == 0 {
                    assert_eq!((ps, p), (0, 0));
                    continue;
                }
                assert!(p <= 255);
                assert!(ds + ps <= 255);
                assert_eq!((ds as u32 * p + 99) / 100, ps as u32, "ds={ds} pct={pct} minp={minp}");
            }
        }
    }

    fn decode_fec_info(p: &[u8]) -> (u32, u32, u32) {
        let v = u32::from_le_bytes(p[28..32].try_into().unwrap());
        ((v & 0x3FF000) >> 12, (v & 0xFFC00000) >> 22, (v & 0xFF0) >> 4)
    }

    #[test]
    fn small_p_frame_layout() {
        let mut pk = Packetizer::new(1392, 20, 2);
        let bitstream = [0u8, 0, 0, 1, 0x02, 0x01, 0xAA, 0xBB];
        let pkts = pk.packetize(&bitstream, false, 9000, 15);
        assert_eq!(pkts.len(), 1 + 2, "1 data + minimum 2 parity");
        for p in &pkts {
            assert_eq!(p.len(), 1408);
            assert_eq!(p[0], 0x90);
            assert_eq!(u32::from_le_bytes(p[20..24].try_into().unwrap()), 1, "first frameIndex is 1");
            assert_eq!(u32::from_be_bytes(p[4..8].try_into().unwrap()), 9000);
        }
        let d = &pkts[0];
        assert_eq!(u16::from_be_bytes([d[2], d[3]]), 0, "seq starts at 0");
        assert_eq!(d[24], FLAG_CONTAINS_PIC_DATA | FLAG_SOF | FLAG_EOF);
        assert_eq!(d[26], 0x10);
        assert_eq!(&d[32..40], &[0x01, 15, 0, FRAME_TYPE_P, 16, 0, 0, 0], "frame header, lastPayloadLen=8+8");
        assert_eq!(&d[40..48], &bitstream);
        assert_eq!(decode_fec_info(d), (0, 1, 200));
        assert_eq!(decode_fec_info(&pkts[2]), (2, 1, 200));
        assert_eq!(u16::from_be_bytes([pkts[2][2], pkts[2][3]]), 2);
        // next frame continues the sequence and frame index
        let p2 = pk.packetize(&bitstream, true, 10500, 0);
        assert_eq!(u16::from_be_bytes([p2[0][2], p2[0][3]]), 3);
        assert_eq!(u32::from_le_bytes(p2[0][20..24].try_into().unwrap()), 2);
        assert_eq!(p2[0][32 + 3], FRAME_TYPE_IDR);
    }

    #[test]
    fn stream_packet_index_does_not_wrap_at_16_bits() {
        let mut pk = Packetizer::new(1392, 20, 2);
        let bitstream = vec![0x55u8; 100_000]; // ~73 data + parity packets per frame
        let spi = |p: &Vec<u8>| u32::from_le_bytes(p[16..20].try_into().unwrap()) >> 8;
        let mut last: Option<u32> = None;
        let mut crossed = false;
        for _ in 0..800 {
            for p in pk.packetize(&bitstream, false, 0, 0) {
                let (x, ds, _) = decode_fec_info(&p);
                if x >= ds { continue; } // parity shard: bytes 16..20 hold FEC data
                let i = spi(&p);
                // Data indices advance by one, skipping the parity shards of the previous block.
                if let Some(l) = last { assert!(i > l && i - l <= 40, "streamPacketIndex went {l} -> {i}"); }
                crossed |= i > 0xFFFF;
                last = Some(i);
            }
        }
        assert!(crossed, "test must run past 65536 packets");
    }

    #[test]
    fn large_frame_multi_block_and_recovery() {
        let mut pk = Packetizer::new(1392, 20, 2);
        let bitstream: Vec<u8> = (0..400_000u32).map(|i| (i * 13 % 251) as u8).collect();
        let pkts = pk.packetize(&bitstream, true, 0, 0);
        // 400008 bytes / 1376 = 291 packets -> 2 blocks
        let blocks: Vec<u8> = pkts.iter().map(|p| p[27]).collect();
        assert!(blocks.iter().any(|&b| b == ((1 << 4) | (1 << 6))), "second block present, last=1");
        // Recover two lost data shards of block 0 using its parity.
        let b0: Vec<&Vec<u8>> = pkts.iter().filter(|p| p[27] >> 4 & 3 == 0).collect();
        let (_, ds, pct) = decode_fec_info(b0[0]);
        let ps = ((ds * pct + 99) / 100) as usize;
        assert_eq!(b0.len(), ds as usize + ps);
        // Rebuild shards as they were encoded (RTP bytes + fecInfo zeroed, as Sunshine encodes them).
        let norm = |p: &Vec<u8>| {
            let mut q = p.clone();
            q[0..12].fill(0);
            q[28..32].fill(0);
            q
        };
        let mut shards: Vec<Option<Vec<u8>>> = b0.iter().map(|p| Some(norm(p))).collect();
        let orig1 = shards[1].clone().unwrap();
        let orig7 = shards[7].clone().unwrap();
        shards[1] = None;
        shards[7] = None;
        assert!(fec::reconstruct(ds as usize, ps, &mut shards));
        // The client overwrites seq/timestamp/frameIndex/multiFecBlocks on recovered packets and
        // trusts spi, flags and payload - those must be recovered exactly.
        for (rec, orig) in [(shards[1].as_ref().unwrap(), &orig1), (shards[7].as_ref().unwrap(), &orig7)] {
            assert_eq!(rec[16..20], orig[16..20], "streamPacketIndex");
            assert_eq!(rec[24..27], orig[24..27], "flags/extraFlags/multiFecFlags");
            assert_eq!(rec[32..], orig[32..], "payload");
        }
    }
}
