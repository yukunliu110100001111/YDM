//! Optional MD5 / SHA-256 verification of finished downloads (SPEC §3.4).

use std::{fmt, fs::File, io::Read, path::Path, str::FromStr};

use md5::Md5;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{Error, Result, auth::hex};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HashAlgo {
    Md5,
    Sha256,
}

impl HashAlgo {
    pub fn name(self) -> &'static str {
        match self {
            Self::Md5 => "md5",
            Self::Sha256 => "sha256",
        }
    }

    fn hex_len(self) -> usize {
        match self {
            Self::Md5 => 32,
            Self::Sha256 => 64,
        }
    }
}

/// An expected checksum, written `sha256:<hex>`, `md5:<hex>` or as bare
/// hex (the algorithm is then picked by length: 32 = MD5, 64 = SHA-256).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checksum {
    pub algo: HashAlgo,
    /// Lower-case hex digest.
    pub hex: String,
}

impl fmt::Display for Checksum {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.algo.name(), self.hex)
    }
}

impl FromStr for Checksum {
    type Err = Error;

    fn from_str(s: &str) -> Result<Self> {
        let s = s.trim();
        let bad = || Error::State(format!("invalid checksum: {s}"));
        let (algo, hex) = match s.split_once(':') {
            Some((a, h)) => {
                let algo = match a.trim().to_ascii_lowercase().replace('-', "").as_str() {
                    "md5" => HashAlgo::Md5,
                    "sha256" => HashAlgo::Sha256,
                    _ => return Err(bad()),
                };
                (algo, h.trim())
            }
            None => match s.len() {
                32 => (HashAlgo::Md5, s),
                64 => (HashAlgo::Sha256, s),
                _ => return Err(bad()),
            },
        };
        if hex.len() != algo.hex_len() || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(bad());
        }
        Ok(Self {
            algo,
            hex: hex.to_ascii_lowercase(),
        })
    }
}

impl Serialize for Checksum {
    fn serialize<S: serde::Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        s.serialize_str(&self.to_string())
    }
}

impl<'de> Deserialize<'de> for Checksum {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        s.parse().map_err(serde::de::Error::custom)
    }
}

/// Hash a file without reading it all into memory.
pub fn file_hash(path: &Path, algo: HashAlgo) -> Result<String> {
    let mut f = File::open(path).map_err(|e| crate::download::io_context(e, path))?;
    let mut buf = vec![0u8; 1 << 20];
    let mut md5 = Md5::new();
    let mut sha = Sha256::new();
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        match algo {
            HashAlgo::Md5 => md5.update(&buf[..n]),
            HashAlgo::Sha256 => sha.update(&buf[..n]),
        }
    }
    Ok(match algo {
        HashAlgo::Md5 => hex(&md5.finalize()),
        HashAlgo::Sha256 => hex(&sha.finalize()),
    })
}

/// Check `path` against `want`; [`Error::Checksum`] on mismatch.
pub fn verify(path: &Path, want: &Checksum) -> Result<()> {
    let actual = file_hash(path, want.algo)?;
    if actual == want.hex {
        Ok(())
    } else {
        Err(Error::Checksum {
            algo: want.algo.name().to_string(),
            expected: want.hex.clone(),
            actual,
        })
    }
}

/// [`verify`] on a blocking thread.
pub async fn verify_async(path: &Path, want: &Checksum) -> Result<()> {
    let (p, w) = (path.to_path_buf(), want.clone());
    tokio::task::spawn_blocking(move || verify(&p, &w))
        .await
        .map_err(|e| Error::State(format!("checksum task failed: {e}")))?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_forms() {
        let md5 = "D41D8CD98F00B204E9800998ECF8427E";
        let c: Checksum = md5.parse().unwrap();
        assert_eq!(c.algo, HashAlgo::Md5);
        assert_eq!(c.hex, md5.to_ascii_lowercase());
        let sha = format!("SHA-256:{}", "a".repeat(64));
        assert_eq!(sha.parse::<Checksum>().unwrap().algo, HashAlgo::Sha256);
        assert!("md5:abc".parse::<Checksum>().is_err());
        assert!(
            format!("sha1:{}", "a".repeat(40))
                .parse::<Checksum>()
                .is_err()
        );
        assert!("zz".repeat(16).parse::<Checksum>().is_err());
        let json = serde_json::to_string(&c).unwrap();
        assert_eq!(serde_json::from_str::<Checksum>(&json).unwrap(), c);
    }

    #[test]
    fn hashes_files() {
        let dir = std::env::temp_dir().join(format!("ydm-cksum-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("f");
        std::fs::write(&p, b"abc").unwrap();
        assert_eq!(
            file_hash(&p, HashAlgo::Md5).unwrap(),
            "900150983cd24fb0d6963f7d28e17f72"
        );
        let sha: Checksum = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
            .parse()
            .unwrap();
        verify(&p, &sha).unwrap();
        let wrong: Checksum = "0".repeat(32).parse().unwrap();
        assert!(matches!(verify(&p, &wrong), Err(Error::Checksum { .. })));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
