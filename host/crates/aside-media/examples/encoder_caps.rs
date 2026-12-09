//! Lists which optional encoder controls the hardware MFT supports (LTR, speed, ...).
use aside_media::{encode, gpu, Codec};

fn main() -> anyhow::Result<()> {
    encode::startup()?;
    let (adapters, monitors) = gpu::enumerate()?;
    let vd = gpu::display_by_adapter_string("Virtual Display Driver");
    let mon = monitors.iter().find(|m| Some(&m.device_name) == vd.as_ref()).or(monitors.first()).unwrap();
    let adapter = &adapters[mon.adapter_index as usize];
    let (dev, _ctx) = gpu::create_device(&adapter.adapter)?;
    for codec in [Codec::Hevc, Codec::H264] {
        let enc = encode::Encoder::new(&dev, adapter.luid, codec, 1920, 1080, 60, 20_000_000, false, false, None)?;
        println!("{} ({})", enc.name, codec.name());
        for (name, ok, value) in enc.capabilities() {
            println!("  {name:18} {} {value}", if ok { "supported  " } else { "unsupported" });
        }
        enc.shutdown();
    }
    Ok(())
}
