//! Prints the virtual display's layout (mode, position, HDR, scale) and colour volume, or
//! restores one:
//!   cargo run --example display_layout -p aside-media
//!   cargo run --example display_layout -p aside-media -- W H HZ X Y SCALE HDR(0/1)

use aside_media::gpu;

fn main() -> anyhow::Result<()> {
    let dev = gpu::display_by_adapter_string("Virtual Display Driver").ok_or_else(|| anyhow::anyhow!("virtual display not found"))?;
    println!("{dev}: {:?}", gpu::display_layout(&dev));
    println!("  scale (current, recommended): {:?}", gpu::display_scale(&dev));
    println!("  colour: {:?}", gpu::display_color(&dev));
    let a: Vec<String> = std::env::args().skip(1).collect();
    if a.len() == 7 {
        let n = |i: usize| a[i].parse::<i64>().unwrap_or(0);
        let cur = gpu::display_layout(&dev).ok_or_else(|| anyhow::anyhow!("no layout"))?;
        let want = gpu::DisplayLayout {
            width: n(0) as u32,
            height: n(1) as u32,
            hz: n(2) as u32,
            x: n(3) as i32,
            y: n(4) as i32,
            orientation: cur.orientation,
            hdr: n(6) != 0,
            scale: Some(n(5) as u32),
        };
        gpu::restore_layout(&dev, &want)?;
        std::thread::sleep(std::time::Duration::from_secs(1));
        println!("after: {:?}", gpu::display_layout(&dev));
    }
    Ok(())
}
