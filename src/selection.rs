// SPDX-License-Identifier: AGPL-3.0-or-later
//! Source-independent definition and profile selection values.

use alloc::string::String;

/// The most bytes a selected identity or authority holds.
pub const MAX_SELECTION_IDENTITY_BYTES: usize = 512;

/// Whether `identity` is a non-empty selection identity within the bound.
pub fn valid_selection_identity(identity: &str) -> bool {
    !identity.is_empty() && identity.len() <= MAX_SELECTION_IDENTITY_BYTES
}

/// A definition selection by publishing authority and opaque identity.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct DefinitionRef {
    authority: String,
    identity: String,
}

/// Why an authority/identity pair failed [`DefinitionRef::new`].
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum InvalidDefinitionComponent {
    /// Authority was empty or exceeded 512 bytes.
    #[error("invalid definition authority")]
    Authority,
    /// Identity was empty or exceeded 512 bytes.
    #[error("invalid definition identity")]
    Identity,
}

impl DefinitionRef {
    /// Validate a non-empty definition selection.
    pub fn new(
        authority: impl Into<String>,
        identity: impl Into<String>,
    ) -> Result<Self, InvalidDefinitionComponent> {
        let (authority, identity) = (authority.into(), identity.into());
        if !valid_selection_identity(&authority) {
            return Err(InvalidDefinitionComponent::Authority);
        }
        if !valid_selection_identity(&identity) {
            return Err(InvalidDefinitionComponent::Identity);
        }
        Ok(Self {
            authority,
            identity,
        })
    }
    /// Publishing authority.
    pub fn authority(&self) -> &str {
        &self.authority
    }
    /// Opaque definition identity.
    pub fn identity(&self) -> &str {
        &self.identity
    }
}

/// Span-free profile selection data; source ranges remain in FSL source tables.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProfileSelection {
    /// Local alias used by declarations.
    pub alias: String,
    /// Selected definition identity.
    pub identity: String,
}
