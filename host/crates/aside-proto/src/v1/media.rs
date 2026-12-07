//! Session media over UDP (docs/protocol-v1.md §5.2–5.3): encrypted video shards with
//! Reed-Solomon FEC (host -> client) and encrypted feedback packets (client -> host).
//! Both ends live here so the whole path can be loopback-tested on the PC.

use std::collections::BTreeMap;

use aes_gcm::aead::{AeadInPlace, KeyInit};
use aes_gcm::{Aes128Gcm, Nonce, Tag};

use crate::fec;

pub const VIDEO_HEADER: usize = 24;
pub const FEEDBACK_HEADER: usize = 8;
pub const TAG: usize = 16;
/// Default shard size: 24 + 1368 + 16 = 1408-byte datagrams, the same size as Moonlight's
/// video packets (A/B test against burst loss on Wi-Fi, 2026-12-03; was 1408 -> 1448 bytes).
pub const SHARD_SIZE: usize = 1368;
pub const MAX_FEC_BLOCKS: usize = 4;
pub const FEC_PERCENT: u32 = 20;
pub const MIN_PARITY: usize = 2;
/// Bytes on the wire per byte of video: 20 % FEC parity (rounded up, at least 2 per block) and
/// 40 bytes of header and tag per 1368-byte shard. The bitrate the user sets is the wire rate,
/// FEC included, so what the tablet receives never exceeds it; the encoder gets the rest (M4.3).
pub const WIRE_OVERHEAD: f32 = 1.25;

/// Encoder bitrate for a wire bitrate (see `WIRE_OVERHEAD`).
pub fn encoder_kbps(wire_kbps: u32) -> u32 {
    (wire_kbps as f32 / WIRE_OVERHEAD) as u32
}

pub const KIND_VIDEO: u8 = 1;
pub const KIND_HEARTBEAT: u8 = 2;
/// Host -> client: answer to `KIND_PING`, echoing its timestamp (`VideoHeader::frame_len`).
/// Sent from the video socket, so it waits in the same queues as the video: the round trip
/// shows queueing on the way to the tablet (M4.3).
pub const KIND_PONG: u8 = 3;
/// Host -> client: startup probe filler (M4.3). `frame` = index, `frameLen` = how many in the
/// burst, `shard` = burst rate in Mbps; the body is padding.
pub const KIND_PROBE: u8 = 4;
pub const KIND_KEEPALIVE: u8 = 0x10;
pub const KIND_IDR_REQUEST: u8 = 0x11;
/// Lost frames: continue from a long-term reference at or before `last_good` (or a keyframe).
pub const KIND_RECOVER: u8 = 0x12;
/// Client -> host: keep-alive that asks for a `KIND_PONG`; `last_good` carries the client's
/// timestamp (ms) instead.
pub const KIND_PING: u8 = 0x13;
/// Client -> host: one input event (`crate::input::encode` format) in the body. Sent twice;
/// the host drops the duplicate by sequence number.
pub const KIND_INPUT: u8 = 0x20;

const FLAG_KEYFRAME: u8 = 1;
/// Encoded from a long-term reference only: decodable after losses (see `KIND_RECOVER`).
const FLAG_RECOVERY: u8 = 2;

const DIR_HOST: u8 = 0;
const DIR_CLIENT: u8 = 1;

/// AES-128-GCM with the session key.
#[derive(Clone)]
pub struct Cipher(Aes128Gcm);

impl Cipher {
    pub fn new(key: &[u8; 16]) -> Self {
        Self(Aes128Gcm::new(key.into()))
    }

    pub fn random_key() -> [u8; 16] {
        rand::random()
    }

    /// Encrypts `buf[header..]` in place (the header is authenticated, not encrypted) and
    /// appends the tag.
    fn seal(&self, nonce: [u8; 12], buf: &mut Vec<u8>, header: usize) {
        let (aad, body) = buf.split_at_mut(header);
        let tag = self.0.encrypt_in_place_detached(Nonce::from_slice(&nonce), aad, body).expect("aes-gcm encrypt");
        buf.extend_from_slice(&tag);
    }

