//! Marker words ("running length words"), from `git/ewah/ewok_rlw.h`.
//!
//! An EWAH buffer is a sequence of groups. Each group starts with a marker
//! word, which describes:
//!
//! ```text
//! bit 0        the run bit: the value of every bit in the run
//! bits 1-32    the running length: how many all-0 or all-1 words come first
//! bits 33-63   the literal count: how many literal words follow the marker
//! ```
//!
//! A group stands for `running length` words of the run bit, then the
//! literal words stored after the marker, verbatim.
//!
//! [`RlwIterator`], from `git/ewah/ewah_rlw.c`, walks a bitmap a group at a
//! time without decompressing it. [`EwahBitmap::xor`] is built on it.

use super::{EwahBitmap, Eword};

/// `RLW_RUNNING_BITS`: bits used by the running length.
pub const RLW_RUNNING_BITS: u32 = Eword::BITS / 2;
/// `RLW_LITERAL_BITS`: bits used by the literal count.
pub const RLW_LITERAL_BITS: u32 = Eword::BITS - 1 - RLW_RUNNING_BITS;
/// `RLW_LARGEST_RUNNING_COUNT`: the longest run one marker can hold, in words.
pub const RLW_LARGEST_RUNNING_COUNT: Eword = (1 << RLW_RUNNING_BITS) - 1;
/// `RLW_LARGEST_LITERAL_COUNT`: the most literal words one marker can hold.
pub const RLW_LARGEST_LITERAL_COUNT: Eword = (1 << RLW_LITERAL_BITS) - 1;

const RUNNING_LEN_MASK: Eword = RLW_LARGEST_RUNNING_COUNT << 1;
const RUNNING_LEN_PLUS_BIT: Eword = (1 << (RLW_RUNNING_BITS + 1)) - 1;

/// A marker word with run bit `run_bit`, a running length of `running_len`
/// words and no literal words.
///
/// # Arguments
///
/// * `run_bit`: the value of every bit in the run.
/// * `running_len`: the run's length in words; bits above
///   [`RLW_RUNNING_BITS`] are dropped, as in [`set_running_len`].
pub fn marker(run_bit: bool, running_len: Eword) -> Eword {
    let mut word = 0;
    set_run_bit(&mut word, run_bit);
    set_running_len(&mut word, running_len);
    word
}

/// The run bit of a marker word (`rlw_get_run_bit`).
///
/// # Arguments
///
/// * `word`: a marker word.
pub fn run_bit(word: Eword) -> bool {
    word & 1 != 0
}

/// Set the run bit of a marker word (`rlw_set_run_bit`).
///
/// # Arguments
///
/// * `word`: the marker word to change.
/// * `bit`: the new run bit.
pub fn set_run_bit(word: &mut Eword, bit: bool) {
    *word = *word & !1 | Eword::from(bit);
}

/// Flip the run bit of a marker word (`rlw_xor_run_bit`).
///
/// # Arguments
///
/// * `word`: the marker word to change.
pub fn xor_run_bit(word: &mut Eword) {
    *word ^= 1;
}

/// The running length of a marker word, in words (`rlw_get_running_len`).
///
/// # Arguments
///
/// * `word`: a marker word.
pub fn running_len(word: Eword) -> Eword {
    word >> 1 & RLW_LARGEST_RUNNING_COUNT
}

/// Set the running length of a marker word (`rlw_set_running_len`). Only
/// the low [`RLW_RUNNING_BITS`] bits of `len` are kept, as in git.
///
/// # Arguments
///
/// * `word`: the marker word to change.
/// * `len`: the new running length, in words.
pub fn set_running_len(word: &mut Eword, len: Eword) {
    *word = *word & !RUNNING_LEN_MASK | len << 1 & RUNNING_LEN_MASK;
}

/// The number of literal words that follow a marker word
/// (`rlw_get_literal_words`).
///
/// # Arguments
///
/// * `word`: a marker word.
pub fn literal_words(word: Eword) -> Eword {
    word >> (1 + RLW_RUNNING_BITS)
}

/// Set the literal count of a marker word (`rlw_set_literal_words`). Only
/// the low [`RLW_LITERAL_BITS`] bits of `count` are kept, as in git.
///
/// # Arguments
///
/// * `word`: the marker word to change.
/// * `count`: the new number of literal words.
pub fn set_literal_words(word: &mut Eword, count: Eword) {
    *word = *word & RUNNING_LEN_PLUS_BIT | count << (RLW_RUNNING_BITS + 1) & !RUNNING_LEN_PLUS_BIT;
}

