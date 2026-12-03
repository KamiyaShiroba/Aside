//! Framing: 4-byte big-endian length + UTF-8 JSON, at most 64 KiB per message.

use anyhow::{bail, Context, Result};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use super::Msg;

pub const MAX_MESSAGE: usize = 64 * 1024;

pub async fn write_msg<W: AsyncWrite + Unpin>(w: &mut W, m: &Msg) -> Result<()> {
    let body = serde_json::to_vec(m)?;
    if body.len() > MAX_MESSAGE {
        bail!("message too large ({} bytes)", body.len());
    }
    w.write_all(&(body.len() as u32).to_be_bytes()).await?;
    w.write_all(&body).await?;
    w.flush().await?;
    Ok(())
}

/// `Ok(None)` when the peer closed the connection cleanly between messages.
pub async fn read_msg<R: AsyncRead + Unpin>(r: &mut R) -> Result<Option<Msg>> {
    let mut len = [0u8; 4];
    match r.read_exact(&mut len).await {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e.into()),
    }
    let len = u32::from_be_bytes(len) as usize;
    if len > MAX_MESSAGE {
        bail!("message too large ({len} bytes)");
    }
    let mut body = vec![0u8; len];
    r.read_exact(&mut body).await?;
    Ok(Some(serde_json::from_slice(&body).context("bad message")?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn roundtrip_and_limits() {
        let (mut a, mut b) = tokio::io::duplex(1 << 20);
        let m = Msg::Error { code: super::super::msg::ErrorCode::Busy, message: "x".into() };
        write_msg(&mut a, &m).await.unwrap();
        assert_eq!(read_msg(&mut b).await.unwrap(), Some(m));
        // Oversized length prefix is rejected without allocating it.
        a.write_all(&(10_000_000u32).to_be_bytes()).await.unwrap();
        assert!(read_msg(&mut b).await.is_err());
        drop(a);
        assert_eq!(read_msg(&mut b).await.unwrap(), None);
    }
}