    /// Checks and decrypts `buf[header..len-16]` in place. Returns the plaintext body.
    fn open<'a>(&self, nonce: [u8; 12], buf: &'a mut [u8], header: usize) -> Option<&'a [u8]> {
        if buf.len() < header + TAG {
            return None;
        }
        let n = buf.len() - TAG;
        let (rest, tag) = buf.split_at_mut(n);
        let tag = Tag::clone_from_slice(tag);
        let (aad, body) = rest.split_at_mut(header);
        self.0.decrypt_in_place_detached(Nonce::from_slice(&nonce), aad, body, &tag).ok()?;
        Some(&buf[header..n])
    }
}

fn video_nonce(frame: u32, block: u8, shard: u16) -> [u8; 12] {
    let mut n = [0u8; 12];
    n[0..4].copy_from_slice(&frame.to_le_bytes());
    n[4] = block;
    n[5..7].copy_from_slice(&shard.to_le_bytes());
    n[7] = DIR_HOST;
    n
}

fn feedback_nonce(seq: u32, kind: u8) -> [u8; 12] {
    let mut n = [0u8; 12];
    n[0..4].copy_from_slice(&seq.to_le_bytes());
    n[4] = kind;
    n[7] = DIR_CLIENT;
    n
}

/// Header of a video datagram (§5.2).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VideoHeader {
    pub kind: u8,
    pub keyframe: bool,
    pub recovery: bool,
    pub block: u8,
    pub blocks: u8,
    pub frame: u32,
    pub frame_len: u32,
    pub shard: u16,
    pub data_shards: u16,
    pub parity_shards: u16,
    pub shard_size: u16,
    /// Capture -> send on the host, 0.1 ms.
    pub host_latency: u16,
    pub epoch: u16,
}

impl VideoHeader {
    fn write(&self, b: &mut [u8]) {
        b[0] = self.kind;
        b[1] = if self.keyframe { FLAG_KEYFRAME } else { 0 } | if self.recovery { FLAG_RECOVERY } else { 0 };
        b[2] = self.block;
        b[3] = self.blocks;
        b[4..8].copy_from_slice(&self.frame.to_le_bytes());
        b[8..12].copy_from_slice(&self.frame_len.to_le_bytes());
        b[12..14].copy_from_slice(&self.shard.to_le_bytes());
        b[14..16].copy_from_slice(&self.data_shards.to_le_bytes());
        b[16..18].copy_from_slice(&self.parity_shards.to_le_bytes());
        b[18..20].copy_from_slice(&self.shard_size.to_le_bytes());
        b[20..22].copy_from_slice(&self.host_latency.to_le_bytes());
        b[22..24].copy_from_slice(&self.epoch.to_le_bytes());
    }

    pub fn parse(b: &[u8]) -> Option<Self> {
        if b.len() < VIDEO_HEADER {
            return None;
        }
        let u16_at = |i: usize| u16::from_le_bytes([b[i], b[i + 1]]);
        let u32_at = |i: usize| u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
        Some(Self {
            kind: b[0],
            keyframe: b[1] & FLAG_KEYFRAME != 0,
            recovery: b[1] & FLAG_RECOVERY != 0,
            block: b[2],
            blocks: b[3],
            frame: u32_at(4),
            frame_len: u32_at(8),
            shard: u16_at(12),
            data_shards: u16_at(14),
            parity_shards: u16_at(16),
            shard_size: u16_at(18),
            host_latency: u16_at(20),
            epoch: u16_at(22),
        })
    }
}

/// Host side: frames -> encrypted datagrams.
pub struct Packetizer {
    cipher: Cipher,
    shard_size: usize,
    fec_percent: u32,
    next_frame: u32,
    pub epoch: u16,
}

impl Packetizer {
    pub fn new(cipher: Cipher, epoch: u16) -> Self {
        Self { cipher, shard_size: SHARD_SIZE, fec_percent: FEC_PERCENT, next_frame: 1, epoch }
    }

