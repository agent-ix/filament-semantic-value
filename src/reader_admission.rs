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

use crate::native_funding::{FundedStop, FundingFailure, NativeFunding};

use alloc::vec::Vec;
use core::alloc::Layout;
use core::cell::Cell;
use filament_exact::{
    Charge, ChargePoint, Incomplete, Integer, LimitKind, Meter, NodeKey, Rational,
    RationalArithmetic,
};

use crate::declaration::{
    materialize_admitted, AdmittedEqualityDecision, EqualityDecisionDescriptor,
    EqualityUnitDescriptor, EqualityUnitForm,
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
/// read meter retains its admitted prefix and original first denied charge.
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
    /// Original typed meter denial, without a manufactured semantic refusal.
    #[error("equality materialization exhausted at {locus:?}: {cause:?}")]
    Resource {
        /// Original descriptor/event position.
        locus: EqualityMaterializationLocus,
        /// Original scalar resource record.
        cause: Incomplete,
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
            Self::Resource { .. } => EqualityMaterializationCode::Resource,
            Self::Arithmetic { .. } => EqualityMaterializationCode::Arithmetic,
            Self::Allocation { .. } => EqualityMaterializationCode::Allocation,
            Self::Capacity { .. } => EqualityMaterializationCode::Capacity,
        }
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

struct Materialization<'f, 'a, E> {
    funding: &'f NativeFunding<'a, E>,
    locus: &'f Cell<EqualityMaterializationLocus>,
}

impl<E: core::error::Error> Materialization<'_, '_, E> {
    #[implements("FR-137-AC-3")]
    fn at(&self, locus: EqualityMaterializationLocus) {
        self.locus.set(locus);
    }

    #[implements("FR-137-AC-3", "FR-137-AC-5")]
    fn native(&self, failure: FundingFailure<E>) -> EqualityMaterializationFundingError<E> {
        let locus = self.locus.get();
        match failure {
            FundingFailure::Caller(cause) => {
                EqualityMaterializationFundingError::Caller { locus, cause }
            }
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

    #[implements("FR-137-AC-3", "FR-137-AC-5")]
    fn stopped(&self, failure: FundedStop<E>) -> EqualityMaterializationFundingError<E> {
        let locus = self.locus.get();
        match failure {
            FundedStop::Funding(failure) => self.native(failure),
            FundedStop::Semantic(Stop::Incomplete(cause)) => {
                EqualityMaterializationError::Resource { locus, cause }.into()
            }
            FundedStop::Semantic(cause @ (Stop::Undefined(_) | Stop::Refused(_))) => {
                EqualityMaterializationError::Arithmetic { locus, cause }.into()
            }
        }
    }

    #[implements("FR-137-AC-3", "FR-137-AC-5")]
    fn work(&self) -> Result<(), EqualityMaterializationFundingError<E>> {
        self.funding.work(1).map_err(|failure| self.native(failure))
    }

    #[implements("FR-137-AC-3", "FR-137-AC-5")]
    fn charge(
        &self,
        meter: &mut Meter,
        event: Charge,
        locus: EqualityMaterializationLocus,
    ) -> Result<(), EqualityMaterializationFundingError<E>> {
        self.at(locus);
        self.funding
            .charge(meter, event)
            .map_err(|failure| self.stopped(failure))
    }

    #[implements("FR-137-AC-3", "FR-137-AC-4", "FR-137-AC-5")]
    fn reserved<T>(&self, count: usize) -> Result<Vec<T>, EqualityMaterializationFundingError<E>> {
        Layout::array::<T>(count).map_err(|_| EqualityMaterializationError::Capacity {
            locus: self.locus.get(),
            count,
        })?;
        self.funding
            .vector(count)
            .map_err(|failure| self.native(failure))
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
    meter: &mut Meter,
    control: &Materialization<'_, '_, E>,
) -> Result<Vec<(NodeKey, Integer)>, EqualityMaterializationFundingError<E>> {
    control.at(EqualityMaterializationLocus::Unit { row });
    let mut values = control.reserved(source.len())?;
    let mut original = source.iter();
    while !original.as_slice().is_empty() {
        let term = source.len() - original.len();
        let locus = term_locus(row, term, kind);
        control.at(locus);
        control.work()?;
        let (key, exponent) = original
            .next()
            .expect("nonempty original terms have a next term");
        control.charge(
            meter,
            Charge::new(ChargePoint::UnitIdentityRead)
                .size(LimitKind::IntegerBits, exponent.magnitude_bits()),
            locus,
        )?;
        let exponent = control
            .funding
            .integer(exponent)
            .map_err(|failure| control.native(failure))?;
        let key = control
            .funding
            .node(key)
            .map_err(|failure| control.native(failure))?;
        control
            .funding
            .push_with_retention(
                &mut values,
                (key, exponent),
                filament_exact::ValueRetention::Temporary,
            )
            .map_err(|failure| control.native(failure))?;
    }
    Ok(values)
}

#[implements("FR-137-AC-3", "FR-137-AC-4", "FR-137-AC-5")]
fn dimension<E: core::error::Error>(
    source: &[(NodeKey, Integer)],
    row: usize,
    meter: &mut Meter,
    control: &Materialization<'_, '_, E>,
) -> Result<Dimension, EqualityMaterializationFundingError<E>> {
    let values = terms(source, row, TermKind::Dimension, meter, control)?;
    Dimension::from_admitted_with_funding(values, control.funding, &mut |term| {
        control.at(term_locus(row, term, TermKind::Dimension))
    })
    .map_err(|failure| control.native(failure))
}

struct MeteredAffine<'m, 'f, 'a, E> {
    meter: &'m mut Meter,
    control: &'m Materialization<'f, 'a, E>,
    row: usize,
    edge: usize,
    multiplication: usize,
}

impl<E: core::error::Error> MeteredAffine<'_, '_, '_, E> {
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
        crate::quantity::rational_event_with_funding(operation, self.meter, self.control.funding)
            .map_err(|failure| self.control.stopped(failure))
    }
}

impl<E: core::error::Error> AffineArithmetic for MeteredAffine<'_, '_, '_, E> {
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
    meter: &mut Meter,
    control: &Materialization<'_, '_, E>,
) -> Result<QuantityUnit, EqualityMaterializationFundingError<E>> {
    let locus = EqualityMaterializationLocus::Unit { row };
    control.charge(meter, Charge::new(ChargePoint::UnitIdentityRead), locus)?;
    match &source.form {
        EqualityUnitForm::Declared {
            dimension_node,
            dimension_terms,
            path,
        } => {
            control.work()?;
            let key = source
                .id
                .declared_key()
                .ok_or(EqualityMaterializationError::IdentityForm { locus })?;
            let root = path.last().map_or(key, |edge| &edge.target);
            let dimension = dimension(dimension_terms, row, meter, control)?;
            control.at(locus);
            let mut native_path = control.reserved(path.len())?;
            let mut canonical = UnitEdge::identity_with_funding(control.funding)
                .map_err(|failure| control.native(failure))?;
            let mut originals = path.iter();
            while !originals.as_slice().is_empty() {
                let edge = path.len() - originals.len();
                let locus = EqualityMaterializationLocus::Edge {
                    row,
                    edge,
                    step: AffineStep::Edge,
                };
                control.at(locus);
                control.work()?;
                let original = originals
                    .next()
                    .expect("nonempty original path has a next edge");
                *edges = edges
                    .checked_add(1)
                    .ok_or(EqualityMaterializationError::Capacity {
                        locus,
                        count: usize::MAX,
                    })?;
                control.charge(
                    meter,
                    Charge::new(ChargePoint::UnitEdge)
                        .size(LimitKind::UnitEdges, *edges)
                        .size(
                            LimitKind::IntegerBits,
                            original
                                .scale
                                .max_part_bits()
                                .max(original.offset.max_part_bits()),
                        ),
                    locus,
                )?;
                let native = UnitEdge::from_admitted(
                    control
                        .funding
                        .rational(&original.scale)
                        .map_err(|failure| control.native(failure))?,
                    control
                        .funding
                        .rational(&original.offset)
                        .map_err(|failure| control.native(failure))?,
                );
                canonical = canonical.followed_by(
                    &native,
                    &mut MeteredAffine {
                        meter,
                        control,
                        row,
                        edge,
                        multiplication: 0,
                    },
                )?;
                control.at(locus);
                control
                .funding
                    .push(&mut native_path, native)
                    .map_err(|failure| control.native(failure))?;
            }
            control.at(locus);
            let native = Unit::from_admitted_by(control.funding, || {
                Ok((
                    control.funding.node(key)?,
                    control.funding.node(dimension_node)?,
                    dimension,
                    control.funding.node(root)?,
                    native_path,
                    canonical,
                ))
            })
            .map_err(|failure| control.native(failure))?;
            control
                .funding
                .boxed(native)
                .map(QuantityUnit::Declared)
                .map_err(|failure| control.native(failure))
        }
        EqualityUnitForm::Compound { dimension_terms } => {
            control.work()?;
            let roots = source
                .id
                .compound_terms()
                .ok_or(EqualityMaterializationError::IdentityForm { locus })?;
            let dimension = dimension(dimension_terms, row, meter, control)?;
            let roots = terms(roots, row, TermKind::Compound, meter, control)?;
            CompoundUnit::from_admitted_with_funding(
                roots,
                dimension,
                control.funding,
                &mut |term| control.at(term_locus(row, term, TermKind::Compound)),
            )
            .map(QuantityUnit::Compound)
            .map_err(|failure| control.native(failure))
        }
    }
}

