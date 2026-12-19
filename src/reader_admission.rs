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

use alloc::vec::Vec;
use core::cell::Cell;
use filament_exact::{
    evaluate_rational_arithmetic, length_amount, Bounds, Integer, LimitKind, Needed, NodeKey,
    Outcome, Rational, RationalArithmetic, Stop, StorageBudget,
};

use crate::declaration::{
    materialize_admitted, AdmittedEqualityDecision, EqualityDecisionDescriptor,
    EqualityUnitDescriptor, EqualityUnitForm,
};
use crate::enumeration::{EnumDeclaration, EnumMemberIndex, EnumValue};
use crate::quantity::{QuantityUnit, UnitTable};
use crate::scratch::Scratch;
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
    /// The operation stopped: cancellation, a value or storage bound, or an
    /// arithmetic or allocation stop.
    Stopped,
    /// Descriptor form cannot be represented by the supplied UnitId arm.
    IdentityForm,
}

impl EqualityMaterializationCode {
    /// Complete stable materialization-failure catalog.
    pub const ALL: [Self; 2] = [Self::Stopped, Self::IdentityForm];

    /// Stable machine-readable spelling.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Stopped => "stopped",
            Self::IdentityForm => "identity_form",
        }
    }

    /// Parse one catalog spelling; unknown spellings are absent.
    pub fn from_code(code: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|entry| entry.as_str() == code)
    }
}

/// No opaque or partial decision is returned on these failures.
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
    /// The kernel stop of the operation, unchanged: cancellation, a value
    /// limit, a storage bound, an allocator denial or an arithmetic stop.
    #[error("equality materialization stopped at {locus:?}: {stop:?}")]
    Stopped {
        /// Original descriptor/event position.
        locus: EqualityMaterializationLocus,
        /// The kernel stop.
        stop: Stop,
    },
}

impl EqualityMaterializationError {
    /// Stable machine-readable classification.
    pub fn code(&self) -> EqualityMaterializationCode {
        match self {
            Self::IdentityForm { .. } => EqualityMaterializationCode::IdentityForm,
            Self::Stopped { .. } => EqualityMaterializationCode::Stopped,
        }
    }
}

type Materialized<T> = Result<T, EqualityMaterializationError>;

struct Materialization<'f, 'a> {
    scratch: &'f Scratch<'a>,
    locus: &'f Cell<EqualityMaterializationLocus>,
}

impl Materialization<'_, '_> {
    #[implements("FR-137-AC-3")]
    fn at(&self, locus: EqualityMaterializationLocus) {
        self.locus.set(locus);
    }

    #[implements("FR-137-AC-3", "FR-137-AC-5")]
    fn stopped(&self, stop: Stop) -> EqualityMaterializationError {
        EqualityMaterializationError::Stopped {
            locus: self.locus.get(),
            stop,
        }
    }

    #[implements("FR-137-AC-3", "FR-137-AC-5")]
    fn poll(&self) -> Materialized<()> {
        self.scratch.poll().map_err(|stop| self.stopped(stop))
    }

    #[implements("FR-137-AC-3", "FR-137-AC-4", "FR-137-AC-5")]
    fn reserved<T>(&self, count: usize) -> Materialized<Vec<T>> {
        self.scratch
            .vector(count)
            .map_err(|stop| self.stopped(stop))
    }

    fn run<T>(&self, result: Result<T, Stop>) -> Materialized<T> {
        result.map_err(|stop| self.stopped(stop))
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
fn terms(
    source: &[(NodeKey, Integer)],
    row: usize,
    kind: TermKind,
    control: &Materialization<'_, '_>,
) -> Materialized<Vec<(NodeKey, Integer)>> {
    control.at(EqualityMaterializationLocus::Unit { row });
    let mut values = control.reserved(source.len())?;
    for (term, (key, exponent)) in source.iter().enumerate() {
        control.at(term_locus(row, term, kind));
        control.poll()?;
        let exponent = control.run(control.scratch.integer(exponent))?;
        let key = control.run(control.scratch.node(key))?;
        control.run(control.scratch.push(&mut values, (key, exponent)))?;
    }
    Ok(values)
}

#[implements("FR-137-AC-3", "FR-137-AC-4", "FR-137-AC-5")]
fn dimension(
    source: &[(NodeKey, Integer)],
    row: usize,
    control: &Materialization<'_, '_>,
) -> Materialized<Dimension> {
    let values = terms(source, row, TermKind::Dimension, control)?;
    let located = Dimension::admit(values, control.scratch, &mut |term| {
        control.at(term_locus(row, term, TermKind::Dimension));
    });
    control.run(located)
}

/// Affine edge folding through the kernel's rational operations, each of which
/// checks its reduced result against the caller's limits.
struct Affine<'m, 'f, 'a> {
    control: &'m Materialization<'f, 'a>,
    row: usize,
    edge: usize,
    multiplication: usize,
}

impl Affine<'_, '_, '_> {
    #[implements("FR-137-AC-3", "FR-137-AC-5")]
    fn event(
        &mut self,
        operation: RationalArithmetic<'_>,
        step: AffineStep,
    ) -> Materialized<Rational> {
        self.control.at(EqualityMaterializationLocus::Edge {
            row: self.row,
            edge: self.edge,
            step,
        });
        match evaluate_rational_arithmetic(
            operation,
            None,
            self.control.scratch.bounds(),
            self.control.scratch.storage(),
        ) {
            Outcome::Completed(value) => Ok(value),
            Outcome::Stopped(stop) => Err(self.control.stopped(stop)),
        }
    }
}

