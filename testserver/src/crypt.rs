//! AES-128-CBC encryption for the synthetic HLS streams.
//! TEMPORARY STUB until the `aes`/`cbc` dependencies are approved.

pub fn encrypt(_key: &[u8; 16], _iv: &[u8; 16], plain: &[u8]) -> Vec<u8> {
    plain.to_vec()
}
