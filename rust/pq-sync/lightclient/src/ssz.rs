//! The SSZ pieces this prototype needs: SHA-256 merkleization with zero-hash padding
//! (so huge-limit lists such as the validator registry cost O(len · depth), not
//! O(limit)), Merkle branches by generalized index, and checked little-endian readers.
//! Same rules as `myotis-consensus::ssz`; repeated here so the crate builds for
//! wasm32 without that crate's BLS dependency.

use sha2::{Digest, Sha256};

pub type Root = [u8; 32];

pub fn hash_pair(a: &Root, b: &Root) -> Root {
    let mut h = Sha256::new();
    h.update(a);
    h.update(b);
    h.finalize().into()
}

/// `ZERO_HASHES[d]`: the root of a depth-`d` tree of zero chunks.
pub fn zero_hash(depth: usize) -> Root {
    let mut z = [0u8; 32];
    for _ in 0..depth {
        z = hash_pair(&z, &z);
    }
    z
}

/// Smallest `d` with `2^d >= n` (0 for n <= 1).
pub fn ceil_log2(n: usize) -> usize {
    if n <= 1 {
        0
    } else {
        (usize::BITS - (n - 1).leading_zeros()) as usize
    }
}

/// Every layer of the tree over `chunks` padded to `2^depth` leaves with zero chunks,
/// leaves first. A layer stores only its non-zero-padded prefix; the rest is
/// `zero_hash(level)`.
pub fn layers(chunks: &[Root], depth: usize) -> Vec<Vec<Root>> {
    assert!(
        chunks.len() <= 1usize << depth,
        "more chunks than the limit allows"
    );
    let mut out = vec![chunks.to_vec()];
    for level in 0..depth {
        let prev = &out[level];
        let z = zero_hash(level);
        let next: Vec<Root> = (0..prev.len().div_ceil(2))
            .map(|i| hash_pair(&prev[2 * i], prev.get(2 * i + 1).unwrap_or(&z)))
            .collect();
        out.push(next);
    }
    out
}

/// Root of `chunks` padded to `2^depth` leaves.
pub fn merkleize_depth(chunks: &[Root], depth: usize) -> Root {
    layers(chunks, depth)[depth]
        .first()
        .copied()
        .unwrap_or_else(|| zero_hash(depth))
}

/// Root of `chunks` padded to the next power of two of `max(len, limit)`.
pub fn merkleize(chunks: &[Root], limit: usize) -> Root {
    merkleize_depth(chunks, ceil_log2(chunks.len().max(limit)))
}

/// The branch (leaf to root) proving leaf `index` of the depth-`depth` tree over `chunks`.
pub fn branch(chunks: &[Root], depth: usize, index: usize) -> Vec<Root> {
    let ls = layers(chunks, depth);
    (0..depth)
        .map(|level| {
            let sibling = (index >> level) ^ 1;
            ls[level]
                .get(sibling)
                .copied()
                .unwrap_or_else(|| zero_hash(level))
        })
        .collect()
}

pub fn mix_in_length(root: &Root, len: u64) -> Root {
    let mut c = [0u8; 32];
    c[..8].copy_from_slice(&len.to_le_bytes());
    hash_pair(root, &c)
}

pub fn u64_root(v: u64) -> Root {
    let mut c = [0u8; 32];
    c[..8].copy_from_slice(&v.to_le_bytes());
    c
}

/// Bytes split into 32-byte chunks, the last zero-padded.
pub fn pack_bytes(data: &[u8]) -> Vec<Root> {
    data.chunks(32)
        .map(|c| {
            let mut r = [0u8; 32];
            r[..c.len()].copy_from_slice(c);
            r
        })
        .collect()
}

/// hash_tree_root of a fixed-size byte vector (`BytesN`, `Bitvector[8N]`).
pub fn bytes_root(data: &[u8]) -> Root {
    merkleize(&pack_bytes(data), 0)
}

/// hash_tree_root of `ByteList[limit]`.
pub fn byte_list_root(data: &[u8], limit: usize) -> Root {
    mix_in_length(
        &merkleize(&pack_bytes(data), limit.div_ceil(32)),
        data.len() as u64,
    )
}

/// hash_tree_root of a container from its field roots.
pub fn container_root(fields: &[Root]) -> Root {
    merkleize(fields, 0)
}

/// `is_valid_merkle_branch` by generalized index: the branch length must equal the
/// depth of `gindex`.
pub fn is_valid_branch(leaf: &Root, branch: &[Root], gindex: u64, root: &Root) -> bool {
    if gindex < 2 {
        return false;
    }
    let depth = (63 - gindex.leading_zeros()) as usize;
    if branch.len() != depth {
        return false;
    }
    let mut value = *leaf;
    for (i, node) in branch.iter().enumerate() {
        value = if (gindex >> i) & 1 == 1 {
            hash_pair(node, &value)
        } else {
            hash_pair(&value, node)
        };
    }
    value == *root
}

/// Generalized index of child `index` in a subtree of depth `depth` below `gindex`.
pub const fn gindex_child(gindex: u64, depth: u32, index: u64) -> u64 {
    (gindex << depth) | index
}

/// A cursor over untrusted SSZ bytes; every read is checked.
pub struct Reader<'a> {
    pub data: &'a [u8],
    pub pos: usize,
}

impl<'a> Reader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }
    pub fn bytes(&mut self, n: usize) -> Option<&'a [u8]> {
        let end = self.pos.checked_add(n)?;
        let s = self.data.get(self.pos..end)?;
        self.pos = end;
        Some(s)
    }
    pub fn array<const N: usize>(&mut self) -> Option<[u8; N]> {
        self.bytes(N).map(|s| s.try_into().unwrap())
    }
    pub fn u32(&mut self) -> Option<u32> {
        self.array::<4>().map(u32::from_le_bytes)
    }
    pub fn u64(&mut self) -> Option<u64> {
        self.array::<8>().map(u64::from_le_bytes)
    }
    pub fn roots(&mut self, n: usize) -> Option<Vec<Root>> {
        (0..n).map(|_| self.array::<32>()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn branches_verify_and_sparse_padding_matches_dense() {
        let chunks: Vec<Root> = (0..5u8).map(|i| [i + 1; 32]).collect();
        // A depth-10 tree of 5 chunks equals the dense computation over 1024 leaves.
        let mut dense = chunks.clone();
        dense.resize(1024, [0; 32]);
        assert_eq!(merkleize_depth(&chunks, 10), merkleize_depth(&dense, 10));
        let root = merkleize_depth(&chunks, 10);
        for i in 0..7 {
            let leaf = chunks.get(i).copied().unwrap_or([0; 32]);
            assert!(is_valid_branch(
                &leaf,
                &branch(&chunks, 10, i),
                gindex_child(1, 10, i as u64),
                &root
            ));
        }
        assert!(!is_valid_branch(
            &chunks[0],
            &branch(&chunks, 10, 0),
            gindex_child(1, 10, 1),
            &root
        ));
    }
}
