// SPDX-License-Identifier: AGPL-3.0-or-later
//! The checking call surface: how a standalone expression is checked
//! ([`CheckMode`]) and the node admission limits a checker declares before
//! accepting a package ([`CheckingLimits`], FSL NFR-011). A checker consumes these;
//! a backend names them when it calls checked code.

/// How a standalone expression is checked.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum CheckMode {
    /// Linking: typing and every static definedness obligation.
    Linked,
    /// Direct kernel evaluation over supplied values: typing only, so an
    /// empty `reduce` or `value(none)` is a located undefined outcome.
    Kernel,
}

/// FSL NFR-011's default checking node ceiling: twice FSL NFR-001's default
/// syntax-node ceiling (50,000). It is one budget for the typed expression
/// nodes and FSL FR-093's text and recursion leaves together; the factor of two
/// is the rationale for its size, not a split the checker enforces.
pub const DEFAULT_CHECKING_NODES: u64 = 100_000;

/// FSL NFR-011's default per-declaration preimage byte ceiling: FSL NFR-007's
/// default package byte ceiling (16 MiB).
pub const DEFAULT_CHECKING_INPUT_BYTES: u64 = 16_777_216;

/// FSL NFR-011's default rational bit ceiling (`s3.rational_bits`): the
/// largest bit length of any numerator or denominator the checker's exact
/// rational arithmetic admits.
pub const DEFAULT_CHECKING_RATIONAL_BITS: u64 = 65_536;

/// The node admission limits this checker declares before accepting a
/// package (FSL NFR-011). Every ceiling is used as given, above or below its
/// default: an implementation ceiling is not a domain bound (FSL NFR-001). A
/// checked package records the limits it was checked under (the checked
/// graph's `effective_limits`).
///
/// Nesting depth is not a limit: every checking walk runs over
/// an explicit heap stack whose growth these ceilings charge, so an
/// expression or a type of any depth checks within them (FSL FR-258).
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct CheckingLimits {
    nodes: u64,
    /// The checked-family contract's own preimage byte-length bound (the
    /// checked family's `StageLimits::input_bytes`, its one
    /// caller-configurable knob). Defaults to
    /// [`DEFAULT_CHECKING_INPUT_BYTES`]; [`Self::with_input_bytes`] sets it.
    input_bytes: u64,
    /// The largest bit length of a rational numerator or denominator the
    /// checker admits (`s3.rational_bits`). Defaults to
    /// [`DEFAULT_CHECKING_RATIONAL_BITS`]; [`Self::with_rational_bits`] sets it.
    rational_bits: u64,
}

impl CheckingLimits {
    /// Admit at most `nodes` expression nodes and text-leaf units per
    /// checked package or expression (`s3.nodes`), with the default
    /// input-byte ceiling. Any node count is admitted.
    pub fn new(nodes: u64) -> Self {
        Self {
            nodes,
            ..Self::default()
        }
    }

    /// These limits with the node ceiling (`s3.nodes`) set to `nodes` and
    /// every other ceiling kept.
    #[must_use]
    pub fn with_nodes(mut self, nodes: u64) -> Self {
        self.nodes = nodes;
        self
    }

    /// The declared node limit.
    pub fn nodes(self) -> u64 {
        self.nodes
    }

    /// The checked-family contract's own preimage byte-length bound.
    pub fn input_bytes(self) -> u64 {
        self.input_bytes
    }

    /// Bound the checked-family contract's own preimage byte length:
    /// a declaration whose parsed structure encodes to more than
    /// `input_bytes` refuses with a `Limit` outcome naming
    /// `CheckingLimitKind::InputBytes`, before the identity it would have
    /// minted is ever used.
    #[must_use]
    pub fn with_input_bytes(mut self, input_bytes: u64) -> Self {
        self.input_bytes = input_bytes;
        self
    }

    /// The largest rational numerator or denominator bit length admitted.
    pub fn rational_bits(self) -> u64 {
        self.rational_bits
    }

    /// Bound the bit length of any rational numerator or denominator the
    /// checker's exact arithmetic produces (`s3.rational_bits`); a larger
    /// value refuses naming this bound.
    #[must_use]
    pub fn with_rational_bits(mut self, rational_bits: u64) -> Self {
        self.rational_bits = rational_bits;
        self
    }
}

impl Default for CheckingLimits {
    /// FSL NFR-011's default ceilings: [`DEFAULT_CHECKING_NODES`] nodes,
    /// [`DEFAULT_CHECKING_INPUT_BYTES`] input bytes.
    fn default() -> Self {
        Self {
            nodes: DEFAULT_CHECKING_NODES,
            input_bytes: DEFAULT_CHECKING_INPUT_BYTES,
            rational_bits: DEFAULT_CHECKING_RATIONAL_BITS,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ix_trace_rs::trace;

    /// `new` admits any node count and keeps the default byte ceiling.
    #[test]
    fn new_admits_any_node_count() {
        for nodes in [0, 1, u64::MAX] {
            let limits = CheckingLimits::new(nodes);
            assert_eq!(limits.nodes(), nodes);
            assert_eq!(limits.input_bytes(), DEFAULT_CHECKING_INPUT_BYTES);
        }
    }

    /// Each builder, applied alone to a base with distinct ceilings,
    /// changes only its own ceiling.
    #[trace("TC-905", "FR-107-AC-1")]
    #[test]
    fn builders_set_only_their_own_ceiling() {
        let base = CheckingLimits::new(3)
            .with_input_bytes(7)
            .with_rational_bits(15);
        let read = |limits: CheckingLimits| {
            (
                limits.nodes(),
                limits.input_bytes(),
                limits.rational_bits(),
            )
        };
        assert_eq!(read(base), (3, 7, 15));
        assert_eq!(read(base.with_input_bytes(11)), (3, 11, 15));
        assert_eq!(read(base.with_nodes(5)), (5, 7, 15));
        assert_eq!(read(base.with_rational_bits(17)), (3, 7, 17));
        assert_eq!(CheckingLimits::default().rational_bits(), 65_536);
    }
}
