//! AES-128-CBC + PKCS#7 encryption for the synthetic HLS streams.

use aes::Aes128;
use cbc::cipher::{BlockModeEncrypt, KeyIvInit};

pub fn encrypt(key: &[u8; 16], iv: &[u8; 16], plain: &[u8]) -> Vec<u8> {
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
