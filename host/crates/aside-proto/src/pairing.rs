//! GameStream PIN-pairing cryptography (Gen 7+: SHA-256, AES-128-ECB, RSA PKCS#1 v1.5 SHA-256).
//! Reference: Sunshine src/nvhttp.cpp + src/crypto.cpp, moonlight-android PairingManager.java.

use aes::cipher::generic_array::GenericArray;
use aes::cipher::{BlockDecrypt, BlockEncrypt, KeyInit};
use aes::Aes128;
use anyhow::{anyhow, Result};
use rand::RngCore;
use rsa::pkcs8::DecodePublicKey;
use rsa::{Pkcs1v15Sign, RsaPrivateKey, RsaPublicKey};
use sha2::{Digest, Sha256};
use x509_parser::prelude::*;

pub fn sha256(parts: &[&[u8]]) -> [u8; 32] {
    let mut h = Sha256::new();
    for p in parts {
        h.update(p);
    }
    h.finalize().into()
}

/// AES key = SHA256(salt || PIN digits as ASCII)[0..16]
pub fn derive_key(salt: &[u8], pin: &str) -> [u8; 16] {
    let h = sha256(&[salt, pin.as_bytes()]);
    let mut k = [0u8; 16];
    k.copy_from_slice(&h[..16]);
    k
}

pub fn ecb_encrypt(key: &[u8; 16], data: &[u8]) -> Result<Vec<u8>> {
    if data.len() % 16 != 0 {
        return Err(anyhow!("ECB input not block aligned"));
    }
    let c = Aes128::new(GenericArray::from_slice(key));
    let mut out = data.to_vec();
    for b in out.chunks_mut(16) {
        c.encrypt_block(GenericArray::from_mut_slice(b));
    }
    Ok(out)
}

pub fn ecb_decrypt(key: &[u8; 16], data: &[u8]) -> Result<Vec<u8>> {
    if data.len() % 16 != 0 {
        return Err(anyhow!("ECB input not block aligned"));
    }
    let c = Aes128::new(GenericArray::from_slice(key));
    let mut out = data.to_vec();
    for b in out.chunks_mut(16) {
        c.decrypt_block(GenericArray::from_mut_slice(b));
    }
    Ok(out)
}

pub fn sign(key: &RsaPrivateKey, data: &[u8]) -> Result<Vec<u8>> {
    Ok(key.sign(Pkcs1v15Sign::new::<Sha256>(), &sha256(&[data]))?)
}

pub fn verify(cert_der: &[u8], data: &[u8], sig: &[u8]) -> bool {
    let Ok((_, c)) = X509Certificate::from_der(cert_der) else { return false };
    let Ok(pk) = RsaPublicKey::from_public_key_der(c.public_key().raw) else { return false };
    pk.verify(Pkcs1v15Sign::new::<Sha256>(), &sha256(&[data]), sig).is_ok()
}

pub fn random16() -> [u8; 16] {
    let mut b = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut b);
    b
}

#[derive(Clone, Copy, Debug, PartialEq, PartialOrd)]
pub enum Phase {
    None,
    GetServerCert,
    ClientChallenge,
    ServerChallengeResp,
}

/// One in-flight pairing handshake (keyed by the client's `uniqueid`).
pub struct PairSession {
    pub phase: Phase,
    pub device_name: String,
    pub salt: [u8; 16],
    pub client_cert_pem: String,
    pub client_cert_der: Vec<u8>,
    pub key: [u8; 16],
    pub server_secret: [u8; 16],
    pub server_challenge: [u8; 16],
    pub client_hash: Vec<u8>,
    pub created: std::time::Instant,
}

impl PairSession {
    pub fn new(device_name: String, salt: [u8; 16], client_cert_pem: String, client_cert_der: Vec<u8>) -> Self {
        Self {
            phase: Phase::None,
            device_name,
            salt,
            client_cert_pem,
            client_cert_der,
            key: [0; 16],
            server_secret: [0; 16],
            server_challenge: [0; 16],
            client_hash: Vec::new(),
            created: std::time::Instant::now(),
        }
    }

    /// Phase 2: decrypt the client challenge, answer with AES(hash || serverchallenge).
    pub fn client_challenge(&mut self, enc_challenge: &[u8], server_cert_sig: &[u8]) -> Result<Vec<u8>> {
        let challenge = ecb_decrypt(&self.key, enc_challenge)?;
        self.server_secret = random16();
        self.server_challenge = random16();
        let hash = sha256(&[&challenge, server_cert_sig, &self.server_secret]);
        let mut plain = hash.to_vec();
        plain.extend_from_slice(&self.server_challenge);
        self.phase = Phase::ClientChallenge;
        ecb_encrypt(&self.key, &plain)
    }

    /// Phase 3: store the client's hash, return serversecret || sign(serversecret).
    pub fn server_challenge_resp(&mut self, enc_hash: &[u8], server_key: &RsaPrivateKey) -> Result<Vec<u8>> {
        self.client_hash = ecb_decrypt(&self.key, enc_hash)?;
        let mut out = self.server_secret.to_vec();
        out.extend(sign(server_key, &self.server_secret)?);
        self.phase = Phase::ServerChallengeResp;
        Ok(out)
    }

    /// Phase 4: verify the client's secret + signature. True = paired.
    pub fn client_pairing_secret(&self, data: &[u8]) -> Result<bool> {
        if data.len() <= 16 {
            return Err(anyhow!("Client pairing secret too short"));
        }
        let (secret, sig) = data.split_at(16);
        let client_sig = crate::identity::cert_signature(&self.client_cert_der)?;
        let hash = sha256(&[&self.server_challenge, &client_sig, secret]);
        let same_hash = hash.as_slice() == self.client_hash.as_slice();
        let sig_ok = verify(&self.client_cert_der, secret, sig);
        if !same_hash {
            tracing::warn!("pairing: hash mismatch (wrong PIN?)");
        }
        if !sig_ok {
            tracing::warn!("pairing: client signature invalid");
        }
        Ok(same_hash && sig_ok)
    }
}
