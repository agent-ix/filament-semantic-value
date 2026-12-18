// SPDX-License-Identifier: AGPL-3.0-or-later
//! Privileged IR-reader materialization. This module is intentionally hidden
//! from ordinary consumer documentation and is never re-exported by a facade.
//! Its public seal/mint remain callable by other Rust crates: the boundary is
//! an audited convention, not language-level cross-crate unforgeability.

#![allow(
    clippy::result_large_err,
    reason = "first denial retains original typed records inline and must not allocate an error box"
)]

use ix_trace_rs::implements;

use crate::native_funding::{FundingFailure, NativeFunding};

use alloc::vec::Vec;
use core::alloc::Layout;
use core::cell::Cell;
use filament_exact::accounting_v2::{Cursor, EventDescriptor, EventKind, SizeIncrement};
use filament_exact::{
    Integer, IntegerReserveError, IntegerSeamV2Error, LimitKind, NodeKey, Rational,
    RationalArithmetic, RationalArithmeticV2Error, RationalReserveError, RationalV2Error,
    ValueCopyV2Error, ValueFundingError,
};

use crate::accounting::GrantStop;
use crate::declaration::{
    materialize_admitted, AdmittedEqualityDecision, CheckedAccounting, CheckedExactError,
    CheckedValueError, EqualityDecisionDescriptor, EqualityUnitDescriptor, EqualityUnitForm,
};
use crate::enumeration::{EnumDeclaration, EnumMemberIndex, EnumValue};
use crate::quantity::{QuantityUnit, UnitTable};
use crate::stop::Stop;
use crate::unit::{AffineArithmetic, CompoundUnit, Dimension, Unit, UnitEdge};

/// The IR reader's convention seal. This public item is not an unforgeable
/// Rust capability; structural API/dependency audits constrain supported use.
#[doc(hidden)]
#[derive(Clone, Copy, Debug)]
pub struct ReaderSeal;

/// A mechanical affine fold event, never a semantic checking step.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AffineStep {
    /// Visiting the original edge before using it.
    Edge,
    /// Multiplying the original scale by the accumulated scale.
    Scale,
    /// Multiplying the accumulated offset by the original scale.
    OffsetScale,
    /// Adding the original offset.
    OffsetAdd,
}

/// The original descriptor position where materialization stopped.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EqualityMaterializationLocus {
    /// A resolved-unit row.
    Unit {
        /// Original row index.
        row: usize,
    },
    /// A normalized dimension term.
    DimensionTerm {
        /// Original unit row.
        row: usize,
        /// Original term index.
        term: usize,
    },
    /// A canonical compound root term.
    CompoundTerm {
        /// Original unit row.
        row: usize,
        /// Original term index.
        term: usize,
    },
    /// An original affine conversion edge and mechanical event.
    Edge {
        /// Original unit row.
        row: usize,
        /// Original edge index.
        edge: usize,
        /// First unpaid or failed event.
        step: AffineStep,
    },
    /// An original enum declaration or one of its cases.
    EnumDeclaration {
        /// Original declaration index.
        row: usize,
        /// Original case index, or the declaration itself.
        case: Option<usize>,
    },
    /// An original already-filtered enum member.
    EnumMember {
        /// Original member index.
        row: usize,
    },
    /// The genuine native member-index root, including an empty root.
    EnumIndex,
    /// The completed decision's publication boundary.
    Decision,
}

/// Stable classification of a materialization failure.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EqualityMaterializationCode {
    /// Caller read-materialization allowance was exhausted.
    Resource,
    /// Exact arithmetic could not produce a value.
    Arithmetic,
    /// A real reservation failed.
    Allocation,
    /// A native allocation/count could not be represented.
    Capacity,
    /// Descriptor form cannot be represented by the supplied UnitId arm.
    IdentityForm,
}

impl EqualityMaterializationCode {
    /// Complete stable materialization-failure catalog.
    pub const ALL: [Self; 5] = [
        Self::Resource,
        Self::Arithmetic,
        Self::Allocation,
        Self::Capacity,
        Self::IdentityForm,
    ];

