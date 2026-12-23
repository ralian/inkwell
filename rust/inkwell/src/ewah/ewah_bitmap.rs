//! The EWAH-compressed bitmap, from `git/ewah/ewah_bitmap.c`.

use std::iter::{repeat_n, successors};

use super::ewah_rlw::{
    self, RLW_LARGEST_LITERAL_COUNT, RLW_LARGEST_RUNNING_COUNT, RlwIterator, literal_words, marker,
    run_bit, running_len,
};
use super::{BITS_IN_EWORD, Eword};

const LARGEST_RUNNING: usize = RLW_LARGEST_RUNNING_COUNT as usize;
const LARGEST_LITERAL: usize = RLW_LARGEST_LITERAL_COUNT as usize;

/// `struct ewah_bitmap`: a bitmap compressed with EWAH.
///
/// The buffer is a sequence of groups, each a marker word (see
/// [`ewah_rlw`]) followed by its literal words. Bits are appended in
/// increasing order only: once a bit is past the end, earlier bits cannot be
/// changed.
///
/// A new bitmap holds a single empty marker word, as in git. Git keeps a
/// small pool of freed bitmaps for reuse (`ewah_pool_new`,
/// `ewah_pool_free`); in Rust that is the allocator's job, and
/// [`EwahBitmap::new`] and `Drop` replace both.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EwahBitmap {
    pub(super) buffer: Vec<Eword>,
    pub(super) bit_size: usize,
    pub(super) rlw: usize,
}

impl Default for EwahBitmap {
    fn default() -> Self {
        Self::new()
    }
}

impl EwahBitmap {
    /// An empty bitmap (`ewah_new`).
    pub fn new() -> Self {
        EwahBitmap {
            buffer: vec![0],
            bit_size: 0,
            rlw: 0,
        }
    }

    /// Remove every bit, keeping the allocation (`ewah_clear`).
    pub fn clear(&mut self) {
        self.buffer.clear();
        self.buffer.push(0);
        self.bit_size = 0;
        self.rlw = 0;
    }

    /// The compressed words: markers and literals, in order.
    pub fn buffer(&self) -> &[Eword] {
        &self.buffer
    }

    /// The number of bits the bitmap covers: one past the last bit set by
    /// [`set`](Self::set), or the bits of every word added.
    pub fn bit_size(&self) -> usize {
        self.bit_size
    }

    /// The index in [`buffer`](Self::buffer) of the last marker word, where
    /// new words are counted.
    pub fn rlw_position(&self) -> usize {
        self.rlw
    }

    fn rlw_word(&self) -> Eword {
        self.buffer[self.rlw]
    }

    fn rlw_mut(&mut self) -> &mut Eword {
        &mut self.buffer[self.rlw]
    }

    fn push_rlw(&mut self, word: Eword) {
        self.buffer.push(word);
        self.rlw = self.buffer.len() - 1;
    }

    fn add_empty_words_uncounted(&mut self, v: bool, number: usize) -> usize {
        let word = self.rlw_word();
        let opened = if run_bit(word) != v && ewah_rlw::size(word) == 0 {
            ewah_rlw::set_run_bit(self.rlw_mut(), v);
            0
        } else if literal_words(word) != 0 || run_bit(word) != v {
            self.push_rlw(marker(v, 0));
            1
        } else {
            0
        };

        let runlen = running_len(self.rlw_word()) as usize;
        let can_add = number.min(LARGEST_RUNNING - runlen);
        ewah_rlw::set_running_len(self.rlw_mut(), (runlen + can_add) as Eword);

        let rest = number - can_add;
        let runs = repeat_n(LARGEST_RUNNING, rest / LARGEST_RUNNING)
            .chain(Some(rest % LARGEST_RUNNING).filter(|&n| n > 0));
        let before = self.buffer.len();
        runs.for_each(|len| self.push_rlw(marker(v, len as Eword)));
        opened + self.buffer.len() - before
    }

    /// Append `number` words whose bits are all `v`
    /// (`ewah_add_empty_words`). Returns the number of marker words added
    /// to the buffer.
    ///
    /// # Arguments
    ///
    /// * `v`: the value of every appended bit.
    /// * `number`: how many 64-bit words to append; may exceed what one
    ///   marker holds.
    pub fn add_empty_words(&mut self, v: bool, number: usize) -> usize {
        if number == 0 {
            return 0;
        }
        self.bit_size += number * BITS_IN_EWORD;
        self.add_empty_words_uncounted(v, number)
    }

