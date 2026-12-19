// SPDX-License-Identifier: AGPL-3.0-or-later
//! QSpec FR-142 dimensions, declared units, their admitted unit graph and the
//! evaluator-owned compound-unit value, at runtime.
//!
//! Base dimensions and units are nominal nodes. A dimension is a sorted
//! map from base-dimension key to a nonzero mathematical exponent. The units
//! of one dimension node form an acyclic graph with exactly one targetless
//! canonical root; each edge maps `target_value = scale × source_value +
//! offset` exactly.
//!
//! This module owns the graph's topology and conversion logic: given nodes
//! that already passed their per-node checks, [`UnitGraph::from_checked_nodes`]
//! resolves their references, refuses a malformed graph and composes each
//! unit's exact path to its root. The compile side admits structural keys and
//! checks their owner before building the graph.
//!
//! It never constructs a `NodeKey`: only the checking stage mints one. The
//! admitted structural key resolves by lookup among the graph's keys.
//!
//! A declared unit's kernel [`UnitId`] carries its admitted node key. A
//! compound unit's id carries its ordered root terms and exponents.

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;
use core::hash::{Hash, Hasher};

use filament_canonical::{
    encode_with_reservation, Encode, Error, InitializedKind, Limits, Reservation,
    ReservationDenied, ReservationRequest, Sink, WorkKind, Writer,
};

use filament_exact::{
    evaluate_integer_arithmetic, Bounds, DecimalText, Integer, IntegerArithmetic, NodeKey,
    NodeKeyView, Outcome, PathSegmentView, Rational, RationalArithmetic, Stop, StorageBudget,
    UnitId,
};
use ix_trace_rs::implements;

use crate::declaration::{OrderedIndex, StorageFailure};
use crate::quantity::rational_event;
use crate::scratch::Scratch;
use core::fmt;

use crate::semantic_node::{
    check_terms, IdentityRefusal, InvalidSemanticGraph, SemanticGraphCause,
};

mod equivalence;
pub use equivalence::{
    DimensionEquivalenceCause, DimensionEquivalenceError, DimensionEquivalenceRefusal,
};

/// The graph refusal of `cause`.
fn refuse(cause: SemanticGraphCause) -> InvalidSemanticGraph {
    InvalidSemanticGraph { cause }
}

// ---- dimensions --------------------------------------------------------------

/// A normalized dimension: base-dimension node keys to nonzero exponents.
#[derive(Default, Eq, Hash, PartialEq)]
pub struct Dimension(OrderedIndex<NodeKey, Integer>);

impl fmt::Debug for Dimension {
    #[implements("FR-137-AC-6")]
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_tuple("Dimension")
            .field(&self.0.debug_as_map())
            .finish()
    }
}

impl Dimension {
    /// The dimension of admitted `terms`, indexed without the caller's bounds:
    /// for a graph the caller already holds in full.
    pub(crate) fn from_admitted(terms: Vec<(NodeKey, Integer)>) -> Self {
        Self(terms.into_iter().collect())
    }

    /// The dimension of admitted `terms`, indexed under the caller's bounds.
    #[implements("FR-137-AC-3", "FR-137-AC-4", "FR-137-AC-5")]
    pub(crate) fn admit(
        terms: Vec<(NodeKey, Integer)>,
        scratch: &Scratch<'_>,
        before_term: &mut impl FnMut(usize),
    ) -> Result<Self, Stop> {
        scratch.index(terms, before_term).map(Self)
    }

    #[implements("FR-137-AC-2", "FR-137-AC-5")]
    pub(crate) fn same(&self, other: &Self, scratch: &Scratch<'_>) -> Result<bool, Stop> {
        scratch.same_index(&self.0, &other.0, &mut |a, b| Ok(a == b))
    }

    /// Copy this dimension under the caller's bounds.
    #[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5")]
    pub(crate) fn copy(&self, scratch: &Scratch<'_>) -> Result<Self, Stop> {
        copy_terms(&self.0, scratch).map(Self)
    }

    /// The empty (dimensionless) map.
    pub fn dimensionless() -> Self {
        Self::default()
    }

    /// Whether every exponent is absent.
    pub fn is_dimensionless(&self) -> bool {
        self.0.is_empty()
    }

    /// Ascending `(base dimension, exponent)` terms; no exponent is zero.
    pub fn exponents(&self) -> impl Iterator<Item = (NodeKey, &Integer)> {
        self.0.iter().map(|(key, exponent)| (key.clone(), exponent))
    }

    /// Add exponents.
    #[implements("FR-137-AC-2", "FR-137-AC-6")]
    pub fn multiply(
        &self,
        other: &Self,
        bounds: &Bounds,
        storage: &StorageBudget,
    ) -> Result<Self, Stop> {
        self.multiply_with(other, &Scratch::new(bounds, storage))
    }

    #[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5")]
    pub(crate) fn multiply_with(&self, other: &Self, scratch: &Scratch<'_>) -> Result<Self, Stop> {
        combine(&self.0, &other.0, ExponentOperation::Add, scratch).map(Self)
    }

    /// Subtract exponents.
    #[implements("FR-137-AC-2", "FR-137-AC-6")]
    pub fn divide(
        &self,
        other: &Self,
        bounds: &Bounds,
        storage: &StorageBudget,
    ) -> Result<Self, Stop> {
        self.divide_with(other, &Scratch::new(bounds, storage))
    }

    #[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5")]
    pub(crate) fn divide_with(&self, other: &Self, scratch: &Scratch<'_>) -> Result<Self, Stop> {
        combine(&self.0, &other.0, ExponentOperation::Subtract, scratch).map(Self)
    }

    /// Multiply every exponent by `exponent`.
    #[implements("FR-137-AC-2", "FR-137-AC-6")]
    pub fn power(
        &self,
        exponent: &Integer,
        bounds: &Bounds,
        storage: &StorageBudget,
    ) -> Result<Self, Stop> {
        self.power_with(exponent, &Scratch::new(bounds, storage))
    }

    #[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5")]
    pub(crate) fn power_with(
        &self,
        exponent: &Integer,
        scratch: &Scratch<'_>,
    ) -> Result<Self, Stop> {
        scale_exponents(&self.0, exponent, scratch).map(Self)
    }
}

#[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5")]
fn copy_terms(
    source: &OrderedIndex<NodeKey, Integer>,
    scratch: &Scratch<'_>,
) -> Result<OrderedIndex<NodeKey, Integer>, Stop> {
    source.try_copy_with(
        &mut || scratch.poll(),
        &mut |key, value| Ok((scratch.node(key)?, scratch.integer(value)?)),
        |values, count| scratch.reserve(values, count),
    )
}

#[derive(Clone, Copy)]
enum ExponentOperation {
    Add,
    Subtract,
}

/// Combine the original two exponent maps key by key and drop zero exponents.
#[implements("FR-137-AC-2", "FR-137-AC-6")]
fn combine(
    left: &OrderedIndex<NodeKey, Integer>,
    right: &OrderedIndex<NodeKey, Integer>,
    operation: ExponentOperation,
    scratch: &Scratch<'_>,
) -> Result<OrderedIndex<NodeKey, Integer>, Stop> {
    let mut keys = OrderedIndex::default();
    for key in left.keys().chain(right.keys()) {
        scratch.insert(&mut keys, scratch.node(key)?, ())?;
    }
    let zero = scratch.constant_integer(0)?;
    let mut result = OrderedIndex::default();
    for (key, ()) in keys {
        let left = scratch.get(left, &key)?.unwrap_or(&zero);
        let right = scratch.get(right, &key)?.unwrap_or(&zero);
        let exponent = integer_event(
            match operation {
                ExponentOperation::Add => IntegerArithmetic::Add(left, right),
                ExponentOperation::Subtract => IntegerArithmetic::Subtract(left, right),
            },
            scratch,
        )?;
        if !exponent.is_zero() {
            scratch.insert(&mut result, key, exponent)?;
        }
    }
    Ok(result)
}

#[implements("FR-137-AC-2", "FR-137-AC-6")]
fn scale_exponents(
    terms: &OrderedIndex<NodeKey, Integer>,
    exponent: &Integer,
    scratch: &Scratch<'_>,
) -> Result<OrderedIndex<NodeKey, Integer>, Stop> {
    let mut result = OrderedIndex::default();
    for (key, value) in terms.iter() {
        let key = scratch.node(key)?;
        let value = integer_event(IntegerArithmetic::Multiply(value, exponent), scratch)?;
        if !value.is_zero() {
            scratch.insert(&mut result, key, value)?;
        }
    }
    Ok(result)
}

