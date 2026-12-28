// SPDX-License-Identifier: AGPL-3.0-or-later
//! Expression locations: the declaration an
//! expression belongs to ([`ExpressionOwner`]) and the child-index path from that
//! declaration's root expression ([`ExpressionLocation`]). A checking refusal, an
//! evaluation outcome and a loss record are all located this way.
//!
//! These are not `filament_exact::{Origin, Location}`: those name a checked
//! node's source occurrence. These name a position
//! inside a package's expression trees.

use alloc::collections::TryReserveError;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::cmp::Ordering;
use core::fmt;
use core::hash::{Hash, Hasher};

/// The declaration a location belongs to.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum ExpressionOwner {
    /// The body of the named function, at this zero-based declaration index.
    Body {
        /// The declared name.
        function: String,
        /// The declaration index in the package.
        index: usize,
    },
    /// The `decreases` measure of the named function.
    Measure {
        /// The declared name.
        function: String,
        /// The declaration index in the package.
        index: usize,
    },
    /// A standalone checked expression.
    Expression,
    /// A declared record, tuple, enum, dimension or unit type, by its
    /// declared name (a dimension's or unit's qualified name joined by
    /// `.`). Its
    /// `declaration` occurrence is located here (QSpec FR-322), and so is the
    /// `generated` occurrence of a node that no function body, measure,
    /// state clause or protocol attempt reaches, when this is the least
    /// declared name that reaches it (`lowering::enclosing_declarations`). It
    /// names the declared name's region when the FSL FR-091 assembler read the
    /// name from the unit, and no region for a type declared by hand
    /// (FSL FR-096).
    TypeDeclaration {
        /// The declared name.
        name: String,
    },
    /// The body of the named state clause (FSL FR-104), at this zero-based
    /// index among the unit's state clauses in source order. The clause's
    /// `claim` occurrence is located at its root.
    StateClause {
        /// The declared clause name.
        clause: String,
        /// The clause's index among the package's state clauses.
        index: usize,
    },
    /// One protocol `attempt`'s own operation binding (FSL FR-114), by
    /// the protocol's index among the package's protocols and the
    /// attempt's index among that protocol's own `attempts`, both in
    /// source order. An `operation_anchor`/`frame` node names no position
    /// of its own, so this names a real position of the unit (the
    /// attempt's own declared name) to resolve its generated occurrence's
    /// region, the same way `ExpressionOwner::StateClause` does for a `pre`/`post`
    /// clause's own anchor (FSL FR-096).
    ProtocolAttempt {
        /// The protocol's index among the package's protocols.
        protocol: usize,
        /// The attempt's index among the protocol's own `attempts`.
        attempt: usize,
    },
    /// One `requires` or `ensures` clause a domain package authors on a
    /// model operation (FSL FR-103). It is not a unit state clause, so it
    /// is not counted by [`ExpressionOwner::StateClause`]'s index.
    ModelOperationClause {
        /// The operation's identifying text.
        operation: String,
        /// Whether the clause is a `requires` or an `ensures`.
        kind: OperationClauseKind,
        /// The zero-based position in the operation's list of that kind.
        position: usize,
    },
}

/// Which list of a model operation a clause belongs to. `Requires` orders
/// before `Ensures`.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum OperationClauseKind {
    /// A precondition clause.
    Requires,
    /// A postcondition clause.
    Ensures,
}

/// A located expression: its declaration and the child-index path from that
/// declaration's root expression.
///
/// The path is a shared parent chain: a child is the parent's chain plus one
/// link, so [`ExpressionLocation::child`] costs the same at any depth and a node a
/// hundred thousand levels down holds no copy of the path above it. The index
/// sequence is built only on output, by [`ExpressionLocation::path`]. Clone, equality,
/// hash, order, debug and drop never recurse with the depth.
#[derive(Clone)]
pub struct ExpressionLocation {
    /// The owning declaration.
    pub origin: ExpressionOwner,
    tip: Option<Arc<Link>>,
}

/// One step of a path: the child index taken from the parent chain `parent`.
struct Link {
    parent: Option<Arc<Link>>,
    index: usize,
    /// Steps from the root to here, this one included.
    depth: usize,
    /// A fingerprint of the indices from the root to here, so equal paths
    /// that share no links still compare and hash in constant time when they
    /// differ.
    fingerprint: u64,
}

