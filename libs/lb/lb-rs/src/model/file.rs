use super::account::Username;
use super::file_metadata::FileType;
pub use super::meta::FileColor;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;
use uuid::Uuid;

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq, Hash, Clone, Copy)]
#[repr(C)]
pub enum ShareMode {
    Write,
    Read,
}

impl FromStr for ShareMode {
    type Err = ();

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "Write" => Ok(ShareMode::Write),
            "Read" => Ok(ShareMode::Read),
            _ => Err(()),
        }
    }
}

impl fmt::Display for ShareMode {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{self:?}")
    }
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq, Hash, Clone)]
pub struct Share {
    pub mode: ShareMode,
    pub shared_by: Username,
    pub shared_with: Username,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, Hash)]
pub struct File {
    pub id: Uuid,
    pub parent: Uuid,
    pub name: String,
    pub file_type: FileType,
    pub last_modified: u64,
    pub last_modified_by: Username,
    pub owner: Username,
    pub shares: Vec<Share>,
    pub size_bytes: u64,
    #[serde(default)]
    pub color: Option<FileColor>,
    #[serde(default)]
    pub is_archived: bool,
}

impl File {
    pub fn is_document(&self) -> bool {
        self.file_type == FileType::Document
    }

    pub fn is_folder(&self) -> bool {
        self.file_type == FileType::Folder
    }

    pub fn is_root(&self) -> bool {
        self.id == self.parent
    }
}

/// The file an id link names: `lb://<uuid>`, or the external URL
/// `http(s)://<host>/open/<uuid>`. A query or `#fragment` rides along.
pub fn link_id(url: &str) -> Option<Uuid> {
    let url = url.split(['#', '?']).next()?;
    let id = match strip_prefix_ci(url, "lb://") {
        Some(id) => id,
        None => {
            let rest =
                strip_prefix_ci(url, "https://").or_else(|| strip_prefix_ci(url, "http://"))?;
            rest.split_once('/')?.1.strip_prefix("open/")?
        }
    };
    Uuid::parse_str(id.trim_end_matches('/')).ok()
}

fn strip_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    let head = s.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix)
        .then(|| &s[prefix.len()..])
}