    /// The last frame number handed out (for heartbeats).
    pub fn last_frame(&self) -> u32 {
        self.next_frame.wrapping_sub(1)
    }

    /// One access unit -> datagrams in send order (block by block, data then parity).
    pub fn packetize(&mut self, bitstream: &[u8], keyframe: bool, recovery: bool, host_latency: u16) -> Vec<Vec<u8>> {
        let frame = self.next_frame;
        self.next_frame = self.next_frame.wrapping_add(1);
        let ss = self.shard_size;
        let n = bitstream.len().div_ceil(ss).max(1);

        // Blocks of at most 255 shards (data + parity); above 4 blocks, no parity.
        let mut pct = self.fec_percent;
        let max_data = (255 * 100 / (100 + pct)) as usize;
        let mut blocks = n.div_ceil(max_data).max(1);
        if blocks > MAX_FEC_BLOCKS {
            pct = 0;
            blocks = n.div_ceil(255);
        }
        let per_block = n.div_ceil(blocks);

        let mut out = Vec::with_capacity(n + n * pct as usize / 100 + blocks * MIN_PARITY);
        for b in 0..blocks {
            let start = b * per_block;
            let end = ((b + 1) * per_block).min(n);
            let ds = end - start;
            let ps = if pct == 0 { 0 } else { ((ds * pct as usize).div_ceil(100)).max(MIN_PARITY).min(255 - ds) };
            let shard = |i: usize| -> Vec<u8> {
                let from = (start + i) * ss;
                let to = (from + ss).min(bitstream.len());
                let mut v = vec![0u8; ss];
                if from < to {
                    v[..to - from].copy_from_slice(&bitstream[from..to]);
                }
                v
            };
            let data: Vec<Vec<u8>> = (0..ds).map(shard).collect();
            let mut parity = vec![vec![0u8; ss]; ps];
            if ps > 0 {
                let refs: Vec<&[u8]> = data.iter().map(|d| d.as_slice()).collect();
                fec::encode(&refs, &mut parity);
            }
            for (i, body) in data.into_iter().chain(parity).enumerate() {
                let h = VideoHeader {
                    kind: KIND_VIDEO,
                    keyframe,
                    recovery,
                    block: b as u8,
                    blocks: blocks as u8,
                    frame,
                    frame_len: bitstream.len() as u32,
                    shard: i as u16,
                    data_shards: ds as u16,
                    parity_shards: ps as u16,
                    shard_size: ss as u16,
                    host_latency,
                    epoch: self.epoch,
                };
                let mut p = Vec::with_capacity(VIDEO_HEADER + ss + TAG);
                p.resize(VIDEO_HEADER, 0);
                h.write(&mut p);
                p.extend_from_slice(&body);
                self.cipher.seal(video_nonce(frame, b as u8, i as u16), &mut p, VIDEO_HEADER);
                out.push(p);
            }
        }
        out
    }

    /// "Nothing changed" datagram: header + tag only.
    pub fn heartbeat(&self) -> Vec<u8> {
        let frame = self.last_frame();
        let h = VideoHeader { kind: KIND_HEARTBEAT, frame, epoch: self.epoch, ..Default::default() };
        let mut p = vec![0u8; VIDEO_HEADER];
        h.write(&mut p);
        // Shard index 0xFFFF keeps the nonce apart from frame `frame`'s shards.
        self.cipher.seal(video_nonce(frame, 0xFF, 0xFFFF), &mut p, VIDEO_HEADER);
        p
    }
}

/// Answer to a ping (`KIND_PONG`). `seq` must not repeat under one key (it is the nonce).
pub fn pong(cipher: &Cipher, epoch: u16, seq: u32, echo: u32) -> Vec<u8> {
    let h = VideoHeader { kind: KIND_PONG, frame: seq, frame_len: echo, epoch, ..Default::default() };
    let mut p = vec![0u8; VIDEO_HEADER];
    h.write(&mut p);
    // Block 0xFE keeps the nonce apart from frames and heartbeats.
    cipher.seal(video_nonce(seq, 0xFE, 0xFFFF), &mut p, VIDEO_HEADER);
    p
}

