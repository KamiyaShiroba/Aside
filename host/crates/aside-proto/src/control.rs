//! Control stream: ENet on UDP 47999 with AES-128-GCM encrypted messages (SS_ENC_CONTROL_V2).
//! Reference: Sunshine src/stream.cpp (controlBroadcastThread), moonlight-common-c ControlStream.c.
//!
//! Envelope: u16 LE 0x0001 | u16 LE len(=4+16+inner) | u32 LE seq | tag[16] | GCM(inner)
//! inner:    u16 LE type | u16 LE payload_len | payload
//! IV (12):  seq LE in [0..4], zeros, [10] = 'C' (client->host) or 'H' (host->client), [11] = 'C'

use std::net::{SocketAddr, UdpSocket};
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::Duration;

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes128Gcm, Nonce};
use anyhow::{anyhow, Result};
use rusty_enet::{Event, Host, HostSettings, Packet, PeerID};

use crate::session::SharedSession;

pub const TYPE_PING: u16 = 0x0200;
pub const TYPE_INPUT: u16 = 0x0206;
pub const TYPE_RFI: u16 = 0x0301;
pub const TYPE_IDR_REQUEST: u16 = 0x0302;
pub const TYPE_START_B: u16 = 0x0307;
pub const TYPE_TERMINATION: u16 = 0x0109;
pub const TYPE_FEC_STATUS: u16 = 0x5502;
/// Graceful termination code (big-endian in the payload).
pub const TERMINATION_GRACEFUL: u32 = 0x8003_0023;

fn iv(seq: u32, dir: u8) -> [u8; 12] {
    let mut iv = [0u8; 12];
    iv[..4].copy_from_slice(&seq.to_le_bytes());
    iv[10] = dir;
    iv[11] = b'C';
    iv
}

/// Encrypts one control message from the host.
pub fn seal(key: &[u8; 16], seq: u32, dir: u8, msg_type: u16, payload: &[u8]) -> Vec<u8> {
    let mut inner = Vec::with_capacity(4 + payload.len());
    inner.extend_from_slice(&msg_type.to_le_bytes());
    inner.extend_from_slice(&(payload.len() as u16).to_le_bytes());
    inner.extend_from_slice(payload);
    let cipher = Aes128Gcm::new(key.into());
    let ct_tag = cipher.encrypt(Nonce::from_slice(&iv(seq, dir)), inner.as_slice()).expect("gcm encrypt");
    let (ct, tag) = ct_tag.split_at(ct_tag.len() - 16);
    let mut out = Vec::with_capacity(8 + 16 + ct.len());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&((4 + 16 + ct.len()) as u16).to_le_bytes());
    out.extend_from_slice(&seq.to_le_bytes());
    out.extend_from_slice(tag);
    out.extend_from_slice(ct);
    out
}

/// Decrypts one control message. Returns (seq, type, payload).
pub fn open(key: &[u8; 16], data: &[u8], dir: u8) -> Result<(u32, u16, Vec<u8>)> {
    if data.len() < 8 + 16 + 4 {
        return Err(anyhow!("control packet too short ({} bytes)", data.len()));
    }
    let hdr = u16::from_le_bytes([data[0], data[1]]);
    if hdr != 1 {
        return Err(anyhow!("unexpected control header type {hdr:#06x} (unencrypted or jumbo)"));
    }
    let len = u16::from_le_bytes([data[2], data[3]]) as usize;
    if len < 24 || 4 + len > data.len() {
        return Err(anyhow!("bad control length {len}"));
    }
    let seq = u32::from_le_bytes(data[4..8].try_into().unwrap());
    let tag = &data[8..24];
    let ct = &data[24..4 + len];
    let mut ct_tag = ct.to_vec();
    ct_tag.extend_from_slice(tag);
    let cipher = Aes128Gcm::new(key.into());
    let inner = cipher
        .decrypt(Nonce::from_slice(&iv(seq, dir)), ct_tag.as_slice())
        .map_err(|_| anyhow!("control message authentication failed"))?;
    if inner.len() < 4 {
        return Err(anyhow!("control inner too short"));
    }
    let ty = u16::from_le_bytes([inner[0], inner[1]]);
    let plen = u16::from_le_bytes([inner[2], inner[3]]) as usize;
    let payload = inner[4..(4 + plen).min(inner.len())].to_vec();
    Ok((seq, ty, payload))
}

#[derive(Debug)]
pub enum ControlEvent {
    Connected(SocketAddr),
    IdrRequest,
    Input(Vec<u8>),
    Disconnected,
}

pub enum ControlCommand {
    Send(u16, Vec<u8>),
    Terminate,
}

