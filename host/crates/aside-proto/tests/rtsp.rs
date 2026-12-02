//! Scripted moonlight-common-c style RTSP handshake against the real TCP server.

use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};

use aside_proto::nvhttp::{SCM_H264, SCM_HEVC};
use aside_proto::rtsp::{serve_pings, serve_rtsp, RtspServer, StreamState};
use aside_proto::session::{iv_from_rikeyid, LaunchSession};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UdpSocket};

fn launch() -> LaunchSession {
    LaunchSession {
        app_id: 1,
        gcm_key: [7; 16],
        rikeyid: 42,
        iv: iv_from_rikeyid(42),
        width: 2560,
        height: 1600,
        fps: 120,
        corever: 1,
        client_cert_der: None,
        client_ip: IpAddr::from([127, 0, 0, 1]),
        host_ip: IpAddr::from([127, 0, 0, 1]),
        ping_payload: "0123456789ABCDEF".into(),
        connect_data: 3735928559,
    }
}

/// Same shape as moonlight-common-c: one request per connection, read until EOF.
async fn transact(addr: SocketAddr, msg: String) -> (u16, Vec<(String, String)>, String) {
    let mut s = TcpStream::connect(addr).await.unwrap();
    s.write_all(msg.as_bytes()).await.unwrap();
    let mut out = Vec::new();
    s.read_to_end(&mut out).await.unwrap();
    let text = String::from_utf8(out).unwrap();
    let (head, body) = text.split_once("\r\n\r\n").expect("blank line after headers");
    let mut lines = head.split("\r\n");
    let start = lines.next().unwrap();
    assert!(start.starts_with("RTSP/1.0 "), "{start}");
    let code: u16 = start.split_whitespace().nth(1).unwrap().parse().unwrap();
    let headers = lines.map(|l| {
        let (k, v) = l.split_once(':').expect("header must contain ':'");
        (k.trim().to_string(), v.trim().to_string())
    }).collect();
    (code, headers, body.to_string())
}

fn h<'a>(hs: &'a [(String, String)], k: &str) -> Option<&'a str> {
    hs.iter().find(|(n, _)| n.eq_ignore_ascii_case(k)).map(|(_, v)| v.as_str())
}

fn announce_sdp() -> String {
    let attrs = [
        ("x-ml-general.featureFlags", "3"),
        ("x-ss-general.encryptionEnabled", "1"),
        ("x-ss-video[0].chromaSamplingType", "0"),
        ("x-ss-video[0].intraRefresh", "0"),
        ("x-nv-video[0].clientViewportWd", "2560"),
        ("x-nv-video[0].clientViewportHt", "1600"),
        ("x-nv-video[0].maxFPS", "120"),
        ("x-nv-video[0].packetSize", "1024"),
        ("x-nv-video[0].rateControlMode", "4"),
        ("x-nv-vqos[0].bw.maximumBitrateKbps", "64000"),
        ("x-ml-video.configuredBitrateKbps", "80000"),
        ("x-nv-general.featureFlags", "135"),
        ("x-nv-general.useReliableUdp", "13"),
        ("x-nv-vqos[0].fec.minRequiredFecPackets", "2"),
        ("x-nv-video[0].videoEncoderSlicesPerFrame", "1"),
        ("x-nv-clientSupportHevc", "1"),
        ("x-nv-vqos[0].bitStreamFormat", "1"),
        ("x-nv-video[0].dynamicRangeMode", "0"),
        ("x-nv-video[0].maxNumReferenceFrames", "0"),
        ("x-nv-video[0].clientRefreshRateX100", "12000"),
        ("x-nv-audio.surround.numChannels", "2"),
        ("x-nv-audio.surround.channelMask", "3"),
        ("x-nv-audio.surround.enable", "0"),
        ("x-nv-audio.surround.AudioQuality", "0"),
        ("x-nv-aqos.packetDuration", "5"),
        ("x-nv-video[0].encoderCscMode", "1"),
    ];
    let mut s = String::from("v=0\r\no=android 0 14 IN IPv4 127.0.0.1\r\ns=NVIDIA Streaming Client\r\n");
    for (k, v) in attrs {
        s.push_str(&format!("a={k}:{v} \r\n"));
    }
    s.push_str("t=0 0\r\nm=video 47998  \r\n");
    s
}

