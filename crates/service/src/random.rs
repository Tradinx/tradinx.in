//! New secrets, and the hashes by which the database knows them.

use base64::prelude::{Engine, BASE64_URL_SAFE_NO_PAD};
use sha2::{Digest, Sha256};
use tradinx_core::Secret;

const SECRET_BYTES: usize = 32;
const SECRET_CHARACTERS: usize = 43;

/// 32 random bytes from the operating system, as 43 characters.
pub fn new_secret() -> Secret {
    let mut bytes = [0; SECRET_BYTES];
    // Without random values nothing here is safe, so it is better to stop.
    getrandom::fill(&mut bytes).expect("the operating system gives random values");
    Secret::new(BASE64_URL_SAFE_NO_PAD.encode(bytes))
}

/// Whether it can be one of `new_secret`. Nothing else is looked for.
pub fn is_secret(text: &str) -> bool {
    text.len() == SECRET_CHARACTERS
}

/// The base64url of the SHA-256. Enough for a secret of 32 random bytes, which
/// nobody can guess from its hash.
pub fn hash(secret: &str) -> String {
    BASE64_URL_SAFE_NO_PAD.encode(Sha256::digest(secret))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_secret_is_long_and_never_the_same() {
        let secrets = [new_secret(), new_secret()];

        assert!(secrets.iter().all(|secret| is_secret(secret.expose())));
        assert_ne!(secrets[0], secrets[1]);
    }

    /// The pair from RFC 7636, appendix B.
    #[test]
    fn the_hash_is_the_challenge_of_a_verifier() {
        assert_eq!(
            hash("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }
}