/// One bounded exact integer operation of the caller's bounds.
pub(crate) fn integer_event(
    operation: IntegerArithmetic<'_>,
    scratch: &Scratch<'_>,
) -> Result<Integer, Stop> {
    match evaluate_integer_arithmetic(operation, None, scratch.bounds(), scratch.storage()) {
        Outcome::Completed(value) => Ok(value),
        Outcome::Stopped(stop) => Err(stop),
    }
}

// ---- units -------------------------------------------------------------------

/// One exact affine edge `target = scale × source + offset`.
#[derive(Debug, Eq, Hash, PartialEq)]
pub struct UnitEdge {
    scale: Rational,
    offset: Rational,
}

pub(crate) trait AffineArithmetic {
    type Error;
    fn multiply(&mut self, left: &Rational, right: &Rational) -> Result<Rational, Self::Error>;
    fn add(&mut self, left: &Rational, right: &Rational) -> Result<Rational, Self::Error>;
}

/// Affine composition as kernel rational events under the caller's bounds.
pub(crate) struct ScratchAffine<'s, 'a>(pub(crate) &'s Scratch<'a>);

impl AffineArithmetic for ScratchAffine<'_, '_> {
    type Error = Stop;
    fn multiply(&mut self, left: &Rational, right: &Rational) -> Result<Rational, Stop> {
        rational_event(RationalArithmetic::Multiply(left, right), self.0)
    }
    fn add(&mut self, left: &Rational, right: &Rational) -> Result<Rational, Stop> {
        rational_event(RationalArithmetic::Add(left, right), self.0)
    }
}

impl UnitEdge {
    /// Copy this edge under the caller's bounds.
    #[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5")]
    pub(crate) fn copy(&self, scratch: &Scratch<'_>) -> Result<Self, Stop> {
        Ok(Self {
            scale: scratch.rational(&self.scale)?,
            offset: scratch.rational(&self.offset)?,
        })
    }

    #[implements("FR-137-AC-2", "FR-137-AC-5")]
    pub(crate) fn same(&self, other: &Self, scratch: &Scratch<'_>) -> Result<bool, Stop> {
        Ok(scratch.same_rational(&self.scale, &other.scale)?
            && scratch.same_rational(&self.offset, &other.offset)?)
    }

    pub(crate) fn from_admitted(scale: Rational, offset: Rational) -> Self {
        Self { scale, offset }
    }

    pub(crate) fn identity(scratch: &Scratch<'_>) -> Result<Self, Stop> {
        Ok(Self {
            scale: scratch.constant_rational(1)?,
            offset: scratch.constant_rational(0)?,
        })
    }

    pub(crate) fn followed_by<A: AffineArithmetic>(
        &self,
        edge: &Self,
        arithmetic: &mut A,
    ) -> Result<Self, A::Error> {
        let scale = arithmetic.multiply(&edge.scale, &self.scale)?;
        let offset = arithmetic.multiply(&edge.scale, &self.offset)?;
        let offset = arithmetic.add(&offset, &edge.offset)?;
        Ok(Self { scale, offset })
    }

    /// A unit node's edge after its semantic checks, in order: a zero scale
    /// refuses, then a canonical root (`is_root`) whose edge is not the
    /// identity (scale one, offset zero).
    fn checked(
        scale: Rational,
        offset: Rational,
        is_root: bool,
    ) -> Result<Self, SemanticGraphCause> {
        if scale.is_zero() {
            return Err(SemanticGraphCause::ZeroScale);
        }
        let identity = scale.numerator() == &Integer::one()
            && scale.denominator() == &Integer::one()
            && offset.is_zero();
        if is_root && !identity {
            return Err(SemanticGraphCause::NonIdentityRoot);
        }
        Ok(Self { scale, offset })
    }

    /// Nonzero exact scale.
    pub fn scale(&self) -> &Rational {
        &self.scale
    }

    /// Exact offset.
    pub fn offset(&self) -> &Rational {
        &self.offset
    }
}

/// An admitted declared unit and its exact path to the canonical root.
#[derive(Debug, Eq, Hash, PartialEq)]
pub struct Unit {
    key: NodeKey,
    dimension_node: NodeKey,
    conversion_class: NodeKey,
    dimension: Dimension,
    root: NodeKey,
    path: Vec<UnitEdge>,
    canonical: UnitEdge,
    coherence: Rational,
}

impl Unit {
    /// Copy this unit under the caller's bounds.
    #[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5")]
    pub(crate) fn copy(&self, scratch: &Scratch<'_>) -> Result<Self, Stop> {
        Ok(Self {
            key: scratch.node(&self.key)?,
            dimension_node: scratch.node(&self.dimension_node)?,
            conversion_class: scratch.node(&self.conversion_class)?,
            dimension: self.dimension.copy(scratch)?,
            root: scratch.node(&self.root)?,
            path: self.copy_path(scratch)?,
            canonical: self.canonical.copy(scratch)?,
            coherence: scratch.rational(&self.coherence)?,
        })
    }

    #[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5")]
    fn copy_path(&self, scratch: &Scratch<'_>) -> Result<Vec<UnitEdge>, Stop> {
        let mut path = scratch.vector(self.path.len())?;
        for edge in &self.path {
            scratch.poll()?;
            let edge = edge.copy(scratch)?;
            scratch.push(&mut path, edge)?;
        }
        Ok(path)
    }

    #[implements("FR-137-AC-2", "FR-137-AC-6")]
    pub(crate) fn dimension_node_ref(&self) -> &NodeKey {
        &self.dimension_node
    }

    /// The unit of admitted parts, its conversion class its own dimension
    /// node and its coherence one.
    pub(crate) fn from_admitted(
        key: NodeKey,
        dimension_node: NodeKey,
        dimension: Dimension,
        root: NodeKey,
        path: Vec<UnitEdge>,
        canonical: UnitEdge,
        scratch: &Scratch<'_>,
    ) -> Result<Self, Stop> {
        Ok(Self {
            key,
            conversion_class: scratch.node(&dimension_node)?,
            dimension_node,
            dimension,
            root,
            path,
            canonical,
            coherence: scratch.constant_rational(1)?,
        })
    }

    #[implements("FR-137-AC-2", "FR-137-AC-5")]
    pub(crate) fn same(&self, other: &Self, scratch: &Scratch<'_>) -> Result<bool, Stop> {
        for (left, right) in [
            (&self.key, &other.key),
            (&self.dimension_node, &other.dimension_node),
            (&self.conversion_class, &other.conversion_class),
        ] {
            if !scratch.compare(left, right)?.is_eq() {
                return Ok(false);
            }
        }
        if !self.dimension.same(&other.dimension, scratch)?
            || !scratch.compare(&self.root, &other.root)?.is_eq()
        {
            return Ok(false);
        }
        if self.path.len() != other.path.len() {
            return Ok(false);
        }
        for index in 0..self.path.len() {
            scratch.poll()?;
            if !self.path[index].same(&other.path[index], scratch)? {
                return Ok(false);
            }
        }
        Ok(self.canonical.same(&other.canonical, scratch)?
            && scratch.same_rational(&self.coherence, &other.coherence)?)
    }

    /// The unit node key.
    pub fn key(&self) -> NodeKey {
        self.key.clone()
    }

    /// The declared-arm [`UnitId`]: this admitted unit's node key under the
    /// `filament.checked-semantic-node/v1` label.
    pub fn id(&self) -> UnitId {
        UnitId::Declared(self.key.clone())
    }

    /// The unit's dimension node key.
    pub fn dimension_node(&self) -> NodeKey {
        self.dimension_node.clone()
    }

    /// The admitted conversion class, distinct from the nominal dimension.
    pub(crate) fn conversion_class(&self) -> &NodeKey {
        &self.conversion_class
    }

    /// The normalized dimension map.
    pub fn dimension(&self) -> &Dimension {
        &self.dimension
    }

    /// The canonical root unit used for conversion: the admitted class root
    /// when this graph has a dimension-equivalence projection.
    pub fn root(&self) -> NodeKey {
        self.root.clone()
    }

    /// Edges from this unit to the root, in source-to-root order.
    pub fn path(&self) -> &[UnitEdge] {
        &self.path
    }

    /// The composed exact mapping to the canonical root.
    pub fn canonical(&self) -> &UnitEdge {
        &self.canonical
    }

