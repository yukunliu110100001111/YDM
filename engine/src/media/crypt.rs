//! AES-128-CBC decryption of HLS segments (keys the playlist publishes
//! openly; RFC 8216 §4.3.2.4). Streaming: the last block is held back until
//! [`Aes128Cbc::finish`] so the PKCS#7 padding can be removed.

use aes::Aes128;
use cbc::cipher::{BlockModeDecrypt, KeyIvInit};

use crate::error::{Error, Result};

type Decryptor = cbc::Decryptor<Aes128>;

pub struct Aes128Cbc {
    dec: Decryptor,
    /// Ciphertext not yet decrypted (< 16 bytes), plus nothing else.
    pending: Vec<u8>,
    /// Last decrypted block, held back for unpadding.
    held: Option<[u8; 16]>,
}

impl Aes128Cbc {
    pub fn new(key: &[u8; 16], iv: &[u8; 16]) -> Self {
        Self {
            dec: Decryptor::new(&(*key).into(), &(*iv).into()),
            pending: Vec::with_capacity(16),
            held: None,
        }
    }

    /// Decrypt `data`, appending plaintext that is certainly not padding.
    pub fn update(&mut self, data: &[u8], out: &mut Vec<u8>) {
        let mut data = data;
        while !data.is_empty() {
            let take = (16 - self.pending.len()).min(data.len());
            self.pending.extend_from_slice(&data[..take]);
            data = &data[take..];
            if self.pending.len() == 16 {
                let mut arr = [0u8; 16];
                arr.copy_from_slice(&self.pending);
                self.pending.clear();
                let mut block = aes::Block::from(arr);
                self.dec.decrypt_block(&mut block);
                if let Some(prev) = self.held.replace(block.into()) {
                    out.extend_from_slice(&prev);
                }
            }
        }
    }

    /// Strip the PKCS#7 padding from the final block.
    pub fn finish(self, out: &mut Vec<u8>) -> Result<()> {
        if !self.pending.is_empty() {
            return Err(Error::Media(
                "encrypted segment is not a multiple of 16 bytes".into(),
            ));
        }
        let Some(last) = self.held else {
            return Err(Error::Media("empty encrypted segment".into()));
        };
        let pad = last[15] as usize;
        if pad == 0 || pad > 16 || last[16 - pad..].iter().any(|&b| b as usize != pad) {
            return Err(Error::Media(
                "bad AES-128 padding (wrong key or IV?)".into(),
            ));
        }
        out.extend_from_slice(&last[..16 - pad]);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cbc::cipher::{BlockModeEncrypt, KeyIvInit};

    fn encrypt(key: &[u8; 16], iv: &[u8; 16], plain: &[u8]) -> Vec<u8> {
        let mut enc = cbc::Encryptor::<Aes128>::new(&(*key).into(), &(*iv).into());
        let pad = 16 - plain.len() % 16;
        let mut data = plain.to_vec();
        data.extend(std::iter::repeat_n(pad as u8, pad));
        for chunk in data.chunks_mut(16) {
            let mut arr = [0u8; 16];
            arr.copy_from_slice(chunk);
            let mut b = aes::Block::from(arr);
            enc.encrypt_block(&mut b);
            chunk.copy_from_slice(&b);
        }
        data
    }

    #[test]
    fn roundtrip_any_chunking() {
        let key = [7u8; 16];
        let iv = [9u8; 16];
        for len in [0usize, 1, 15, 16, 17, 1000, 4096] {
            let plain: Vec<u8> = (0..len).map(|i| (i * 31) as u8).collect();
            let ct = encrypt(&key, &iv, &plain);
            for chunk in [1usize, 5, 16, 333, 100_000] {
                let mut c = Aes128Cbc::new(&key, &iv);
                let mut out = Vec::new();
                for piece in ct.chunks(chunk) {
                    c.update(piece, &mut out);
                }
                c.finish(&mut out).unwrap();
                assert_eq!(out, plain, "len {len} chunk {chunk}");
            }
        }
    }

    #[test]
    fn known_vector_and_errors() {
        // RFC 3602 case #1 (single block; we add PKCS#7 ourselves).
        let key = [
            0x06, 0xa9, 0x21, 0x40, 0x36, 0xb8, 0xa1, 0x5b, 0x51, 0x2e, 0x03, 0xd5, 0x34, 0x12,
            0x00, 0x06,
        ];
        let iv = [
            0x3d, 0xaf, 0xba, 0x42, 0x9d, 0x9e, 0xb4, 0x30, 0xb4, 0x22, 0xda, 0x80, 0x2c, 0x9f,
            0xac, 0x41,
        ];
        let ct = encrypt(&key, &iv, b"Single block msg");
        assert_eq!(
            &ct[..16],
            &[
                0xe3, 0x53, 0x77, 0x9c, 0x10, 0x79, 0xae, 0xb8, 0x27, 0x08, 0x94, 0x2d, 0xbe, 0x77,
                0x18, 0x1a
            ]
        );
        let mut c = Aes128Cbc::new(&[1; 16], &iv);
        let mut out = Vec::new();
        c.update(&ct, &mut out);
        assert!(c.finish(&mut out).is_err(), "wrong key detected by padding");
        let mut c = Aes128Cbc::new(&key, &iv);
        c.update(&ct[..20], &mut out);
        assert!(c.finish(&mut out).is_err(), "truncated");
    }
}
