//! The on-disk form of an [`EwahBitmap`], from `git/ewah/ewah_io.c`.
//!
//! Git and JGit store EWAH bitmaps in `.bitmap` files and index extensions
//! as:
//!
//! ```text
//! 4 bytes      bit size, big-endian
//! 4 bytes      number of words, N, big-endian
//! 8 × N bytes  the compressed words, each big-endian
//! 4 bytes      index of the last marker word, big-endian
//! ```

use std::iter::successors;

use super::ewah_rlw::literal_words;
use super::{EwahBitmap, Eword};

fn be32(buf: &[u8]) -> Option<u32> {
    Some(u32::from_be_bytes(buf.get(..4)?.try_into().ok()?))
}

impl EwahBitmap {
    /// Write the bitmap in its on-disk form (`ewah_serialize_to`). Returns
    /// the number of bytes written: 12 plus 8 per word.
    ///
    /// As in git, the bit size, the word count and the marker index are
    /// written as 32-bit values; larger values keep only their low 32 bits.
    ///
    /// # Errors
    ///
    /// Returns the writer's error if a write fails. Git returns -1.
    ///
    /// # Arguments
    ///
    /// * `out`: where to write; git passes a callback instead.
    pub fn serialize_to(&self, out: &mut impl std::io::Write) -> std::io::Result<usize> {
        out.write_all(&(self.bit_size as u32).to_be_bytes())?;
        out.write_all(&(self.buffer.len() as u32).to_be_bytes())?;
        self.buffer
            .iter()
            .try_for_each(|w| out.write_all(&w.to_be_bytes()))?;
        out.write_all(&(self.rlw as u32).to_be_bytes())?;
        Ok(3 * 4 + self.buffer.len() * 8)
    }

    /// Append the bitmap's on-disk form to `out` (`ewah_serialize_strbuf`).
    /// Returns the number of bytes appended.
    ///
    /// # Arguments
    ///
    /// * `out`: the buffer to append to.
    pub fn serialize_into(&self, out: &mut Vec<u8>) -> usize {
        self.serialize_to(out)
            .expect("writing to a Vec cannot fail")
    }

    /// Read a bitmap in its on-disk form from the start of `buf`
    /// (`ewah_read_mmap`). Returns the bitmap and the number of bytes used;
    /// bytes after it are ignored.
    ///
    /// # Errors
    ///
    /// Returns `None` if `buf` ends early, which git reports as "corrupt
    /// ewah bitmap". Git accepts any words and any marker index, which can
    /// make later operations read or write out of bounds. This function
    /// also returns `None` unless:
    ///
    /// * there is at least one word,
    /// * the marker words' literal counts end exactly at the last word, and
    /// * the marker index is the last marker word, which is where git always
    ///   leaves it.
    ///
    /// # Arguments
    ///
    /// * `buf`: the serialised bitmap, for example a slice of a mapped file.
    pub fn read(buf: &[u8]) -> Option<(EwahBitmap, usize)> {
        let bit_size = be32(buf)? as usize;
        let count = be32(&buf[4..])? as usize;
        let data = buf.get(8..8 + count * 8)?;
        let buffer: Vec<Eword> = data
            .as_chunks::<8>()
            .0
            .iter()
            .map(|&w| Eword::from_be_bytes(w))
            .collect();
        let rlw = be32(&buf[8 + count * 8..])? as usize;

        let last = successors(Some(0usize), |&p| {
            buffer.get(p).map(|&w| p + 1 + literal_words(w) as usize)
        })
        .take_while(|&p| p < buffer.len())
        .last()?;
        let end = last + 1 + literal_words(buffer[last]) as usize;
        if end != buffer.len() || rlw != last {
            return None;
        }

        Some((
            EwahBitmap {
                buffer,
                bit_size,
                rlw,
            },
            12 + count * 8,
        ))
    }
}
