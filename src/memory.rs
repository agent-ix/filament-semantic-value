// SPDX-License-Identifier: AGPL-3.0-or-later
//! Memory model names shared by checked values and evaluators.

/// A `parallel`'s memory model name: `sc`, `tso` or `ra`.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum MemoryModelName {
    /// Interleaving model and default.
    Sc,
    /// Total-store-order model.
    Tso,
    /// Relaxed-memory model.
    Ra,
}

impl MemoryModelName {
    /// The model's spelling in source.
    pub fn label(self) -> &'static str {
        match self {
            Self::Sc => "sc",
            Self::Tso => "tso",
            Self::Ra => "ra",
        }
    }

    /// Whether the model is `tso` or `ra`.
    pub fn is_weak(self) -> bool {
        self != Self::Sc
    }
}
