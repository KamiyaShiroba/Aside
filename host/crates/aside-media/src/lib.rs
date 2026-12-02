//! Aside media: screen capture -> GPU colour conversion/scaling -> hardware encode.

pub mod capture;
pub mod convert;
pub mod encode;
pub mod gpu;
pub mod pipeline;

pub use encode::Codec;
pub use pipeline::{EncodedFrame, VideoParams, VideoPipeline};