    /// The size of this unit class's canonical root in the product of its
    /// base-class roots at their exponents: one without a dimension
    /// equivalence projection or for a base dimension. Applied, uncharged,
    /// only where a compound value meets this unit's canonical root.
    pub fn coherence(&self) -> &Rational {
        &self.coherence
    }

    /// Whether this unit is affine: a nonzero-offset point unit that admits
    /// only conversion and comparison. The composed canonical offset
    /// decides, so a zero-offset unit that targets an affine unit is affine.
    pub fn is_affine(&self) -> bool {
        !self.canonical.offset.is_zero()
    }
}

/// What lowering builds a dimension's or unit's nominal node from (FSL FR-094),
/// beyond the graph's topology: the node's qualified declaration name and
/// the RFC 8785 bytes of its `filament.dimension-node/v1` or
/// `filament.unit-node/v1` body. The compile side reads and checks both; this
/// layer only carries them. Its structural key is admitted separately.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct NominalDeclaration {
    /// The preimage's qualified declaration segments.
    pub qualified_declaration: Vec<String>,
    /// The preimage's RFC 8785 bytes.
    pub preimage: Vec<u8>,
}

/// An admitted dimension or unit node as lowering builds it (FSL FR-094): its
/// key, its [`NominalDeclaration`], and the admitted nodes its preimage
/// names, each resolved to its key.
#[derive(Debug, Eq, PartialEq)]
pub struct NominalUnitNode {
    /// The node key.
    pub key: NodeKey,
    /// The node's name and preimage bytes.
    pub declaration: NominalDeclaration,
    /// Whether it is a dimension or a unit, and the nodes it names.
    pub form: NominalUnitForm,
}

/// The kind of a [`NominalUnitNode`], with its preimage's terms resolved
/// to admitted keys.
#[derive(Debug, Eq, PartialEq)]
#[allow(
    clippy::large_enum_variant,
    reason = "exact unit edge scales and offsets stay inline; boxing them adds heap allocations and changes the public form"
)]
pub enum NominalUnitForm {
    /// A dimension node: its `(base dimension, exponent)` terms, ascending
    /// by key, empty for a base dimension or a dimensionless derived
    /// dimension. `base` distinguishes those two forms.
    Dimension {
        /// Whether this node declares a base dimension.
        base: bool,
        /// The derived dimension's terms.
        terms: Vec<(NodeKey, Integer)>,
    },
    /// A unit node: its dimension, its target unit (`None` for a root) and
    /// its edge `target = scale × unit + offset` (the identity for a root).
    Unit {
        /// The unit's dimension node.
        dimension: NodeKey,
        /// The unit's target unit node.
        target: Option<NodeKey>,
        /// The edge's exact scale.
        scale: Rational,
        /// The edge's exact offset.
        offset: Rational,
    },
}

impl NominalUnitNode {
    /// Copy this node under the caller's bounds and storage budget.
    ///
    /// # Errors
    ///
    /// The kernel stop of the caller's bounds; no copied byte stays reserved.
    #[implements("FR-137-AC-4", "FR-137-AC-5")]
    pub fn checked_copy(&self, bounds: &Bounds, storage: &StorageBudget) -> Result<Self, Stop> {
        self.copy(&Scratch::new(bounds, storage))
    }

    /// Copy this node under the caller's bounds.
    pub(crate) fn copy(&self, scratch: &Scratch<'_>) -> Result<Self, Stop> {
        Ok(Self {
            key: scratch.node(&self.key)?,
            declaration: self.declaration.clone(),
            form: self.form.copy(scratch)?,
        })
    }
}

impl NominalUnitForm {
    fn copy(&self, scratch: &Scratch<'_>) -> Result<Self, Stop> {
        match self {
            Self::Dimension { base, terms } => {
                let mut copied = scratch.vector(terms.len())?;
                for (key, exponent) in terms {
                    let term = (scratch.node(key)?, scratch.integer(exponent)?);
                    scratch.push(&mut copied, term)?;
                }
                Ok(Self::Dimension {
                    base: *base,
                    terms: copied,
                })
            }
            Self::Unit {
                dimension,
                target,
                scale,
                offset,
            } => Ok(Self::Unit {
                dimension: scratch.node(dimension)?,
                target: target.as_ref().map(|key| scratch.node(key)).transpose()?,
                scale: scratch.rational(scale)?,
                offset: scratch.rational(offset)?,
            }),
        }
    }
}