    /// Stable machine-readable spelling.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Resource => "resource",
            Self::Arithmetic => "arithmetic",
            Self::Allocation => "allocation",
            Self::Capacity => "capacity",
            Self::IdentityForm => "identity_form",
        }
    }

    /// Parse one catalog spelling; unknown spellings are absent.
    pub fn from_code(code: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|entry| entry.as_str() == code)
    }
}

/// No opaque or partial decision is returned on these failures. The caller's
/// Cursor retains its admitted prefix and original pending descriptor.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum EqualityMaterializationError {
    /// The trusted descriptor's representation arm or enum member disagrees
    /// with its original admitted identity or declaration.
    /// No semantic membership, algebra or identity recomputation is performed.
    #[error("equality materialization identity arm mismatch at {locus:?}")]
    IdentityForm {
        /// Original descriptor position.
        locus: EqualityMaterializationLocus,
    },
    /// Original Cursor preflight or commit refusal.
    #[error("equality materialization accounting stopped at {locus:?}: {cause:?}")]
    Accounting {
        /// Original descriptor/event position.
        locus: EqualityMaterializationLocus,
        /// Original accounting stop with the paid prefix and pending descriptor.
        cause: GrantStop,
    },
    /// Original Exact arithmetic stop with its fixed pending descriptor.
    #[error("equality materialization exact arithmetic stopped at {locus:?}: {cause:?}")]
    Exact {
        /// Original descriptor/event position.
        locus: EqualityMaterializationLocus,
        /// Exact failure category.
        cause: CheckedExactError,
        /// Fixed pending descriptor and paid prefix.
        pending: EventDescriptor,
        /// Previously committed counters.
        paid: filament_exact::accounting_v2::PaidSnapshot,
    },
    /// Original exact arithmetic stop, without a fallback value.
    #[error("equality materialization arithmetic failed at {locus:?}: {cause:?}")]
    Arithmetic {
        /// Original descriptor/event position.
        locus: EqualityMaterializationLocus,
        /// Original computation stop.
        cause: Stop,
    },
    /// A fallible reservation's actual additional byte count.
    #[error("equality materialization cannot reserve {requested} bytes at {locus:?}")]
    Allocation {
        /// Original descriptor/event position.
        locus: EqualityMaterializationLocus,
        /// Actual requested bytes.
        requested: usize,
    },
    /// Count/layout arithmetic was impossible before reservation.
    #[error("equality materialization capacity overflow at {locus:?} for {count} entries")]
    Capacity {
        /// Original descriptor/event position.
        locus: EqualityMaterializationLocus,
        /// Unrepresentable entry count.
        count: usize,
    },
}

impl EqualityMaterializationError {
    /// Stable machine-readable classification.
    pub fn code(&self) -> EqualityMaterializationCode {
        match self {
            Self::IdentityForm { .. } => EqualityMaterializationCode::IdentityForm,
            Self::Accounting { .. } => EqualityMaterializationCode::Resource,
            Self::Exact { cause, .. } => exact_materialization_code(cause),
            Self::Arithmetic { .. } => EqualityMaterializationCode::Arithmetic,
            Self::Allocation { .. } => EqualityMaterializationCode::Allocation,
            Self::Capacity { .. } => EqualityMaterializationCode::Capacity,
        }
    }
}

