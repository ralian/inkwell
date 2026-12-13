//! Checks every ported struct against git's C headers (see `layout_check`).

use std::path::PathBuf;

use layout_check::{Probe, bytes_of, layout};
use pyre_git::{
    cbtree::*, ewah::*, hash::*, hashmap::*, mem_pool::*, oid_array::*, oidmap::*, oidtree::*,
    prio_queue::*, strbuf::*, string_list::*, strmap::*, strvec::*, tr2_tbuf::*,
};

fn zeroed<T>() -> T {
    // SAFETY: every ported type is plain data (integers, raw pointers,
    // optional function pointers) for which all-zero bytes are valid.
    unsafe { std::mem::zeroed() }
}

#[test]
fn layouts_match_c() {
    let git = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../git");
    let mut p = Probe::new("git_layout");
    p.include_dir(&git);
    for h in [
        "git-compat-util.h",
        "hash.h",
        "strbuf.h",
        "strvec.h",
        "string-list.h",
        "mem-pool.h",
        "hashmap.h",
        "strmap.h",
        "prio-queue.h",
        "oid-array.h",
        "cbtree.h",
        "oidtree.h",
        "oidmap.h",
        "ewah/ewok.h",
        "trace2/tr2_tbuf.h",
    ] {
        p.header(h);
    }

    layout!(p, ObjectId = "struct object_id" { hash, algo });
    layout!(p, Strbuf = "struct strbuf" { alloc, len, buf });
    layout!(p, Strvec = "struct strvec" { v, nr, alloc });
    layout!(p, StringListItem = "struct string_list_item" { string, util });
    layout!(p, StringList = "struct string_list" { items, nr, alloc, cmp });
    layout!(p, MpBlock = "struct mp_block" { next_block, next_free, end, space });
    layout!(p, MemPool = "struct mem_pool" { mp_block, block_alloc, pool_alloc });
    layout!(p, HashmapEntry = "struct hashmap_entry" { next, hash });
    layout!(p, Hashmap = "struct hashmap" {
        table, cmpfn, cmpfn_data, private_size, tablesize, grow_at, shrink_at
    });
    layout!(p, HashmapIter = "struct hashmap_iter" { map, next, tablepos });
    layout!(p, Strmap = "struct strmap" { map, pool });
    layout!(p, StrmapEntry = "struct strmap_entry" { ent, key, value });
    layout!(p, Strintmap = "struct strintmap" { map, default_value });
    layout!(p, Strset = "struct strset" { map });
    layout!(p, PrioQueueEntry = "struct prio_queue_entry" { ctr, data });
    layout!(p, PrioQueue = "struct prio_queue" {
        compare, insertion_ctr, cb_data, alloc, nr_, array, get_pending
    });
    layout!(p, OidArray = "struct oid_array" { oid, nr, alloc, sorted });
    layout!(p, CbNode = "struct cb_node" { child, byte, otherbits });
    layout!(p, CbTree = "struct cb_tree" { root, key_offset });
    layout!(p, Oidtree = "struct oidtree" { tree, mem_pool });
    layout!(p, OidmapEntry = "struct oidmap_entry" { internal_entry, oid });
    layout!(p, Oidmap = "struct oidmap" { map });
    layout!(p, OidmapIter = "struct oidmap_iter" { h_iter });
    layout!(p, EwahBitmap = "struct ewah_bitmap" { buffer, buffer_size, alloc_size, bit_size, rlw });
    layout!(p, EwahIterator = "struct ewah_iterator" {
        buffer, buffer_size, pointer, compressed, literals, rl, lw, b
    });
    layout!(p, EwahOrIterator = "struct ewah_or_iterator" { its, nr });
    layout!(p, Bitmap = "struct bitmap" { words, word_alloc });
    layout!(p, Tr2Tbuf = "struct tr2_tbuf" { buf });

    // Bitfields: set the field in a zeroed value on both sides and compare bytes.
    let mut s: StringList = zeroed();
    s.set_strdup_strings(true);
    p.bitfield("struct string_list", "strdup_strings", 1, bytes_of(&s));
    let mut h: Hashmap = zeroed();
    h.set_do_count_items(true);
    p.bitfield("struct hashmap", "do_count_items", 1, bytes_of(&h));
    let mut m: Strmap = zeroed();
    m.set_strdup_strings(true);
    p.bitfield("struct strmap", "strdup_strings", 1, bytes_of(&m));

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