/// Copy a node-keyed map entry by entry under the caller's bounds.
pub(crate) fn copy_map<V>(
    source: &BTreeMap<NodeKey, V>,
    scratch: &Scratch<'_>,
    copy: impl Fn(&V, &Scratch<'_>) -> Result<V, Stop>,
) -> Result<BTreeMap<NodeKey, V>, Stop> {
    let mut copied = BTreeMap::new();
    for (key, value) in source {
        scratch.poll()?;
        copied.insert(scratch.node(key)?, copy(value, scratch)?);
    }
    Ok(copied)
}

/// A dimension node after its per-node checks, as read: whether it is a base
/// dimension, its `(base dimension id, exponent)` terms, and its
/// [`NominalDeclaration`]. Each id is an admitted structural node key.
/// Built only by
/// [`DimensionNode::checked`].
#[derive(Debug, Eq, PartialEq)]
pub struct DimensionNode {
    base: bool,
    terms: Vec<(NodeKey, Integer)>,
    declaration: NominalDeclaration,
}

impl DimensionNode {
    /// A dimension node's terms after `check_terms`, in order: a zero
    /// exponent refuses, then a repeated base dimension, then terms not
    /// strictly ascending by id.
    pub fn checked(
        terms: Vec<(NodeKey, Integer)>,
        declaration: NominalDeclaration,
    ) -> Result<Self, SemanticGraphCause> {
        check_terms(&terms)?;
        let base = terms.is_empty();
        Ok(Self {
            base,
            terms,
            declaration,
        })
    }

    /// A derived dimension whose normalized base terms may be empty. This
    /// differs from [`Self::checked`] with empty terms, which declares a base
    /// dimension. Terms must be nonzero and strictly ordered when present.
    pub fn checked_derived(
        terms: Vec<(NodeKey, Integer)>,
        declaration: NominalDeclaration,
    ) -> Result<Self, SemanticGraphCause> {
        check_terms(&terms)?;
        Ok(Self {
            base: false,
            terms,
            declaration,
        })
    }
}

/// A unit node after its per-node checks, as read, with its
/// [`NominalDeclaration`]. Its dimension and target ids are admitted
/// structural node keys, resolved by lookup among the admitted keys. Built
/// only by [`UnitNode::checked`].
#[derive(Debug, Eq, PartialEq)]
pub struct UnitNode {
    dimension: NodeKey,
    target: Option<NodeKey>,
    edge: UnitEdge,
    declaration: NominalDeclaration,
}

impl UnitNode {
    /// A unit node whose edge `target = scale × source + offset` passed its
    /// semantic checks, in order: a zero scale refuses, then a canonical
    /// root (`target` is `None`) whose edge is not the identity (scale one,
    /// offset zero).
    pub fn checked(
        dimension: NodeKey,
        target: Option<NodeKey>,
        scale: Rational,
        offset: Rational,
        declaration: NominalDeclaration,
    ) -> Result<Self, SemanticGraphCause> {
        let edge = UnitEdge::checked(scale, offset, target.is_none())?;
        Ok(Self {
            dimension,
            target,
            edge,
            declaration,
        })
    }
}

/// An admitted closed set of dimension and unit nodes.
#[derive(Debug, Default, Eq, PartialEq)]
pub struct UnitGraph {
    dimensions: BTreeMap<NodeKey, Dimension>,
    units: BTreeMap<NodeKey, Unit>,
    /// Original outputs of `unit_paths`, retained only on projected graphs.
    nominal_units: Option<BTreeMap<NodeKey, Unit>>,
    /// Each admitted dimension and unit node as lowering builds it, by key.
    nominal: BTreeMap<NodeKey, NominalUnitNode>,
}

/// A unit node whose dimension and target resolved to admitted keys.
struct ResolvedUnit {
    dimension: NodeKey,
    target: Option<NodeKey>,
    edge: UnitEdge,
}

impl UnitGraph {
    /// Admit the topology of dimension and unit nodes, keyed by their
    /// distinct retained keys. Each node's own checks are its constructor's
    /// ([`DimensionNode::checked`], [`UnitNode::checked`]).
    ///
    /// This checks topology only. The caller admits each structural key and
    /// its owner. A graph built from unchecked keys carries no provenance
    /// guarantee.
    ///
    /// The graph, referenced by node ids, is checked for unknown or derived
    /// dimension terms, unknown dimensions, unknown and cross-dimension
    /// targets, per-dimension root count and target cycles, in that order.
    /// Every refusal is `invalid_semantic_graph`; the typed cause names the
    /// first failed check.
    pub fn from_checked_nodes(
        dimensions: &BTreeMap<NodeKey, DimensionNode>,
        units: &BTreeMap<NodeKey, UnitNode>,
        bounds: &Bounds,
        storage: &StorageBudget,
    ) -> Result<Self, UnitGraphError> {
        let scratch = Scratch::new(bounds, storage);
        let dimension_maps = dimension_maps(dimensions, &scratch)?;
        let resolved = resolve_units(units, dimensions, &scratch)?;
        let mut nominal = BTreeMap::new();
        for (key, node) in dimensions {
            let terms = match dimension_maps.get(key) {
                Some(map) if !node.terms.is_empty() => map
                    .0
                    .iter()
                    .map(|(base, exponent)| Ok((base.clone(), scratch.integer(exponent)?)))
                    .collect::<Result<Vec<_>, Stop>>()?,
                _ => Vec::new(),
            };
            nominal.insert(
                key.clone(),
                NominalUnitNode {
                    key: key.clone(),
                    declaration: node.declaration.clone(),
                    form: NominalUnitForm::Dimension {
                        base: node.base,
                        terms,
                    },
                },
            );
        }
        for (key, node) in units {
            if let Some(unit) = resolved.get(key) {
                nominal.insert(
                    key.clone(),
                    NominalUnitNode {
                        key: key.clone(),
                        declaration: node.declaration.clone(),
                        form: NominalUnitForm::Unit {
                            dimension: unit.dimension.clone(),
                            target: unit.target.clone(),
                            scale: scratch.rational(&unit.edge.scale)?,
                            offset: scratch.rational(&unit.edge.offset)?,
                        },
                    },
                );
            }
        }
        let units = unit_paths(&resolved, &dimension_maps, &scratch)?;
        Ok(Self {
            dimensions: dimension_maps,
            units,
            nominal_units: None,
            nominal,
        })
    }

    /// Copy this graph under the caller's bounds.
    #[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5")]
    pub(crate) fn copy(&self, scratch: &Scratch<'_>) -> Result<Self, Stop> {
        Ok(Self {
            dimensions: copy_map(&self.dimensions, scratch, Dimension::copy)?,
            units: copy_map(&self.units, scratch, Unit::copy)?,
            nominal_units: self
                .nominal_units
                .as_ref()
                .map(|units| copy_map(units, scratch, Unit::copy))
                .transpose()?,
            nominal: copy_map(&self.nominal, scratch, NominalUnitNode::copy)?,
        })
    }

    /// Every admitted dimension and unit node as lowering builds it, by
    /// key.
    pub(crate) fn nominal_nodes(&self) -> impl Iterator<Item = &NominalUnitNode> {
        self.nominal.values()
    }

    /// The normalized map of an admitted dimension node.
    pub fn dimension(&self, key: NodeKey) -> Option<&Dimension> {
        self.dimensions.get(&key)
    }

    /// An admitted unit.
    pub fn unit(&self, key: NodeKey) -> Option<&Unit> {
        self.units.get(&key)
    }

    /// Every admitted unit, ascending by node key.
    pub fn units(&self) -> impl Iterator<Item = &Unit> {
        self.units.values()
    }

    /// A unit node key as a declared-arm [`UnitId`]. Only the
    /// key of a unit in this graph converts; any other node key, such as a
    /// dimension's, is refused. The caller must supply a checked structural
    /// key, as the compile side does before [`Self::from_checked_nodes`].
    pub fn declared_unit_id(&self, key: NodeKey) -> Result<UnitId, NotAUnitKey> {
        self.unit(key.clone())
            .map(Unit::id)
            .ok_or(NotAUnitKey { key })
    }

    /// Construct a compound unit from schema-valid `(unit node id,
    /// exponent)` terms: every term must name an admitted canonical root
    /// unit with a nonzero exponent, strictly ascending by id.
    #[implements("FR-137-AC-2", "FR-137-AC-6")]
    pub fn compound_unit(
        &self,
        terms: &[(NodeKey, Integer)],
        bounds: &Bounds,
        storage: &StorageBudget,
    ) -> Result<CompoundUnit, CompoundUnitError> {
        let scratch = Scratch::new(bounds, storage);
        check_terms(terms).map_err(|cause| InvalidCompoundUnit {
            cause: match cause {
                SemanticGraphCause::ZeroExponent => CompoundUnitCause::ZeroExponent,
                SemanticGraphCause::DuplicateTerm => CompoundUnitCause::DuplicateTerm,
                // `check_terms` raises only the three term causes.
                _ => CompoundUnitCause::UnsortedTerms,
            },
        })?;
        let mut dimension = Dimension::dimensionless();
        let mut compound_terms = OrderedIndex::default();
        for (id, exponent) in terms {
            let (key, root) = self
                .units
                .get_key_value(id)
                .filter(|(key, unit)| unit.root == **key)
                .ok_or(InvalidCompoundUnit {
                    cause: CompoundUnitCause::NotRootUnit,
                })?;
            scratch.poll()?;
            let powered = root.dimension.power_with(exponent, &scratch)?;
            dimension = dimension.multiply_with(&powered, &scratch)?;
            scratch.insert(
                &mut compound_terms,
                scratch.node(key)?,
                scratch.integer(exponent)?,
            )?;
        }
        Ok(CompoundUnit::new(compound_terms, dimension))
    }
}

/// Why a unit graph was not admitted: the nodes are not a valid graph, or the
/// admission stopped.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum UnitGraphError {
    /// The nodes are refused, with the first failed check.
    Invalid(InvalidSemanticGraph),
    /// Cancellation, a value limit, a storage bound or an allocator denial.
    Stopped(Stop),
}

impl From<InvalidSemanticGraph> for UnitGraphError {
    fn from(invalid: InvalidSemanticGraph) -> Self {
        Self::Invalid(invalid)
    }
}

impl From<Stop> for UnitGraphError {
    fn from(stop: Stop) -> Self {
        Self::Stopped(stop)
    }
}

/// Why a compound unit was not formed: the preimage is refused, or the
/// construction stopped.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CompoundUnitError {
    /// The preimage is refused.
    Invalid(InvalidCompoundUnit),
    /// Cancellation, a value limit, a storage bound or an allocator denial.
    Stopped(Stop),
}

impl From<InvalidCompoundUnit> for CompoundUnitError {
    fn from(invalid: InvalidCompoundUnit) -> Self {
        Self::Invalid(invalid)
    }
}

impl From<Stop> for CompoundUnitError {
    fn from(stop: Stop) -> Self {
        Self::Stopped(stop)
    }
}

/// The refusal: the node key names no admitted unit.
#[derive(Clone, Debug, Eq, Hash, PartialEq, thiserror::Error)]
#[error("node key {key:?} names no admitted unit")]
pub struct NotAUnitKey {
    /// The refused node key.
    pub key: NodeKey,
}

/// A base dimension maps to itself; a derived dimension maps to its base
/// terms, each resolved by lookup among the admitted dimension keys. An empty
/// derived map is dimensionless and remains distinct from a base dimension.
#[implements("FR-137-AC-6")]
fn dimension_maps(
    dimensions: &BTreeMap<NodeKey, DimensionNode>,
    scratch: &Scratch<'_>,
) -> Result<BTreeMap<NodeKey, Dimension>, UnitGraphError> {
    let mut maps = BTreeMap::new();
    for (key, node) in dimensions {
        scratch.poll()?;
        if node.base {
            maps.insert(
                key.clone(),
                Dimension([(key.clone(), Integer::one())].into()),
            );
            continue;
        }
        let mut terms = BTreeMap::new();
        for (term, exponent) in &node.terms {
            let base = dimensions
                .get_key_value(term)
                .map(|(key, _)| key.clone())
                .ok_or(UnitGraphError::from(refuse(
                    SemanticGraphCause::UnknownDimension,
                )))?;
            if dimensions.get(&base).is_some_and(|base| !base.base) {
                return Err(refuse(SemanticGraphCause::NonBaseDimensionTerm).into());
            }
            terms.insert(base, scratch.integer(exponent)?);
        }
        maps.insert(key.clone(), Dimension(terms.into_iter().collect()));
    }
    Ok(maps)
}

