//! Authenticated encryption for provider credentials, push keys, and tokens.

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use anyhow::{Context, Result, anyhow, bail};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use rand::RngCore;
use rand::rngs::OsRng;

const PREFIX: &str = "v1:";

pub fn random_bytes(len: usize) -> Vec<u8> {
    let mut bytes = vec![0u8; len];
    OsRng.fill_bytes(&mut bytes);
    bytes
}

pub fn random_token(len: usize) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(random_bytes(len))
}

pub fn encode(bytes: &[u8]) -> String {
    STANDARD.encode(bytes)
}

pub fn decode_standard(value: &str) -> Result<Vec<u8>> {
    STANDARD.decode(value).context("invalid base64 value")
}

/// Encrypt bytes with AES-256-GCM. Output format: `v1:` + base64(nonce || ciphertext).
pub fn encrypt(key: &[u8; 32], plaintext: &[u8]) -> Result<String> {
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|_| anyhow!("invalid key length"))?;
    let mut nonce_bytes = [0u8; 12];
    OsRng.fill_bytes(&mut nonce_bytes);
    let ciphertext = cipher
        .encrypt(Nonce::from_slice(&nonce_bytes), plaintext)
        .map_err(|_| anyhow!("encryption failed"))?;
    let mut combined = Vec::with_capacity(12 + ciphertext.len());
    combined.extend_from_slice(&nonce_bytes);
    combined.extend_from_slice(&ciphertext);
    Ok(format!("{PREFIX}{}", STANDARD.encode(combined)))
}

pub fn decrypt(key: &[u8; 32], encoded: &str) -> Result<Vec<u8>> {
    let payload = encoded
        .strip_prefix(PREFIX)
        .ok_or_else(|| anyhow!("unsupported ciphertext version"))?;
    let combined = STANDARD
        .decode(payload)
        .context("invalid ciphertext encoding")?;
    if combined.len() < 13 {
        bail!("ciphertext is too short");
    }
    let (nonce_bytes, ciphertext) = combined.split_at(12);
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|_| anyhow!("invalid key length"))?;
    cipher
        .decrypt(Nonce::from_slice(nonce_bytes), ciphertext)
        .map_err(|_| anyhow!("ciphertext authentication failed"))
}

pub fn encrypt_text(key: &[u8; 32], plaintext: &str) -> Result<String> {
    encrypt(key, plaintext.as_bytes())
}

pub fn decrypt_text(key: &[u8; 32], encoded: &str) -> Result<String> {
    let bytes = decrypt(key, encoded)?;
    String::from_utf8(bytes).context("decrypted value is not UTF-8")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_tamper_detection() {
        let key = [9u8; 32];
        let encrypted = encrypt_text(&key, "sk-test-secret").unwrap();
        assert!(!encrypted.contains("sk-test-secret"));
        assert_eq!(decrypt_text(&key, &encrypted).unwrap(), "sk-test-secret");

        let wrong_key = [8u8; 32];
        assert!(decrypt_text(&wrong_key, &encrypted).is_err());

        let mut tampered = encrypted.clone();
        tampered.push('A');
        assert!(decrypt_text(&key, &tampered).is_err());
    }

    #[test]
    fn tokens_are_unique_and_url_safe() {
        let a = random_token(32);
        let b = random_token(32);
        assert_ne!(a, b);
        assert!(!a.contains('+') && !a.contains('/') && !a.contains('='));
    }
}
