// SPDX-License-Identifier: AGPL-3.0-or-later
//! Source-independent identity for one node occurrence.

use alloc::string::String;
use core::fmt;
use filament_exact::{Bounds, NodeKey, Origin, Role, Stop, StorageBudget};
use ix_trace_rs::implements;

use crate::node_table::{DebugTable, DebugWith, NodeKeyDebug};

/// An occurrence key: structural node identity plus role and ordinal.
/// filament:canonical
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct OccurrenceKey {
    node: NodeKey,
    origin: Origin,
}

impl OccurrenceKey {
    /// Name an occurrence by node, role and ordinal.
    pub fn new(node: NodeKey, origin: Origin) -> Self {
        Self { node, origin }
    }
    /// The generated occurrence at ordinal zero.
    pub fn generated(
        node: NodeKey,
        bounds: &Bounds,
        storage: &StorageBudget,
    ) -> Result<Self, Stop> {
        Self::at_zero(node, "generated", bounds, storage)
    }
    /// The declaration occurrence at ordinal zero.
    pub fn declaration(
        node: NodeKey,
        bounds: &Bounds,
        storage: &StorageBudget,
    ) -> Result<Self, Stop> {
        Self::at_zero(node, "declaration", bounds, storage)
    }
    fn at_zero(
        node: NodeKey,
        role: &str,
        bounds: &Bounds,
        storage: &StorageBudget,
    ) -> Result<Self, Stop> {
        let role = Role::construct(String::from(role), bounds, storage)?;
        Ok(Self::new(
            node,
            Origin::construct(role, 0, bounds, storage)?,
        ))
    }
    /// The occurrence spelled `(node, role, ordinal)`.
    pub fn render(&self, bounds: &Bounds, storage: &StorageBudget) -> Result<String, Stop> {
        Ok(alloc::format!(
            "({}, {}, {})",
            self.node.to_identity_text(bounds, storage)?.as_str(),
            self.origin.role(),
            self.origin.ordinal()
        ))
    }
    /// Structural node identity.
    pub fn node(&self) -> &NodeKey {
        &self.node
    }
    /// Role and ordinal.
    pub fn origin(&self) -> &Origin {
        &self.origin
    }
}

/// The node is written through [`NodeKeyDebug`]: as its position in the
/// enclosing [`scoped`](crate::node_table::scoped) table, or as its complete
/// identity on its own.
impl DebugWith for OccurrenceKey {
    #[implements("FR-140-AC-9")]
    fn fmt_with(&self, f: &mut fmt::Formatter<'_>, table: &DebugTable) -> fmt::Result {
        f.debug_struct("OccurrenceKey")
            .field("node", &NodeKeyDebug(self.node(), table))
            .field("origin", self.origin())
            .finish()
    }
}
