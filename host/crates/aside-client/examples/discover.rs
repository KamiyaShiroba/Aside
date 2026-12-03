//! Runs the client's discovery + probe on the PC for a few seconds and prints what it found.
//! `cargo run -p aside-client --example discover` (with aside-daemon running).
use aside_proto::v1::client::HelloInfo;

fn main() -> anyhow::Result<()> {
    let dir = std::env::temp_dir().join("aside-client-dev");
    let core = aside_client::init(dir, HelloInfo { app: "dev".into(), device_id: "pc-dev".into(), device_name: "PC discover example".into() })?;
    core.hosts.start(core);
    std::thread::sleep(std::time::Duration::from_secs(4));
    println!("{}", core.hosts.json(&core.paired));
    Ok(())
}
