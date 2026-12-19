// SPDX-License-Identifier: AGPL-3.0-or-later
//! Shared bound and validated interval values.

use alloc::string::{String, ToString};
use alloc::vec::Vec;
use filament_exact::{
    order_numbers, Bounds, NodeKey, OrderedOperands, OrderingOperator, Outcome, Rational, Stop,
    StorageBudget,
};
use ix_trace_rs::implements;

/// One unbounded domain of a requested item.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum DomainKey {
    /// A domain inside a node's type.
    Node {
        /// The checked node carrying the domain.
        node: NodeKey,
        /// Child-index path into the type.
        path: Vec<u32>,
    },
    /// A population with no maximum.
    Population {
        /// Canonical member type node.
        member_type: NodeKey,
        /// Population declaration ordinal.
        ordinal: u32,
    },
}

impl DomainKey {
    /// The domain spelled as its node identity text, then `/index` per path step,
    /// or `population N of NODE`.
    pub fn render(&self, bounds: &Bounds, storage: &StorageBudget) -> Result<String, Stop> {
        match self {
            Self::Node { node, path } => {
                let mut text = String::from(node.to_identity_text(bounds, storage)?.as_str());
                for index in path {
                    bounds.poll()?;
                    text.push('/');
                    text.push_str(&index.to_string());
                }
                Ok(text)
            }
            Self::Population {
                member_type,
                ordinal,
            } => Ok(alloc::format!(
                "population {ordinal} of {}",
                member_type.to_identity_text(bounds, storage)?.as_str()
            )),
        }
    }
}

/// Kind of an unbounded domain.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum DomainKind {
    /// Unbounded collection cardinality.
    Collection,
    /// Population without a declared maximum.
    Population,
    /// Unbounded integer range.
    Integer,
    /// Recursive record or tuple type.
    Recursive,
    /// Loop without a finite maximum.
    Loop,
    /// Infinite-trace temporal domain.
    InfiniteTrace,
    /// Unbounded quantity magnitude.
    Quantity,
}

impl DomainKind {
    /// Exact wire spelling.
    #[implements("FR-097-AC-9")]
    pub const fn to_wire(self) -> &'static str {
        match self {
            Self::Collection => "collection",
            Self::Population => "population",
            Self::Integer => "integer",
            Self::Recursive => "recursive",
            Self::Loop => "loop",
            Self::InfiniteTrace => "infinite-trace",
            Self::Quantity => "quantity",
        }
    }
    /// Kind spelled exactly by `wire`, with no normalization.
    #[implements("FR-097-AC-9")]
    pub fn from_wire(wire: &str) -> Option<Self> {
        [
            Self::Collection,
            Self::Population,
            Self::Integer,
            Self::Recursive,
            Self::Loop,
            Self::InfiniteTrace,
            Self::Quantity,
        ]
        .into_iter()
        .find(|kind| kind.to_wire() == wire)
    }

    /// The finite bound kind that can bound this domain, if any.
    #[implements("FR-097-AC-9")]
    pub const fn finite_kind(self) -> Option<FiniteBoundKind> {
        match self {
            Self::Collection | Self::Population => Some(FiniteBoundKind::Cardinality),
            Self::Integer => Some(FiniteBoundKind::IntegerRange),
            Self::Recursive => Some(FiniteBoundKind::Depth),
            Self::Loop | Self::InfiniteTrace | Self::Quantity => None,
        }
    }
}

/// Which finite bound kind can bound a domain.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum FiniteBoundKind {
    /// A collection or population cardinality maximum.
    Cardinality,
    /// An inclusive integer range.
    IntegerRange,
    /// A recursive value type's depth maximum.
    Depth,
}

#[cfg(test)]
mod tests {
    use super::{DomainKind, FiniteBoundKind};
    use ix_trace_rs::trace;

    #[trace("TC-437", "FR-097-AC-9")]
    #[test]
    fn domain_kinds_map_to_their_finite_bound_kind() {
        assert_eq!(
            DomainKind::Collection.finite_kind(),
            Some(FiniteBoundKind::Cardinality)
        );
        assert_eq!(
            DomainKind::Population.finite_kind(),
            Some(FiniteBoundKind::Cardinality)
        );
        assert_eq!(
            DomainKind::Integer.finite_kind(),
            Some(FiniteBoundKind::IntegerRange)
        );
        assert_eq!(
            DomainKind::Recursive.finite_kind(),
            Some(FiniteBoundKind::Depth)
        );
        assert_eq!(DomainKind::Loop.finite_kind(), None);
        assert_eq!(DomainKind::InfiniteTrace.finite_kind(), None);
        assert_eq!(DomainKind::Quantity.finite_kind(), None);
    }
}

/// An inverted finite interval.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[error("temporal interval [{lower}, {upper}] is inverted")]
pub struct InvertedInterval {
    /// Refused lower bound.
    pub lower: u64,
    /// Refused upper bound.
    pub upper: u64,
}

/// Upper end of a temporal interval.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum TemporalUpper {
    /// Inclusive finite upper end.
    Finite(u64),
    /// Open-ended interval.
    Open,
}

/// Validated discrete-time interval.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct TemporalInterval {
    lower: u64,
    upper: TemporalUpper,
}

impl TemporalInterval {
    /// Construct an interval, refusing finite upper bounds below lower.
    #[implements("FR-326-AC-2")]
    pub fn new(lower: u64, upper: TemporalUpper) -> Result<Self, InvertedInterval> {
        if let TemporalUpper::Finite(upper) = upper {
            if lower > upper {
                return Err(InvertedInterval { lower, upper });
            }
        }
        Ok(Self { lower, upper })
    }
    /// Inclusive lower offset.
    pub fn lower(&self) -> u64 {
        self.lower
    }
    /// Upper end.
    pub fn upper(&self) -> TemporalUpper {
        self.upper
    }
}

