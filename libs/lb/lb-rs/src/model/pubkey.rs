use crate::model::clock::{TimeGetter, timestamp};
use crate::model::crypto::*;
use crate::model::secret_filename::HmacSha256;
use base64_022::Engine;
use base64_022::prelude::BASE64_STANDARD;
use hmac::{KeyInit, Mac};
use k256::ecdsa::signature::hazmat::{PrehashSigner, PrehashVerifier};
use k256::ecdsa::{Signature, SigningKey, VerifyingKey};
use k256::elliptic_curve::PrimeField;
use k256::elliptic_curve::sec1::ToSec1Point;
use rand::RngCore;
use rand::rngs::OsRng;
use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use sha2::{Digest, Sha256};
use std::fmt;

use super::errors::{LbErrKind, LbResult, SignError, Unexpected};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PublicKey(k256::PublicKey);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecretKey(SigningKey);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyError {
    InvalidSignature,
    InvalidPublicKey,
    InvalidSecretKey,
    InvalidInputLength,
}

impl fmt::Display for KeyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            KeyError::InvalidSignature => write!(f, "Invalid signature"),
            KeyError::InvalidPublicKey => write!(f, "Invalid public key"),
            KeyError::InvalidSecretKey => write!(f, "Invalid secret key"),
            KeyError::InvalidInputLength => write!(f, "Invalid input length"),
        }
    }
}

impl std::error::Error for KeyError {}

impl PublicKey {
    pub fn from_secret_key(sk: &SecretKey) -> Self {
        Self(sk.0.verifying_key().into())
    }

    pub fn parse_slice(p: &[u8]) -> Result<Self, KeyError> {
        let mut full = [4; 65];
        match p.len() {
            65 => full.copy_from_slice(p),
            64 => full[1..].copy_from_slice(p),
            33 => {
                let mut compressed = [0; 33];
                compressed.copy_from_slice(p);
                return Self::parse_compressed(&compressed);
            }
            _ => return Err(KeyError::InvalidInputLength),
        }
        Self::parse(&full)
    }

    pub fn parse(p: &[u8; 65]) -> Result<Self, KeyError> {
        let mut p = *p;
        match p[0] {
            4 => {}
            6 | 7 if p[0] & 1 == p[64] & 1 => p[0] = 4,
            _ => return Err(KeyError::InvalidPublicKey),
        }
        k256::PublicKey::from_sec1_bytes(&p)
            .map(Self)
            .map_err(|_| KeyError::InvalidPublicKey)
    }

    pub fn parse_compressed(p: &[u8; 33]) -> Result<Self, KeyError> {
        if p[0] != 2 && p[0] != 3 {
            return Err(KeyError::InvalidPublicKey);
        }
        k256::PublicKey::from_sec1_bytes(p)
            .map(Self)
            .map_err(|_| KeyError::InvalidPublicKey)
    }

    pub fn serialize(&self) -> [u8; 65] {
        let mut bytes = [0; 65];
        bytes.copy_from_slice(self.0.to_sec1_point(false).as_bytes());
        bytes
    }

    pub fn serialize_compressed(&self) -> [u8; 33] {
        let mut bytes = [0; 33];
        bytes.copy_from_slice(self.0.to_sec1_point(true).as_bytes());
        bytes
    }
}

impl Serialize for PublicKey {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if serializer.is_human_readable() {
            serializer.serialize_str(&BASE64_STANDARD.encode(self.serialize()))
        } else {
            serializer.serialize_bytes(&self.serialize())
        }
    }
}

struct PublicKeyStrVisitor;

impl de::Visitor<'_> for PublicKeyStrVisitor {
    type Value = PublicKey;

    fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
        formatter
            .write_str("a bytestring of either 33 (compressed), 64 (raw), or 65 bytes in length")
    }

    fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
        let value = BASE64_STANDARD.decode(value).map_err(E::custom)?;
        if !matches!(value.len(), 33 | 64 | 65) {
            return Err(E::custom(KeyError::InvalidInputLength));
        }
        PublicKey::parse_slice(&value).map_err(|_| E::custom(KeyError::InvalidPublicKey))
    }
}

struct PublicKeyBytesVisitor;

impl de::Visitor<'_> for PublicKeyBytesVisitor {
    type Value = PublicKey;

    fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
        formatter.write_str(
            "a byte slice that is either 33 (compressed), 64 (raw), or 65 bytes in length",
        )
    }

    fn visit_bytes<E: de::Error>(self, value: &[u8]) -> Result<Self::Value, E> {
        PublicKey::parse_slice(value).map_err(|_| E::custom(KeyError::InvalidPublicKey))
    }
}