pub struct ControlServer {
    pub commands: mpsc::Sender<ControlCommand>,
    stop: mpsc::Sender<()>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for ControlServer {
    fn drop(&mut self) {
        let _ = self.stop.send(());
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

struct Conn {
    peer: PeerID,
    key: [u8; 16],
    send_seq: u32,
}

impl ControlServer {
    pub fn start(bind: SocketAddr, launch: SharedSession, mut on_event: impl FnMut(ControlEvent) + Send + 'static) -> Result<Self> {
        let socket = UdpSocket::bind(bind)?;
        let mut host = Host::new(socket, HostSettings { peer_limit: 4, ..Default::default() })
            .map_err(|e| anyhow!("enet host: {e:?}"))?;
        tracing::info!("control (ENet) listening on {bind}");
        let (cmd_tx, cmd_rx) = mpsc::channel::<ControlCommand>();
        let (stop_tx, stop_rx) = mpsc::channel::<()>();
        let thread = std::thread::Builder::new().name("aside-control".into()).spawn(move || {
            let mut conn: Option<Conn> = None;
            loop {
                if stop_rx.try_recv().is_ok() {
                    break;
                }
                while let Ok(cmd) = cmd_rx.try_recv() {
                    let Some(c) = conn.as_mut() else { continue };
                    match cmd {
                        ControlCommand::Send(ty, payload) => {
                            let pkt = seal(&c.key, c.send_seq, b'H', ty, &payload);
                            c.send_seq = c.send_seq.wrapping_add(1);
                            let _ = host.peer_mut(c.peer).send(0, &Packet::reliable(pkt.as_slice()));
                        }
                        ControlCommand::Terminate => {
                            let pkt = seal(&c.key, c.send_seq, b'H', TYPE_TERMINATION, &TERMINATION_GRACEFUL.to_be_bytes());
                            c.send_seq = c.send_seq.wrapping_add(1);
                            let _ = host.peer_mut(c.peer).send(0, &Packet::reliable(pkt.as_slice()));
                            host.flush();
                            host.peer_mut(c.peer).disconnect(0);
                        }
                    }
                }
                loop {
                    let ev = match host.service() {
                        Ok(Some(ev)) => ev,
                        Ok(None) => break,
                        Err(e) => {
                            tracing::warn!("enet service error: {e}");
                            break;
                        }
                    };
                    match ev {
                        Event::Connect { peer, data } => {
                            let l = launch.lock().unwrap().clone();
                            let addr = peer.address();
                            match l {
                                Some(l) if l.connect_data == data => {
                                    peer.set_timeout(2, 10_000, 10_000);
                                    tracing::info!("control connected from {addr:?}");
                                    conn = Some(Conn { peer: peer.id(), key: l.gcm_key, send_seq: 0 });
                                    if let Some(a) = addr {
                                        on_event(ControlEvent::Connected(a));
                                    }
                                }
                                Some(l) => {
                                    tracing::warn!("control connect from {addr:?} with data {data} != expected {}", l.connect_data);
                                    peer.disconnect_now(0);
                                }
                                None => {
                                    tracing::warn!("control connect from {addr:?} without a launch session");
                                    peer.disconnect_now(0);
                                }
                            }
                        }
                        Event::Disconnect { peer, .. } => {
                            if conn.as_ref().map(|c| c.peer) == Some(peer.id()) {
                                tracing::info!("control disconnected");
                                conn = None;
                                on_event(ControlEvent::Disconnected);
                            }
                        }
                        Event::Receive { peer, packet, .. } => {
                            let Some(c) = conn.as_ref().filter(|c| c.peer == peer.id()) else { continue };
                            match open(&c.key, packet.data(), b'C') {
                                Ok((_seq, ty, payload)) => match ty {
                                    TYPE_IDR_REQUEST => {
                                        tracing::info!("client requested IDR");
                                        on_event(ControlEvent::IdrRequest);
                                    }
                                    TYPE_INPUT => on_event(ControlEvent::Input(payload)),
                                    TYPE_PING | TYPE_FEC_STATUS => {}
                                    TYPE_START_B => tracing::debug!("control start B"),
                                    other => tracing::debug!("control message {other:#06x} ({} bytes)", payload.len()),
                                },
                                Err(e) => tracing::warn!("control: {e}"),
                            }
                        }
                    }
                }
                std::thread::sleep(Duration::from_millis(1));
            }
        })?;
        Ok(Self { commands: cmd_tx, stop: stop_tx, thread: Some(thread) })
    }

    pub fn terminate(&self) {
        let _ = self.commands.send(ControlCommand::Terminate);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seal_open_roundtrip_and_direction() {
        let key = [3u8; 16];
        let pkt = seal(&key, 5, b'H', TYPE_TERMINATION, &TERMINATION_GRACEFUL.to_be_bytes());
        assert_eq!(&pkt[0..2], &[1, 0]);
        assert_eq!(u16::from_le_bytes([pkt[2], pkt[3]]) as usize, 4 + 16 + 4 + 4);
        assert_eq!(pkt.len(), 4 + 4 + 16 + 4 + 4);
        let (seq, ty, payload) = open(&key, &pkt, b'H').unwrap();
        assert_eq!((seq, ty), (5, TYPE_TERMINATION));
        assert_eq!(payload, vec![0x80, 0x03, 0x00, 0x23]);
        // Opening with the wrong direction byte must fail (different IV).
        assert!(open(&key, &pkt, b'C').is_err());
    }
}
