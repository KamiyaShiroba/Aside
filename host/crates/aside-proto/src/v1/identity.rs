//! Client identity: a long-lived self-signed ECDSA P-256 certificate (fast to generate on a
//! tablet, unlike RSA), stored as two PEM files in the app's private directory.

use std::path::Path;

use anyhow::{Context, Result};

pub struct ClientIdentity {
    pub cert_der: Vec<u8>,
    pub key_pkcs8_der: Vec<u8>,
}

impl ClientIdentity {
    pub fn load_or_create(dir: &Path) -> Result<Self> {
        std::fs::create_dir_all(dir)?;
        let cert_path = dir.join("client-cert.pem");
        let key_path = dir.join("client-key.pem");
        let (cert_pem, key_pem) = match (std::fs::read_to_string(&cert_path), std::fs::read_to_string(&key_path)) {
            (Ok(c), Ok(k)) => (c, k),
            _ => {
                let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256)?;
                let mut params = rcgen::CertificateParams::new(Vec::<String>::new())?;
                params.distinguished_name = rcgen::DistinguishedName::new();
                params.distinguished_name.push(rcgen::DnType::CommonName, "Aside Client");
                params.not_before = rcgen::date_time_ymd(2026, 1, 1);
                params.not_after = rcgen::date_time_ymd(2046, 1, 1);
                let cert = params.self_signed(&key)?;
                let (c, k) = (cert.pem(), key.serialize_pem());
                std::fs::write(&cert_path, &c)?;
                std::fs::write(&key_path, &k)?;
                (c, k)
            }
        };
        let cert_der = crate::identity::pem_to_der(&cert_pem).context("client certificate")?;
        let key = rcgen::KeyPair::from_pem(&key_pem).context("client key")?;
        Ok(Self { cert_der, key_pkcs8_der: key.serialize_der() })
    }
}
