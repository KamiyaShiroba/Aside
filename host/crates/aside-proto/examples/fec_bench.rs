//! How long does packetize() (incl. Reed-Solomon) take for frames at high bitrates?

use std::time::Instant;

use aside_proto::video::Packetizer;

fn main() {
    let fps = 60.0;
    for mbps in [16.0f64, 50.0, 100.0, 200.0] {
        let frame_bytes = (mbps * 1e6 / 8.0 / fps) as usize;
        let bitstream: Vec<u8> = (0..frame_bytes).map(|i| (i * 31 % 251) as u8).collect();
        let mut pk = Packetizer::new(1392, 20, 2);
        let n = 120;
        let t = Instant::now();
        let mut pkts = 0;
        for i in 0..n {
            pkts += pk.packetize(&bitstream, false, i * 1500, 0).len();
        }
        let per_frame = t.elapsed().as_secs_f64() * 1000.0 / n as f64;
        println!(
            "{mbps:>5} Mbps: {frame_bytes:>7} B/frame, {} pkts/frame, packetize {per_frame:.2} ms/frame ({:.0}% of the 16.7 ms budget)",
            pkts / n as usize,
            per_frame / (1000.0 / fps) * 100.0
        );
    }
}