#[tokio::test]
async fn full_handshake() {
    let shared = Arc::new(Mutex::new(Some(launch())));
    let state = Arc::new(StreamState::default());
    let srv = Arc::new(RtspServer { launch: shared.clone(), state: state.clone(), codec_support: SCM_H264 | SCM_HEVC });
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(serve_rtsp(listener, srv));
    let base = "X-GS-ClientVersion: 14\r\nHost: 127.0.0.1\r\n";

    let (c, hs, _) = transact(addr, format!("OPTIONS rtsp://127.0.0.1:{} RTSP/1.0\r\nCSeq: 1\r\n{base}\r\n", addr.port())).await;
    assert_eq!(c, 200);
    assert_eq!(h(&hs, "CSeq"), Some("1"));

    let (c, _, body) = transact(addr, format!("DESCRIBE rtsp://127.0.0.1:{} RTSP/1.0\r\nCSeq: 2\r\n{base}Accept: application/sdp\r\nIf-Modified-Since: Thu, 01 Jan 1970 00:00:00 GMT\r\n\r\n", addr.port())).await;
    assert_eq!(c, 200);
    assert!(!body.is_empty());
    assert!(body.contains("sprop-parameter-sets=AAAAAU"), "HEVC advertised");
    assert!(body.contains("x-ss-general.encryptionSupported:1"));

    let setup = |cseq: u32, stream: &str, session: bool| {
        format!(
            "SETUP streamid={stream} RTSP/1.0\r\nCSeq: {cseq}\r\n{base}{}Transport: unicast;X-GS-ClientPort=50000-50001\r\nIf-Modified-Since: Thu, 01 Jan 1970 00:00:00 GMT\r\n\r\n",
            if session { "Session: DEADBEEFCAFE\r\n" } else { "" }
        )
    };
    let (c, hs, _) = transact(addr, setup(3, "audio/0/0", false)).await;
    assert_eq!(c, 200);
    assert_eq!(h(&hs, "Session").unwrap().split(';').next(), Some("DEADBEEFCAFE"));
    assert_eq!(h(&hs, "Transport"), Some("server_port=48000"));
    assert_eq!(h(&hs, "X-SS-Ping-Payload").map(str::len), Some(16));
    let (c, hs, _) = transact(addr, setup(4, "video/0/0", true)).await;
    assert_eq!(c, 200);
    assert_eq!(h(&hs, "Transport"), Some("server_port=47998"));
    let (c, hs, _) = transact(addr, setup(5, "control/13/0", true)).await;
    assert_eq!(c, 200);
    assert_eq!(h(&hs, "Transport"), Some("server_port=47999"));
    assert_eq!(h(&hs, "X-SS-Connect-Data"), Some("3735928559"));

    let sdp = announce_sdp();
    let (c, _, _) = transact(addr, format!(
        "ANNOUNCE streamid=control/13/0 RTSP/1.0\r\nCSeq: 6\r\n{base}Session: DEADBEEFCAFE\r\nContent-type: application/sdp\r\nContent-length: {}\r\n\r\n{sdp}",
        sdp.len()
    )).await;
    assert_eq!(c, 200);
    let cfg = state.announced.lock().unwrap().clone().expect("announce stored");
    assert_eq!((cfg.width, cfg.height, cfg.fps, cfg.video_format, cfg.packet_size), (2560, 1600, 120, 1, 1024));
    assert_eq!(cfg.ml_feature_flags, 3);
    assert_eq!(cfg.control_protocol, 13);

    let (c, _, _) = transact(addr, format!("PLAY / RTSP/1.0\r\nCSeq: 7\r\n{base}Session: DEADBEEFCAFE\r\n\r\n")).await;
    assert_eq!(c, 200);
    assert!(*state.played.lock().unwrap());
}

#[tokio::test]
async fn announce_missing_required_key_is_400() {
    let shared = Arc::new(Mutex::new(Some(launch())));
    let srv = Arc::new(RtspServer { launch: shared, state: Arc::new(StreamState::default()), codec_support: SCM_H264 });
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(serve_rtsp(listener, srv));
    let sdp = "a=x-nv-video[0].clientViewportWd:1920 \r\n";
    let (c, _, _) = transact(addr, format!("ANNOUNCE streamid=control/13/0 RTSP/1.0\r\nCSeq: 6\r\nContent-length: {}\r\n\r\n{sdp}", sdp.len())).await;
    assert_eq!(c, 400);
}

#[tokio::test]
async fn no_launch_session_is_rejected() {
    let srv = Arc::new(RtspServer { launch: Arc::new(Mutex::new(None)), state: Arc::new(StreamState::default()), codec_support: SCM_H264 });
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(serve_rtsp(listener, srv));
    let (c, _, _) = transact(addr, "OPTIONS rtsp://x RTSP/1.0\r\nCSeq: 1\r\n\r\n".into()).await;
    assert_ne!(c, 200);
}

#[tokio::test]
async fn video_ping_learns_peer() {
    let shared = Arc::new(Mutex::new(Some(launch())));
    let state = Arc::new(StreamState::default());
    let sock = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
    let addr = sock.local_addr().unwrap();
    tokio::spawn(serve_pings(sock, shared, state.clone(), true));
    let client = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    // wrong payload is ignored
    client.send_to(b"FFFFFFFFFFFFFFFF\0\0\0\x01", addr).await.unwrap();
    let mut ping = b"0123456789ABCDEF".to_vec();
    ping.extend(1u32.to_be_bytes());
    client.send_to(&ping, addr).await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    assert_eq!(*state.video_peer.lock().unwrap(), Some(client.local_addr().unwrap()));
}
