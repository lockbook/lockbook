use serde::{Deserialize, Serialize};
use similar::{Algorithm, DiffTag, capture_diff_slices};

use crate::model::text::buffer::ByteReplace;

const BLOCK: usize = 4096;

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
    /// Quickly determine what portions of the document haven't changed, diff the rest
    pub fn diff(old: &[u8], new: &[u8]) -> Vec<Self> {
        let prefix = shared_prefix(old, new);
        let suffix = shared_suffix(&old[prefix..], &new[prefix..]);
        let (old, new) = (&old[prefix..old.len() - suffix], &new[prefix..new.len() - suffix]);
        let mut start = 0;
        let mut ops = vec![];
        for op in capture_diff_slices(Algorithm::Myers, old, new) {
            let (at, len, added) = (prefix + start, op.old_range().len(), op.new_range().len());
            let bytes = || new[start..start + added].to_vec();
            match op.tag() {
                DiffTag::Equal => {}
                DiffTag::Delete => ops.push(Self::Delete { at, len }),
                DiffTag::Insert => ops.push(Self::Insert { at, bytes: bytes() }),
                DiffTag::Replace => ops.push(Self::Replace { at, len, bytes: bytes() }),
            }
            start += added;
        }
        ops
    }

    pub fn parts(&self) -> (usize, usize, &[u8]) {
        match self {
            Self::Delete { at, len } => (*at, *len, &[]),
            Self::Insert { at, bytes } => (*at, 0, bytes),
            Self::Replace { at, len, bytes } => (*at, *len, bytes),
        }
    }
}

impl From<ByteReplace> for DiffOp {
    fn from(ByteReplace { at, len, text }: ByteReplace) -> Self {
        match (len, text.is_empty()) {
            (0, _) => Self::Insert { at, bytes: text.into_bytes() },
            (_, true) => Self::Delete { at, len },
            _ => Self::Replace { at, len, bytes: text.into_bytes() },
        }
    }
}

fn same<T: PartialEq>(pairs: impl Iterator<Item = (T, T)>) -> usize {
    pairs.take_while(|(x, y)| x == y).count()
}

fn shared_prefix(a: &[u8], b: &[u8]) -> usize {
    let (a_blocks, b_blocks) = (a.as_chunks::<BLOCK>().0, b.as_chunks::<BLOCK>().0);
    let blocks = same(a_blocks.iter().zip(b_blocks)) * BLOCK;
    blocks + same(a[blocks..].iter().zip(&b[blocks..]))
}

fn shared_suffix(a: &[u8], b: &[u8]) -> usize {
    let blocks = same(a.rchunks_exact(BLOCK).zip(b.rchunks_exact(BLOCK))) * BLOCK;
    let (a, b) = (&a[..a.len() - blocks], &b[..b.len() - blocks]);
    blocks + same(a.iter().rev().zip(b.iter().rev()))
}