/// Resolve every unit's dimension, then every unit's target, by lookup among
/// the admitted keys.
fn resolve_units(
    units: &BTreeMap<NodeKey, UnitNode>,
    dimensions: &BTreeMap<NodeKey, DimensionNode>,
    scratch: &Scratch<'_>,
) -> Result<BTreeMap<NodeKey, ResolvedUnit>, UnitGraphError> {
    let resolved_dimensions = units
        .values()
        .map(|unit| {
            dimensions
                .get_key_value(&unit.dimension)
                .map(|(key, _)| key.clone())
        })
        .collect::<Option<Vec<_>>>()
        .ok_or(UnitGraphError::from(refuse(
            SemanticGraphCause::UnknownDimension,
        )))?;
    let mut resolved = BTreeMap::new();
    for ((key, unit), dimension) in units.iter().zip(resolved_dimensions) {
        scratch.poll()?;
        let target = unit
            .target
            .as_ref()
            .map(|id| {
                units
                    .get_key_value(id)
                    .map(|(key, _)| key.clone())
                    .ok_or(UnitGraphError::from(refuse(
                        SemanticGraphCause::UnknownTarget,
                    )))
            })
            .transpose()?;
        resolved.insert(
            key.clone(),
            ResolvedUnit {
                dimension,
                target,
                edge: unit.edge.copy(scratch)?,
            },
        );
    }
    Ok(resolved)
}

/// Check unit graph topology and compose each unit's exact path to its root.
fn unit_paths(
    units: &BTreeMap<NodeKey, ResolvedUnit>,
    dimensions: &BTreeMap<NodeKey, Dimension>,
    scratch: &Scratch<'_>,
) -> Result<BTreeMap<NodeKey, Unit>, UnitGraphError> {
    let targets = || {
        units
            .values()
            .filter_map(|unit| Some((unit, unit.target.as_ref()?)))
    };
    if targets().any(|(unit, target)| {
        units
            .get(target)
            .is_some_and(|target| target.dimension != unit.dimension)
    }) {
        return Err(UnitGraphError::from(refuse(
            SemanticGraphCause::CrossDimensionTarget,
        )));
    }
    let mut roots: BTreeMap<NodeKey, Vec<NodeKey>> = BTreeMap::new();
    for (key, unit) in units {
        let slot = roots.entry(unit.dimension.clone()).or_default();
        if unit.target.is_none() {
            slot.push(key.clone());
        }
    }
    if roots.values().any(Vec::is_empty) {
        return Err(UnitGraphError::from(refuse(
            SemanticGraphCause::MissingRoot,
        )));
    }
    if roots.values().any(|found| found.len() > 1) {
        return Err(UnitGraphError::from(refuse(
            SemanticGraphCause::DuplicateRoot,
        )));
    }
    units
        .iter()
        .map(|(key, unit)| {
            scratch.poll()?;
            let mut path = Vec::new();
            let mut canonical = UnitEdge::identity(scratch)?;
            let mut current = (key, unit);
            while let Some(target) = current.1.target.as_ref() {
                if path.len() >= units.len() {
                    return Err(UnitGraphError::from(refuse(
                        SemanticGraphCause::TargetCycle,
                    )));
                }
                let edge = current.1.edge.copy(scratch)?;
                canonical = canonical.followed_by(&edge, &mut ScratchAffine(scratch))?;
                path.push(edge);
                let next = units.get(target).ok_or(UnitGraphError::from(refuse(
                    SemanticGraphCause::UnknownTarget,
                )))?;
                current = (target, next);
            }
            let dimension = dimensions
                .get(&unit.dimension)
                .ok_or(UnitGraphError::from(refuse(
                    SemanticGraphCause::UnknownDimension,
                )))?
                .copy(scratch)?;
            Ok((
                key.clone(),
                Unit {
                    key: key.clone(),
                    dimension_node: unit.dimension.clone(),
                    conversion_class: unit.dimension.clone(),
                    dimension,
                    root: current.0.clone(),
                    path,
                    canonical,
                    coherence: scratch.constant_rational(1)?,
                },
            ))
        })
        .collect()
}

// ---- compound units ----------------------------------------------------------

/// Why a compound-unit preimage was refused at construction.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, thiserror::Error)]
#[error("invalid compound unit: {cause:?}")]
pub struct InvalidCompoundUnit {
    /// The typed reason.
    pub cause: CompoundUnitCause,
}

/// The check that refused a compound-unit preimage.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum CompoundUnitCause {
    /// The preimage does not satisfy `value-compound-unit.schema.json`.
    NonCanonicalPreimage,
    /// A term exponent is zero.
    ZeroExponent,
    /// A root unit appears twice.
    DuplicateTerm,
    /// Terms are not strictly ascending by node key.
    UnsortedTerms,
    /// A term does not name an admitted canonical root unit.
    NotRootUnit,
}

// RFC 8785 JCS: `filament-canonical` orders members itself, so field
// declaration order carries no meaning.
/// The compound-arm [`UnitId`] of exactly these structural root terms.
/// Their FR-201 `terms` arm is encoded under `limits` solely to bound the
/// work of carrying the identity; neither the bytes nor a digest are retained.
///
/// # Errors
///
/// The inner [`IdentityRefusal::InputBytes`] when the preimage's canonical
/// bytes would exceed `limits` (FSL FR-259 Behavior 4): nothing bounds the
/// number of terms or an exponent's size, so a large enough unit reaches any
/// byte limit. The outer error is the kernel [`Stop`]: cancellation, an
/// exponent past a value limit, a storage bound or an allocator denial.
#[implements(
    "FR-129-AC-1",
    "FR-129-AC-2",
    "FR-129-AC-3",
    "FR-137-AC-2",
    "FR-137-AC-6"
)]
pub fn compound_unit_id<'a>(
    terms: impl IntoIterator<Item = (&'a NodeKey, &'a Integer)>,
    limits: Limits,
    bounds: &Bounds,
    storage: &StorageBudget,
) -> Result<Result<UnitId, IdentityRefusal>, Stop> {
    compound_identity(terms, limits, &Scratch::new(bounds, storage))
}

/// The canonical-limit admission of `terms`' encoding as a reservation of
/// the caller's bounds.
struct CanonicalReservation<'s, 'a> {
    scratch: &'s Scratch<'a>,
    failure: Option<Stop>,
}

impl Reservation for CanonicalReservation<'_, '_> {
    fn reserve(&mut self, bytes: usize) -> Result<(), ReservationDenied> {
        self.request(ReservationRequest::Capacity { bytes })
    }

    fn request(&mut self, request: ReservationRequest) -> Result<(), ReservationDenied> {
        if self.failure.is_some() {
            return Err(ReservationDenied);
        }
        let result = match request {
            ReservationRequest::Capacity { bytes } => self.scratch.allocation(bytes),
            _ => self.scratch.poll(),
        };
        result.map_err(|stop| {
            self.failure = Some(stop);
            ReservationDenied
        })
    }
}

#[implements(
    "FR-129-AC-1",
    "FR-129-AC-2",
    "FR-129-AC-3",
    "FR-137-AC-2",
    "FR-137-AC-4",
    "FR-137-AC-5",
    "FR-137-AC-6"
)]
pub(crate) fn compound_identity<'a>(
    terms: impl IntoIterator<Item = (&'a NodeKey, &'a Integer)>,
    limits: Limits,
    scratch: &Scratch<'_>,
) -> Result<Result<UnitId, IdentityRefusal>, Stop> {
    let mut retained = Vec::new();
    for term in terms {
        scratch.push(&mut retained, term)?;
    }
    let render_failure = RefCell::new(None);
    let render = |value: &Integer| {
        value
            .to_decimal_text(scratch.bounds(), scratch.storage())
            .map_err(|stop| {
                *render_failure.borrow_mut() = Some(stop);
                Error::Internal {
                    invariant: "an exponent spelling was stopped by the caller's bounds",
                }
            })
    };
    let mut reservation = CanonicalReservation {
        scratch,
        failure: None,
    };
    let encoded = encode_with_reservation(
        &mut CountingSink::default(),
        &StructuralTerms::new(&retained, &render),
        limits,
        &mut reservation,
    );
    if let Some(stop) = reservation.failure.or_else(|| render_failure.into_inner()) {
        return Err(stop);
    }
    match encoded {
        Ok(_) => {}
        Err(Error::Allocation { requested }) => {
            return Err(StorageFailure::Allocation(requested).into());
        }
        Err(error) => return Ok(Err(error.into())),
    }
    // Exact capacity makes the final ownership transfer a move; it cannot
    // introduce an unadmitted shrink allocation.
    let mut owned = scratch.vector(retained.len())?;
    for (unit, exponent) in retained {
        let exponent = scratch.integer(exponent)?;
        scratch.push(&mut owned, (unit.clone(), exponent))?;
    }
    UnitId::from_compound_terms(owned, scratch.bounds(), scratch.storage()).map(Ok)
}