/// One packet of the startup probe burst (`KIND_PROBE`), `size` bytes on the wire.
pub fn probe(cipher: &Cipher, epoch: u16, index: u32, count: u32, mbps: u16, size: usize) -> Vec<u8> {
    let h = VideoHeader { kind: KIND_PROBE, frame: index, frame_len: count, shard: mbps, epoch, ..Default::default() };
    let mut p = vec![0u8; size.saturating_sub(16).max(VIDEO_HEADER)];
    h.write(&mut p);
    cipher.seal(video_nonce(index, 0xFD, 0xFFFF), &mut p, VIDEO_HEADER);
    p
}

/// A complete access unit, ready for the decoder.
#[derive(Debug)]
pub struct Frame {
    pub number: u32,
    pub keyframe: bool,
    /// Decodable after losses (encoded from a long-term reference the receiver confirmed).
    pub recovery: bool,
    pub epoch: u16,
    pub data: Vec<u8>,
    pub host_latency: u16,
    /// Shards rebuilt by FEC.
    pub recovered: u32,
}

/// What the reassembler made of a datagram.
#[derive(Debug)]
pub enum Event {
    Frame(Frame),
    Heartbeat { frame: u32, epoch: u16 },
    /// Answer to our ping: the timestamp we sent.
    Pong { echo: u32 },
    /// Startup probe packet `index` of `count`, sent at `mbps`; `len` bytes received.
    Probe { index: u32, count: u32, mbps: u16, len: usize },
}

struct Block {
    data_shards: usize,
    parity_shards: usize,
    shards: Vec<Option<Vec<u8>>>,
    have: usize,
    done: bool,
}

struct Pending {
    keyframe: bool,
    recovery: bool,
    epoch: u16,
    frame_len: usize,
    shard_size: usize,
    host_latency: u16,
    blocks: Vec<Option<Block>>,
    started: std::time::Instant,
    recovered: u32,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Stats {
    pub datagrams: u64,
    pub bad: u64,
    pub frames: u64,
    /// Frames given up on (not enough shards).
    pub lost_frames: u64,
    pub recovered_shards: u64,
}

/// Client side: datagrams -> complete frames, in order. Incomplete frames older than the newest
/// complete one are dropped (reported in `stats.lost_frames`).
pub struct Reassembler {
    /// What the frames given up on looked like ("frame 812: block 0 9/12 data+parity of 10
    /// data needed"), for diagnosing loss patterns. Drained by the caller.
    pub loss_log: Vec<String>,
    cipher: Cipher,
    pending: BTreeMap<u32, Pending>,
    /// Highest frame number delivered.
    last_done: u32,
    pub stats: Stats,
}

/// Frames this far behind the newest one seen are abandoned.
const MAX_PENDING: u32 = 8;

impl Reassembler {
    pub fn new(cipher: Cipher) -> Self {
        Self { loss_log: Vec::new(), cipher, pending: BTreeMap::new(), last_done: 0, stats: Stats::default() }
    }