fn exact_materialization_code(cause: &CheckedExactError) -> EqualityMaterializationCode {
    use EqualityMaterializationCode as Code;
    match cause {
        CheckedExactError::IntegerSeam(
            IntegerSeamV2Error::Preflight(_)
            | IntegerSeamV2Error::Admission(_)
            | IntegerSeamV2Error::CancellationObserved,
        )
        | CheckedExactError::ValueCopy(
            ValueCopyV2Error::Preflight(_)
            | ValueCopyV2Error::Admission(_)
            | ValueCopyV2Error::CancellationObserved,
        ) => Code::Resource,
        CheckedExactError::IntegerSeam(IntegerSeamV2Error::Kernel(
            IntegerReserveError::Allocation { .. },
        ))
        | CheckedExactError::ValueCopy(ValueCopyV2Error::Physical(
            ValueFundingError::Allocation { .. },
        ))
        | CheckedExactError::RationalArithmetic(RationalArithmeticV2Error::Arithmetic(
            IntegerReserveError::Allocation { .. },
        )) => Code::Allocation,
        CheckedExactError::IntegerSeam(IntegerSeamV2Error::SizeOverflow)
        | CheckedExactError::ValueCopy(
            ValueCopyV2Error::SizeOverflow
            | ValueCopyV2Error::Physical(ValueFundingError::Capacity { .. }),
        ) => Code::Capacity,
        CheckedExactError::RationalArithmetic(RationalArithmeticV2Error::Normalization(cause))
        | CheckedExactError::RationalOrder(cause) => match cause {
            RationalV2Error::Admission(_)
            | RationalV2Error::Preflight(_)
            | RationalV2Error::CancellationObserved => Code::Resource,
            RationalV2Error::Kernel(RationalReserveError::Reserve(
                IntegerReserveError::Allocation { .. },
            )) => Code::Allocation,
            RationalV2Error::SizeOverflow | RationalV2Error::CapacityBoundExceeded => {
                Code::Capacity
            }
            _ => Code::Arithmetic,
        },
        _ => Code::Arithmetic,
    }
}

/// Native caller control stays separate from the original materialization errors.
#[derive(Debug, Eq, PartialEq, thiserror::Error)]
pub enum EqualityMaterializationFundingError<E: core::error::Error> {
    /// The original caller error and exact active native owner position.
    #[error("equality caller stopped at {locus:?}: {cause}")]
    Caller {
        /// Original descriptor or native root position.
        locus: EqualityMaterializationLocus,
        /// Original error, unchanged.
        cause: E,
    },
    /// Original identity, resource, arithmetic, capacity or allocation failure.
    #[error(transparent)]
    Materialization(#[from] EqualityMaterializationError),
}

struct Materialization<'f, 'a, 'cursor, E> {
    accounting: &'f CheckedAccounting<'a, 'cursor, E>,
    locus: &'f Cell<EqualityMaterializationLocus>,
}

impl<E: core::error::Error> Materialization<'_, '_, '_, E> {
    #[implements("FR-137-AC-3")]
    fn at(&self, locus: EqualityMaterializationLocus) {
        self.locus.set(locus);
    }

    #[implements("FR-137-AC-3", "FR-137-AC-5")]
    fn native_failure(
        &self,
        failure: FundingFailure<CheckedValueError<E>>,
    ) -> EqualityMaterializationFundingError<E> {
        let locus = self.locus.get();
        match failure {
            FundingFailure::Caller(cause) => self.checked(cause),
            FundingFailure::Storage(crate::declaration::StorageFailure::Allocation(request)) => {
                EqualityMaterializationError::Allocation {
                    locus,
                    requested: request.amount(),
                }
                .into()
            }
            FundingFailure::Storage(crate::declaration::StorageFailure::Capacity(request)) => {
                EqualityMaterializationError::Capacity {
                    locus,
                    count: request.amount(),
                }
                .into()
            }
        }
    }

    #[implements("FR-137-AC-4", "FR-137-AC-5")]
    fn native<T>(
        &self,
        operation: impl FnOnce(
            &NativeFunding<'_, CheckedValueError<E>>,
        ) -> Result<T, FundingFailure<CheckedValueError<E>>>,
    ) -> Result<T, EqualityMaterializationFundingError<E>> {
        self.accounting
            .native(operation)
            .map_err(|failure| self.checked(failure))
    }

    #[implements("FR-137-AC-3", "FR-137-AC-5")]
    fn checked(&self, cause: CheckedValueError<E>) -> EqualityMaterializationFundingError<E> {
        let locus = self.locus.get();
        match cause {
            CheckedValueError::Accounting(cause) => {
                EqualityMaterializationError::Accounting { locus, cause }.into()
            }
            CheckedValueError::Exact {
                error,
                pending,
                paid,
            } => EqualityMaterializationError::Exact {
                locus,
                cause: error,
                pending,
                paid,
            }
            .into(),
            CheckedValueError::Semantic(cause) => {
                EqualityMaterializationError::Arithmetic { locus, cause }.into()
            }
            CheckedValueError::Native(filament_exact::ValueFundingError::Policy(cause)) => {
                EqualityMaterializationFundingError::Caller { locus, cause }
            }
            CheckedValueError::Native(ValueFundingError::Allocation { requested }) => {
                EqualityMaterializationError::Allocation { locus, requested }.into()
            }
            CheckedValueError::Native(ValueFundingError::Capacity { requested }) => {
                EqualityMaterializationError::Capacity {
                    locus,
                    count: requested,
                }
                .into()
            }
        }
    }

    #[implements("FR-137-AC-3", "FR-137-AC-5")]
    fn charge(
        &self,
        kind: EventKind,
        work: u64,
        sizes: Vec<SizeIncrement>,
        locus: EqualityMaterializationLocus,
    ) -> Result<(), EqualityMaterializationFundingError<E>> {
        self.at(locus);
        self.accounting
            .grant(kind, work, 0, sizes)
            .map_err(|failure| self.checked(failure))
    }

    #[implements("FR-137-AC-3", "FR-137-AC-4", "FR-137-AC-5")]
    fn reserved<T>(&self, count: usize) -> Result<Vec<T>, EqualityMaterializationFundingError<E>> {
        Layout::array::<T>(count).map_err(|_| EqualityMaterializationError::Capacity {
            locus: self.locus.get(),
            count,
        })?;
        self.native(|funding| funding.vector(count))
    }
}