impl<'de> Deserialize<'de> for PublicKey {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        if deserializer.is_human_readable() {
            deserializer.deserialize_str(PublicKeyStrVisitor)
        } else {
            deserializer.deserialize_bytes(PublicKeyBytesVisitor)
        }
    }
}

impl SecretKey {
    pub fn parse(p: &[u8; 32]) -> Result<Self, KeyError> {
        SigningKey::from_bytes(&(*p).into())
            .map(Self)
            .map_err(|_| KeyError::InvalidSecretKey)
    }

    pub fn parse_slice(p: &[u8]) -> Result<Self, KeyError> {
        let bytes: &[u8; 32] = p.try_into().map_err(|_| KeyError::InvalidInputLength)?;
        Self::parse(bytes)
    }

    pub fn random<R: RngCore>(rng: &mut R) -> Self {
        loop {
            let mut bytes = [0; 32];
            rng.fill_bytes(&mut bytes);
            if let Ok(key) = Self::parse(&bytes) {
                return key;
            }
        }
    }

    pub fn serialize(&self) -> [u8; 32] {
        self.0.to_bytes().into()
    }
}

pub fn generate_key() -> SecretKey {
    SecretKey::random(&mut OsRng)
}

pub fn derive_key(parent: &SecretKey, counter: u32) -> LbResult<SecretKey> {
    let mut attempt: u32 = 0;
    loop {
        let mut mac = HmacSha256::new_from_slice(&parent.serialize()).map_unexpected()?;
        mac.update(b"lockbook sub-account");
        mac.update(&counter.to_be_bytes());
        mac.update(&attempt.to_be_bytes());
        if let Ok(key) = SecretKey::parse_slice(&mac.finalize().into_bytes()) {
            return Ok(key);
        }
        attempt += 1;
    }
}

pub fn sign<T: Serialize>(
    sk: &SecretKey, pk: &PublicKey, to_sign: T, time_getter: TimeGetter,
) -> LbResult<ECSigned<T>> {
    let timestamped = timestamp(to_sign, time_getter);
    let serialized = bincode::serialize(&timestamped).map_unexpected()?;
    let digest = Sha256::digest(&serialized);
    let signature: Signature = sk.0.sign_prehash(&digest).map_unexpected()?;
    Ok(ECSigned {
        timestamped_value: timestamped,
        signature: signature.to_bytes().to_vec(),
        public_key: *pk,
    })
}

pub fn verify<T: Serialize>(
    pk: &PublicKey, signed: &ECSigned<T>, max_delay_ms: u64, max_skew_ms: u64, current_time: i64,
) -> LbResult<()> {
    if &signed.public_key != pk {
        Err(LbErrKind::Sign(SignError::WrongPublicKey))?;
    }

    let auth_time = signed.timestamped_value.timestamp;
    let max_skew_ms = max_skew_ms as i64;
    let max_delay_ms = max_delay_ms as i64;

    if current_time < auth_time - max_skew_ms {
        Err(LbErrKind::Sign(SignError::SignatureInTheFuture(
            (current_time - (auth_time - max_delay_ms)) as u64,
        )))?;
    }

    if current_time > auth_time + max_delay_ms {
        Err(LbErrKind::Sign(SignError::SignatureExpired(
            (auth_time + max_delay_ms - current_time) as u64,
        )))?;
    }

    // todo: evaluate potential waste here: didn't we just have this in it's
    // serialized form?
    let serialized = bincode::serialize(&signed.timestamped_value)?;

    let digest = Sha256::digest(&serialized);

    if signed.signature.len() != 64 {
        Err(LbErrKind::Sign(SignError::SignatureParseError(KeyError::InvalidInputLength)))?;
    }
    for scalar in signed.signature.chunks(32) {
        let in_range = k256::FieldBytes::try_from(scalar)
            .is_ok_and(|scalar| k256::Scalar::from_repr(scalar).is_some().into());
        if !in_range {
            Err(LbErrKind::Sign(SignError::SignatureParseError(KeyError::InvalidSignature)))?;
        }
    }

    let valid = Signature::from_slice(&signed.signature).is_ok_and(|signature| {
        VerifyingKey::from(&signed.public_key.0)
            .verify_prehash(&digest, &signature.normalize_s())
            .is_ok()
    });

    if valid { Ok(()) } else { Err(LbErrKind::Sign(SignError::SignatureInvalid))? }
}

