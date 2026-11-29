// SPDX-License-Identifier: AGPL-3.0-or-later
//! Source-independent temporal and state clause identities.

/// Kind of state clause.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum StateClauseKind {
    /// State invariant.
    Invariant,
    /// State constraint.
    Constraint,
    /// Operation precondition.
    Precondition,
    /// Operation postcondition.
    Postcondition,
}

/// A temporal connective or unary/binary temporal operator.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TemporalOperator {
    /// Negation.
    Not,
    /// Conjunction.
    And,
    /// Disjunction.
    Or,
    /// Implication.
    Implies,
    /// Future eventually.
    Eventually,
    /// Future always.
    Always,
    /// Past once.
    Once,
    /// Past historically.
    Historically,
    /// Until.
    Until,
    /// Release.
    Release,
    /// Since.
    Since,
    /// Triggered.
    Triggered,
}

/// Index of one node in a temporal formula arena.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct TemporalNodeId(pub(crate) usize);

impl TemporalNodeId {
    /// Node's position in its arena.
    pub fn index(self) -> usize {
        self.0
    }
    /// Id for a package-carried arena index.
    pub const fn from_index(index: usize) -> Self {
        Self(index)
    }
}
