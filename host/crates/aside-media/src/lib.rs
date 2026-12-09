//! Aside media: screen capture -> GPU colour conversion/scaling -> hardware encode.

pub mod capture;
pub mod convert;
pub mod encode;
pub mod gpu;
pub mod pipeline;
pub mod shader;

pub use encode::Codec;
pub use pipeline::{EncodedFrame, FrameKind, Geometry, VideoParams, VideoPipeline};

#[cfg(test)]
mod tests {
    use super::Geometry;

    #[test]
    fn hevc_level_stays_main_tier() {
        use crate::encode::hevc_main_tier_level as l;
        assert_eq!(l(1920, 1080, 60, 16_000), 123); // 4.1
        assert_eq!(l(3200, 2160, 60, 20_000), 153); // 5.1
        assert_eq!(l(3200, 2160, 60, 50_000), 156); // 5.2 (5.1 Main tops out at 40 Mbps)
        assert_eq!(l(3200, 2160, 60, 100_000), 183); // 6.1
        assert_eq!(l(3200, 2160, 120, 50_000), 156); // 5.2 covers ~830 M samples/s
    }

    #[test]
    fn map_with_pillarbox() {
        // 2560x1600 monitor at x=4000 streamed into 1920x1080: fit = 1728x1080 at x=96.
        let fit = crate::convert::fit_rect(2560, 1600, 1920, 1080);
        assert_eq!((fit.left, fit.top, fit.right, fit.bottom), (96, 0, 1824, 1080));
        let g = Geometry {
            mon_left: 4000, mon_top: 0, mon_w: 2560, mon_h: 1600,
            frame_w: 1920, frame_h: 1080, fit_left: 96, fit_top: 0, fit_w: 1728, fit_h: 1080,
        };
        assert_eq!(g.map(0.5, 0.5), (4000 + 1280, 800));
        // A touch inside the left black bar clamps to the monitor's left edge.
        assert_eq!(g.map(0.0, 0.0), (4000, 0));
        assert_eq!(g.map(1.0, 1.0), (4000 + 2559, 1599));
    }
}