#[derive(Clone, Copy)]
enum TermKind {
    Dimension,
    Compound,
}

#[implements("FR-137-AC-3")]
fn term_locus(row: usize, term: usize, kind: TermKind) -> EqualityMaterializationLocus {
    match kind {
        TermKind::Dimension => EqualityMaterializationLocus::DimensionTerm { row, term },
        TermKind::Compound => EqualityMaterializationLocus::CompoundTerm { row, term },
    }
}

#[implements("FR-137-AC-3", "FR-137-AC-4", "FR-137-AC-5")]
fn terms<E: core::error::Error>(
    source: &[(NodeKey, Integer)],
    row: usize,
    kind: TermKind,
    control: &Materialization<'_, '_, '_, E>,
) -> Result<Vec<(NodeKey, Integer)>, EqualityMaterializationFundingError<E>> {
    control.at(EqualityMaterializationLocus::Unit { row });
    let mut values = control.reserved(source.len())?;
    let mut original = source.iter();
    while let Some((_, exponent)) = original.as_slice().first() {
        let term = source.len() - original.len();
        let locus = term_locus(row, term, kind);
        control.charge(
            EventKind::CollectionVisit,
            1,
            alloc::vec![SizeIncrement {
                kind: LimitKind::IntegerBits,
                amount: exponent.magnitude_bits(),
            }],
            locus,
        )?;
        let (key, exponent) = original
            .next()
            .expect("nonempty original terms have a next term");
        let exponent = control
            .accounting
            .copy_integer(exponent)
            .map_err(|failure| control.checked(failure))?;
        let key = control.native(|funding| funding.node(key))?;
        control.native(|funding| {
            funding.push_with_retention(
                &mut values,
                (key, exponent),
                filament_exact::ValueRetention::Temporary,
            )
        })?;
    }
    Ok(values)
}

#[implements("FR-137-AC-3", "FR-137-AC-4", "FR-137-AC-5")]
fn dimension<E: core::error::Error>(
    source: &[(NodeKey, Integer)],
    row: usize,
    control: &Materialization<'_, '_, '_, E>,
) -> Result<Dimension, EqualityMaterializationFundingError<E>> {
    let values = terms(source, row, TermKind::Dimension, control)?;
    control.native(|funding| {
        Dimension::from_admitted_with_funding(values, funding, &mut |term| {
            control.at(term_locus(row, term, TermKind::Dimension))
        })
    })
}

struct AccountedAffine<'m, 'f, 'a, 'cursor, E> {
    control: &'m Materialization<'f, 'a, 'cursor, E>,
    row: usize,
    edge: usize,
    multiplication: usize,
}