/// Why a timed interval was refused.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, thiserror::Error)]
pub enum InvalidTimedInterval {
    /// Lower bound is below zero.
    #[error("a timed interval's lower bound is negative")]
    NegativeLower,
    /// `lower > upper`.
    #[error("a timed interval's lower bound exceeds its upper bound")]
    Inverted,
    /// Equal bounds with an open end.
    #[error("a timed interval with equal bounds has an open end")]
    EmptyOpenEnd,
}

/// Why a timed interval was not constructed.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TimedIntervalError {
    /// The bounds are not a valid timed interval.
    Invalid(InvalidTimedInterval),
    /// The check stopped: cancellation, a bound or an allocator denial.
    Stopped(Stop),
}

impl From<InvalidTimedInterval> for TimedIntervalError {
    fn from(invalid: InvalidTimedInterval) -> Self {
        Self::Invalid(invalid)
    }
}

impl From<Stop> for TimedIntervalError {
    fn from(stop: Stop) -> Self {
        Self::Stopped(stop)
    }
}

/// Validated exact-rational timed interval.
#[derive(Debug, Eq, Hash, PartialEq)]
pub struct TimedInterval {
    lower: Rational,
    lower_closed: bool,
    upper: Option<Rational>,
    upper_closed: bool,
}

/// Whether `left` `operator` `right`, under the caller's bounds.
fn ordered(
    operator: OrderingOperator,
    left: &Rational,
    right: &Rational,
    bounds: &Bounds,
    storage: &StorageBudget,
) -> Result<bool, Stop> {
    match order_numbers(
        operator,
        OrderedOperands::Rationals(left, right),
        bounds,
        storage,
    ) {
        Outcome::Completed(verdict) => Ok(verdict),
        Outcome::Stopped(stop) => Err(stop),
    }
}

impl TimedInterval {
    /// Construct a bounded timed interval.
    #[implements("FR-234-AC-2")]
    pub fn new(
        lower: Rational,
        lower_closed: bool,
        upper: Rational,
        upper_closed: bool,
        bounds: &Bounds,
        storage: &StorageBudget,
    ) -> Result<Self, TimedIntervalError> {
        bounds.poll()?;
        if lower.numerator().is_negative() {
            return Err(InvalidTimedInterval::NegativeLower.into());
        }
        if ordered(OrderingOperator::Greater, &lower, &upper, bounds, storage)? {
            return Err(InvalidTimedInterval::Inverted.into());
        }
        if !(lower_closed && upper_closed)
            && ordered(
                OrderingOperator::GreaterOrEqual,
                &lower,
                &upper,
                bounds,
                storage,
            )?
        {
            return Err(InvalidTimedInterval::EmptyOpenEnd.into());
        }
        Ok(Self {
            lower,
            lower_closed,
            upper: Some(upper),
            upper_closed,
        })
    }
    /// Construct `[lower, *)` or `(lower, *)`.
    pub fn unbounded(
        lower: Rational,
        lower_closed: bool,
        bounds: &Bounds,
    ) -> Result<Self, TimedIntervalError> {
        bounds.poll()?;
        if lower.numerator().is_negative() {
            return Err(InvalidTimedInterval::NegativeLower.into());
        }
        Ok(Self {
            lower,
            lower_closed,
            upper: None,
            upper_closed: false,
        })
    }
    /// Lower bound.
    pub fn lower(&self) -> &Rational {
        &self.lower
    }
    /// Whether the lower end is closed.
    pub fn lower_closed(&self) -> bool {
        self.lower_closed
    }
    /// Upper bound, or `None` when unbounded.
    pub fn upper(&self) -> Option<&Rational> {
        self.upper.as_ref()
    }
    /// Whether the upper end is closed.
    pub fn upper_closed(&self) -> bool {
        self.upper_closed
    }
    /// Whether this interval has a finite upper bound.
    pub fn is_bounded(&self) -> bool {
        self.upper.is_some()
    }
    /// Whether this is `[0, *)`.
    pub fn is_whole(&self) -> bool {
        self.upper.is_none() && self.lower_closed && self.lower.is_zero()
    }
    /// Whether this interval is punctual.
    pub fn is_punctual(&self) -> bool {
        self.upper.as_ref() == Some(&self.lower)
    }
    /// Whether `offset` lies in this interval.
    pub fn contains(
        &self,
        offset: &Rational,
        bounds: &Bounds,
        storage: &StorageBudget,
    ) -> Result<bool, Stop> {
        let above = if self.lower_closed {
            ordered(
                OrderingOperator::GreaterOrEqual,
                offset,
                &self.lower,
                bounds,
                storage,
            )?
        } else {
            ordered(
                OrderingOperator::Greater,
                offset,
                &self.lower,
                bounds,
                storage,
            )?
        };
        if !above {
            return Ok(false);
        }
        match &self.upper {
            None => Ok(true),
            Some(upper) if self.upper_closed => ordered(
                OrderingOperator::LessOrEqual,
                offset,
                upper,
                bounds,
                storage,
            ),
            Some(upper) => ordered(OrderingOperator::Less, offset, upper, bounds, storage),
        }
    }
    /// Whether any interval offset is at least `offset`.
    pub fn reaches(
        &self,
        offset: &Rational,
        bounds: &Bounds,
        storage: &StorageBudget,
    ) -> Result<bool, Stop> {
        match &self.upper {
            None => Ok(true),
            Some(upper) if self.upper_closed => ordered(
                OrderingOperator::GreaterOrEqual,
                upper,
                offset,
                bounds,
                storage,
            ),
            Some(upper) => ordered(OrderingOperator::Greater, upper, offset, bounds, storage),
        }
    }
}