    /// Feeds one datagram (decrypted in place). Returns a finished frame or heartbeat, if any.
    pub fn push(&mut self, buf: &mut [u8]) -> Option<Event> {
        self.stats.datagrams += 1;
        let Some(h) = VideoHeader::parse(buf) else {
            self.stats.bad += 1;
            return None;
        };
        if h.kind == KIND_HEARTBEAT {
            if self.cipher.open(video_nonce(h.frame, 0xFF, 0xFFFF), buf, VIDEO_HEADER).is_none() {
                self.stats.bad += 1;
                return None;
            }
            return Some(Event::Heartbeat { frame: h.frame, epoch: h.epoch });
        }
        if h.kind == KIND_PONG {
            if self.cipher.open(video_nonce(h.frame, 0xFE, 0xFFFF), buf, VIDEO_HEADER).is_none() {
                self.stats.bad += 1;
                return None;
            }
            return Some(Event::Pong { echo: h.frame_len });
        }
        if h.kind == KIND_PROBE {
            let len = buf.len();
            if self.cipher.open(video_nonce(h.frame, 0xFD, 0xFFFF), buf, VIDEO_HEADER).is_none() {
                self.stats.bad += 1;
                return None;
            }
            return Some(Event::Probe { index: h.frame, count: h.frame_len, mbps: h.shard, len });
        }
        if h.kind != KIND_VIDEO {
            self.stats.bad += 1;
            return None;
        }
        // Old frame (already delivered or given up): skip the decryption work.
        if h.frame <= self.last_done && self.last_done - h.frame < u32::MAX / 2 {
            return None;
        }
        let ss = h.shard_size as usize;
        let (ds, ps) = (h.data_shards as usize, h.parity_shards as usize);
        if ss == 0 || ds == 0 || ds + ps > 255 || h.shard as usize >= ds + ps || h.blocks == 0 || h.block >= h.blocks || h.blocks as usize > 16 {
            self.stats.bad += 1;
            return None;
        }
        let Some(body) = self.cipher.open(video_nonce(h.frame, h.block, h.shard), buf, VIDEO_HEADER) else {
            self.stats.bad += 1;
            return None;
        };
        if body.len() != ss {
            self.stats.bad += 1;
            return None;
        }
        let body = body.to_vec();

        let p = self.pending.entry(h.frame).or_insert_with(|| Pending {
            keyframe: h.keyframe,
            recovery: h.recovery,
            epoch: h.epoch,
            frame_len: h.frame_len as usize,
            shard_size: ss,
            host_latency: h.host_latency,
            blocks: (0..h.blocks).map(|_| None).collect(),
            started: std::time::Instant::now(),
            recovered: 0,
        });
        if p.blocks.len() != h.blocks as usize || p.shard_size != ss {
            self.stats.bad += 1;
            return None;
        }
        let blk = p.blocks[h.block as usize].get_or_insert_with(|| Block {
            data_shards: ds,
            parity_shards: ps,
            shards: vec![None; ds + ps],
            have: 0,
            done: false,
        });
        if blk.done || blk.data_shards != ds || blk.parity_shards != ps {
            return None;
        }
        let slot = &mut blk.shards[h.shard as usize];
        if slot.is_none() {
            *slot = Some(body);
            blk.have += 1;
        }
        if blk.have >= ds {
            let missing = blk.shards[..ds].iter().filter(|s| s.is_none()).count();
            if missing > 0 {
                if !fec::reconstruct(ds, ps, &mut blk.shards) {
                    self.stats.bad += 1;
                    return None;
                }
                self.stats.recovered_shards += missing as u64;
                p.recovered += missing as u32;
            }
            blk.done = true;
        }
        let complete = p.blocks.iter().all(|b| b.as_ref().is_some_and(|b| b.done));
        if !complete {
            self.expire(h.frame);
            return None;
        }

        let p = self.pending.remove(&h.frame).unwrap();
        // Frames before this one that are still incomplete will never be usable.
        let older: Vec<u32> = self.pending.range(..h.frame).map(|(k, _)| *k).collect();
        for k in older {
            if let Some(p) = self.pending.remove(&k) {
                if self.loss_log.len() < 32 {
                    let blocks: Vec<String> = p
                        .blocks
                        .iter()
                        .enumerate()
                        .map(|(i, b)| match b {
                            Some(b) => format!("b{i} {}/{} need {}", b.have, b.data_shards + b.parity_shards, b.data_shards),
                            None => format!("b{i} none"),
                        })
                        .collect();
                    self.loss_log.push(format!("frame {k} ({} B, {} ms old): {}", p.frame_len, p.started.elapsed().as_millis(), blocks.join(", ")));
                }
            }
        }

        // Every number skipped since the last delivered frame is a lost frame (incomplete or
        // never seen). Frame numbers start at 1.
        self.stats.lost_frames += (h.frame - self.last_done - 1) as u64;
        self.last_done = h.frame;
        self.stats.frames += 1;

        let mut data = Vec::with_capacity(p.frame_len + p.shard_size);
        for b in p.blocks.into_iter().flatten() {
            for s in b.shards.into_iter().take(b.data_shards) {
                data.extend_from_slice(&s.unwrap());
            }
        }
        data.truncate(p.frame_len);
        Some(Event::Frame(Frame { number: h.frame, keyframe: p.keyframe, recovery: p.recovery, epoch: p.epoch, data, host_latency: p.host_latency, recovered: p.recovered }))
    }