impl<E: core::error::Error> AccountedAffine<'_, '_, '_, '_, E> {
    #[implements("FR-137-AC-3", "FR-137-AC-5")]
    fn event(
        &mut self,
        operation: RationalArithmetic<'_>,
        step: AffineStep,
    ) -> Result<Rational, EqualityMaterializationFundingError<E>> {
        self.control.at(EqualityMaterializationLocus::Edge {
            row: self.row,
            edge: self.edge,
            step,
        });
        crate::quantity::rational_event_accounted(operation, self.control.accounting)
            .map_err(|failure| self.control.checked(failure))
    }
}

impl<E: core::error::Error> AffineArithmetic for AccountedAffine<'_, '_, '_, '_, E> {
    type Error = EqualityMaterializationFundingError<E>;
    #[implements("FR-137-AC-3", "FR-137-AC-5")]
    fn multiply(&mut self, left: &Rational, right: &Rational) -> Result<Rational, Self::Error> {
        let step = if self.multiplication == 0 {
            AffineStep::Scale
        } else {
            AffineStep::OffsetScale
        };
        self.multiplication += 1;
        self.event(RationalArithmetic::Multiply(left, right), step)
    }
    #[implements("FR-137-AC-3", "FR-137-AC-5")]
    fn add(&mut self, left: &Rational, right: &Rational) -> Result<Rational, Self::Error> {
        self.event(RationalArithmetic::Add(left, right), AffineStep::OffsetAdd)
    }
}

#[implements("FR-137-AC-3", "FR-137-AC-4", "FR-137-AC-5")]
fn unit<E: core::error::Error>(
    source: &EqualityUnitDescriptor,
    row: usize,
    edges: &mut u64,
    control: &Materialization<'_, '_, '_, E>,
) -> Result<QuantityUnit, EqualityMaterializationFundingError<E>> {
    let locus = EqualityMaterializationLocus::Unit { row };
    match &source.form {
        EqualityUnitForm::Declared {
            dimension_node,
            dimension_terms,
            path,
        } => {
            control.charge(EventKind::Lookup, 1, Vec::new(), locus)?;
            let key = source
                .id
                .declared_key()
                .ok_or(EqualityMaterializationError::IdentityForm { locus })?;
            let root = path.last().map_or(key, |edge| &edge.target);
            let dimension = dimension(dimension_terms, row, control)?;
            control.at(locus);
            let mut native_path = control.reserved(path.len())?;
            let mut canonical = control.native(UnitEdge::identity_with_funding)?;
            let mut originals = path.iter();
            while let Some(original) = originals.as_slice().first() {
                let edge = path.len() - originals.len();
                let locus = EqualityMaterializationLocus::Edge {
                    row,
                    edge,
                    step: AffineStep::Edge,
                };
                let next_edge_count =
                    edges
                        .checked_add(1)
                        .ok_or(EqualityMaterializationError::Capacity {
                            locus,
                            count: usize::MAX,
                        })?;
                control.charge(
                    EventKind::UnitPathEdge,
                    1,
                    alloc::vec![
                        SizeIncrement {
                            kind: LimitKind::UnitEdges,
                            amount: next_edge_count,
                        },
                        SizeIncrement {
                            kind: LimitKind::IntegerBits,
                            amount: original
                                .scale
                                .max_part_bits()
                                .max(original.offset.max_part_bits()),
                        },
                    ],
                    locus,
                )?;
                *edges = next_edge_count;
                let original = originals
                    .next()
                    .expect("nonempty original path has a next edge");
                let native = UnitEdge::from_admitted(
                    control
                        .accounting
                        .copy_rational(&original.scale)
                        .map_err(|failure| control.checked(failure))?,
                    control
                        .accounting
                        .copy_rational(&original.offset)
                        .map_err(|failure| control.checked(failure))?,
                );
                canonical = canonical.followed_by(
                    &native,
                    &mut AccountedAffine {
                        control,
                        row,
                        edge,
                        multiplication: 0,
                    },
                )?;
                control.at(locus);
                control.native(|funding| funding.push(&mut native_path, native))?;
            }
            control.at(locus);
            let native = control.native(|funding| {
                Unit::from_admitted_by(funding, || {
                    Ok((
                        funding.node(key)?,
                        funding.node(dimension_node)?,
                        dimension,
                        funding.node(root)?,
                        native_path,
                        canonical,
                    ))
                })
            })?;
            control
                .native(|funding| funding.boxed(native))
                .map(QuantityUnit::Declared)
        }
        EqualityUnitForm::Compound { dimension_terms } => {
            control.charge(EventKind::Lookup, 1, Vec::new(), locus)?;
            let roots = source
                .id
                .compound_terms()
                .ok_or(EqualityMaterializationError::IdentityForm { locus })?;
            let dimension = dimension(dimension_terms, row, control)?;
            let roots = terms(roots, row, TermKind::Compound, control)?;
            control
                .native(|funding| {
                    CompoundUnit::from_admitted_with_funding(
                        roots,
                        dimension,
                        funding,
                        &mut |term| control.at(term_locus(row, term, TermKind::Compound)),
                    )
                })
                .map(QuantityUnit::Compound)
        }
    }
}

