use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::version::SignedVersion;
use crate::model::crypto::AESEncrypted;
use crate::model::errors::{LbErrKind, LbResult};

pub type EncryptedDiff = AESEncrypted<Vec<DiffOp>>;

const BLOCK: usize = 4096;
const GAP: usize = 64 * 1024;

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Diff {
    pub doc_id: Uuid,
    pub seq: u64,
    pub version: SignedVersion,
    pub ops: EncryptedDiff,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub enum DiffOp {
    Delete {
        at: usize,
        len: usize,
    },
    Insert {
        at: usize,
        #[serde(with = "serde_bytes")]
        bytes: Vec<u8>,
    },
    Replace {
        at: usize,
        len: usize,
        #[serde(with = "serde_bytes")]
        bytes: Vec<u8>,
    },
}

impl DiffOp {
    pub fn diff(old: &[u8], new: &[u8]) -> Vec<Self> {
        let prefix = shared_prefix(old, new);
        let suffix = shared_suffix(&old[prefix..], &new[prefix..]);
        let old = &old[prefix..old.len() - suffix];
        let new = &new[prefix..new.len() - suffix];
        let mut at = 0;
        let mut ops = vec![];
        for op in similar::capture_diff_slices(similar::Algorithm::Myers, old, new) {
            let (len, added) = (op.old_range().len(), op.new_range().len());
            let bytes = || new[at..at + added].to_vec();
            match op.tag() {
                similar::DiffTag::Equal => {}
                similar::DiffTag::Delete => ops.push(Self::Delete { at: prefix + at, len }),
                similar::DiffTag::Insert => {
                    ops.push(Self::Insert { at: prefix + at, bytes: bytes() })
                }
                similar::DiffTag::Replace => {
                    ops.push(Self::Replace { at: prefix + at, len, bytes: bytes() })
                }
            }
            at += added;
        }
        ops
    }
}

fn shared_prefix(a: &[u8], b: &[u8]) -> usize {
    let blocks = a
        .chunks_exact(BLOCK)
        .zip(b.chunks_exact(BLOCK))
        .take_while(|(x, y)| x == y)
        .count()
        * BLOCK;
    blocks
        + a[blocks..]
            .iter()
            .zip(&b[blocks..])
            .take_while(|(x, y)| x == y)
            .count()
}

fn shared_suffix(a: &[u8], b: &[u8]) -> usize {
    let blocks = a
        .rchunks_exact(BLOCK)
        .zip(b.rchunks_exact(BLOCK))
        .take_while(|(x, y)| x == y)
        .count()
        * BLOCK;
    blocks
        + a[..a.len() - blocks]
            .iter()
            .rev()
            .zip(b[..b.len() - blocks].iter().rev())
            .take_while(|(x, y)| x == y)
            .count()
}

pub struct Gap {
    buf: Vec<u8>,
    start: usize,
    end: usize,
}

impl Gap {
    pub fn new(mut buf: Vec<u8>) -> Self {
        let start = buf.len();
        buf.resize(start + GAP, 0);
        Self { start, end: buf.len(), buf }
    }

    pub fn apply(&mut self, ops: &[DiffOp]) -> LbResult<()> {
        for op in ops {
            match op {
                DiffOp::Delete { at, len } => self.splice(*at, *len, &[])?,
                DiffOp::Insert { at, bytes } => self.splice(*at, 0, bytes)?,
                DiffOp::Replace { at, len, bytes } => self.splice(*at, *len, bytes)?,
            }
        }
        Ok(())
    }

    pub fn finish(mut self) -> Vec<u8> {
        let len = self.len();
        self.buf.copy_within(self.end.., self.start);
        self.buf.truncate(len);
        self.buf
    }

    fn len(&self) -> usize {
        self.buf.len() - (self.end - self.start)
    }

    fn splice(&mut self, at: usize, remove: usize, insert: &[u8]) -> LbResult<()> {
        if at.checked_add(remove).is_none_or(|end| end > self.len()) {
            return Err(LbErrKind::Unexpected("diff reaches past the document".into()).into());
        }
        let gap = self.end - self.start;
        if at < self.start {
            self.buf.copy_within(at..self.start, at + gap);
        } else {
            self.buf.copy_within(self.end..at + gap, self.start);
        }
        self.start = at;
        self.end = at + gap + remove;
        if self.end - self.start < insert.len() {
            let grow = insert.len() + GAP;
            let tail = self.end..self.buf.len();
            self.buf.resize(self.buf.len() + grow, 0);
            self.buf.copy_within(tail, self.end + grow);
            self.end += grow;
        }
        self.buf[self.start..self.start + insert.len()].copy_from_slice(insert);
        self.start += insert.len();
        Ok(())
    }
}
