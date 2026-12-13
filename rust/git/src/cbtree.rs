//! Crit-bit tree. Mirrors `git/cbtree.h`.

/// `struct cb_node`: an internal or leaf node. Leaves are embedded in user
/// structs; the key is found [`CbTree::key_offset`] bytes from the node.
#[repr(C)]
#[derive(Debug)]
pub struct CbNode {
    /// Children; an internal node's child pointers are tagged with bit 0.
    pub child: [*mut CbNode; 2],
    /// Index of the critical byte.
    pub byte: u32,
    /// Mask with every bit set except the critical bit.
    pub otherbits: u8,
}

/// `struct cb_tree`.
#[repr(C)]
#[derive(Debug)]
pub struct CbTree {
    pub root: *mut CbNode,
    /// Offset from a leaf [`CbNode`] to its key.
    pub key_offset: isize,
}
