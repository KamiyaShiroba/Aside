//! Host identity: RSA-2048 key, self-signed certificate and unique id, persisted on disk.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use rsa::pkcs8::{DecodePrivateKey, EncodePrivateKey, LineEnding};
use rsa::RsaPrivateKey;
use serde::{Deserialize, Serialize};
use x509_parser::prelude::*;

pub struct Identity {
    pub unique_id: String,
    pub cert_pem: String,
    pub cert_der: Vec<u8>,
    pub key_pem: String,
    pub key: RsaPrivateKey,
    /// Raw signature bytes of our certificate (used in the pairing hashes).
    pub cert_signature: Vec<u8>,
}

#[derive(Serialize, Deserialize)]
struct IdentityFile {
    unique_id: String,
}

impl Identity {
    pub fn load_or_create(dir: &Path) -> Result<Self> {
        std::fs::create_dir_all(dir)?;
        let cert_path = dir.join("server-cert.pem");
        let key_path = dir.join("server-key.pem");
        let id_path = dir.join("identity.json");

        let unique_id = match std::fs::read_to_string(&id_path) {
            Ok(s) => serde_json::from_str::<IdentityFile>(&s)?.unique_id,
            Err(_) => {
                let id = uuid::Uuid::new_v4().to_string().to_uppercase();
                std::fs::write(&id_path, serde_json::to_string_pretty(&IdentityFile { unique_id: id.clone() })?)?;
                id
            }
        };

        let (cert_pem, key_pem) = if cert_path.exists() && key_path.exists() {
            (std::fs::read_to_string(&cert_path)?, std::fs::read_to_string(&key_path)?)
        } else {
            let (c, k) = generate_self_signed("Aside Host")?;
            std::fs::write(&cert_path, &c)?;
            std::fs::write(&key_path, &k)?;
            tracing::info!("generated new host certificate in {}", dir.display());
            (c, k)
        };

        let key = RsaPrivateKey::from_pkcs8_pem(&key_pem).context("parse server key")?;
        let cert_der = pem_to_der(&cert_pem)?;
        let cert_signature = cert_signature(&cert_der)?;
        Ok(Self { unique_id, cert_pem, cert_der, key_pem, key, cert_signature })
    }
}

/// RSA-2048, SHA-256, self-signed, 20 years. Returns (cert PEM, PKCS#8 key PEM).
pub fn generate_self_signed(common_name: &str) -> Result<(String, String)> {
    let mut rng = rand::thread_rng();
    let key = RsaPrivateKey::new(&mut rng, 2048)?;
    let key_pem = key.to_pkcs8_pem(LineEnding::LF)?.to_string();
    let kp = rcgen::KeyPair::from_pkcs8_pem_and_sign_algo(&key_pem, &rcgen::PKCS_RSA_SHA256)?;
    let mut params = rcgen::CertificateParams::new(Vec::<String>::new())?;
    params.distinguished_name = rcgen::DistinguishedName::new();
    params.distinguished_name.push(rcgen::DnType::CommonName, common_name);
    params.not_before = rcgen::date_time_ymd(2026, 1, 1);
    params.not_after = rcgen::date_time_ymd(2046, 1, 1);
    let mut serial = [0u8; 8];
    rand::Rng::fill(&mut rng, &mut serial[..]);
    serial[0] &= 0x7f;
    params.serial_number = Some(rcgen::SerialNumber::from_slice(&serial));
    let cert = params.self_signed(&kp)?;
    Ok((cert.pem(), key_pem))
}

pub fn pem_to_der(pem: &str) -> Result<Vec<u8>> {
    let (_, p) = x509_parser::pem::parse_x509_pem(pem.as_bytes()).map_err(|e| anyhow::anyhow!("bad PEM: {e}"))?;
    Ok(p.contents)
}

/// Raw signature value of an X.509 certificate.
pub fn cert_signature(der: &[u8]) -> Result<Vec<u8>> {
    let (_, c) = X509Certificate::from_der(der).map_err(|e| anyhow::anyhow!("bad certificate: {e}"))?;
    Ok(c.signature_value.data.to_vec())
}

/// Default data directory: %LOCALAPPDATA%\Aside\<sub>
pub fn data_dir(sub: &str) -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    base.join("Aside").join(sub)
}
