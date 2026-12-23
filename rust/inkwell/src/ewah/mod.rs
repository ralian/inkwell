//! EWAH-compressed and plain bitmaps, from `git/ewah/`.
//!
//! EWAH (Enhanced Word-Aligned Hybrid) stores a bitmap as 64-bit words.
//! Long runs of all-zero or all-one words collapse into a single *marker*
//! word (a "running length word", RLW) that counts them, followed by the
//! words that are neither (*literal* words). Git uses it for reachability
//! bitmaps (`.bitmap` files next to packs and multi-pack indexes) and for
//! the split-index, untracked-cache and fsmonitor index extensions.
//!
//! | C file | Rust |
//! |---|---|
//! | `ewah/ewah_bitmap.c` | [`EwahBitmap`]: the compressed bitmap |
//! | `ewah/bitmap.c` | [`Bitmap`]: the plain bitmap, and conversions to and from [`EwahBitmap`] |
//! | `ewah/ewah_io.c` | [`ewah_io`]: [`EwahBitmap::serialize_to`] and [`EwahBitmap::read`], the on-disk form shared with JGit |
//! | `ewah/ewok_rlw.h`, `ewah/ewah_rlw.c` | [`ewah_rlw`]: marker words, and [`ewah_rlw::RlwIterator`], which walks a bitmap a group at a time |
//!
//! `plan/ewah.md` maps every C function to its Rust replacement.

pub mod bitmap;
pub mod ewah_bitmap;
pub mod ewah_io;
pub mod ewah_rlw;

pub use bitmap::Bitmap;
pub use ewah_bitmap::EwahBitmap;

/// `eword_t`: the word type of all bitmaps.
pub type Eword = u64;

/// `BITS_IN_EWORD`: the number of bits in an [`Eword`].
pub const BITS_IN_EWORD: usize = Eword::BITS as usize;