pub fn get_aes_key(sk: &SecretKey, pk: &PublicKey) -> LbResult<AESKey> {
    let point = (pk.0.to_projective() * **sk.0.as_nonzero_scalar()).to_affine();
    Ok(Sha256::digest(point.to_sec1_point(true).as_bytes()).into())
}

#[cfg(test)]
mod unit_tests {
    use crate::model::clock::Timestamp;
    use crate::model::pubkey::*;

    static EARLY_CLOCK: fn() -> Timestamp = || Timestamp(500);

    #[test]
    fn ec_test_sign_verify() {
        let sk = generate_key();
        let pk = PublicKey::from_secret_key(&sk);
        let value = sign(&sk, &pk, "Test", EARLY_CLOCK).unwrap();
        verify(&pk, &value, 20, 20, 520).unwrap();
    }

    #[test]
    fn ec_test_sign_verify_late() {
        let sk = generate_key();
        let pk = PublicKey::from_secret_key(&sk);
        let value = sign(&sk, &pk, "Test", EARLY_CLOCK).unwrap();
        verify(&pk, &value, 10, 10, 520).unwrap_err();
    }

    #[test]
    fn ec_test_shared_secret_one_party() {
        // Just sanity checks

        let key = generate_key();
        let shared_secret1 = get_aes_key(&key, &PublicKey::from_secret_key(&key)).unwrap();

        let shared_secret2 = get_aes_key(&key, &PublicKey::from_secret_key(&key)).unwrap();

        assert_eq!(shared_secret1, shared_secret2);
    }

    #[test]
    fn ec_test_shared_secret_two_parties() {
        // Just sanity checks

        let key1 = generate_key();
        let key2 = generate_key();

        let shared_secret1 = get_aes_key(&key1, &PublicKey::from_secret_key(&key2)).unwrap();

        let shared_secret2 = get_aes_key(&key2, &PublicKey::from_secret_key(&key1)).unwrap();

        assert_eq!(shared_secret1, shared_secret2);
    }

    #[test]
    fn same_sk_same_pk_sanity_check() {
        let key1 = generate_key();
        let key2 = SecretKey::parse(&key1.serialize()).unwrap();

        assert_eq!(key1, key2);

        assert_eq!(PublicKey::from_secret_key(&key1), PublicKey::from_secret_key(&key2));
    }

    const KEY_1: &str = "nvo7SItwXYmoxxzmOCUrNJiw85V8CwJ+SXb8cOHPIlo=";
    const KEY_2: &str = "EyJVBCRTNHoxa98sHxACoGRnwQBDD7iFIW9bj4no8Co=";
    const PUBLIC_KEY_1: &str =
        "BOk8KMUiOqG1X6w+1HnR7insl1L8HBL8bT0bPWtyuROMQlQ6uQE6/osm0QOrsKrvj1sV6OvxReNbILuDe626aLY=";
    const SIGNATURE: &str =
        "Sc/+ZkFrsUc+TTbULppO7DikOBpi5MBbpseYAGAjGQs6Nm514BjHtjcyU2fYm4+jF26haTHaxQH0Rvs6bLSTWA==";
    const HIGH_S: &str =
        "Sc/+ZkFrsUc+TTbULppO7DikOBpi5MBbpseYAGAjGQvFyZGKH+c4ScjNrJgnZHBbo0A7fX1t2znLi2NSY4Gt6Q==";
    const ZERO_S: &str =
        "Sc/+ZkFrsUc+TTbULppO7DikOBpi5MBbpseYAGAjGQsAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA==";
    const ORDER_S: &str =
        "Sc/+ZkFrsUc+TTbULppO7DikOBpi5MBbpseYAGAjGQv////////////////////+uq7c5q9IoDu/0l6M0DZBQQ==";

    fn key(encoded: &str) -> SecretKey {
        SecretKey::parse_slice(&base64::decode(encoded).unwrap()).unwrap()
    }

    fn verify_signature(signature: &str) -> LbResult<()> {
        let sk = key(KEY_1);
        let pk = PublicKey::from_secret_key(&sk);
        let mut signed = sign(&sk, &pk, "Test", EARLY_CLOCK).unwrap();
        signed.signature = base64::decode(signature).unwrap();
        verify(&pk, &signed, 20, 20, 520)
    }