/// Materialize only facts already joined/admitted by the original IR reader.
/// The original caller Cursor admits all materialization events. This ordinary
/// route permits native requests through the same owner as the funded route.
/// # Errors
/// Returns the original resource/arithmetic/storage/identity failure and locus.
#[doc(hidden)]
#[implements("FR-137-AC-3", "FR-137-AC-6")]
pub fn mint_admitted_equality_decision(
    seal: ReaderSeal,
    descriptor: EqualityDecisionDescriptor,
    cursor: &mut Cursor<'_>,
    describe: &dyn Fn(u64) -> EventDescriptor,
) -> Result<AdmittedEqualityDecision, EqualityMaterializationError> {
    match mint_admitted_equality_decision_with_funding(
        seal,
        descriptor,
        cursor,
        describe,
        &mut |_, _| Ok::<_, core::convert::Infallible>(()),
    ) {
        Ok(value) => Ok(value),
        Err(EqualityMaterializationFundingError::Materialization(error)) => Err(error),
        Err(EqualityMaterializationFundingError::Caller { cause, .. }) => match cause {},
    }
}

/// Admit the original privileged reader's materialization before native work,
/// initialization, reference acquisition and allocation. The descriptor moves
/// once; no partial decision is returned. This remains the audited IR-reader
/// boundary and must not be re-exported through consumer facades.
/// # Errors
/// Returns the exact caller error with its current native locus, or the
/// original typed materialization failure. All ordered accounting grants
/// remain on `cursor`, including its first pending descriptor on refusal.
#[doc(hidden)]
#[implements("FR-137-AC-3", "FR-137-AC-4", "FR-137-AC-5", "FR-137-AC-6")]
pub fn mint_admitted_equality_decision_with_funding<E: core::error::Error>(
    _seal: ReaderSeal,
    descriptor: EqualityDecisionDescriptor,
    cursor: &mut Cursor<'_>,
    describe: &dyn Fn(u64) -> EventDescriptor,
    before: &mut impl FnMut(
        EqualityMaterializationLocus,
        filament_exact::ValueFundingRequest,
    ) -> Result<(), E>,
) -> Result<AdmittedEqualityDecision, EqualityMaterializationFundingError<E>> {
    let locus = Cell::new(EqualityMaterializationLocus::Decision);
    let mut original = |request| before(locus.get(), request);
    let accounting = CheckedAccounting::new(cursor, describe, &mut original);
    let control = Materialization {
        accounting: &accounting,
        locus: &locus,
    };
    materialize(descriptor, &control)
}