impl AffineArithmetic for Affine<'_, '_, '_> {
    type Error = EqualityMaterializationError;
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
fn unit(
    source: &EqualityUnitDescriptor,
    row: usize,
    control: &Materialization<'_, '_>,
) -> Materialized<QuantityUnit> {
    let locus = EqualityMaterializationLocus::Unit { row };
    control.at(locus);
    control.poll()?;
    match &source.form {
        EqualityUnitForm::Declared {
            dimension_node,
            dimension_terms,
            path,
        } => {
            let key = source
                .id
                .declared_key()
                .ok_or(EqualityMaterializationError::IdentityForm { locus })?;
            let root = path.last().map_or(key, |edge| &edge.target);
            let dimension = dimension(dimension_terms, row, control)?;
            control.at(locus);
            let mut native_path = control.reserved(path.len())?;
            let mut canonical = control.run(UnitEdge::identity(control.scratch))?;
            for (edge, original) in path.iter().enumerate() {
                let locus = EqualityMaterializationLocus::Edge {
                    row,
                    edge,
                    step: AffineStep::Edge,
                };
                control.at(locus);
                control.poll()?;
                let native = UnitEdge::from_admitted(
                    control.run(control.scratch.rational(&original.scale))?,
                    control.run(control.scratch.rational(&original.offset))?,
                );
                canonical = canonical.followed_by(
                    &native,
                    &mut Affine {
                        control,
                        row,
                        edge,
                        multiplication: 0,
                    },
                )?;
                control.at(locus);
                control.run(control.scratch.push(&mut native_path, native))?;
            }
            control.at(locus);
            let native = control.run(Unit::from_admitted(
                control.run(control.scratch.node(key))?,
                control.run(control.scratch.node(dimension_node))?,
                dimension,
                control.run(control.scratch.node(root))?,
                native_path,
                canonical,
                control.scratch,
            ))?;
            control
                .run(control.scratch.boxed(native))
                .map(QuantityUnit::Declared)
        }
        EqualityUnitForm::Compound { dimension_terms } => {
            let roots = source
                .id
                .compound_terms()
                .ok_or(EqualityMaterializationError::IdentityForm { locus })?;
            let dimension = dimension(dimension_terms, row, control)?;
            let roots = terms(roots, row, TermKind::Compound, control)?;
            let compound = CompoundUnit::admit(roots, dimension, control.scratch, &mut |term| {
                control.at(term_locus(row, term, TermKind::Compound))
            });
            control.run(compound).map(QuantityUnit::Compound)
        }
    }
}

/// The edge count of every declared unit path, checked once against
/// `unit_edges` before any rational event.
fn check_edges(descriptor: &EqualityDecisionDescriptor, bounds: &Bounds) -> Result<(), Stop> {
    let mut edges = 0_u64;
    for unit in &descriptor.units {
        if let EqualityUnitForm::Declared { path, .. } = &unit.form {
            edges = edges.saturating_add(length_amount(path.len()));
        }
    }
    let bound = bounds.limits().unit_edges;
    if edges > bound {
        return Err(Stop::ValueLimit {
            limit: LimitKind::UnitEdges,
            bound,
            needed: Needed::Exact(edges),
        });
    }
    Ok(())
}