#[derive(Default)]
struct CountingSink {
    bytes: u64,
}

impl Sink for CountingSink {
    fn write_bytes(&mut self, bytes: &[u8]) -> Result<(), Error> {
        self.bytes = self
            .bytes
            .checked_add(u64::try_from(bytes.len()).unwrap_or(u64::MAX))
            .ok_or(Error::Allocation {
                requested: usize::MAX,
            })?;
        Ok(())
    }
}

struct StructuralTerms<'a> {
    terms: &'a [(&'a NodeKey, &'a Integer)],
    render_exponent: &'a dyn Fn(&Integer) -> Result<DecimalText, Error>,
}

impl<'a> StructuralTerms<'a> {
    fn new(
        terms: &'a [(&'a NodeKey, &'a Integer)],
        render_exponent: &'a dyn Fn(&Integer) -> Result<DecimalText, Error>,
    ) -> Self {
        Self {
            terms,
            render_exponent,
        }
    }
}

impl Encode for StructuralTerms<'_> {
    #[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5", "FR-137-AC-6")]
    #[implements("FR-129-AC-1", "FR-129-AC-2")]
    fn encode_into<S: Sink + ?Sized>(&self, writer: &mut Writer<'_, S>) -> Result<(), Error> {
        writer.begin_object()?;
        writer.name("terms")?;
        writer.begin_array()?;
        writer.admit_work(WorkKind::DocumentVisit, 1)?;
        let mut terms = self.terms.iter();
        loop {
            writer.admit_work(WorkKind::DocumentVisit, 1)?;
            let Some((unit, exponent)) = terms.next() else {
                break;
            };
            writer.begin_object()?;
            writer.name("exponent")?;
            let decimal = (self.render_exponent)(exponent)?;
            writer.string(decimal.as_str())?;
            writer.name("unit")?;
            encode_node_id(writer, unit)?;
            writer.end_object()?;
        }
        writer.end_array()?;
        writer.end_object()
    }
}

/// One pending action in iterative structural node encoding.
enum NodeEvent<'a> {
    Node(NodeKeyView<'a>),
    Text(&'a str),
    EndArray,
    EndObject,
}

/// Emit a nested structural node id through an explicit stack. A path may
/// contain node ids, so recursive serialization would use input-sized stack.
#[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5", "FR-137-AC-6")]
fn encode_node_id<S: Sink + ?Sized>(
    writer: &mut Writer<'_, S>,
    node: &NodeKey,
) -> Result<(), Error> {
    let mut events = Vec::new();
    writer.admit_work(WorkKind::DocumentVisit, 1)?;
    push_node_event(writer, &mut events, NodeEvent::Node(node.view()))?;
    loop {
        writer.admit_work(WorkKind::DocumentVisit, 1)?;
        let Some(event) = events.pop() else { break };
        match event {
            NodeEvent::Node(node) => {
                writer.begin_object()?;
                writer.name("ordinal")?;
                writer.integer(i128::from(node.ordinal()))?;
                writer.name("package")?;
                writer.string(node.package())?;
                writer.name("path")?;
                writer.begin_array()?;
                push_node_event(writer, &mut events, NodeEvent::EndObject)?;
                push_node_event(writer, &mut events, NodeEvent::EndArray)?;
                let path_start = events.len();
                writer.admit_work(WorkKind::DocumentVisit, 1)?;
                let mut path = node.path();
                loop {
                    writer.admit_work(WorkKind::DocumentVisit, 1)?;
                    let Some(segment) = path.next() else { break };
                    push_node_event(
                        writer,
                        &mut events,
                        match segment {
                            PathSegmentView::Text(text) => NodeEvent::Text(text),
                            PathSegmentView::Node(node) => NodeEvent::Node(node),
                        },
                    )?;
                }
                writer.admit_work(WorkKind::DocumentVisit, (events.len() - path_start) / 2)?;
                events[path_start..].reverse();
            }
            NodeEvent::Text(text) => writer.string(text)?,
            NodeEvent::EndArray => writer.end_array()?,
            NodeEvent::EndObject => writer.end_object()?,
        }
    }
    Ok(())
}

#[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5", "FR-137-AC-6")]
fn push_node_event<'a, S: Sink + ?Sized>(
    writer: &mut Writer<'_, S>,
    events: &mut Vec<NodeEvent<'a>>,
    event: NodeEvent<'a>,
) -> Result<(), Error> {
    writer.admit_work(WorkKind::DocumentVisit, 1)?;
    writer.admit_initialized(
        InitializedKind::EncodeTask,
        core::mem::size_of::<NodeEvent<'a>>(),
    )?;
    writer.reserve_list(events, 1)?;
    events.push(event);
    Ok(())
}

/// A normalized compound unit: canonical root-unit keys to nonzero exponents.
/// The empty map is the sole dimensionless unit. Two compound units are equal
/// exactly when their terms are, which is also when their ids are.
pub struct CompoundUnit {
    terms: OrderedIndex<NodeKey, Integer>,
    dimension: Dimension,
}

impl fmt::Debug for CompoundUnit {
    #[implements("FR-137-AC-6")]
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("CompoundUnit")
            .field("terms", &self.terms.debug_as_map())
            .field("dimension", &self.dimension)
            .finish()
    }
}

impl PartialEq for CompoundUnit {
    #[implements("FR-137-AC-6")]
    fn eq(&self, other: &Self) -> bool {
        self.terms == other.terms
    }
}

impl Eq for CompoundUnit {}

impl Hash for CompoundUnit {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.terms.hash(state);
    }
}

impl CompoundUnit {
    /// Copy this unit under the caller's bounds.
    #[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5")]
    pub(crate) fn copy(&self, scratch: &Scratch<'_>) -> Result<Self, Stop> {
        Ok(Self::new(
            copy_terms(&self.terms, scratch)?,
            self.dimension.copy(scratch)?,
        ))
    }

    /// Compound identity is its normalized terms alone; the separately
    /// retained dimension is not an additional identity field.
    #[implements("FR-137-AC-2", "FR-137-AC-5")]
    pub(crate) fn same(&self, other: &Self, scratch: &Scratch<'_>) -> Result<bool, Stop> {
        scratch.same_index(&self.terms, &other.terms, &mut |a, b| Ok(a == b))
    }

    #[cfg(test)]
    pub(crate) fn from_admitted(terms: Vec<(NodeKey, Integer)>, dimension: Dimension) -> Self {
        Self::new(terms.into_iter().collect(), dimension)
    }

    /// A compound unit of admitted `terms`, indexed under the caller's bounds.
    #[implements("FR-137-AC-3", "FR-137-AC-4", "FR-137-AC-5")]
    pub(crate) fn admit(
        terms: Vec<(NodeKey, Integer)>,
        dimension: Dimension,
        scratch: &Scratch<'_>,
        before_term: &mut impl FnMut(usize),
    ) -> Result<Self, Stop> {
        Ok(Self::new(scratch.index(terms, before_term)?, dimension))
    }

    #[implements("FR-137-AC-2", "FR-137-AC-6")]
    fn new(terms: OrderedIndex<NodeKey, Integer>, dimension: Dimension) -> Self {
        Self { terms, dimension }
    }

    /// The single-term compound unit `root^1` of a declared unit's root.
    #[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5")]
    pub(crate) fn of_root(unit: &Unit, scratch: &Scratch<'_>) -> Result<Self, Stop> {
        let mut terms = OrderedIndex::default();
        scratch.insert(
            &mut terms,
            scratch.node(&unit.root)?,
            scratch.constant_integer(1)?,
        )?;
        Ok(Self::new(terms, unit.dimension.copy(scratch)?))
    }

    /// Ascending `(root unit, exponent)` terms.
    pub fn terms(&self) -> impl Iterator<Item = (NodeKey, &Integer)> {
        self.terms
            .iter()
            .map(|(key, exponent)| (key.clone(), exponent))
    }

    /// The normalized dimension map.
    pub fn dimension(&self) -> &Dimension {
        &self.dimension
    }

