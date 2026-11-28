use serde::{Deserialize, Serialize};

use crate::model::crypto::ECSigned;
use crate::model::file_metadata::DocumentHmac;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Version {
    pub base: Option<DocumentHmac>,
    pub hmac: DocumentHmac,
}

pub type SignedVersion = ECSigned<Version>;
