//! AES-128-CBC decryption of HLS segments (keys the playlist publishes
//! openly; RFC 8216 §4.3.2.4). Streaming: the last block is held back until
//! `finish` so the PKCS#7 padding can be removed.
//!
//! TEMPORARY STUB until the `aes`/`cbc` dependencies are approved.

use crate::error::{Error, Result};

pub struct Aes128Cbc {
    _key: [u8; 16],
    _iv: [u8; 16],
}

impl Aes128Cbc {
    pub fn new(key: &[u8; 16], iv: &[u8; 16]) -> Self {
        Self {
            _key: *key,
            _iv: *iv,
        }
    }

    pub fn update(&mut self, _data: &[u8], _out: &mut Vec<u8>) {}

    pub fn finish(self, _out: &mut Vec<u8>) -> Result<()> {
        Err(Error::Tool(
            "AES-128 decryption is not available yet".into(),
        ))
    }
}