/// Materialize only facts already joined/admitted by the original IR reader.
/// The remaining semantic meter is unchanged; this ordinary route permits
/// mechanical control through the same native owner as the funded route.
/// # Errors
/// Returns the original resource/arithmetic/storage/identity failure and locus.
#[doc(hidden)]
#[implements("FR-137-AC-3", "FR-137-AC-6")]
pub fn mint_admitted_equality_decision(
    seal: ReaderSeal,
    descriptor: EqualityDecisionDescriptor,
    meter: &mut Meter,
) -> Result<AdmittedEqualityDecision, EqualityMaterializationError> {
    match mint_admitted_equality_decision_with_funding(seal, descriptor, meter, &mut |_, _| {
        Ok::<_, core::convert::Infallible>(())
    }) {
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
/// original typed materialization failure. All original scalar limits and
/// ordered semantic charges remain on `meter`.
#[doc(hidden)]
#[implements("FR-137-AC-3", "FR-137-AC-4", "FR-137-AC-5", "FR-137-AC-6")]
pub fn mint_admitted_equality_decision_with_funding<E: core::error::Error>(
    _seal: ReaderSeal,
    descriptor: EqualityDecisionDescriptor,
    meter: &mut Meter,
    before: &mut impl FnMut(
        EqualityMaterializationLocus,
        filament_exact::ValueFundingRequest,
    ) -> Result<(), E>,
) -> Result<AdmittedEqualityDecision, EqualityMaterializationFundingError<E>> {
    let locus = Cell::new(EqualityMaterializationLocus::Decision);
    let mut original = |request| before(locus.get(), request);
    let funding = NativeFunding::new(&mut original);
    let control = Materialization {
        funding: &funding,
        locus: &locus,
    };
    materialize(descriptor, meter, &control)
}

#[implements("FR-137-AC-3", "FR-137-AC-4", "FR-137-AC-5")]
fn materialize<E: core::error::Error>(
    mut descriptor: EqualityDecisionDescriptor,
    meter: &mut Meter,
    control: &Materialization<'_, '_, E>,
) -> Result<AdmittedEqualityDecision, EqualityMaterializationFundingError<E>> {
    let mut units = UnitTable::default();
    let mut edges = 0;
    let mut original_units = descriptor.units.iter();
    while !original_units.as_slice().is_empty() {
        let row = descriptor.units.len() - original_units.len();
        control.at(EqualityMaterializationLocus::Unit { row });
        control.work()?;
        let original = original_units
            .next()
            .expect("nonempty original units have a next row");
        units.insert_materialized(
            &original.id,
            control.funding,
            &|failure| control.native(failure),
            || unit(original, row, &mut edges, meter, control),
        )?;
    }
    control.at(EqualityMaterializationLocus::EnumDeclaration { row: 0, case: None });
    let mut declarations: Vec<EnumDeclaration> =
        control.reserved(descriptor.enum_declarations.len())?;
    let mut originals = core::mem::take(&mut descriptor.enum_declarations).into_iter();
    while !originals.as_slice().is_empty() {
        let row = declarations.len();
        let locus = EqualityMaterializationLocus::EnumDeclaration { row, case: None };
        control.at(locus);
        control.work()?;
        let original = originals
            .next()
            .expect("a nonempty original declaration iterator has a next row");
        control.charge(meter, Charge::new(ChargePoint::EnumIdentityRead), locus)?;
        for case in 0..original.members.len() {
            let locus = EqualityMaterializationLocus::EnumDeclaration {
                row,
                case: Some(case),
            };
            control.charge(meter, Charge::new(ChargePoint::EnumIdentityRead), locus)?;
        }
        control.at(EqualityMaterializationLocus::EnumDeclaration { row, case: None });
        let declaration = EnumDeclaration::from_admitted_with_funding(
            original.key,
            original.ordered,
            original.members,
            control.funding,
        )
        .map_err(|failure| control.native(failure))?;
        control
            .funding
            .push(&mut declarations, declaration)
            .map_err(|failure| control.native(failure))?;
    }
    control.at(EqualityMaterializationLocus::EnumIndex);
    let mut members = EnumMemberIndex::empty_with_funding(control.funding)
        .map_err(|failure| control.native(failure))?;
    let mut original_members = descriptor.enum_members.iter();
    while !original_members.as_slice().is_empty() {
        let row = descriptor.enum_members.len() - original_members.len();
        let locus = EqualityMaterializationLocus::EnumMember { row };
        control.at(locus);
        control.work()?;
        let original = original_members
            .next()
            .expect("nonempty original members have a next row");
        control.charge(
            meter,
            Charge::new(ChargePoint::EnumIdentityRead).exact_size(
                LimitKind::TextInputBytes,
                Integer::from(original.case.len()),
            ),
            locus,
        )?;
        let mut declaration: Option<&EnumDeclaration> = None;
        let mut candidates = declarations.iter();
        while !candidates.as_slice().is_empty() {
            control.work()?;
            let candidate = candidates
                .next()
                .expect("nonempty native declarations have a next row");
            if !control
                .funding
                .compare(candidate.key_ref(), &original.declaration)
                .map_err(|failure| control.native(failure))?
                .is_eq()
            {
                continue;
            }
            if let Some(selected) = declaration {
                if !selected
                    .same_with_funding(candidate, control.funding)
                    .map_err(|failure| control.native(failure))?
                {
                    return Err(EqualityMaterializationError::IdentityForm { locus }.into());
                }
            } else {
                declaration = Some(candidate);
            }
        }
        let declaration =
            declaration.ok_or(EqualityMaterializationError::IdentityForm { locus })?;
        control.work()?;
        if declaration.is_ordered() != original.ordered {
            return Err(EqualityMaterializationError::IdentityForm { locus }.into());
        }
        let valid_case = match declaration.members().get(original.position) {
            Some(case) => control
                .funding
                .compare(case.as_str(), original.case.as_ref())
                .map_err(|failure| control.native(failure))?
                .is_eq(),
            None => false,
        };
        if !valid_case {
            return Err(EqualityMaterializationError::IdentityForm { locus }.into());
        }
        members
            .record_materialized(&original.variant, control.funding, || {
                let member = control.funding.node(&original.member)?;
                let case = control.funding.text(&original.case)?;
                EnumValue::from_admitted_with_funding(
                    declaration,
                    member,
                    original.position,
                    case,
                    control.funding,
                )
            })
            .map_err(|failure| control.native(failure))?;
    }
    control.at(EqualityMaterializationLocus::Decision);
    control.work()?;
    Ok(materialize_admitted(
        descriptor,
        units,
        members,
        declarations,
    ))
}