    fn add_literal(&mut self, word: Eword) -> usize {
        let current = literal_words(self.rlw_word());
        if current >= RLW_LARGEST_LITERAL_COUNT {
            self.push_rlw(0);
            ewah_rlw::set_literal_words(self.rlw_mut(), 1);
            self.buffer.push(word);
            return 2;
        }
        ewah_rlw::set_literal_words(self.rlw_mut(), current + 1);
        self.buffer.push(word);
        1
    }

    fn extend_literals(&mut self, words: &[Eword], negate: bool) {
        let literals = literal_words(self.rlw_word());
        ewah_rlw::set_literal_words(self.rlw_mut(), literals + words.len() as Eword);
        self.buffer
            .extend(words.iter().map(|&w| if negate { !w } else { w }));
        self.bit_size += words.len() * BITS_IN_EWORD;
    }

    /// Append `words` as literal words, without compressing them
    /// (`ewah_add_dirty_words`). Words that are all 0 or all 1 are stored as
    /// literals too.
    ///
    /// # Arguments
    ///
    /// * `words`: the words to append, lowest bits first.
    /// * `negate`: append the complement of each word instead.
    pub fn add_dirty_words(&mut self, words: &[Eword], negate: bool) {
        let room = LARGEST_LITERAL - literal_words(self.rlw_word()) as usize;
        let (head, tail) = words.split_at(words.len().min(room));
        self.extend_literals(head, negate);
        tail.chunks(LARGEST_LITERAL).for_each(|chunk| {
            self.push_rlw(0);
            self.extend_literals(chunk, negate);
        });
    }

    fn add_empty_word(&mut self, v: bool) -> usize {
        let word = self.rlw_word();
        let no_literal = literal_words(word) == 0;
        let run_len = running_len(word);
        if no_literal && run_len == 0 {
            ewah_rlw::set_run_bit(self.rlw_mut(), v);
        }
        if no_literal && run_bit(self.rlw_word()) == v && run_len < RLW_LARGEST_RUNNING_COUNT {
            ewah_rlw::set_running_len(self.rlw_mut(), run_len + 1);
            0
        } else {
            self.push_rlw(marker(v, 1));
            1
        }
    }

    /// Append one 64-bit word, compressing it into the current run if it is
    /// all 0 or all 1 (`ewah_add`). Returns the number of words added to the
    /// buffer (0, 1 or 2).
    ///
    /// # Arguments
    ///
    /// * `word`: the word to append, lowest bit first.
    pub fn add(&mut self, word: Eword) -> usize {
        self.bit_size += BITS_IN_EWORD;
        match word {
            0 => self.add_empty_word(false),
            Eword::MAX => self.add_empty_word(true),
            _ => self.add_literal(word),
        }
    }

    /// Set bit `i` (`ewah_set`).
    ///
    /// Bits can only be set in increasing order: `i` must be at least
    /// [`bit_size`](Self::bit_size). Afterwards `bit_size` is `i + 1`.
    ///
    /// Git keeps one quirk that this function keeps too: if the last word
    /// was added as part of a run of 1s, setting a bit in it replaces that
    /// whole word with just the one bit.
    ///
    /// # Errors
    ///
    /// Returns `None`, and changes nothing, if `i` is below `bit_size`. Git
    /// fails an assertion.
    ///
    /// # Arguments
    ///
    /// * `i`: the position of the bit to set.
    pub fn set(&mut self, i: usize) -> Option<()> {
        if i < self.bit_size {
            return None;
        }
        let dist = (i + 1).div_ceil(BITS_IN_EWORD) - self.bit_size.div_ceil(BITS_IN_EWORD);
        let bit: Eword = 1 << (i % BITS_IN_EWORD);
        self.bit_size = i + 1;

        if dist > 0 {
            if dist > 1 {
                self.add_empty_words_uncounted(false, dist - 1);
            }
            self.add_literal(bit);
            return Some(());
        }

        let word = self.rlw_word();
        if literal_words(word) == 0 {
            ewah_rlw::set_running_len(self.rlw_mut(), running_len(word).wrapping_sub(1));
            self.add_literal(bit);
            return Some(());
        }

        let last = self.buffer.last_mut()?;
        *last |= bit;
        if *last == Eword::MAX {
            self.buffer.pop();
            let word = self.rlw_word();
            ewah_rlw::set_literal_words(self.rlw_mut(), literal_words(word) - 1);
            self.add_empty_word(true);
        }
        Some(())
    }

