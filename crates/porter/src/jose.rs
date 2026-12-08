//! DPoP proofs and PKCE (RFD 0019 M8 step 3; the atproto OAuth
//! specification, "Demonstrating Proof of Possession (DPoP)"; RFC 9449; RFC
//! 7636).
//!
//! *The key.* One P-256 key pair for each sign-in, made when it begins and
//! dropped when it ends (M1, M7): never written anywhere, and zeroed on drop
//! by `p256` itself. Its type, ES256, is the one the specification requires
//! of every client and server, and the one `rfd`'s `registry/identity.toml`
//! records for the porter (RFD 0014 N2, H6). The porter offers no other, and
//! refuses an authorization server whose metadata does not list it
//! (`crate::oauth`).
//!
//! *Nothing home-made* (RFD 0014 H6). Signing is the upstream `p256`
//! (RustCrypto: ECDSA with RFC 6979's deterministic nonces, so no randomness
//! is needed to sign), hashing the upstream `sha2`. What is written here is
//! the JWT's framing: two JSON objects in base64url, joined by dots, and the
//! signature's 64 bytes `r || s` in base64url (RFC 7518 section 3.4).
//!
//! *A proof* (RFC 9449 section 4.2): header `{"typ":"dpop+jwt","alg":"ES256",
//! "jwk":<the public key>}`, claims `jti` (256 fresh random bits for every
//! request, as the specification requires), `htm`, `htu` (the target URL
//! without query or fragment), `iat`, and `nonce` once the server has given
//! one ("Server-provided DPoP nonces are mandatory"). The porter never calls
//! a resource server, so no proof carries `ath`.

use p256::ecdsa::signature::Signer;
use p256::ecdsa::{Signature, SigningKey};
use serde_json::{Value, json};
use zeroize::Zeroizing;

use sha2::{Digest, Sha256};

use crate::secret::{base64url, random, token};

/// A sign-in's DPoP key pair. `Debug` shows nothing of it.
pub struct DpopKey {
    key: SigningKey,
}

impl std::fmt::Debug for DpopKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DpopKey(..)")
    }
}

impl DpopKey {
    /// A new key pair from 256 random bits from the operating system,
    /// drawing again in the rare case they are not a valid scalar.
    pub fn generate() -> std::io::Result<DpopKey> {
        loop {
            let bytes = random::<32>()?;
            if let Ok(key) = SigningKey::from_slice(bytes.as_ref()) {
                return Ok(DpopKey { key });
            }
        }
    }

    /// The public key as a JWK (RFC 7518 section 6.2.1).
    pub fn public_jwk(&self) -> Value {
        let point = self.key.verifying_key().to_sec1_point(false);
        let point = point.as_bytes();
        // Uncompressed: 0x04, then x and y, 32 bytes each.
        json!({
            "kty": "EC",
            "crv": "P-256",
            "x": base64url(&point[1..33]),
            "y": base64url(&point[33..65]),
        })
    }

    /// A DPoP proof for one request: `method` and `url` (query and
    /// fragment are removed, RFC 9449 section 4.2), at `iat` seconds since
    /// the Unix epoch, with the server's `nonce` if it has given one.
    pub fn proof(
        &self,
        method: &str,
        url: &str,
        iat: u64,
        nonce: Option<&str>,
    ) -> std::io::Result<String> {
        let htu = url.split(['?', '#']).next().unwrap_or(url);
        let header = json!({ "typ": "dpop+jwt", "alg": "ES256", "jwk": self.public_jwk() });
        let mut claims = json!({
            "jti": *token()?,
            "htm": method,
            "htu": htu,
            "iat": iat,
        });
        if let Some(n) = nonce {
            claims["nonce"] = json!(n);
        }
        let input = format!(
            "{}.{}",
            base64url(header.to_string().as_bytes()),
            base64url(claims.to_string().as_bytes())
        );
        let sig: Signature = self.key.sign(input.as_bytes());
        Ok(format!("{input}.{}", base64url(&sig.to_bytes())))
    }
}

/// A PKCE verifier and its `S256` challenge (RFC 7636 section 4): a fresh
/// verifier for every authorization request, as the specification requires;
/// the challenge is base64url of the verifier's SHA-256.
pub fn pkce() -> std::io::Result<(Zeroizing<String>, String)> {
    let verifier = token()?;
    let challenge = challenge(&verifier);
    Ok((verifier, challenge))
}

/// The `S256` challenge for `verifier`.
pub fn challenge(verifier: &str) -> String {
    base64url(&Sha256::digest(verifier.as_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secret::base64url_decode;
    use p256::ecdsa::VerifyingKey;
    use p256::ecdsa::signature::Verifier;

    #[test]
    fn the_s256_challenge_is_rfc_7636s_example() {
        // RFC 7636, appendix B.
        assert_eq!(
            challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
        let (v, c) = pkce().unwrap();
        assert_eq!(v.len(), 43);
        assert_eq!(challenge(&v), c);
    }

    #[test]
    fn a_proof_is_an_es256_jwt_that_verifies_under_its_own_jwk() {
        let key = DpopKey::generate().unwrap();
        let proof = key
            .proof(
                "POST",
                "https://as.example/par?x=1#f",
                1_765_000_000,
                Some("n1"),
            )
            .unwrap();
        let parts: Vec<&str> = proof.split('.').collect();
        assert_eq!(parts.len(), 3);
        let header: Value = serde_json::from_slice(&base64url_decode(parts[0]).unwrap()).unwrap();
        let claims: Value = serde_json::from_slice(&base64url_decode(parts[1]).unwrap()).unwrap();
        assert_eq!(header["typ"], "dpop+jwt");
        assert_eq!(header["alg"], "ES256");
        assert_eq!(header["jwk"]["kty"], "EC");
        assert_eq!(header["jwk"]["crv"], "P-256");
        assert!(header["jwk"].get("d").is_none(), "no private part");
        assert_eq!(claims["htm"], "POST");
        assert_eq!(claims["htu"], "https://as.example/par");
        assert_eq!(claims["iat"], 1_765_000_000);
        assert_eq!(claims["nonce"], "n1");
        assert_eq!(claims["jti"].as_str().unwrap().len(), 43);

        let x = base64url_decode(header["jwk"]["x"].as_str().unwrap()).unwrap();
        let y = base64url_decode(header["jwk"]["y"].as_str().unwrap()).unwrap();
        let mut point = vec![4u8];
        point.extend(x);
        point.extend(y);
        let vk = VerifyingKey::from_sec1_bytes(&point).unwrap();
        let sig = Signature::from_slice(&base64url_decode(parts[2]).unwrap()).unwrap();
        vk.verify(format!("{}.{}", parts[0], parts[1]).as_bytes(), &sig)
            .unwrap();

        // A fresh jti every time; no nonce until one is given.
        let again = key
            .proof("POST", "https://as.example/par", 1, None)
            .unwrap();
        let claims2: Value =
            serde_json::from_slice(&base64url_decode(again.split('.').nth(1).unwrap()).unwrap())
                .unwrap();
        assert_ne!(claims2["jti"], claims["jti"]);
        assert!(claims2.get("nonce").is_none());
    }

    #[test]
    fn debug_shows_nothing_of_the_key() {
        let key = DpopKey::generate().unwrap();
        assert_eq!(format!("{key:?}"), "DpopKey(..)");
    }
}
