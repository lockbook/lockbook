use std::ops::Range;

use crate::model::errors::{LbErrKind, LbResult};

use super::diff::DiffOp;

const GAP: usize = 64 * 1024;

/// A gap buffer: the content with a hole of spare slots kept where the last edit was, so edits
/// near each other don't shift the rest. https://en.wikipedia.org/wiki/Gap_buffer
#[derive(Default)]
pub struct Gap<T> {
    buf: Vec<T>,
    start: usize,
    end: usize,
}

impl<T: Copy + Default> Gap<T> {
    pub fn new(mut buf: Vec<T>) -> Self {
        let start = buf.len();
        buf.resize(start + GAP, T::default());
        Self { start, end: buf.len(), buf }
    }

    pub(super) fn len(&self) -> usize {
        self.buf.len() - (self.end - self.start)
    }

    pub fn slice(&self, range: Range<usize>) -> Vec<T> {
        let at = |at| if at < self.start { at } else { at + self.end - self.start };
        range.map(|index| self.buf[at(index)]).collect()
    }

    pub fn to_vec(&self) -> Vec<T> {
        [&self.buf[..self.start], &self.buf[self.end..]].concat()
    }

    pub fn finish(mut self) -> Vec<T> {
        let len = self.len();
        self.buf.copy_within(self.end.., self.start);
        self.buf.truncate(len);
        self.buf
    }

    pub fn splice(&mut self, at: usize, remove: usize, insert: &[T]) -> LbResult<()> {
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
            self.buf.resize(self.buf.len() + grow, T::default());
            self.buf.copy_within(tail, self.end + grow);
            self.end += grow;
        }
        self.buf[self.start..self.start + insert.len()].copy_from_slice(insert);
        self.start += insert.len();
        Ok(())
    }
}

impl Gap<u8> {
    pub fn apply(&mut self, ops: &[DiffOp]) -> LbResult<()> {
        let mut parts = ops.iter().map(DiffOp::parts);
        parts.try_for_each(|(at, len, bytes)| self.splice(at, len, bytes))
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

    fn text(seed: &mut u64, len: usize) -> Vec<u8> {
        (0..len).map(|_| b"abc \n"[random(seed, 5)]).collect()
    }

    #[test]
    fn replayed_diffs_rebuild_the_document() {
        let mut seed = 7;
        let mut doc = text(&mut seed, 2_000);
        let mut replayed = Gap::new(doc.clone());
        for round in 0..200 {
            let mut next = doc.clone();
            let big = round == 195;
            for _ in 0..if big { 1 } else { random(&mut seed, 3) + 1 } {
                let at = random(&mut seed, next.len() + 1);
                let remove = if big { 0 } else { random(&mut seed, 40).min(next.len() - at) };
                let insert = if big { 100_000 } else { random(&mut seed, 40) };
                next.splice(at..at + remove, text(&mut seed, insert));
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
        let past = [(2, 5, vec![]), (4, 0, vec![9]), (usize::MAX, 2, vec![])];
        for (at, len, bytes) in past {
            let op = DiffOp::Replace { at, len, bytes };
            assert!(Gap::new(vec![1, 2, 3]).apply(&[op]).is_err());
        }
    }
}