    /// Drops frames far behind `newest` that are still incomplete (counted as lost once a
    /// later frame completes).
    fn expire(&mut self, newest: u32) {
        let cutoff = newest.saturating_sub(MAX_PENDING);
        while let Some((&k, _)) = self.pending.first_key_value() {
            if k >= cutoff {
                break;
            }
            self.pending.remove(&k);
        }
    }

    /// True if an incomplete frame has waited longer than `max` (the caller then asks for a
    /// keyframe instead of waiting for the next complete frame).
    pub fn stalled(&self, max: std::time::Duration) -> bool {
        self.pending.values().next().is_some_and(|p| p.started.elapsed() > max)
    }

    /// Forget everything in flight (e.g. after a stream change).
    pub fn reset(&mut self) {
        self.pending.clear();
    }
}

/// Client -> host feedback datagram. Encrypted body: u32 `last_good`, the last frame the
/// client decoded with nothing missing before it (0 = none yet).
pub fn feedback(cipher: &Cipher, kind: u8, seq: u32, last_good: u32) -> Vec<u8> {
    client_datagram(cipher, kind, seq, &last_good.to_le_bytes())
}

/// Client -> host input event datagram.
pub fn input(cipher: &Cipher, seq: u32, event: &[u8]) -> Vec<u8> {
    client_datagram(cipher, KIND_INPUT, seq, event)
}

fn client_datagram(cipher: &Cipher, kind: u8, seq: u32, body: &[u8]) -> Vec<u8> {
    let mut p = vec![0u8; FEEDBACK_HEADER];
    p[0] = kind;
    p[4..8].copy_from_slice(&seq.to_le_bytes());
    p.extend_from_slice(body);
    cipher.seal(feedback_nonce(seq, kind), &mut p, FEEDBACK_HEADER);
    p
}

/// A checked feedback datagram.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Feedback {
    pub kind: u8,
    pub seq: u32,
    /// Keep-alive / recovery requests: the client's last good frame.
    pub last_good: u32,
    /// The decrypted body (for `KIND_INPUT`: the input event).
    pub body: Vec<u8>,
}