    /// The structural compound-arm [`UnitId`] after its ordered terms pass
    /// the `limits` encoding bound.
    ///
    /// # Errors
    ///
    /// The outer error is the kernel stop; the inner is the identity refusal
    /// of [`compound_unit_id`].
    #[implements(
        "FR-129-AC-1",
        "FR-129-AC-2",
        "FR-129-AC-3",
        "FR-137-AC-2",
        "FR-137-AC-6"
    )]
    pub fn id(
        &self,
        limits: Limits,
        bounds: &Bounds,
        storage: &StorageBudget,
    ) -> Result<Result<UnitId, IdentityRefusal>, Stop> {
        self.identify(limits, &Scratch::new(bounds, storage))
    }

    #[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5", "FR-137-AC-6")]
    pub(crate) fn identify(
        &self,
        limits: Limits,
        scratch: &Scratch<'_>,
    ) -> Result<Result<UnitId, IdentityRefusal>, Stop> {
        compound_identity(self.terms.iter(), limits, scratch)
    }

    #[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5")]
    pub(crate) fn multiply(&self, other: &Self, scratch: &Scratch<'_>) -> Result<Self, Stop> {
        Ok(Self::new(
            combine(&self.terms, &other.terms, ExponentOperation::Add, scratch)?,
            self.dimension.multiply_with(&other.dimension, scratch)?,
        ))
    }

    #[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5")]
    pub(crate) fn divide(&self, other: &Self, scratch: &Scratch<'_>) -> Result<Self, Stop> {
        Ok(Self::new(
            combine(
                &self.terms,
                &other.terms,
                ExponentOperation::Subtract,
                scratch,
            )?,
            self.dimension.divide_with(&other.dimension, scratch)?,
        ))
    }

    #[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5")]
    pub(crate) fn power(&self, exponent: &Integer, scratch: &Scratch<'_>) -> Result<Self, Stop> {
        Ok(Self::new(
            scale_exponents(&self.terms, exponent, scratch)?,
            self.dimension.power_with(exponent, scratch)?,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::semantic_node::IDENTITY_LIMITS;
    use alloc::vec;
    use filament_exact::{Cancel, CancelCause, PhysicalStop, StorageClass, ValueLimits};
    use ix_trace_rs::trace;

    fn bounds() -> Bounds {
        Bounds::new(
            ValueLimits {
                integer_bits: 1024,
                decimal_digits: 1024,
                scale_expansion: 1024,
                text_input_bytes: 1024,
                text_scalars: 1024,
                normalized_scalars: 1024,
                unit_edges: 1024,
                value_occurrences: 1024,
            },
            Cancel::new(),
        )
    }

    fn storage() -> StorageBudget {
        StorageBudget::new(StorageClass::Workspace, 1 << 30)
    }

    fn id(byte: u8) -> NodeKey {
        crate::test_identity::node(u64::from(byte))
    }

    #[trace("FR-137-AC-2", "FR-137-AC-6")]
    #[test]
    fn ordered_unit_terms_keep_duplicate_policy_hash_and_native_map_debug() {
        use core::hash::{Hash, Hasher};
        use std::collections::hash_map::DefaultHasher;
        #[derive(Debug, Hash)]
        struct Dimension(BTreeMap<NodeKey, Integer>);
        #[derive(Debug)]
        struct CompoundUnit {
            terms: BTreeMap<NodeKey, Integer>,
            dimension: Dimension,
        }
        fn hash(value: &impl Hash) -> u64 {
            let mut state = DefaultHasher::new();
            value.hash(&mut state);
            state.finish()
        }
        let input = || {
            vec![
                (id(3), Integer::from(1_i64)),
                (id(1), Integer::from(-2_i64)),
                (id(3), Integer::from(7_i64)),
            ]
        };
        let expected: BTreeMap<_, _> = input().into_iter().collect();
        let native = super::Dimension::from_admitted(input());
        let oracle = Dimension(input().into_iter().collect());
        assert!(native
            .exponents()
            .eq(expected.iter().map(|(key, value)| (key.clone(), value))));
        assert_eq!(native.exponents().count(), oracle.0.len());
        assert_eq!(hash(&native), hash(&oracle));
        assert_eq!(alloc::format!("{native:?}"), alloc::format!("{oracle:?}"));
        assert_eq!(alloc::format!("{native:#?}"), alloc::format!("{oracle:#?}"));
        let compound = super::CompoundUnit::from_admitted(input(), native);
        let oracle = CompoundUnit {
            terms: expected,
            dimension: oracle,
        };
        assert_eq!(hash(&compound), hash(&oracle.terms));
        assert_eq!(
            compound.dimension().exponents().count(),
            oracle.dimension.0.len()
        );
        assert_eq!(alloc::format!("{compound:?}"), alloc::format!("{oracle:?}"));
        assert_eq!(
            alloc::format!("{compound:#?}"),
            alloc::format!("{oracle:#?}")
        );
        let other_dimension =
            super::CompoundUnit::from_admitted(input(), super::Dimension::dimensionless());
        assert_eq!(
            compound, other_dimension,
            "compound identity depends on root terms, not a repeated dimension witness"
        );
        assert_eq!(hash(&compound), hash(&other_dimension));
    }

    /// FSL FR-259 Behavior 4: a compound-unit preimage over the byte limit
    /// it is encoded under refuses with that limit and the bytes it needed,
    /// never a panic and never a malformed value. Under the default limit
    /// the same terms have an id.
    #[trace("TC-728", "FR-259-AC-2")]
    #[test]
    fn a_compound_unit_over_the_identity_byte_limit_refuses_with_the_limit() {
        let (one, two) = (Integer::from(1_i64), Integer::from(-2_i64));
        let first = id(1);
        let second = id(2);
        let terms = || [(&first, &one), (&second, &two)];
        assert!(matches!(
            compound_unit_id(terms(), IDENTITY_LIMITS, &bounds(), &storage()),
            Ok(Ok(_))
        ));
        let Ok(Err(IdentityRefusal::InputBytes { bound, required })) =
            compound_unit_id(terms(), Limits::new(64), &bounds(), &storage())
        else {
            panic!("a two-term preimage is longer than 64 bytes");
        };
        assert_eq!(bound, 64);
        assert!(required > 64, "the refusal names the bytes it needed");
    }

    /// A nested structural path is measured as the complete FR-201 node form.
    #[trace("TC-728", "FR-259-AC-2")]
    #[test]
    fn a_nested_node_path_is_measured_before_carrying_the_compound_id() {
        let outer = crate::test_identity::nested_node();
        let exponent = Integer::one();
        let canonical = br#"{"terms":[{"exponent":"1","unit":{"ordinal":2,"package":"P","path":[{"ordinal":1,"package":"P","path":["inner"]},"outer"]}}]}"#;
        let required = u64::try_from(canonical.len()).unwrap();
        assert_eq!(
            compound_unit_id(
                [(&outer, &exponent)],
                Limits::new(required),
                &bounds(),
                &storage()
            ),
            Ok(Ok(UnitId::from_compound_terms(
                vec![(outer.clone(), Integer::one())],
                &bounds(),
                &storage()
            )
            .unwrap()))
        );
        assert_eq!(
            compound_unit_id(
                [(&outer, &exponent)],
                Limits::new(required - 1),
                &bounds(),
                &storage()
            ),
            Ok(Err(IdentityRefusal::InputBytes {
                bound: required - 1,
                required,
            }))
        );
    }

    /// Ordered roots keep their exact exponents in the returned id, and the
    /// measured preimage holds each exponent's full canonical decimal text.
    #[trace("TC-728", "FR-129-AC-1")]
    #[test]
    fn a_large_negative_exponent_is_carried_exactly_and_measured_in_full() {
        let (first, second) = (id(1), id(2));
        let one = Integer::from(1_i64);
        let wide = Integer::from(-(1_i128 << 100));
        let narrow = Integer::from(-1_i64);
        let identified = compound_unit_id(
            [(&first, &one), (&second, &wide)],
            IDENTITY_LIMITS,
            &bounds(),
            &storage(),
        );
        assert_eq!(
            identified,
            Ok(Ok(UnitId::from_compound_terms(
                vec![
                    (first.clone(), Integer::from(1_i64)),
                    (second.clone(), Integer::from(-(1_i128 << 100)))
                ],
                &bounds(),
                &storage()
            )
            .unwrap()))
        );
        let fit = |exponent: &Integer| -> u64 {
            (0..4096_u64)
                .find(|limit| {
                    matches!(
                        compound_unit_id(
                            [(&first, &one), (&second, exponent)],
                            Limits::new(*limit),
                            &bounds(),
                            &storage()
                        ),
                        Ok(Ok(_))
                    )
                })
                .expect("the preimage fits 4096 bytes")
        };
        let decimal = "-1267650600228229401496703205376";
        assert_eq!(
            fit(&wide) - fit(&narrow),
            u64::try_from(decimal.len() - "-1".len()).unwrap(),
            "the preimage carries the full decimal exponent"
        );
    }

    /// The preimage with a large negative exponent fits exactly at its
    /// complete canonical length `n`, and one byte under it refuses with
    /// `InputBytes { bound: n - 1, required: n }` and no id.
    #[trace("TC-728", "FR-129-AC-2")]
    #[test]
    fn one_byte_under_the_exact_fit_refuses_with_the_exact_requirement() {
        let (first, second) = (id(1), id(2));
        let (one, wide) = (Integer::from(1_i64), Integer::from(-(1_i128 << 100)));
        let identify = |limit: u64| {
            compound_unit_id(
                [(&first, &one), (&second, &wide)],
                Limits::new(limit),
                &bounds(),
                &storage(),
            )
        };
        let exact = (0..4096_u64)
            .find(|limit| matches!(identify(*limit), Ok(Ok(_))))
            .expect("the preimage fits 4096 bytes");
        assert!(exact > 0);
        assert_eq!(
            identify(exact - 1),
            Ok(Err(IdentityRefusal::InputBytes {
                bound: exact - 1,
                required: exact,
            }))
        );
    }

    /// A storage bound too small for the exponent spelling or the term vector
    /// stops with the kernel's storage stop, and a cancelled handle with its
    /// cause; neither is an input refusal and no id is returned.
    #[trace("TC-728", "FR-129-AC-3")]
    #[test]
    fn identity_construction_returns_the_kernel_stop_for_storage_and_cancellation() {
        let (first, second) = (id(1), id(2));
        let (one, wide) = (Integer::from(1_i64), Integer::from(-(1_i128 << 100)));
        let terms = || [(&first, &one), (&second, &wide)];
        let under = |bound: u64| {
            compound_unit_id(
                terms(),
                IDENTITY_LIMITS,
                &bounds(),
                &StorageBudget::new(StorageClass::Workspace, bound),
            )
        };
        let fit = (0..1 << 16)
            .find(|bound| matches!(under(*bound), Ok(Ok(_))))
            .expect("the identity fits 64 KiB");
        assert!(fit > 0, "construction reserves storage");
        for bound in 0..fit {
            assert!(
                matches!(
                    under(bound),
                    Err(Stop::Physical(PhysicalStop::WorkspaceLimit { bound: b, .. })) if b == bound
                ),
                "bound {bound} stops on the workspace limit"
            );
        }
        let cancel = Cancel::new();
        cancel.cancel(CancelCause::Requested);
        assert_eq!(
            compound_unit_id(
                terms(),
                IDENTITY_LIMITS,
                &Bounds::new(*bounds().limits(), cancel),
                &storage(),
            ),
            Err(Stop::Cancelled {
                cause: CancelCause::Requested
            })
        );
    }

    fn rational(numerator: i64) -> Rational {
        Rational::from_parts(
            &Integer::from(numerator),
            &Integer::one(),
            &bounds(),
            &storage(),
        )
        .unwrap()
    }

    /// A dimension node cannot hold terms `check_terms` refuses, so
    /// `UnitGraph::from_checked_nodes` never sees a zero exponent, a repeat
    /// or unsorted terms; the refusals come in `check_terms`' order.
    #[test]
    fn a_dimension_node_refuses_zero_then_repeated_then_unsorted_terms() {
        let term = |key, exponent: i64| (id(key), Integer::from(exponent));
        assert!(DimensionNode::checked(
            vec![term(1, 2), term(2, -1)],
            NominalDeclaration::default()
        )
        .is_ok());
        assert_eq!(
            DimensionNode::checked(
                vec![term(2, 1), term(1, 0), term(1, 1)],
                NominalDeclaration::default()
            ),
            Err(SemanticGraphCause::ZeroExponent)
        );
        assert_eq!(
            DimensionNode::checked(vec![term(1, 1), term(1, 1)], NominalDeclaration::default()),
            Err(SemanticGraphCause::DuplicateTerm)
        );
        assert_eq!(
            DimensionNode::checked(vec![term(2, 1), term(1, 1)], NominalDeclaration::default()),
            Err(SemanticGraphCause::UnsortedTerms)
        );
    }

    /// A unit node refuses a zero scale before a non-identity root, and its
    /// root-ness is its own `target`, so the edge check cannot disagree with
    /// the node it is stored in.
    #[test]
    fn a_unit_node_refuses_a_zero_scale_then_a_non_identity_root() {
        assert_eq!(
            UnitNode::checked(
                id(1),
                None,
                rational(0),
                rational(5),
                NominalDeclaration::default()
            ),
            Err(SemanticGraphCause::ZeroScale)
        );
        assert_eq!(
            UnitNode::checked(
                id(1),
                None,
                rational(2),
                rational(0),
                NominalDeclaration::default()
            ),
            Err(SemanticGraphCause::NonIdentityRoot)
        );
        assert!(UnitNode::checked(
            id(1),
            None,
            rational(1),
            rational(0),
            NominalDeclaration::default()
        )
        .is_ok());
        assert!(UnitNode::checked(
            id(1),
            Some(id(2)),
            rational(2),
            rational(3),
            NominalDeclaration::default()
        )
        .is_ok());
    }

    /// A dimensionless derived node remains distinct from a base dimension,
    /// so a root unit on it carries the empty dimension map.
    #[trace("FR-091-AC-35", "QSpec-FR-142-AC-16", "QSpec-TC-187")]
    #[test]
    fn an_empty_derived_dimension_is_dimensionless_and_not_a_base_dimension() {
        let length = id(1);
        let number = id(2);
        let one = id(3);
        let dimensions = BTreeMap::from([
            (
                length.clone(),
                DimensionNode::checked(vec![], NominalDeclaration::default()).unwrap(),
            ),
            (
                number.clone(),
                DimensionNode::checked_derived(vec![], NominalDeclaration::default()).unwrap(),
            ),
        ]);
        let units = BTreeMap::from([(
            one.clone(),
            UnitNode::checked(
                number.clone(),
                None,
                rational(1),
                rational(0),
                NominalDeclaration::default(),
            )
            .unwrap(),
        )]);

        let graph =
            UnitGraph::from_checked_nodes(&dimensions, &units, &bounds(), &storage()).unwrap();

        assert!(!graph.dimension(length).unwrap().is_dimensionless());
        assert!(graph.dimension(number.clone()).unwrap().is_dimensionless());
        assert!(graph.unit(one).unwrap().dimension().is_dimensionless());
        assert!(matches!(
            graph.nominal.get(&number).map(|node| &node.form),
            Some(NominalUnitForm::Dimension { base: false, terms }) if terms.is_empty()
        ));
    }

    /// Nonempty derived maps retain their base exponents and unresolved base
    /// keys still refuse instead of becoming a dimensionless dimension.
    #[trace("FR-091-AC-35", "QSpec-FR-142-AC-16")]
    #[test]
    fn derived_dimensions_keep_terms_and_refuse_unknown_base_dimensions() {
        let length = id(1);
        let area = id(2);
        let dimensions = BTreeMap::from([
            (
                length.clone(),
                DimensionNode::checked(vec![], NominalDeclaration::default()).unwrap(),
            ),
            (
                area.clone(),
                DimensionNode::checked_derived(
                    vec![(length.clone(), Integer::from(2_i64))],
                    NominalDeclaration::default(),
                )
                .unwrap(),
            ),
        ]);
        let graph =
            UnitGraph::from_checked_nodes(&dimensions, &BTreeMap::new(), &bounds(), &storage())
                .unwrap();
        assert_eq!(
            graph
                .dimension(area)
                .unwrap()
                .exponents()
                .collect::<Vec<_>>(),
            vec![(length.clone(), &Integer::from(2_i64))]
        );

        let unknown = id(3);
        let invalid_dimensions = BTreeMap::from([(
            id(4),
            DimensionNode::checked_derived(
                vec![(unknown, Integer::one())],
                NominalDeclaration::default(),
            )
            .unwrap(),
        )]);
        assert_eq!(
            UnitGraph::from_checked_nodes(
                &invalid_dimensions,
                &BTreeMap::new(),
                &bounds(),
                &storage()
            ),
            Err(UnitGraphError::Invalid(InvalidSemanticGraph {
                cause: SemanticGraphCause::UnknownDimension
            }))
        );
    }
}
