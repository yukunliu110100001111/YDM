//! HTTP Basic / Digest checks for `/file?auth=...`.

use axum::{
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use md5::Md5;
use sha2::{Digest, Sha256};

/// Fixed nonce: the content is deterministic anyway.
pub const NONCE: &str = "ydm-test-nonce";
pub const REALM: &str = "ydm-test";

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn hash(sha256: bool, s: &str) -> String {
    if sha256 {
        hex(&Sha256::digest(s.as_bytes()))
    } else {
        hex(&Md5::digest(s.as_bytes()))
    }
}

pub fn base64(input: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for c in input.chunks(3) {
        let b = [c[0], *c.get(1).unwrap_or(&0), *c.get(2).unwrap_or(&0)];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            if i <= c.len() {
                out.push(T[((n >> (18 - 6 * i)) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

fn params(s: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut rest = s.trim();
    while !rest.is_empty() {
        let Some((k, r)) = rest.split_once('=') else {
            break;
        };
        let k = k.trim().trim_start_matches(',').trim().to_ascii_lowercase();
        let r = r.trim_start();
        let (v, r) = if let Some(r) = r.strip_prefix('"') {
            let end = r.find('"').unwrap_or(r.len());
            (r[..end].to_string(), r.get(end + 1..).unwrap_or(""))
        } else {
            let end = r.find(',').unwrap_or(r.len());
            (r[..end].trim().to_string(), &r[end..])
        };
        out.push((k, v));
        rest = r.trim_start().trim_start_matches(',').trim_start();
    }
    out
}

fn challenge(scheme: &str) -> Response {
    let v = match scheme {
        "basic" => format!("Basic realm=\"{REALM}\""),
        "digest-sha256" => format!(
            "Digest realm=\"{REALM}\", qop=\"auth\", algorithm=SHA-256, nonce=\"{NONCE}\", opaque=\"op\""
        ),
        _ => format!("Digest realm=\"{REALM}\", qop=\"auth\", nonce=\"{NONCE}\", opaque=\"op\""),
    };
    let mut h = HeaderMap::new();
    if let Ok(v) = HeaderValue::from_str(&v) {
        h.insert(header::WWW_AUTHENTICATE, v);
    }
    (StatusCode::UNAUTHORIZED, h, "authentication required").into_response()
}

/// `Ok` if the request carries valid credentials for `scheme`.
#[allow(clippy::result_large_err)]
pub fn check(
    scheme: &str,
    user: &str,
    pass: &str,
    method: &str,
    target: &str,
    headers: &HeaderMap,
) -> Result<(), Response> {
    let Some(got) = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
    else {
        return Err(challenge(scheme));
    };
    if scheme == "basic" {
        let want = format!("Basic {}", base64(format!("{user}:{pass}").as_bytes()));
        return if got == want {
            Ok(())
        } else {
            Err(challenge(scheme))
        };
    }
    let Some(rest) = got.strip_prefix("Digest ") else {
        return Err(challenge(scheme));
    };
    let p = params(rest);
    let get = |k: &str| {
        p.iter()
            .find(|(key, _)| key == k)
            .map(|(_, v)| v.as_str())
            .unwrap_or("")
    };
    let sha = scheme == "digest-sha256";
    let ok_alg = if sha {
        get("algorithm").eq_ignore_ascii_case("SHA-256")
    } else {
        matches!(get("algorithm"), "" | "MD5" | "md5")
    };
    if !ok_alg
        || get("username") != user
        || get("realm") != REALM
        || get("nonce") != NONCE
        || get("uri") != target
        || get("qop") != "auth"
        || get("opaque") != "op"
    {
        return Err(challenge(scheme));
    }
    let ha1 = hash(sha, &format!("{user}:{REALM}:{pass}"));
    let ha2 = hash(sha, &format!("{method}:{target}"));
    let want = hash(
        sha,
        &format!("{ha1}:{NONCE}:{}:{}:auth:{ha2}", get("nc"), get("cnonce")),
    );
    if get("response") == want {
        Ok(())
    } else {
        Err(challenge(scheme))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_encodes() {
        assert_eq!(base64(b"ydm:secret"), "eWRtOnNlY3JldA==");
        assert_eq!(base64(b"ab"), "YWI=");
        assert_eq!(base64(b"abc"), "YWJj");
    }
}