impl Drop for Link {
    /// Release a long chain on a loop: a derived drop would recurse once per
    /// link.
    fn drop(&mut self) {
        let mut next = self.parent.take();
        while let Some(link) = next {
            match Arc::try_unwrap(link) {
                Ok(mut link) => next = link.parent.take(),
                Err(_) => break,
            }
        }
    }
}

impl ExpressionLocation {
    /// The location of the root expression of `origin`.
    pub fn root(origin: ExpressionOwner) -> Self {
        Self { origin, tip: None }
    }

    /// The location `path` reaches from the root of `origin`, one child
    /// index per step.
    pub fn at(origin: ExpressionOwner, path: &[usize]) -> Self {
        path.iter()
            .fold(Self::root(origin), |location, index| location.child(*index))
    }

    /// Copy the owner and share the existing child-index path.
    ///
    /// When accounting for the copy, reserve the owner name's UTF-8 byte
    /// length before calling. Owners without text need no allocation.
    ///
    /// # Errors
    /// The owner text's string reservation failed.
    pub fn try_clone(&self) -> Result<Self, TryReserveError> {
        fn copy_text(text: &str) -> Result<String, TryReserveError> {
            let mut copy = String::new();
            copy.try_reserve_exact(text.len())?;
            copy.push_str(text);
            Ok(copy)
        }

        use ExpressionOwner::*;
        let origin = match &self.origin {
            Body { function, index } => Body {
                function: copy_text(function)?,
                index: *index,
            },
            Measure { function, index } => Measure {
                function: copy_text(function)?,
                index: *index,
            },
            Expression => Expression,
            TypeDeclaration { name } => TypeDeclaration {
                name: copy_text(name)?,
            },
            StateClause { clause, index } => StateClause {
                clause: copy_text(clause)?,
                index: *index,
            },
            ProtocolAttempt { protocol, attempt } => ProtocolAttempt {
                protocol: *protocol,
                attempt: *attempt,
            },
            ModelOperationClause {
                operation,
                kind,
                position,
            } => ModelOperationClause {
                operation: copy_text(operation)?,
                kind: *kind,
                position: *position,
            },
        };
        Ok(Self {
            origin,
            tip: self.tip.clone(),
        })
    }

    /// A child of this location, in constant time.
    pub fn child(&self, index: usize) -> Self {
        let (depth, fingerprint) = self
            .tip
            .as_deref()
            .map_or((0, 0), |link| (link.depth, link.fingerprint));
        let link = Link {
            parent: self.tip.clone(),
            index,
            depth: depth + 1,
            fingerprint: fingerprint
                .rotate_left(5)
                .wrapping_mul(0x9E37_79B9_7F4A_7C15)
                ^ (index as u64).wrapping_add(1),
        };
        Self {
            origin: self.origin.clone(),
            tip: Some(Arc::new(link)),
        }
    }

    /// The number of steps from the root.
    pub fn depth(&self) -> usize {
        self.tip.as_deref().map_or(0, |link| link.depth)
    }

    /// The child indices from the root, as the parsed form's
    /// `Expression::children` numbers them. Built here, from the chain.
    pub fn path(&self) -> Vec<usize> {
        let mut path = Vec::with_capacity(self.depth());
        let mut link = self.tip.as_deref();
        while let Some(current) = link {
            path.push(current.index);
            link = current.parent.as_deref();
        }
        path.reverse();
        path
    }

    /// The location one step nearer the root, or `None` at the root.
    pub fn parent(&self) -> Option<Self> {
        let link = self.tip.as_deref()?;
        Some(Self {
            origin: self.origin.clone(),
            tip: link.parent.clone(),
        })
    }

    /// The last child index taken, or `None` at the root.
    pub fn last_index(&self) -> Option<usize> {
        self.tip.as_deref().map(|link| link.index)
    }

    /// Whether this location and `other` end in the same link of the same
    /// chain (a clone, or the same node), so their paths are equal without a
    /// walk.
    pub fn shares_chain_with(&self, other: &Self) -> bool {
        match (&self.tip, &other.tip) {
            (None, None) => true,
            (Some(left), Some(right)) => Arc::ptr_eq(left, right),
            _ => false,
        }
    }

