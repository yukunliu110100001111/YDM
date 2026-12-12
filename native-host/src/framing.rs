//! Chrome/Firefox native messaging framing: each message is a 32-bit length
//! in native byte order followed by that many bytes of UTF-8 JSON.

use std::io::{self, Read, Write};

/// Browsers limit host→browser messages to 1 MiB; we apply the same limit
/// to incoming messages to avoid unbounded allocations.
pub const MAX_MESSAGE: usize = 1024 * 1024;

/// Read one message. `Ok(None)` on clean EOF (browser closed the port).
pub fn read_message(r: &mut impl Read) -> io::Result<Option<Vec<u8>>> {
    let mut len = [0u8; 4];
    match r.read_exact(&mut len) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    let len = u32::from_ne_bytes(len) as usize;
    if len > MAX_MESSAGE {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("message too large: {len} bytes"),
        ));
    }
    let mut buf = vec![0u8; len];
    r.read_exact(&mut buf)?;
    Ok(Some(buf))
}

pub fn write_message(w: &mut impl Write, msg: &[u8]) -> io::Result<()> {
    if msg.len() > MAX_MESSAGE {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "message too large",
        ));
    }
    w.write_all(&(msg.len() as u32).to_ne_bytes())?;
    w.write_all(msg)?;
    w.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_eof() {
        let mut buf = Vec::new();
        write_message(&mut buf, br#"{"a":1}"#).unwrap();
        write_message(&mut buf, b"{}").unwrap();
        let mut r = &buf[..];
        assert_eq!(read_message(&mut r).unwrap().unwrap(), br#"{"a":1}"#);
        assert_eq!(read_message(&mut r).unwrap().unwrap(), b"{}");
        assert_eq!(read_message(&mut r).unwrap(), None);
    }

    #[test]
    fn rejects_oversized() {
        let mut buf = Vec::new();
        buf.extend_from_slice(&(10u32 * 1024 * 1024).to_ne_bytes());
        assert!(read_message(&mut &buf[..]).is_err());
    }
}