/// The number of words a marker word's group stands for: its running length
/// plus its literal count (`rlw_size`).
///
/// # Arguments
///
/// * `word`: a marker word.
pub fn size(word: Eword) -> Eword {
    running_len(word) + literal_words(word)
}

/// `struct rlw_iterator`: walks an [`EwahBitmap`] in compressed form, one
/// group at a time, while words are consumed from its front
/// (`rlwit_init`, `rlwit_discard_first_words`, `rlwit_discharge`).
///
/// The current group is described by [`running_len`](Self::running_len)
/// words of [`running_bit`](Self::running_bit), then
/// [`literals`](Self::literals). Consuming words shortens it; once it is
/// used up the iterator moves to the next group.
#[derive(Clone, Debug)]
pub struct RlwIterator<'a> {
    buffer: &'a [Eword],
    pointer: usize,
    literal_word_start: usize,
    literal_words: usize,
    running_len: usize,
    running_bit: bool,
}

impl<'a> RlwIterator<'a> {
    /// An iterator at the first group of `bitmap` (`rlwit_init`).
    ///
    /// # Arguments
    ///
    /// * `bitmap`: the bitmap to walk.
    pub fn new(bitmap: &'a EwahBitmap) -> Self {
        let mut it = RlwIterator {
            buffer: &bitmap.buffer,
            pointer: 0,
            literal_word_start: 0,
            literal_words: 0,
            running_len: 0,
            running_bit: false,
        };
        it.next_word();
        it.literal_word_start = it.pointer - it.literal_words;
        it
    }

    fn next_word(&mut self) -> Option<()> {
        let word = *self.buffer.get(self.pointer)?;
        self.literal_words = literal_words(word) as usize;
        self.running_len = running_len(word) as usize;
        self.running_bit = run_bit(word);
        self.pointer += self.literal_words + 1;
        Some(())
    }

    /// The words left in the current group: its running length plus its
    /// literal words (`rlwit_word_size`). 0 once the bitmap is used up.
    pub fn word_size(&self) -> usize {
        self.running_len + self.literal_words
    }

    /// The run words left in the current group.
    pub fn running_len(&self) -> usize {
        self.running_len
    }

    /// The value of every bit in the current group's run.
    pub fn running_bit(&self) -> bool {
        self.running_bit
    }

    /// The literal words left in the current group.
    pub fn literals(&self) -> &'a [Eword] {
        &self.buffer[self.literal_word_start..self.literal_word_start + self.literal_words]
    }

    /// Consume `x` words from the front: run words first, then literals,
    /// moving on to later groups as needed (`rlwit_discard_first_words`).
    /// Stops early at the end of the bitmap.
    ///
    /// # Arguments
    ///
    /// * `x`: the number of decompressed words to consume.
    pub fn discard_first_words(&mut self, mut x: usize) {
        while x > 0 {
            if self.running_len > x {
                self.running_len -= x;
                return;
            }
            x -= self.running_len;
            self.running_len = 0;

            let discard = x.min(self.literal_words);
            self.literal_word_start += discard;
            self.literal_words -= discard;
            x -= discard;

            if x > 0 || self.word_size() == 0 {
                if self.next_word().is_none() {
                    break;
                }
                self.literal_word_start = self.pointer - self.literal_words;
            }
        }
    }

    /// Move up to `max` words from the front of this iterator to the end of
    /// `out`, complementing them if `negate` is set (`rlwit_discharge`).
    /// Runs stay compressed. Returns the number of words moved, which is
    /// less than `max` only if the bitmap ran out.
    ///
    /// # Arguments
    ///
    /// * `out`: the bitmap to append to.
    /// * `max`: the most words to move.
    /// * `negate`: append the complement of each word.
    pub fn discharge(&mut self, out: &mut EwahBitmap, max: usize, negate: bool) -> usize {
        let mut index = 0;
        while index < max && self.word_size() > 0 {
            let pl = self.running_len.min(max - index);
            out.add_empty_words(self.running_bit ^ negate, pl);
            index += pl;

            let pd = self.literal_words.min(max - index);
            out.add_dirty_words(&self.literals()[..pd], negate);
            self.discard_first_words(pd + pl);
            index += pd;
        }
        index
    }
}
