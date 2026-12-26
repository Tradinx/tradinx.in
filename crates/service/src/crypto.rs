//! Encrypts broker tokens before they are saved.

use std::fmt;

use aes_gcm::aead::{Aead, Generate, KeyInit, Payload};
use aes_gcm::aes::cipher::consts::U12;
use aes_gcm::{Aes256Gcm, Nonce};
use base64::prelude::{Engine, BASE64_URL_SAFE_NO_PAD};
use tradinx_core::Secret;

const VERSION: &str = "v1.";
const NONCE_BYTES: usize = 12;
const KEY_BYTES: usize = 32;

/// Seals texts with AES-256-GCM. The owner is part of the seal, so a text that
/// is moved to another user does not open.
pub struct Sealer {
    cipher: Aes256Gcm,
}

impl Sealer {
    pub fn new(key: &[u8; KEY_BYTES]) -> Self {
        Sealer {
            cipher: Aes256Gcm::new(key.into()),
        }
    }

    /// A key written as 64 hex characters.
    pub fn from_hex(key: &str) -> Result<Self, CryptoError> {
        let is_hex = key.bytes().all(|byte| byte.is_ascii_hexdigit());
        if !is_hex || key.len() != KEY_BYTES * 2 {
            return Err(CryptoError);
        }
        let bytes: Result<Vec<u8>, _> = (0..KEY_BYTES)
            .map(|at| u8::from_str_radix(&key[at * 2..at * 2 + 2], 16))
            .collect();
        let bytes = bytes.map_err(|_| CryptoError)?;
        let key = bytes.try_into().map_err(|_| CryptoError)?;
        Ok(Sealer::new(&key))
    }

    /// Gives `v1.` and the base64url of a new random nonce and the ciphertext.
    pub fn seal(&self, plain: &str, owner: &str) -> String {
        let nonce = Nonce::<U12>::generate();
        let payload = Payload {
            msg: plain.as_bytes(),
            aad: owner.as_bytes(),
        };
        // Fails only for texts of many gigabytes.
        let sealed = self.cipher.encrypt(&nonce, payload);
        let sealed = sealed.expect("the text is short enough for AES-GCM");
        let bytes = [nonce.as_slice(), &sealed].concat();
        format!("{VERSION}{}", BASE64_URL_SAFE_NO_PAD.encode(bytes))
    }

    pub fn open(&self, sealed: &str, owner: &str) -> Result<Secret, CryptoError> {
        let text = sealed.strip_prefix(VERSION).ok_or(CryptoError)?;
        let bytes = BASE64_URL_SAFE_NO_PAD.decode(text);
        let bytes = bytes.map_err(|_| CryptoError)?;
        let (nonce, sealed) = bytes.split_at_checked(NONCE_BYTES).ok_or(CryptoError)?;
        let nonce = Nonce::<U12>::try_from(nonce).map_err(|_| CryptoError)?;
        let payload = Payload {
            msg: sealed,
            aad: owner.as_bytes(),
        };
        let plain = self.cipher.decrypt(&nonce, payload);
        let plain = plain.map_err(|_| CryptoError)?;
        String::from_utf8(plain)
            .map(Secret::new)
            .map_err(|_| CryptoError)
    }
}

/// Says nothing about the reason, so it can be logged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CryptoError;

impl fmt::Display for CryptoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "The key or the sealed text is not valid.")
    }
}

impl std::error::Error for CryptoError {}
