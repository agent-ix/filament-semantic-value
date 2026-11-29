// SPDX-License-Identifier: AGPL-3.0-or-later
//! Byte limits for canonical identities.

/// The published default of `identity.input_bytes`: 16 MiB (FR-259 B3).
pub const DEFAULT_IDENTITY_INPUT_BYTES: u64 = 16_777_216;

/// The caller's limit on one identity's canonical bytes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct IdentityLimits {
    /// The most canonical bytes one identity may encode to.
    pub input_bytes: u64,
}

impl Default for IdentityLimits {
    fn default() -> Self {
        Self {
            input_bytes: DEFAULT_IDENTITY_INPUT_BYTES,
        }
    }
}

impl IdentityLimits {
    /// These limits with `identity.input_bytes` set to `bound`.
    #[must_use]
    pub const fn with_input_bytes(mut self, bound: u64) -> Self {
        self.input_bytes = bound;
        self
    }
}