/// Materialize only facts already joined/admitted by the original IR reader,
/// under the caller's bounds and storage budget.
///
/// # Errors
/// Returns the kernel stop (cancellation, a bound, an allocation or an
/// arithmetic stop) or the identity failure, each with its descriptor locus.
#[doc(hidden)]
#[implements("FR-137-AC-3", "FR-137-AC-4", "FR-137-AC-5", "FR-137-AC-6")]
pub fn mint_admitted_equality_decision(
    _seal: ReaderSeal,
    descriptor: EqualityDecisionDescriptor,
    bounds: &Bounds,
    storage: &StorageBudget,
) -> Result<AdmittedEqualityDecision, EqualityMaterializationError> {
    let locus = Cell::new(EqualityMaterializationLocus::Decision);
    let scratch = Scratch::new(bounds, storage);
    let control = Materialization {
        scratch: &scratch,
        locus: &locus,
    };
    control.run(check_edges(&descriptor, bounds))?;
    materialize(descriptor, &control)
}

/// A stop raised by the unit table itself, or a materialization failure of the
/// row's own build step.
enum Raw {
    Stop(Stop),
    Materialization(EqualityMaterializationError),
}

impl From<Stop> for Raw {
    fn from(stop: Stop) -> Self {
        Self::Stop(stop)
    }
}

#[implements("FR-137-AC-3", "FR-137-AC-4", "FR-137-AC-5")]
fn materialize(
    mut descriptor: EqualityDecisionDescriptor,
    control: &Materialization<'_, '_>,
) -> Materialized<AdmittedEqualityDecision> {
    let mut units = UnitTable::default();
    for (row, original) in descriptor.units.iter().enumerate() {
        control.at(EqualityMaterializationLocus::Unit { row });
        control.poll()?;
        units
            .insert_materialized(&original.id, control.scratch, || {
                unit(original, row, control).map_err(Raw::Materialization)
            })
            .map_err(|raw| match raw {
                Raw::Stop(stop) => control.stopped(stop),
                Raw::Materialization(error) => error,
            })?;
    }
    control.at(EqualityMaterializationLocus::EnumDeclaration { row: 0, case: None });
    let mut declarations: Vec<EnumDeclaration> =
        control.reserved(descriptor.enum_declarations.len())?;
    for original in core::mem::take(&mut descriptor.enum_declarations) {
        let row = declarations.len();
        control.at(EqualityMaterializationLocus::EnumDeclaration { row, case: None });
        control.poll()?;
        let declaration = control.run(EnumDeclaration::admitted(
            original.key,
            original.ordered,
            original.members,
            control.scratch,
        ))?;
        control.run(control.scratch.push(&mut declarations, declaration))?;
    }
    control.at(EqualityMaterializationLocus::EnumIndex);
    let mut members = control.run(EnumMemberIndex::empty(control.scratch))?;
    for (row, original) in descriptor.enum_members.iter().enumerate() {
        let locus = EqualityMaterializationLocus::EnumMember { row };
        control.at(locus);
        control.poll()?;
        let mut declaration: Option<&EnumDeclaration> = None;
        for candidate in &declarations {
            control.poll()?;
            if !control
                .run(
                    control
                        .scratch
                        .compare(candidate.key_ref(), &original.declaration),
                )?
                .is_eq()
            {
                continue;
            }
            if let Some(selected) = declaration {
                if !control.run(selected.same(candidate, control.scratch))? {
                    return Err(EqualityMaterializationError::IdentityForm { locus });
                }
            } else {
                declaration = Some(candidate);
            }
        }
        let declaration =
            declaration.ok_or(EqualityMaterializationError::IdentityForm { locus })?;
        if declaration.is_ordered() != original.ordered {
            return Err(EqualityMaterializationError::IdentityForm { locus });
        }
        let valid_case = match declaration.members().get(original.position) {
            Some(case) => control
                .run(
                    control
                        .scratch
                        .compare(case.as_str(), original.case.as_ref()),
                )?
                .is_eq(),
            None => false,
        };
        if !valid_case {
            return Err(EqualityMaterializationError::IdentityForm { locus });
        }
        control.run(
            members.record_materialized(&original.variant, control.scratch, || {
                let member = control.scratch.node(&original.member)?;
                let case = control.scratch.text(&original.case)?;
                EnumValue::admitted(
                    declaration,
                    member,
                    original.position,
                    case,
                    control.scratch,
                )
            }),
        )?;
    }
    control.at(EqualityMaterializationLocus::Decision);
    control.poll()?;
    Ok(materialize_admitted(
        descriptor,
        units,
        members,
        declarations,
    ))
}
