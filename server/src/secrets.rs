//! Random tokens, one-time codes and secret hashing. Only SHA-256 hashes of tokens and codes are ever stored.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

/// The operating system could not provide secure random numbers.
#[derive(Debug, Clone, Copy, thiserror::Error)]
#[error("secure random numbers are unavailable on this system")]
pub struct RandomUnavailable;

/// Unambiguous characters for one-time codes: no 0/O, 1/I.
pub const CODE_ALPHABET: &[u8; 32] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
pub const CODE_LENGTH: usize = 8;

pub fn random_bytes<const N: usize>() -> Result<[u8; N], RandomUnavailable> {
    let mut bytes = [0u8; N];
    getrandom::fill(&mut bytes).map_err(|_| RandomUnavailable)?;
    Ok(bytes)
}

/// Like Python's `secrets.token_urlsafe(32)`: 32 random bytes as unpadded base64url (43 characters).
pub fn token_urlsafe32() -> Result<String, RandomUnavailable> {
    Ok(URL_SAFE_NO_PAD.encode(random_bytes::<32>()?))
}

/// Like Python's `secrets.token_urlsafe(24)`: 24 random bytes as unpadded base64url (32 characters).
pub fn token_urlsafe24() -> Result<String, RandomUnavailable> {
    Ok(URL_SAFE_NO_PAD.encode(random_bytes::<24>()?))
}

/// Like Python's `secrets.token_hex(32)`: 64 lowercase hex characters.
pub fn token_hex32() -> Result<String, RandomUnavailable> {
    Ok(hex::encode(random_bytes::<32>()?))
}

/// A random (version 4) UUID in its canonical lowercase form.
pub fn uuid4() -> Result<String, RandomUnavailable> {
    Ok(uuid::Builder::from_random_bytes(random_bytes::<16>()?)
        .into_uuid()
        .hyphenated()
        .to_string())
}

/// An eight-character one-time code. 256 is a multiple of the alphabet's 32 characters, so every character is
/// equally likely.
pub fn one_time_code() -> Result<String, RandomUnavailable> {
    let bytes = random_bytes::<CODE_LENGTH>()?;
    Ok(bytes
        .iter()
        .map(|byte| char::from(CODE_ALPHABET[usize::from(byte % 32)]))
        .collect())
}

/// Codes are typed as `k7qm-2xrd` or `K7QM 2XRD`; compare them without case, spaces or dashes.
pub fn normalize_code(code: &str) -> String {
    code.to_uppercase()
        .chars()
        .filter(|character| !matches!(character, ' ' | '-'))
        .collect()
}

pub fn hash_secret(value: &str) -> String {
    hex::encode(Sha256::digest(value.as_bytes()))
}

pub fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    left.ct_eq(right).into()
}

/// `XXXX-XXXX`, as the CLI and the desktop app show codes.
pub fn format_code(code: &str) -> String {
    let split = code.char_indices().nth(4).map_or(code.len(), |(index, _)| index);
    format!("{}-{}", &code[..split], &code[split..])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_have_python_compatible_shapes() -> Result<(), RandomUnavailable> {
        assert_eq!(token_urlsafe32()?.len(), 43);
        assert_eq!(token_urlsafe24()?.len(), 32);
        assert_eq!(token_hex32()?.len(), 64);
        let id = uuid4()?;
        assert_eq!(id.len(), 36);
        assert_eq!(id.as_bytes()[14], b'4');
        let code = one_time_code()?;
        assert_eq!(code.len(), CODE_LENGTH);
        assert!(code.bytes().all(|byte| CODE_ALPHABET.contains(&byte)));
        Ok(())
    }

    #[test]
    fn codes_are_normalized_and_formatted() {
        assert_eq!(normalize_code("k7qm-2xrd"), "K7QM2XRD");
        assert_eq!(normalize_code(" K7QM 2XRD "), "K7QM2XRD");
        assert_eq!(format_code("K7QM2XRD"), "K7QM-2XRD");
        assert_eq!(
            hash_secret("abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert!(constant_time_eq(b"same", b"same"));
        assert!(!constant_time_eq(b"same", b"diff"));
        assert!(!constant_time_eq(b"short", b"longer"));
    }
}
