//! The plain, uncompressed bitmap, from `git/ewah/bitmap.c`.

use super::{BITS_IN_EWORD, EwahBitmap, Eword};

fn block(pos: usize) -> usize {
    pos / BITS_IN_EWORD
}

fn mask(pos: usize) -> Eword {
    1 << (pos % BITS_IN_EWORD)
}

/// `struct bitmap`: an uncompressed bitmap, one bit per position, which
/// grows as bits are set.
///
/// Unlike [`EwahBitmap`], bits can be set and cleared in any order. Git
/// allocates 32 words up front and grows by half again; here the word
/// vector is only as long as the highest word touched. The extra words are
/// always zero, so nothing but [`words`](Self::words) can tell the
/// difference: every comparison treats missing words as zero.
#[derive(Clone, Debug, Default)]
pub struct Bitmap {
    words: Vec<Eword>,
}

impl Bitmap {
    /// An empty bitmap (`bitmap_new`).
    pub fn new() -> Self {
        Bitmap::default()
    }

    /// An empty bitmap with room for `words` words before it reallocates
    /// (`bitmap_word_alloc`).
    ///
    /// # Arguments
    ///
    /// * `words`: how many 64-bit words to reserve.
    pub fn with_capacity(words: usize) -> Self {
        Bitmap {
            words: Vec::with_capacity(words),
        }
    }

    /// A bitmap holding `words`, lowest bits first.
    ///
    /// # Arguments
    ///
    /// * `words`: the bitmap's words.
    pub fn from_words(words: Vec<Eword>) -> Self {
        Bitmap { words }
    }

    /// The bitmap's words, lowest bits first. Words past the last one
    /// touched are not stored.
    pub fn words(&self) -> &[Eword] {
        &self.words
    }

    fn grow(&mut self, words: usize) {
        if self.words.len() < words {
            self.words.resize(words, 0);
        }
    }

    fn word(&self, i: usize) -> Eword {
        self.words.get(i).copied().unwrap_or(0)
    }

    /// Set the bit at `pos`, growing the bitmap if needed (`bitmap_set`).
    ///
    /// # Arguments
    ///
    /// * `pos`: the position of the bit.
    pub fn set(&mut self, pos: usize) {
        self.grow(block(pos) + 1);
        self.words[block(pos)] |= mask(pos);
    }

    /// Clear the bit at `pos` (`bitmap_unset`). Positions past the end are
    /// already clear.
    ///
    /// # Arguments
    ///
    /// * `pos`: the position of the bit.
    pub fn unset(&mut self, pos: usize) {
        if let Some(word) = self.words.get_mut(block(pos)) {
            *word &= !mask(pos);
        }
    }

    /// Whether the bit at `pos` is set (`bitmap_get`).
    ///
    /// # Arguments
    ///
    /// * `pos`: the position of the bit.
    pub fn get(&self, pos: usize) -> bool {
        self.word(block(pos)) & mask(pos) != 0
    }

    /// Compress into an [`EwahBitmap`] (`bitmap_to_ewah`).
    ///
    /// The result is the same as git's, word for word. Its bit size is a
    /// whole number of words, up to and including the last non-zero word;
    /// an empty bitmap gives one empty word, as in git.
    pub fn to_ewah(&self) -> EwahBitmap {
        let mut ewah = EwahBitmap::new();
        let (_, last) = self.words.iter().fold((0, 0), |(empty, last), &word| {
            if word == 0 {
                return (empty + 1, last);
            }
            if last != 0 {
                ewah.add(last);
            }
            if empty > 0 {
                ewah.add_empty_words(false, empty);
            }
            (0, word)
        });
        ewah.add(last);
        ewah
    }

    /// Clear every bit that is set in `other` (`bitmap_and_not`).
    ///
    /// # Arguments
    ///
    /// * `other`: the bits to clear.
    pub fn and_not(&mut self, other: &Bitmap) {
        self.words
            .iter_mut()
            .zip(&other.words)
            .for_each(|(w, o)| *w &= !o);
    }

    /// Set every bit that is set in `other` (`bitmap_or`).
    ///
    /// # Arguments
    ///
    /// * `other`: the bits to set.
    pub fn or(&mut self, other: &Bitmap) {
        self.grow(other.words.len());
        self.words
            .iter_mut()
            .zip(&other.words)
            .for_each(|(w, o)| *w |= o);
    }

    /// Set every bit that is set in the compressed bitmap `other`
    /// (`bitmap_or_ewah`).
    ///
    /// Git sizes its array from `other`'s bit size and trusts it; this grows
    /// to fit every word `other` yields, even if its bit size is wrong.
    ///
    /// # Arguments
    ///
    /// * `other`: the bits to set.
    pub fn or_ewah(&mut self, other: &EwahBitmap) {
        self.grow(other.bit_size() / BITS_IN_EWORD + 1);
        other.words().enumerate().for_each(|(i, word)| {
            self.grow(i + 1);
            self.words[i] |= word;
        });
    }

    /// The number of set bits (`bitmap_popcount`).
    pub fn count_ones(&self) -> usize {
        self.words.iter().map(|w| w.count_ones() as usize).sum()
    }

    /// Whether no bit is set (`bitmap_is_empty`).
    pub fn is_empty(&self) -> bool {
        self.words.iter().all(|&w| w == 0)
    }

    /// Whether every bit set in this bitmap is also set in `other`.
    ///
    /// **Git's `bitmap_is_subset` returns the opposite**: 1 when this bitmap
    /// has a bit that `other` lacks, despite what its header comment says.
    /// Its callers rely on that (`c_not_p = bitmap_is_subset(c, p)` in
    /// `pack-bitmap-write.c`), so a port of such a call is
    /// `!c.is_subset(&p)`.
    ///
    /// # Arguments
    ///
    /// * `other`: the possible superset.
    pub fn is_subset(&self, other: &Bitmap) -> bool {
        self.words
            .iter()
            .enumerate()
            .all(|(i, &w)| w & !other.word(i) == 0)
    }
}

/// `bitmap_equals`: equal if the same bits are set, whatever the number of
/// words stored.
impl PartialEq for Bitmap {
    fn eq(&self, other: &Bitmap) -> bool {
        (0..self.words.len().max(other.words.len())).all(|i| self.word(i) == other.word(i))
    }
}

impl Eq for Bitmap {}

/// `bitmap_equals_ewah`: equal if the compressed bitmap decompresses to the
/// same bits.
impl PartialEq<EwahBitmap> for Bitmap {
    fn eq(&self, other: &EwahBitmap) -> bool {
        let compressed = other.words().count();
        other
            .words()
            .enumerate()
            .all(|(i, word)| word == self.word(i))
            && self.words.iter().skip(compressed).all(|&w| w == 0)
    }
}

impl EwahBitmap {
    /// Decompress into a [`Bitmap`] with one word per word of this bitmap
    /// (`ewah_to_bitmap`).
    pub fn to_bitmap(&self) -> Bitmap {
        Bitmap::from_words(self.words().collect())
    }

    /// The number of set bits (`ewah_bitmap_popcount`).
    pub fn count_ones(&self) -> usize {
        self.words().map(|w| w.count_ones() as usize).sum()
    }

    /// Whether every bit set in this bitmap is also set in `other`
    /// (`ewah_bitmap_is_subset`, which, unlike `bitmap_is_subset`, means
    /// what its name says).
    ///
    /// # Arguments
    ///
    /// * `other`: the possible superset.
    pub fn is_subset_of(&self, other: &Bitmap) -> bool {
        self.words()
            .enumerate()
            .all(|(i, word)| word & !other.word(i) == 0)
    }
}