    #[test]
    fn public_key_known_answer() {
        let pk = PublicKey::from_secret_key(&key(KEY_1));
        let json = format!("\"{PUBLIC_KEY_1}\"");
        let bytes = bincode::serialize(&pk).unwrap();

        assert_eq!(base64::encode(pk.serialize()), PUBLIC_KEY_1);
        assert_eq!(
            base64::encode(pk.serialize_compressed()),
            "Auk8KMUiOqG1X6w+1HnR7insl1L8HBL8bT0bPWtyuROM"
        );
        assert_eq!(serde_json::to_string(&pk).unwrap(), json);
        assert_eq!(bytes, [&65u64.to_le_bytes()[..], &pk.serialize()].concat());
        assert_eq!(serde_json::from_str::<PublicKey>(&json).unwrap(), pk);
        assert_eq!(bincode::deserialize::<PublicKey>(&bytes).unwrap(), pk);
        assert!(serde_json::from_str::<PublicKey>(&json.replace('=', "")).is_err());
    }

    #[test]
    fn public_key_parses_compressed_raw_and_hybrid() {
        let pk = PublicKey::from_secret_key(&key(KEY_1));
        let full = pk.serialize();
        let mut hybrid = full;
        hybrid[0] = 6 | (full[64] & 1);
        let mut compact = pk.serialize_compressed();
        compact[0] = 5;

        assert_eq!(PublicKey::parse_slice(&pk.serialize_compressed()), Ok(pk));
        assert_eq!(PublicKey::parse_slice(&full[1..]), Ok(pk));
        assert_eq!(PublicKey::parse_slice(&hybrid), Ok(pk));
        hybrid[0] ^= 1;
        assert_eq!(PublicKey::parse_slice(&hybrid), Err(KeyError::InvalidPublicKey));
        assert_eq!(PublicKey::parse_slice(&compact), Err(KeyError::InvalidPublicKey));
        assert_eq!(PublicKey::parse_slice(&full[2..]), Err(KeyError::InvalidInputLength));
    }

    #[test]
    fn secret_key_rejects_what_it_used_to() {
        let order = base64::decode("/////////////////////rqu3OavSKA7v9JejNA2QUE=").unwrap();

        assert_eq!(SecretKey::parse_slice(&[0; 32]), Err(KeyError::InvalidSecretKey));
        assert_eq!(SecretKey::parse_slice(&order), Err(KeyError::InvalidSecretKey));
        assert_eq!(SecretKey::parse_slice(&[1; 31]), Err(KeyError::InvalidInputLength));
    }

    #[test]
    fn seeded_secret_key_known_answer() {
        use rand::SeedableRng;
        use rand::rngs::StdRng;

        let key = SecretKey::random(&mut StdRng::seed_from_u64(0));

        assert_eq!(base64::encode(key.serialize()), "f28szbI/Krt7aSeOlHwBxhYKMc8CwZ0G0Pblqx12i5U=");
    }

    #[test]
    fn signature_known_answer() {
        let sk = key(KEY_1);
        let pk = PublicKey::from_secret_key(&sk);
        let signed = sign(&sk, &pk, "Test", EARLY_CLOCK).unwrap();

        assert_eq!(base64::encode(&signed.signature), SIGNATURE);
        verify_signature(SIGNATURE).unwrap();
    }

    #[test]
    fn signature_edge_cases_verify_as_before() {
        let kind = |signature| verify_signature(signature).unwrap_err().kind;

        verify_signature(HIGH_S).unwrap();
        assert_eq!(kind(ZERO_S), LbErrKind::Sign(SignError::SignatureInvalid));
        assert_eq!(
            kind(ORDER_S),
            LbErrKind::Sign(SignError::SignatureParseError(KeyError::InvalidSignature))
        );
        assert_eq!(
            kind(&SIGNATURE[..84]),
            LbErrKind::Sign(SignError::SignatureParseError(KeyError::InvalidInputLength))
        );
    }

    #[test]
    fn shared_key_known_answer() {
        let (key1, key2) = (key(KEY_1), key(KEY_2));
        let shared = "gIAb3Ci/rw7SJ3QBvHzsqOxvssicWdTfMzLITw7ey88=";

        let shared1 = get_aes_key(&key1, &PublicKey::from_secret_key(&key2)).unwrap();
        let shared2 = get_aes_key(&key2, &PublicKey::from_secret_key(&key1)).unwrap();

        assert_eq!(base64::encode(shared1), shared);
        assert_eq!(base64::encode(shared2), shared);
    }

    #[test]
    fn derived_key_known_answer() {
        let derived = derive_key(&key(KEY_1), 7).unwrap();

        assert_eq!(
            base64::encode(derived.serialize()),
            "MeeYAY1CqDaqX5y0YpEF/tTmda+EbdSvPubk/QyI22c="
        );
    }
}