    /// The address of this location's last link, or `None` at the root. Two
    /// locations of one chain have the same address exactly when they name
    /// the same node, so a cache keyed on it memoizes per node.
    pub fn chain_address(&self) -> Option<usize> {
        self.tip
            .as_deref()
            .map(|link| core::ptr::from_ref(link) as usize)
    }

    /// The links from this location's tip up to, but not including, the
    /// root: each one's address (see [`ExpressionLocation::chain_address`]) and the
    /// child index it takes, nearest the tip first.
    pub fn ancestry(&self) -> impl Iterator<Item = (usize, usize)> + '_ {
        let mut link = self.tip.as_deref();
        core::iter::from_fn(move || {
            let current = link?;
            link = current.parent.as_deref();
            Some((core::ptr::from_ref(current) as usize, current.index))
        })
    }

    fn same_path(&self, other: &Self) -> bool {
        let (mut left, mut right) = (self.tip.as_deref(), other.tip.as_deref());
        loop {
            match (left, right) {
                (None, None) => return true,
                (Some(a), Some(b)) => {
                    if core::ptr::eq(a, b) {
                        return true;
                    }
                    if a.depth != b.depth || a.fingerprint != b.fingerprint || a.index != b.index {
                        return false;
                    }
                    left = a.parent.as_deref();
                    right = b.parent.as_deref();
                }
                _ => return false,
            }
        }
    }
}

impl PartialEq for ExpressionLocation {
    fn eq(&self, other: &Self) -> bool {
        self.origin == other.origin && self.same_path(other)
    }
}

impl Eq for ExpressionLocation {}

impl Hash for ExpressionLocation {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.origin.hash(state);
        self.depth().hash(state);
        self.tip
            .as_deref()
            .map_or(0, |link| link.fingerprint)
            .hash(state);
    }
}

/// A total order that costs the same at any depth: by origin, then depth,
/// then the path's fingerprint. It is not the order of the index sequences
/// (a map keyed by location needs a deterministic order, not that one); two
/// different paths of one depth whose fingerprints collide fall back to the
/// sequences themselves.
impl Ord for ExpressionLocation {
    fn cmp(&self, other: &Self) -> Ordering {
        let fingerprint =
            |location: &Self| location.tip.as_deref().map_or(0, |link| link.fingerprint);
        self.origin
            .cmp(&other.origin)
            .then_with(|| self.depth().cmp(&other.depth()))
            .then_with(|| fingerprint(self).cmp(&fingerprint(other)))
            .then_with(|| {
                if self.same_path(other) {
                    Ordering::Equal
                } else {
                    self.path().cmp(&other.path())
                }
            })
    }
}

impl PartialOrd for ExpressionLocation {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Debug for ExpressionLocation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ExpressionLocation")
            .field("origin", &self.origin)
            .field("depth", &self.depth())
            .field("last_index", &self.last_index())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    use ix_trace_rs::trace;

    fn body() -> ExpressionOwner {
        ExpressionOwner::Body {
            function: String::from("f"),
            index: 2,
        }
    }

    /// FR-114-AC-1 to AC-3: a model operation clause is told apart by operation, kind,
    /// position and path, orders by them, and never equals a state clause.
    #[trace("TC-914", "FR-114-AC-1", "FR-114-AC-2", "FR-114-AC-3")]
    #[test]
    fn a_model_operation_clause_origin_is_its_own() {
        let clause = |operation: &str, kind, position| ExpressionOwner::ModelOperationClause {
            operation: String::from(operation),
            kind,
            position,
        };
        let place_req_0 = clause("place", OperationClauseKind::Requires, 0);
        let place_req_1 = clause("place", OperationClauseKind::Requires, 1);
        let place_ens_0 = clause("place", OperationClauseKind::Ensures, 0);
        let cancel_req_0 = clause("cancel", OperationClauseKind::Requires, 0);
        let roots = [&place_req_0, &place_req_1, &place_ens_0, &cancel_req_0]
            .map(|origin| ExpressionLocation::root(origin.clone()));
        for (i, left) in roots.iter().enumerate() {
            for (j, right) in roots.iter().enumerate() {
                assert_eq!(left == right, i == j);
            }
        }
        assert_eq!(
            ExpressionLocation::root(place_req_0.clone()),
            ExpressionLocation::root(clause("place", OperationClauseKind::Requires, 0))
        );
        assert_ne!(
            ExpressionLocation::at(place_req_0.clone(), &[0]),
            ExpressionLocation::root(place_req_0.clone())
        );
        let mut ordered = vec![
            roots[2].clone(),
            roots[1].clone(),
            roots[3].clone(),
            roots[0].clone(),
        ];
        ordered.sort();
        assert_eq!(ordered, [3, 0, 1, 2].map(|index| roots[index].clone()));
        let state = ExpressionOwner::StateClause {
            clause: String::from("Q"),
            index: 2,
        };
        assert_ne!(clause("Q", OperationClauseKind::Requires, 2), state);
    }

