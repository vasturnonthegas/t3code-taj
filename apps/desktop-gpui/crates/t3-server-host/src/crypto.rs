//! Rust port of `packages/shared/src/desktopBootstrapToken.ts` and
//! `packages/shared/src/desktopReadinessProof.ts`. `tests/vectors.json` holds outputs of the
//! TypeScript implementation that the unit tests below must reproduce.

use hmac::{Hmac, Mac};
use sha2::Sha256;

/// `DESKTOP_BOOTSTRAP_TOKEN_WINDOW_MS` (`desktopBootstrapToken.ts:6`).
pub const DESKTOP_BOOTSTRAP_TOKEN_WINDOW_MS: i64 = 12 * 60 * 60 * 1000;
/// `DESKTOP_READINESS_PROOF_PATH` (`desktopReadinessProof.ts:6`).
pub const DESKTOP_READINESS_PROOF_PATH: &str = "/.well-known/t3/desktop-readiness";
/// `DESKTOP_READINESS_CHALLENGE_PARAM` (`desktopReadinessProof.ts:7`).
pub const DESKTOP_READINESS_CHALLENGE_PARAM: &str = "challenge";

/// Hex HMAC-SHA256 over UTF-8 key and message. TypeScript dies on an empty key
/// (`Effect.orDie` over WebCrypto's `InvalidKey`), so this panics instead of inventing a value.
fn hmac_sha256_hex(key: &str, message: &str) -> String {
    assert!(!key.is_empty(), "an HMAC key cannot be empty");
    let mut mac =
        Hmac::<Sha256>::new_from_slice(key.as_bytes()).expect("HMAC accepts any key length");
    mac.update(message.as_bytes());
    to_hex(&mac.finalize().into_bytes())
}

fn to_hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(DIGITS[usize::from(byte >> 4)] as char);
        out.push(DIGITS[usize::from(byte & 0x0f)] as char);
    }
    out
}

/// Equal-length comparison that does not stop at the first difference (`Mac.timingSafeEqual`).
fn timing_safe_equal(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// `Math.floor(nowMs / WINDOW)`; `div_euclid` floors for negative clocks too.
fn window_index(now_ms: i64) -> i64 {
    now_ms.div_euclid(DESKTOP_BOOTSTRAP_TOKEN_WINDOW_MS)
}

fn derive_bootstrap_token(secret: &str, window: i64) -> String {
    hmac_sha256_hex(secret, &format!("t3-desktop-bootstrap:{window}"))
}

/// `currentDesktopBootstrapToken` (`desktopBootstrapToken.ts:21-23`).
pub fn current_desktop_bootstrap_token(secret: &str, now_ms: i64) -> String {
    derive_bootstrap_token(secret, window_index(now_ms))
}

/// `isValidDesktopBootstrapToken` (`desktopBootstrapToken.ts:25-36`): previous, current, next window.
pub fn is_valid_desktop_bootstrap_token(secret: &str, token: &str, now_ms: i64) -> bool {
    let current = window_index(now_ms);
    [current - 1, current, current + 1]
        .into_iter()
        .any(|window| {
            timing_safe_equal(
                derive_bootstrap_token(secret, window).as_bytes(),
                token.as_bytes(),
            )
        })
}

/// `desktopReadinessProof` (`desktopReadinessProof.ts:12-19`).
pub fn desktop_readiness_proof(secret: &str, challenge: &str) -> String {
    hmac_sha256_hex(secret, &format!("t3-desktop-readiness:{challenge}"))
}

/// `isValidDesktopReadinessProof` (`desktopReadinessProof.ts:21-30`); the presented body is trimmed.
pub fn is_valid_desktop_readiness_proof(secret: &str, challenge: &str, proof: &str) -> bool {
    timing_safe_equal(
        desktop_readiness_proof(secret, challenge).as_bytes(),
        proof.trim().as_bytes(),
    )
}

/// Hex of `bytes` OS-random bytes, as Electron's `Hex.encode(random.randomBytes(n))`.
pub fn random_hex(bytes: usize) -> String {
    let mut buffer = vec![0u8; bytes];
    getrandom::getrandom(&mut buffer).expect("the OS random source is available");
    to_hex(&buffer)
}

pub(crate) fn now_ms() -> i64 {
    let elapsed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn vectors() -> Value {
        serde_json::from_str(include_str!("../tests/vectors.json")).expect("vectors.json parses")
    }

    fn str_of<'a>(case: &'a Value, key: &str) -> &'a str {
        case[key]
            .as_str()
            .unwrap_or_else(|| panic!("{key} is a string"))
    }

    #[test]
    fn window_matches_typescript_constant() {
        assert_eq!(
            vectors()["windowMs"].as_i64(),
            Some(DESKTOP_BOOTSTRAP_TOKEN_WINDOW_MS)
        );
    }

    #[test]
    fn bootstrap_tokens_match_typescript() {
        let vectors = vectors();
        let cases = vectors["tokens"].as_array().expect("tokens");
        assert!(cases.len() >= 5);
        for case in cases {
            let now_ms = case["nowMs"].as_i64().expect("nowMs");
            assert_eq!(
                current_desktop_bootstrap_token(str_of(case, "secret"), now_ms),
                str_of(case, "token"),
                "{case}"
            );
        }
    }

    #[test]
    fn bootstrap_token_validity_matches_typescript() {
        let vectors = vectors();
        for case in vectors["validity"].as_array().expect("validity") {
            let now_ms = case["nowMs"].as_i64().expect("nowMs");
            assert_eq!(
                is_valid_desktop_bootstrap_token(
                    str_of(case, "secret"),
                    str_of(case, "token"),
                    now_ms
                ),
                case["valid"].as_bool().expect("valid"),
                "{case}"
            );
        }
    }

    #[test]
    fn readiness_proofs_match_typescript() {
        let vectors = vectors();
        for case in vectors["proofs"].as_array().expect("proofs") {
            assert_eq!(
                desktop_readiness_proof(str_of(case, "secret"), str_of(case, "challenge")),
                str_of(case, "proof"),
                "{case}"
            );
        }
        for case in vectors["proofChecks"].as_array().expect("proofChecks") {
            assert_eq!(
                is_valid_desktop_readiness_proof(
                    str_of(case, "secret"),
                    str_of(case, "challenge"),
                    str_of(case, "presented"),
                ),
                case["valid"].as_bool().expect("valid"),
                "{case}"
            );
        }
    }

    #[test]
    #[should_panic(expected = "an HMAC key cannot be empty")]
    fn empty_secret_is_rejected_like_typescript() {
        current_desktop_bootstrap_token("", 0);
    }

    #[test]
    fn random_hex_is_fresh_lowercase_hex() {
        let a = random_hex(32);
        assert_eq!(a.len(), 64);
        assert!(
            a.bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        );
        assert_ne!(a, random_hex(32));
    }
}
