//! Checks remaining `#[repr(C)]` structs against git's C headers (see `layout_check`).

use std::path::PathBuf;

use layout_check::{Probe, layout};
use pyre_git::{ewah::*, hash::*, mem_pool::*, tr2_tbuf::*};

#[test]
fn layouts_match_c() {
    let git = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../git");
    let mut p = Probe::new("git_layout");
    p.include_dir(&git);
    for h in [
        "git-compat-util.h",
        "hash.h",
        "mem-pool.h",
        "ewah/ewok.h",
        "trace2/tr2_tbuf.h",
    ] {
        p.header(h);
    }

    layout!(p, ObjectId = "struct object_id" { hash, algo });
    layout!(p, MpBlock = "struct mp_block" { next_block, next_free, end, space });
    layout!(p, MemPool = "struct mem_pool" { mp_block, block_alloc, pool_alloc });
    layout!(p, EwahBitmap = "struct ewah_bitmap" { buffer, buffer_size, alloc_size, bit_size, rlw });
    layout!(p, EwahIterator = "struct ewah_iterator" {
        buffer, buffer_size, pointer, compressed, literals, rl, lw, b
    });
    layout!(p, EwahOrIterator = "struct ewah_or_iterator" { its, nr });
    layout!(p, Bitmap = "struct bitmap" { words, word_alloc });
    layout!(p, Tr2Tbuf = "struct tr2_tbuf" { buf });

    p.constant("GIT_SHA1_RAWSZ", GIT_SHA1_RAWSZ as i128)
        .constant("GIT_SHA1_HEXSZ", GIT_SHA1_HEXSZ as i128)
        .constant("GIT_SHA256_RAWSZ", GIT_SHA256_RAWSZ as i128)
        .constant("GIT_SHA256_HEXSZ", GIT_SHA256_HEXSZ as i128)
        .constant("GIT_MAX_RAWSZ", GIT_MAX_RAWSZ as i128)
        .constant("GIT_MAX_HEXSZ", GIT_MAX_HEXSZ as i128)
        .constant("GIT_HASH_UNKNOWN", GIT_HASH_UNKNOWN)
        .constant("GIT_HASH_SHA1", GIT_HASH_SHA1)
        .constant("GIT_HASH_SHA256", GIT_HASH_SHA256)
        .constant("GIT_HASH_NALGOS", GIT_HASH_NALGOS)
        .constant("BITS_IN_EWORD", BITS_IN_EWORD as i128);

    p.run();
}