    /// The groups of the buffer: each marker word with its literal words.
    /// Literal counts that run past the buffer are cut short.
    fn groups(&self) -> impl Iterator<Item = (Eword, &[Eword])> + '_ {
        successors(Some(0usize), |&p| {
            self.buffer
                .get(p)
                .map(|&w| p + 1 + literal_words(w) as usize)
        })
        .take_while(|&p| p < self.buffer.len())
        .map(|p| {
            let literals = &self.buffer[p + 1..];
            let count = (literal_words(self.buffer[p]) as usize).min(literals.len());
            (self.buffer[p], &literals[..count])
        })
    }

    /// Every word of the bitmap, decompressed, lowest bits first
    /// (`ewah_iterator_init` and `ewah_iterator_next`).
    ///
    /// Each run yields its words of all 0s or all 1s, then the literal words
    /// follow as stored. The last word may hold bits past
    /// [`bit_size`](Self::bit_size), which are 0 unless a run of 1s was
    /// added.
    pub fn words(&self) -> impl Iterator<Item = Eword> + '_ {
        self.groups().flat_map(|(marker, literals)| {
            let fill = if run_bit(marker) { Eword::MAX } else { 0 };
            repeat_n(fill, running_len(marker) as usize).chain(literals.iter().copied())
        })
    }

    /// The position of every set bit, in increasing order
    /// (`ewah_each_bit`, which calls a callback for each instead).
    pub fn ones(&self) -> impl Iterator<Item = usize> + '_ {
        self.words().enumerate().flat_map(|(i, word)| {
            successors(Some(word), |&w| Some(w & w.wrapping_sub(1)))
                .take_while(|&w| w != 0)
                .map(move |w| i * BITS_IN_EWORD + w.trailing_zeros() as usize)
        })
    }

    /// Git's `ewah_checksum`: starting from the low 32 bits of
    /// [`bit_size`](Self::bit_size), multiply by 31 and add each byte of the
    /// buffer, wrapping at 32 bits.
    ///
    /// The buffer's bytes are read in this machine's byte order, as git
    /// reads its in-memory buffer, so the value differs between little- and
    /// big-endian machines. Git only prints it for debugging.
    pub fn checksum(&self) -> u32 {
        self.buffer
            .iter()
            .flat_map(|w| w.to_ne_bytes())
            .fold(self.bit_size as u32, |crc, b| {
                crc.wrapping_mul(31).wrapping_add(u32::from(b))
            })
    }
}

impl EwahBitmap {
    /// The bitwise XOR of two bitmaps, computed without decompressing them
    /// (`ewah_xor`). The result covers the longer of the two; past the end of
    /// the shorter one, the longer one's words are copied.
    ///
    /// Git writes the result into a bitmap the caller passes in, always a new
    /// or cleared one; this returns a new bitmap. The buffer is the same as
    /// git's, word for word.
    ///
    /// # Arguments
    ///
    /// * `other`: the bitmap to combine with this one.
    pub fn xor(&self, other: &EwahBitmap) -> EwahBitmap {
        let mut out = EwahBitmap::new();
        let mut i = RlwIterator::new(self);
        let mut j = RlwIterator::new(other);

        while i.word_size() > 0 && j.word_size() > 0 {
            while i.running_len() > 0 || j.running_len() > 0 {
                let (prey, predator) = if i.running_len() < j.running_len() {
                    (&mut i, &mut j)
                } else {
                    (&mut j, &mut i)
                };
                let negate = predator.running_bit();
                let run = predator.running_len();
                let index = prey.discharge(&mut out, run, negate);
                out.add_empty_words(negate, run - index);
                predator.discard_first_words(run);
            }

            let literals = i.literals().len().min(j.literals().len());
            if literals > 0 {
                i.literals()
                    .iter()
                    .zip(j.literals())
                    .take(literals)
                    .for_each(|(a, b)| {
                        out.add(a ^ b);
                    });
                i.discard_first_words(literals);
                j.discard_first_words(literals);
            }
        }

        let rest = if i.word_size() > 0 { &mut i } else { &mut j };
        rest.discharge(&mut out, usize::MAX, false);
        out.bit_size = self.bit_size.max(other.bit_size);
        out
    }
}

/// The bitwise OR of several bitmaps, word by word
/// (`ewah_or_iterator_init`, `ewah_or_iterator_next` and
/// `ewah_or_iterator_release`).
///
/// Shorter bitmaps count as 0 once they run out; the iteration ends when
/// every bitmap has.
///
/// # Arguments
///
/// * `bitmaps`: the bitmaps to combine.
pub fn or_words<'a>(bitmaps: &[&'a EwahBitmap]) -> impl Iterator<Item = Eword> + 'a {
    let mut its: Vec<_> = bitmaps.iter().map(|b| b.words()).collect();
    std::iter::from_fn(move || {
        its.iter_mut()
            .filter_map(Iterator::next)
            .reduce(|a, b| a | b)
    })
}
