//! Random values, passes and their encodings (RFD 0019 M7, M9, M14; RFD
//! 0008 I4).
//!
//! Every random value the porter makes (a pass, `state`, a PKCE verifier, a
//! DPoP `jti`, a browser session's cookie, a form token, a DPoP key's
//! scalar) is read from the operating system, `/dev/urandom`, as the store
//! makes account identifiers (`downdelving_store::enrolment::new_account`).
//! Nothing here is cryptography of the project's own (RFD 0014 H6): hashing
//! is the upstream `sha2`, signing the upstream `p256` (`crate::jose`); these
//! are encodings.
//!
//! *A pass* (M14) is `ddpass1_` and 256 random bits in base32, lowercase,
//! without padding: 52 characters. Its hash is SHA-256 of the whole pass,
//! prefix included, in lowercase hex, as the server computes it
//! (`downdelving_store::passes::pass_hash`), and its tag eight base32
//! characters of SHA-256 over `ddtag1:` and that hash, as the server names
//! passes (`downdelving_store::enrolment::pass_tag`). The porter computes
//! the tag only to leave the pass it has just shown out of the list of the
//! account's other passes (M14, "Renewal"). A pass is held in a
//! [`Zeroizing`] string, zeroed when dropped (M7).

use std::fs::File;
use std::io::Read;

use sha2::{Digest, Sha256};
use zeroize::{Zeroize, Zeroizing};

/// The fixed, recognisable prefix of every pass (RFD 0008 I4; M14).
pub const PASS_PREFIX: &str = "ddpass1_";

/// `N` random bytes from the operating system.
pub fn random<const N: usize>() -> std::io::Result<Zeroizing<[u8; N]>> {
    let mut bytes = Zeroizing::new([0u8; N]);
    File::open("/dev/urandom")?.read_exact(bytes.as_mut())?;
    Ok(bytes)
}

/// RFC 4648's base32 alphabet, in lowercase.
const BASE32: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";

/// `bytes` in base32, lowercase, without padding.
pub fn base32(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 8 / 5 + 1);
    base32_into(&mut out, bytes);
    out
}

/// Appends `bytes` in base32 to `out`.
fn base32_into(out: &mut String, bytes: &[u8]) {
    let (mut acc, mut bits) = (0u32, 0u32);
    for &b in bytes {
        acc = (acc << 8) | u32::from(b);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(char::from(BASE32[((acc >> bits) & 31) as usize]));
        }
    }
    if bits > 0 {
        out.push(char::from(BASE32[((acc << (5 - bits)) & 31) as usize]));
    }
    acc.zeroize();
}

/// RFC 4648's base64url alphabet.
const BASE64URL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

/// `bytes` in base64url without padding (RFC 7515 section 2; RFC 7636).
pub fn base64url(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            chunk.get(1).copied().unwrap_or(0),
            chunk.get(2).copied().unwrap_or(0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        let chars = chunk.len() + 1;
        for i in 0..chars {
            out.push(char::from(BASE64URL[((n >> (18 - 6 * i)) & 63) as usize]));
        }
    }
    out
}

/// Decodes base64url without padding; `None` if it is not that.
pub fn base64url_decode(text: &str) -> Option<Vec<u8>> {
    let value = |c: u8| BASE64URL.iter().position(|&a| a == c).map(|p| p as u32);
    let bytes = text.as_bytes();
    if bytes.len() % 4 == 1 {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len() * 3 / 4);
    for chunk in bytes.chunks(4) {
        let mut n = 0u32;
        for (i, &c) in chunk.iter().enumerate() {
            n |= value(c)? << (18 - 6 * i);
        }
        out.push((n >> 16) as u8);
        if chunk.len() > 2 {
            out.push((n >> 8) as u8);
        }
        if chunk.len() > 3 {
            out.push(n as u8);
        }
    }
    // Reject non-canonical trailing bits, so one value has one encoding.
    (base64url(&out) == text).then_some(out)
}

