use crate::model::clock::{TimeGetter, timestamp};
use crate::model::crypto::*;
use crate::model::secret_filename::HmacSha256;
use hmac::{KeyInit, Mac};
use k256::ecdsa::signature::hazmat::{PrehashSigner, PrehashVerifier};
use k256::ecdsa::{Error, Signature, SigningKey, VerifyingKey};
use k256::elliptic_curve::sec1::ToSec1Point;
use rand::RngCore;
use rand::rngs::OsRng;
use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use sha2::{Digest, Sha256};
use std::convert::TryInto;

use super::errors::{LbErrKind, LbResult, SignError, Unexpected};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PublicKey(VerifyingKey);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecretKey(SigningKey);

impl PublicKey {
    pub fn from_secret_key(sk: &SecretKey) -> Self {
        Self(*sk.0.verifying_key())
    }

    pub fn parse_slice(p: &[u8]) -> Result<Self, Error> {
        VerifyingKey::from_sec1_bytes(p).map(Self)
    }

    pub fn serialize(&self) -> [u8; 65] {
        self.0.to_sec1_point(false).as_bytes().try_into().unwrap()
    }

    pub fn serialize_compressed(&self) -> [u8; 33] {
        self.0.to_sec1_point(true).as_bytes().try_into().unwrap()
    }
}

impl Serialize for PublicKey {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if serializer.is_human_readable() {
            serializer.serialize_str(&base64::encode(self.serialize()))
        } else {
            serializer.serialize_bytes(&self.serialize())
        }
    }
}

impl<'de> Deserialize<'de> for PublicKey {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let bytes = if deserializer.is_human_readable() {
            base64::decode(String::deserialize(deserializer)?).map_err(de::Error::custom)?
        } else {
            serde_bytes::ByteBuf::deserialize(deserializer)?.into_vec()
        };
        Self::parse_slice(&bytes).map_err(de::Error::custom)
    }
}

impl SecretKey {
    pub fn parse_slice(p: &[u8]) -> Result<Self, Error> {
        let bytes = p.try_into().map_err(|_| Error::new())?;
        SigningKey::from_bytes(&bytes).map(Self)
    }

    pub fn random<R: RngCore>(rng: &mut R) -> Self {
        loop {
            let mut bytes = [0; 32];
            rng.fill_bytes(&mut bytes);
            if let Ok(key) = Self::parse_slice(&bytes) {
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

    verify_signature(signed)
}

pub fn verify_signature<T: Serialize>(signed: &ECSigned<T>) -> LbResult<()> {
    // todo: evaluate potential waste here: didn't we just have this in it's
    // serialized form?
    let serialized = bincode::serialize(&signed.timestamped_value)?;

    let digest = Sha256::digest(&serialized).to_vec();

    let signature = Signature::from_slice(&signed.signature)
        .map_err(|_| LbErrKind::Sign(SignError::SignatureParseError))?
        .normalize_s();

    if signed
        .public_key
        .0
        .verify_prehash(&digest, &signature)
        .is_ok()
    {
        Ok(())
    } else {
        Err(LbErrKind::Sign(SignError::SignatureInvalid))?
    }
}

pub fn get_aes_key(sk: &SecretKey, pk: &PublicKey) -> LbResult<AESKey> {
    let point = (*pk.0.as_affine() * **sk.0.as_nonzero_scalar()).to_affine();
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
        let key2 = SecretKey::parse_slice(&key1.serialize()).unwrap();

        assert_eq!(key1, key2);

        assert_eq!(PublicKey::from_secret_key(&key1), PublicKey::from_secret_key(&key2));
    }

    #[test]
    fn known_answers() {
        let key = |key: &str| SecretKey::parse_slice(&base64::decode(key).unwrap()).unwrap();
        let sk = key("nvo7SItwXYmoxxzmOCUrNJiw85V8CwJ+SXb8cOHPIlo=");
        let pk = PublicKey::from_secret_key(&sk);
        let other =
            PublicKey::from_secret_key(&key("EyJVBCRTNHoxa98sHxACoGRnwQBDD7iFIW9bj4no8Co="));
        let json = "\"BOk8KMUiOqG1X6w+1HnR7insl1L8HBL8bT0bPWtyuROMQlQ6uQE6/osm0QOrsKrvj1sV6OvxReNbILuDe626aLY=\"";
        let bytes = bincode::serialize(&pk).unwrap();

        assert_eq!(serde_json::to_string(&pk).unwrap(), json);
        assert_eq!(serde_json::from_str::<PublicKey>(json).unwrap(), pk);
        assert_eq!(bytes, [&65u64.to_le_bytes()[..], &pk.serialize()].concat());
        assert_eq!(bincode::deserialize::<PublicKey>(&bytes).unwrap(), pk);
        assert_eq!(
            base64::encode(sign(&sk, &pk, "Test", EARLY_CLOCK).unwrap().signature),
            "Sc/+ZkFrsUc+TTbULppO7DikOBpi5MBbpseYAGAjGQs6Nm514BjHtjcyU2fYm4+jF26haTHaxQH0Rvs6bLSTWA=="
        );
        assert_eq!(
            base64::encode(get_aes_key(&sk, &other).unwrap()),
            "gIAb3Ci/rw7SJ3QBvHzsqOxvssicWdTfMzLITw7ey88="
        );
        assert_eq!(
            base64::encode(derive_key(&sk, 7).unwrap().serialize()),
            "MeeYAY1CqDaqX5y0YpEF/tTmda+EbdSvPubk/QyI22c="
        );
    }
}
