//! Deterministic test inputs shared by the C comparison tests.

#![allow(dead_code)]

pub mod ewah;
pub mod repo;
pub mod xdiff;

use std::path::PathBuf;

/// The git sources, checked out next to `rust/`.
pub fn git_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../git")
}

/// A xorshift64 generator, so inputs are the same on every run.
pub struct Rng(u64);

impl Rng {
    /// A generator seeded with `seed`, which must not be zero.
    pub fn new(seed: u64) -> Self {
        Rng(seed)
    }

    /// The next value, below `bound`.
    pub fn below(&mut self, bound: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % bound as u64) as usize
    }

    /// `len` arbitrary bytes.
    pub fn bytes(&mut self, len: usize) -> Vec<u8> {
        (0..len).map(|_| self.below(256) as u8).collect()
    }

    /// One line of words from a small vocabulary, ending in `\n`.
    pub fn line(&mut self) -> Vec<u8> {
        const WORDS: [&str; 12] = [
            "delta", "index", "copy", "insert", "rabin", "window", "source", "target", "span",
            "hash", "git", "pack",
        ];
        let words = 1 + self.below(14);
        let mut line = (0..words)
            .map(|_| WORDS[self.below(WORDS.len())])
            .collect::<Vec<_>>()
            .join(" ")
            .into_bytes();
        line.push(b'\n');
        line
    }

    /// `n` lines of text.
    pub fn text(&mut self, n: usize) -> Vec<u8> {
        (0..n).flat_map(|_| self.line()).collect()
    }

    /// `text` with about one line in `rate` deleted, replaced or followed
    /// by a new line.
    pub fn edit(&mut self, text: &[u8], rate: usize) -> Vec<u8> {
        text.split_inclusive(|&c| c == b'\n')
            .flat_map(|line| match self.below(rate) {
                0 => Vec::new(),
                1 => self.line(),
                2 => [line, &self.line()].concat(),
                _ => line.to_vec(),
            })
            .collect()
    }
}