/// Host side: checks a feedback datagram.
pub fn parse_feedback(cipher: &Cipher, buf: &mut [u8]) -> Option<Feedback> {
    if buf.len() < FEEDBACK_HEADER + TAG {
        return None;
    }
    let kind = buf[0];
    let seq = u32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]);
    let body = cipher.open(feedback_nonce(seq, kind), buf, FEEDBACK_HEADER)?;
    let last_good = body.get(..4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])).unwrap_or(0);
    Some(Feedback { kind, seq, last_good, body: body.to_vec() })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frames(r: &mut Reassembler, pkts: Vec<Vec<u8>>) -> Vec<Frame> {
        pkts.into_iter()
            .filter_map(|mut p| match r.push(&mut p) {
                Some(Event::Frame(f)) => Some(f),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn roundtrip_small_and_large() {
        let key = Cipher::random_key();
        let mut pk = Packetizer::new(Cipher::new(&key), 1);
        let mut r = Reassembler::new(Cipher::new(&key));
        let small = vec![1u8, 2, 3];
        let got = frames(&mut r, pk.packetize(&small, true, false, 5));
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].data, small);
        assert!(got[0].keyframe);
        assert_eq!(got[0].host_latency, 5);

        let big: Vec<u8> = (0..600_000u32).map(|i| (i * 7 % 253) as u8).collect();
        let pkts = pk.packetize(&big, false, false, 0);
        let blocks = VideoHeader::parse(&pkts[0]).unwrap().blocks;
        assert!(blocks >= 2, "600 KB needs several FEC blocks");
        let got = frames(&mut r, pkts);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].data, big);
        assert_eq!(got[0].number, 2);
    }

    #[test]
    fn fec_recovers_lost_shards_and_reorder() {
        let key = Cipher::random_key();
        let mut pk = Packetizer::new(Cipher::new(&key), 1);
        let mut r = Reassembler::new(Cipher::new(&key));
        let data: Vec<u8> = (0..100_000u32).map(|i| (i % 251) as u8).collect();
        let mut pkts = pk.packetize(&data, false, false, 0);
        // Lose two data shards, then deliver the rest reversed.
        pkts.remove(3);
        pkts.remove(10);
        pkts.reverse();
        let got = frames(&mut r, pkts);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].data, data);
        assert!(r.stats.recovered_shards >= 2, "parity arrived first, so FEC rebuilt the missing data");
    }

    #[test]
    fn too_much_loss_drops_frame_and_tampering_is_rejected() {
        let key = Cipher::random_key();
        let mut pk = Packetizer::new(Cipher::new(&key), 1);
        let mut r = Reassembler::new(Cipher::new(&key));
        let data = vec![9u8; 20_000]; // 15 data + 3 parity
        let mut first = pk.packetize(&data, false, false, 0);
        first.truncate(10);
        assert!(frames(&mut r, first).is_empty());
        // A tampered packet is ignored.
        let mut second = pk.packetize(&data, false, false, 0);
        second[0][VIDEO_HEADER + 5] ^= 1;
        let got = frames(&mut r, second);
        assert_eq!(got.len(), 1, "frame 2 completes from the other shards");
        assert_eq!(got[0].number, 2);
        assert_eq!(r.stats.lost_frames, 1, "frame 1 given up");
        assert_eq!(r.stats.bad, 1);
        // Wrong key: nothing decodes.
        let mut other = Reassembler::new(Cipher::new(&Cipher::random_key()));
        assert!(frames(&mut other, pk.packetize(&data, false, false, 0)).is_empty());
    }

    #[test]
    fn heartbeat_and_feedback() {
        let key = Cipher::random_key();
        let c = Cipher::new(&key);
        let mut pk = Packetizer::new(c.clone(), 3);
        let mut r = Reassembler::new(c.clone());
        frames(&mut r, pk.packetize(&[1, 2, 3], true, false, 0));
        let mut hb = pk.heartbeat();
        assert!(matches!(r.push(&mut hb), Some(Event::Heartbeat { frame: 1, epoch: 3 })));
        let mut po = pong(&c, 3, 5, 777);
        assert!(matches!(r.push(&mut po), Some(Event::Pong { echo: 777 })));
        let mut pr = probe(&c, 3, 4, 10, 200, 1200);
        assert_eq!(pr.len(), 1200);
        assert!(matches!(r.push(&mut pr), Some(Event::Probe { index: 4, count: 10, mbps: 200, len: 1200 })));
        let mut fb = feedback(&c, KIND_RECOVER, 7, 1234);
        assert_eq!(parse_feedback(&c, &mut fb), Some(Feedback { kind: KIND_RECOVER, seq: 7, last_good: 1234, body: 1234u32.to_le_bytes().to_vec() }));
        let ev = crate::input::encode(&crate::input::InputEvent::Button { button: 1, down: true });
        let mut inp = input(&c, 9, &ev);
        let got = parse_feedback(&c, &mut inp).unwrap();
        assert_eq!((got.kind, got.seq, got.body), (KIND_INPUT, 9, ev));
        // The recovery flag survives the trip.
        let mut rec = pk.packetize(&[9; 10], false, true, 0);
        match r.push(&mut rec[0]) {
            Some(Event::Frame(f)) => assert!(f.recovery && !f.keyframe),
            other => panic!("expected a frame, got {other:?}"),
        }
        let mut bad = feedback(&c, KIND_KEEPALIVE, 8, 0);
        bad[0] = KIND_IDR_REQUEST; // kind is in the nonce: changing it breaks the tag
        assert_eq!(parse_feedback(&c, &mut bad), None);
    }
}
