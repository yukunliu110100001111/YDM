//! Deterministic file content.
//!
//! Every served file is a pure function of `(seed, offset)`, so tests can
//! compute the expected bytes (and SHA-256) without storing files on disk,
//! and any byte range can be produced independently.

/// SplitMix64 step; good enough as a fast, well-mixed hash of a block index.
fn splitmix64(mut z: u64) -> u64 {
    z = z.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

fn block(seed: u64, index: u64) -> [u8; 8] {
    splitmix64(seed.rotate_left(32) ^ index).to_le_bytes()
}

/// Fill `buf` with the content of file `seed` starting at byte `offset`.
pub fn fill(seed: u64, offset: u64, buf: &mut [u8]) {
    let mut pos = offset;
    let mut out = 0usize;
    while out < buf.len() {
        let b = block(seed, pos / 8);
        let start = (pos % 8) as usize;
        let n = (8 - start).min(buf.len() - out);
        buf[out..out + n].copy_from_slice(&b[start..start + n]);
        out += n;
        pos += n as u64;
    }
}

/// Convenience: return `len` bytes of file `seed` starting at `offset`.
pub fn bytes(seed: u64, offset: u64, len: usize) -> Vec<u8> {
    let mut v = vec![0u8; len];
    fill(seed, offset, &mut v);
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_are_consistent_with_whole_file() {
        let whole = bytes(7, 0, 1000);
        for (off, len) in [(0, 1), (1, 7), (3, 64), (500, 500), (999, 1)] {
            assert_eq!(bytes(7, off as u64, len), whole[off..off + len]);
        }
    }

    #[test]
    fn different_seeds_differ() {
        assert_ne!(bytes(1, 0, 64), bytes(2, 0, 64));
    }
}
