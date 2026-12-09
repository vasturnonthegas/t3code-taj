//! Bootstrap token and readiness proof, byte-compatible with
//! `packages/shared/src/desktopBootstrapToken.ts` and `desktopReadinessProof.ts`.

use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;

/// Tokens rotate every 12 h; the server accepts the previous, current and next window.
pub const BOOTSTRAP_TOKEN_WINDOW_MS: u64 = 12 * 60 * 60 * 1000;

fn hmac_sha256_hex(key: &str, message: &str) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(key.as_bytes())
        .expect("HMAC-SHA256 accepts keys of any length");
    mac.update(message.as_bytes());
    hex::encode(mac.finalize().into_bytes())
}

/// The token a client exchanges at `POST /oauth/token` for a bearer session.
pub fn bootstrap_token(secret: &str, now_ms: u64) -> String {
    let window = now_ms / BOOTSTRAP_TOKEN_WINDOW_MS;
    hmac_sha256_hex(secret, &format!("t3-desktop-bootstrap:{window}"))
}

/// What `/.well-known/t3/desktop-readiness?challenge=<challenge>` returns for a server holding `secret`.
pub fn readiness_proof(secret: &str, challenge: &str) -> String {
    hmac_sha256_hex(secret, &format!("t3-desktop-readiness:{challenge}"))
}

/// 32 random bytes, hex encoded.
pub fn random_secret() -> String {
    hex::encode(rand::random::<[u8; 32]>())
}

pub(crate) fn random_challenge() -> String {
    hex::encode(rand::random::<[u8; 16]>())
}

#[cfg(test)]
mod tests {
    use super::*;

    // Vectors from the TS implementation, computed with `@effect/platform-node/NodeCrypto.layerMac`.
    const SECRET: &str = "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";

    #[test]
    fn bootstrap_token_matches_ts() {
        let window0 = "02cec917dd14501e25f311143f0e9bdcb635cb4788eb26ea82cd06c86506b00d";
        assert_eq!(bootstrap_token(SECRET, 0), window0);
        assert_eq!(bootstrap_token(SECRET, 43_199_999), window0);
        assert_eq!(
            bootstrap_token(SECRET, 43_200_000),
            "1103e2efcccdf1e592262584ab664cc3e89c1e823bea8c95c270c4888025c023"
        );
        assert_eq!(
            bootstrap_token(SECRET, 1_765_238_400_000),
            "c543055f9a54ae732a3d5f8ffba1fd4e6c48cbabec9315cf111ff796a2b708ef"
        );
    }

    #[test]
    fn readiness_proof_matches_ts() {
        assert_eq!(
            readiness_proof("readiness-secret", "abc"),
            "772bb1ae3c6749e69445ee7f22041715c871bfe5b24c5f92ffe4539e10c5f78b"
        );
        assert_eq!(
            readiness_proof("readiness-secret", "0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f"),
            "f9ff8f5db7839ed3ad0f8445d994edc05beb700072441928e8d54b8e9fc2465a"
        );
    }

    #[test]
    fn secrets_are_fresh_hex() {
        let a = random_secret();
        assert_eq!(a.len(), 64);
        assert_ne!(a, random_secret());
    }
}