/// SHA-256 of `bytes`, in lowercase hex.
pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// A new value of 256 random bits in base64url: for `state`, a PKCE
/// verifier (43 characters, within RFC 7636's 43 to 128), a `jti`, a
/// cookie or a form token.
pub fn token() -> std::io::Result<Zeroizing<String>> {
    Ok(Zeroizing::new(base64url(random::<32>()?.as_ref())))
}

/// A new pass (M14), written straight into one zeroed buffer.
pub fn new_pass() -> std::io::Result<Zeroizing<String>> {
    let bits = random::<32>()?;
    let mut pass = Zeroizing::new(String::with_capacity(PASS_PREFIX.len() + 52));
    pass.push_str(PASS_PREFIX);
    base32_into(&mut pass, bits.as_ref());
    Ok(pass)
}

/// A pass's hash, as the server computes it (M14).
pub fn pass_hash(pass: &str) -> String {
    sha256_hex(pass.as_bytes())
}

/// A pass's tag, from its hash, as the server names passes (M11).
pub fn pass_tag(hash: &str) -> String {
    base32(&Sha256::digest(format!("ddtag1:{hash}").as_bytes()))[..8].to_string()
}

/// Compares two strings in time that depends on their lengths only, for
/// form tokens and cookies.
pub fn same(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .fold(0u8, |acc, (x, y)| acc | (x ^ y))
            == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pass_is_the_prefix_and_256_bits_in_base32() {
        let a = new_pass().unwrap();
        let b = new_pass().unwrap();
        assert_ne!(*a, *b);
        let body = a.strip_prefix(PASS_PREFIX).unwrap();
        assert_eq!(body.len(), 52);
        assert!(body.bytes().all(|c| BASE32.contains(&c)));
    }

    #[test]
    fn the_hash_and_tag_are_the_servers() {
        // The store's known answers (crates/store/src/passes/tests.rs and
        // enrolment/tests.rs): `printf 'ddpass1_example' | shasum -a 256`.
        let hash = pass_hash("ddpass1_example");
        assert_eq!(
            hash,
            "2d368b680825dd172da0a8800536bbed9281241d89dfd11e33d33913859e63ef"
        );
        // The store's pinned tag (enrolment/tests.rs), from Python's hashlib
        // and base64.
        let tag = pass_tag(&hash);
        assert_eq!(tag, "f5p5oy2h");
        assert!(!hash.contains(&tag));
    }

    #[test]
    fn base32_matches_rfc_4648() {
        // RFC 4648 section 10, in lowercase and without padding.
        for (input, want) in [
            ("", ""),
            ("f", "my"),
            ("fo", "mzxq"),
            ("foo", "mzxw6"),
            ("foob", "mzxw6yq"),
            ("fooba", "mzxw6ytb"),
            ("foobar", "mzxw6ytboi"),
        ] {
            assert_eq!(base32(input.as_bytes()), want);
        }
    }

    #[test]
    fn base64url_matches_rfc_4648_and_round_trips() {
        for (input, want) in [
            ("", ""),
            ("f", "Zg"),
            ("fo", "Zm8"),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg"),
            ("fooba", "Zm9vYmE"),
            ("foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(base64url(input.as_bytes()), want);
            assert_eq!(base64url_decode(want).unwrap(), input.as_bytes());
        }
        assert_eq!(base64url(&[0xfb, 0xff]), "-_8");
        assert_eq!(base64url_decode("-_8").unwrap(), vec![0xfb, 0xff]);
        for bad in ["Z", "Zh", "Zm9v=", "Zm+v", "Zm/v"] {
            assert!(base64url_decode(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn tokens_are_43_characters_and_fresh() {
        let a = token().unwrap();
        assert_eq!(a.len(), 43);
        assert_ne!(*a, *token().unwrap());
        assert!(same(&a, &a.clone()));
        assert!(!same(&a, &token().unwrap()));
        assert!(!same("a", "ab"));
    }
}