#[implements("FR-137-AC-3", "FR-137-AC-4", "FR-137-AC-5")]
fn materialize<E: core::error::Error>(
    mut descriptor: EqualityDecisionDescriptor,
    control: &Materialization<'_, '_, '_, E>,
) -> Result<AdmittedEqualityDecision, EqualityMaterializationFundingError<E>> {
    let mut units = UnitTable::default();
    let mut edges = 0;
    let mut original_units = descriptor.units.iter();
    while !original_units.as_slice().is_empty() {
        let row = descriptor.units.len() - original_units.len();
        control.charge(
            EventKind::CollectionVisit,
            1,
            Vec::new(),
            EqualityMaterializationLocus::Unit { row },
        )?;
        let original = original_units
            .next()
            .expect("nonempty original units have a next row");
        control.native(|funding| {
            Ok(units.insert_materialized(
                &original.id,
                funding,
                &|failure| control.native_failure(failure),
                || unit(original, row, &mut edges, control),
            ))
        })??;
    }
    control.at(EqualityMaterializationLocus::EnumDeclaration { row: 0, case: None });
    let mut declarations: Vec<EnumDeclaration> =
        control.reserved(descriptor.enum_declarations.len())?;
    let mut originals = core::mem::take(&mut descriptor.enum_declarations).into_iter();
    while !originals.as_slice().is_empty() {
        let row = declarations.len();
        let locus = EqualityMaterializationLocus::EnumDeclaration { row, case: None };
        control.charge(EventKind::CollectionVisit, 1, Vec::new(), locus)?;
        let original = originals
            .next()
            .expect("a nonempty original declaration iterator has a next row");
        for case in 0..original.members.len() {
            let locus = EqualityMaterializationLocus::EnumDeclaration {
                row,
                case: Some(case),
            };
            control.charge(EventKind::CollectionVisit, 1, Vec::new(), locus)?;
        }
        control.at(EqualityMaterializationLocus::EnumDeclaration { row, case: None });
        let declaration = control.native(|funding| {
            EnumDeclaration::from_admitted_with_funding(
                original.key,
                original.ordered,
                original.members,
                funding,
            )
        })?;
        control.native(|funding| funding.push(&mut declarations, declaration))?;
    }
    control.at(EqualityMaterializationLocus::EnumIndex);
    let mut members = control.native(EnumMemberIndex::empty_with_funding)?;
    let mut original_members = descriptor.enum_members.iter();
    while let Some(original) = original_members.as_slice().first() {
        let row = descriptor.enum_members.len() - original_members.len();
        let locus = EqualityMaterializationLocus::EnumMember { row };
        control.charge(
            EventKind::CollectionVisit,
            1,
            alloc::vec![SizeIncrement {
                kind: LimitKind::TextInputBytes,
                amount: u64::try_from(original.case.len()).map_err(|_| {
                    EqualityMaterializationError::Capacity {
                        locus,
                        count: original.case.len(),
                    }
                })?,
            }],
            locus,
        )?;
        let original = original_members
            .next()
            .expect("nonempty original members have a next row");
        let mut declaration: Option<&EnumDeclaration> = None;
        let mut candidates = declarations.iter();
        while !candidates.as_slice().is_empty() {
            control.charge(EventKind::Lookup, 1, Vec::new(), locus)?;
            let candidate = candidates
                .next()
                .expect("nonempty native declarations have a next row");
            if !control
                .native(|funding| funding.compare(candidate.key_ref(), &original.declaration))?
                .is_eq()
            {
                continue;
            }
            if let Some(selected) = declaration {
                if !control.native(|funding| selected.same_with_funding(candidate, funding))? {
                    return Err(EqualityMaterializationError::IdentityForm { locus }.into());
                }
            } else {
                declaration = Some(candidate);
            }
        }
        let declaration =
            declaration.ok_or(EqualityMaterializationError::IdentityForm { locus })?;
        control.charge(EventKind::Lookup, 1, Vec::new(), locus)?;
        if declaration.is_ordered() != original.ordered {
            return Err(EqualityMaterializationError::IdentityForm { locus }.into());
        }
        let valid_case = match declaration.members().get(original.position) {
            Some(case) => control
                .native(|funding| funding.compare(case.as_str(), original.case.as_ref()))?
                .is_eq(),
            None => false,
        };
        if !valid_case {
            return Err(EqualityMaterializationError::IdentityForm { locus }.into());
        }
        control.native(|funding| {
            members.record_materialized(&original.variant, funding, || {
                let member = funding.node(&original.member)?;
                let case = funding.text(&original.case)?;
                EnumValue::from_admitted_with_funding(
                    declaration,
                    member,
                    original.position,
                    case,
                    funding,
                )
            })
        })?;
    }
    control.charge(
        EventKind::Span,
        1,
        Vec::new(),
        EqualityMaterializationLocus::Decision,
    )?;
    Ok(materialize_admitted(
        descriptor,
        units,
        members,
        declarations,
    ))
}
