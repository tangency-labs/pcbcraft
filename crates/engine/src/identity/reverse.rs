//! Snapshot-shared reverse UUID lookup. Compressed branches store only differing bits, so
//! a lookup tests at most 128 bits without walking an unrelated collection or allocating.

use super::{Arc, Key, Uuid};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Node {
    Leaf { id: Uuid, key: Key },
    Branch { prefix: u128, bit: u32, children: [Arc<Node>; 2] },
}

impl Node {
    pub(super) fn get(&self, id: Uuid) -> Option<Key> {
        let mut node = self;
        loop {
            match node {
                Self::Leaf { id: found, key } => return (*found == id).then_some(*key),
                Self::Branch { bit, children, .. } => node = &children[side(id.as_u128(), *bit)],
            }
        }
    }

    /// Copy just the nodes along the affected path. An insertion may split a common prefix.
    pub(super) fn insert(root: Option<&Arc<Self>>, id: Uuid, key: Key) -> Arc<Self> {
        let Some(root) = root else { return Arc::new(Self::Leaf { id, key }) };
        let bits = id.as_u128();
        let split = match root.as_ref() {
            Self::Leaf { id: old, key: old_key } => {
                if *old == id {
                    debug_assert_eq!(*old_key, key);
                    return root.clone();
                }
                (bits ^ old.as_u128()).leading_zeros()
            }
            Self::Branch { prefix, bit, children } => {
                let divergence = (bits ^ prefix).leading_zeros();
                if divergence >= *bit {
                    let mut children = children.clone();
                    let branch = side(bits, *bit);
                    children[branch] = Self::insert(Some(&children[branch]), id, key);
                    return Arc::new(Self::Branch { prefix: *prefix, bit: *bit, children });
                }
                divergence
            }
        };
        let leaf = Arc::new(Self::Leaf { id, key });
        let children = if side(bits, split) == 0 { [leaf, root.clone()] } else { [root.clone(), leaf] };
        // Nothing below the branching bit survives in the prefix, even after leaf deletion.
        let prefix = if split == 0 { 0 } else { bits & (u128::MAX << (128 - split)) };
        Arc::new(Self::Branch { prefix, bit: split, children })
    }

    /// Drop a known UUID and compress any branch that would retain just one child.
    pub(super) fn remove(root: &Arc<Self>, id: Uuid) -> Option<Arc<Self>> {
        match root.as_ref() {
            Self::Leaf { id: found, .. } => {
                debug_assert_eq!(id, *found);
                None
            }
            Self::Branch { prefix, bit, children } => {
                let branch = side(id.as_u128(), *bit);
                let Some(child) = Self::remove(&children[branch], id) else { return Some(children[1 - branch].clone()) };
                let mut children = children.clone();
                children[branch] = child;
                Some(Arc::new(Self::Branch { prefix: *prefix, bit: *bit, children }))
            }
        }
    }
}

/// Zero is the most significant bit; prefix splits strictly increase down a lookup path.
fn side(bits: u128, bit: u32) -> usize {
    ((bits >> (127 - bit)) & 1) as usize
}
