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

#[cfg(test)]
mod tests {
    use super::*;

    fn random(seed: &mut u64, below: usize) -> usize {
        *seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (*seed >> 33) as usize % below
    }

    #[test]
    fn replayed_diffs_rebuild_the_document() {
        let mut seed = 7;
        let mut doc: Vec<u8> = (0..2_000)
            .map(|_| b"abc \n"[random(&mut seed, 5)])
            .collect();
        let mut replayed = Gap::new(doc.clone());
        for round in 0..200 {
            let mut next = doc.clone();
            let big = round == 195;
            for _ in 0..if big { 1 } else { random(&mut seed, 3) + 1 } {
                let at = random(&mut seed, next.len() + 1);
                let remove = if big { 0 } else { random(&mut seed, 40).min(next.len() - at) };
                let insert = if big { 100_000 } else { random(&mut seed, 40) };
                let bytes: Vec<u8> = (0..insert)
                    .map(|_| b"abc \n"[random(&mut seed, 5)])
                    .collect();
                next.splice(at..at + remove, bytes);
            }
            let ops = DiffOp::diff(&doc, &next);
            let mut single = Gap::new(doc);
            single.apply(&ops).unwrap();
            assert_eq!(single.finish(), next);
            replayed.apply(&ops).unwrap();
            doc = next;
        }
        assert_eq!(replayed.finish(), doc);
    }

    #[test]
    fn a_diff_past_the_end_is_an_error() {
        let mut gap = Gap::new(vec![1, 2, 3]);
        assert!(gap.apply(&[DiffOp::Delete { at: 2, len: 5 }]).is_err());
        assert!(
            gap.apply(&[DiffOp::Insert { at: 4, bytes: vec![9] }])
                .is_err()
        );
        assert!(
            gap.apply(&[DiffOp::Delete { at: usize::MAX, len: 2 }])
                .is_err()
        );
    }
}