    /// A child keeps its origin and extends the path by one index, leaving
    /// the parent unchanged.
    #[test]
    fn child_extends_the_path_and_keeps_the_origin() {
        let parent = ExpressionLocation::at(body(), &[1]);
        let child = parent.child(3);
        assert_eq!(child.origin, parent.origin);
        assert_eq!(child.path(), vec![1, 3]);
        assert_eq!(parent.path(), vec![1]);
    }

    #[test]
    fn fallible_clone_copies_each_exact_owner_and_shares_its_path() {
        let owners = [
            body(),
            ExpressionOwner::Measure {
                function: String::from("réduction"),
                index: 3,
            },
            ExpressionOwner::Expression,
            ExpressionOwner::TypeDeclaration {
                name: String::from("Order.Line"),
            },
            ExpressionOwner::StateClause {
                clause: String::from("valid"),
                index: 4,
            },
            ExpressionOwner::ProtocolAttempt {
                protocol: 5,
                attempt: 6,
            },
            ExpressionOwner::ModelOperationClause {
                operation: String::from("place"),
                kind: OperationClauseKind::Ensures,
                position: 7,
            },
        ];
        for owner in owners {
            let location = ExpressionLocation::at(owner, &[2, 5, 3]);
            let copy = location.try_clone().expect("the owner text fits");
            assert_eq!(copy.origin, location.origin);
            assert!(copy.shares_chain_with(&location));
            drop(location);
            assert_eq!(copy.path(), [2, 5, 3]);
        }
    }

    /// Paths built apart compare and hash by their indices, not by the
    /// chain they share, and order by depth first.
    #[test]
    fn equal_paths_built_apart_are_equal_and_order_by_depth() {
        let left = ExpressionLocation::at(body(), &[0, 4, 1]);
        let right = ExpressionLocation::root(body()).child(0).child(4).child(1);
        assert!(!left.shares_chain_with(&right));
        assert_eq!(left, right);
        assert_ne!(left, ExpressionLocation::at(body(), &[0, 4, 2]));
        assert_ne!(left, ExpressionLocation::at(body(), &[0, 4]));
        assert!(ExpressionLocation::at(body(), &[0, 4]) < left);
        assert!(ExpressionLocation::at(body(), &[7]) < ExpressionLocation::at(body(), &[0, 4]));
        assert_eq!(left.cmp(&right), Ordering::Equal);
        assert_ne!(
            left.cmp(&ExpressionLocation::at(body(), &[0, 4, 2])),
            Ordering::Equal
        );
    }

    /// A chain a million links long is built, cloned, compared, formatted
    /// and dropped on a small stack.
    #[test]
    fn a_million_deep_location_never_recurses() {
        let handle = std::thread::Builder::new()
            .stack_size(256 * 1024)
            .spawn(|| {
                let mut location = ExpressionLocation::root(body());
                for _ in 0..1_000_000 {
                    location = location.child(0);
                }
                let clone = location.clone();
                assert_eq!(clone, location);
                assert_eq!(location.depth(), 1_000_000);
                assert_eq!(location.path().len(), 1_000_000);
                assert!(!alloc::format!("{location:?}").is_empty());
                let other = ExpressionLocation::at(body(), &vec![0; 1_000_000]);
                assert_eq!(other, location);
            })
            .expect("spawn");
        handle.join().expect("no stack overflow");
    }
}
