// SPDX-License-Identifier: AGPL-3.0-or-later
//! `filament-semantic-value`: a shared `no_std` leaf crate above the `filament-exact`
//! kernel.
//!
//! It holds the runtime semantic values that a compiler, an evaluator and a
//! backend share, so the code exists once. Its dependencies are the
//! `filament-exact` kernel, the one RFC 8785 encoder (`quire-canonical`, built
//! without `std`) and `thiserror`. It uses only `core` and `alloc`.
#![no_std]

extern crate alloc;
#[cfg(test)]
extern crate std;

pub mod absence;
pub mod admission;
pub mod bound;
pub mod call;
pub mod catalog;
pub mod checking;
pub mod containment;
pub mod declaration;
pub mod definition;
pub mod enumeration;
pub mod fairness;
pub mod identity_limits;
pub mod incomplete;
pub mod location;
pub mod loss;
pub mod memory;
pub mod model_transition;
pub mod object_closure;
pub mod protocol;
pub mod provenance;
pub mod quantity;
#[doc(hidden)]
pub mod reader_admission;
pub mod relationship_extent;
pub mod selection;
pub mod semantic_node;
pub mod step_simulation;
pub mod stop;
pub mod supplied_membership;
pub mod supplied_stop;
pub mod temporal;
pub mod unit;

#[cfg(test)]
#[path = "../tests/common/mod.rs"]
pub(crate) mod test_identity;
