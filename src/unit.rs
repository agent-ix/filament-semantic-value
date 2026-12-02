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

use quire_canonical::{
    encode_with_reservation, Encode, Error, InitializedKind, LimitExceeded, LimitKind, Limits,
    Sink, WorkKind, Writer,
};

use filament_exact::{
    Integer, IntegerCopyError, IntegerDecimalError, NodeKey, NodeKeyView, PathSegmentView,
    Rational, UnitId,
};
use ix_trace_rs::implements;

use crate::declaration::OrderedIndex;
use crate::native_funding::{permitting, FundingFailure, NativeFunding};
use core::fmt;

use crate::semantic_node::{
    check_terms, IdentityRefusal, InvalidSemanticGraph, SemanticGraphCause, IDENTITY_LIMITS,
};

mod equivalence;
pub use equivalence::{DimensionEquivalenceCause, DimensionEquivalenceRefusal};

/// The graph refusal of `cause`.
fn refuse(cause: SemanticGraphCause) -> InvalidSemanticGraph {
    InvalidSemanticGraph { cause }
}

// ---- dimensions --------------------------------------------------------------

/// A normalized dimension: base-dimension node keys to nonzero exponents.
#[allow(
    clippy::derived_hash_with_manual_eq,
    reason = "manual equality shares caller-funded comparison without changing the derived field identity or hash"
)]
#[derive(Default, Hash)]
pub struct Dimension(OrderedIndex<NodeKey, Integer>);

impl Clone for Dimension {
    #[implements("FR-137-AC-6")]
    fn clone(&self) -> Self {
        permitting(|funding| self.copy_native(funding))
    }
}

impl PartialEq for Dimension {
    #[implements("FR-137-AC-6")]
    fn eq(&self, other: &Self) -> bool {
        crate::native_funding::permitting(|funding| self.same_with_funding(other, funding))
    }
}
impl Eq for Dimension {}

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
    #[implements("FR-137-AC-2", "FR-137-AC-6")]
    pub(crate) fn from_admitted(terms: Vec<(NodeKey, Integer)>) -> Self {
        crate::native_funding::permitting(|funding| {
            Self::from_admitted_with_funding(terms, funding, &mut |_| {})
        })
    }

    #[implements("FR-137-AC-3", "FR-137-AC-4", "FR-137-AC-5")]
    pub(crate) fn from_admitted_with_funding<E>(
        terms: Vec<(NodeKey, Integer)>,
        funding: &crate::native_funding::NativeFunding<'_, E>,
        before_term: &mut impl FnMut(usize),
    ) -> Result<Self, crate::native_funding::FundingFailure<E>> {
        funding.index(terms, before_term).map(Self)
    }

    #[implements("FR-137-AC-2", "FR-137-AC-5")]
    pub(crate) fn same_with_funding<E>(
        &self,
        other: &Self,
        funding: &crate::native_funding::NativeFunding<'_, E>,
    ) -> Result<bool, crate::native_funding::FundingFailure<E>> {
        funding.same_index(&self.0, &other.0, &mut |a, b| {
            a.compare_with_funding(b, &mut |request| funding.request(request))
                .map(core::cmp::Ordering::is_eq)
                .map_err(crate::native_funding::NativeFunding::native_failure)
        })
    }

    #[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5")]
    pub(crate) fn copy_native<E>(
        &self,
        funding: &NativeFunding<'_, E>,
    ) -> Result<Self, FundingFailure<E>> {
        copy_terms(&self.0, funding).map(Self)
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
    pub fn multiply(&self, other: &Self) -> Self {
        permitting(|funding| self.multiply_native(other, funding))
    }

    #[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5")]
    pub(crate) fn multiply_native<E>(
        &self,
        other: &Self,
        funding: &NativeFunding<'_, E>,
    ) -> Result<Self, FundingFailure<E>> {
        combine(&self.0, &other.0, ExponentOperation::Add, funding).map(Self)
    }

    /// Subtract exponents.
    #[implements("FR-137-AC-2", "FR-137-AC-6")]
    pub fn divide(&self, other: &Self) -> Self {
        permitting(|funding| self.divide_native(other, funding))
    }

    #[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5")]
    pub(crate) fn divide_native<E>(
        &self,
        other: &Self,
        funding: &NativeFunding<'_, E>,
    ) -> Result<Self, FundingFailure<E>> {
        combine(&self.0, &other.0, ExponentOperation::Subtract, funding).map(Self)
    }

    /// Multiply every exponent by `exponent`.
    #[implements("FR-137-AC-2", "FR-137-AC-6")]
    pub fn power(&self, exponent: &Integer) -> Self {
        permitting(|funding| self.power_native(exponent, funding))
    }

    #[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5")]
    pub(crate) fn power_native<E>(
        &self,
        exponent: &Integer,
        funding: &NativeFunding<'_, E>,
    ) -> Result<Self, FundingFailure<E>> {
        scale_exponents(&self.0, exponent, funding).map(Self)
    }
}

#[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5")]
fn copy_terms<E>(
    source: &OrderedIndex<NodeKey, Integer>,
    funding: &NativeFunding<'_, E>,
) -> Result<OrderedIndex<NodeKey, Integer>, FundingFailure<E>> {
    source.try_copy_with(
        &mut || funding.work(1),
        &mut |key, value| Ok((funding.node(key)?, funding.integer(value)?)),
        |values, count| {
            if count != 0 {
                let bytes = core::alloc::Layout::array::<(NodeKey, Integer)>(count)
                    .map_err(|_| {
                        crate::declaration::StorageFailure::Capacity(
                            crate::declaration::StorageRequest::new(
                                usize::MAX,
                                crate::declaration::StorageUnit::Bytes,
                            ),
                        )
                    })?
                    .size();
                funding.initialize(bytes)?;
                funding.reserve(values, count)?;
            }
            Ok(())
        },
    )
}

#[derive(Clone, Copy)]
enum ExponentOperation {
    Add,
    Subtract,
}

/// Combine the original two exponent maps key by key and drop zero exponents.
#[implements("FR-137-AC-2", "FR-137-AC-6")]
fn combine<E>(
    left: &OrderedIndex<NodeKey, Integer>,
    right: &OrderedIndex<NodeKey, Integer>,
    operation: ExponentOperation,
    funding: &NativeFunding<'_, E>,
) -> Result<OrderedIndex<NodeKey, Integer>, FundingFailure<E>> {
    let mut keys = OrderedIndex::default();
    funding.work(1)?;
    let mut original = left.keys().chain(right.keys());
    loop {
        funding.work(1)?;
        let Some(key) = original.next() else { break };
        funding.insert(&mut keys, funding.node(key)?, ())?;
    }
    let zero = funding.constant_integer(0)?;
    let mut result = OrderedIndex::default();
    funding.work(1)?;
    let mut keys = keys.into_iter();
    loop {
        funding.work(1)?;
        let Some((key, ())) = keys.next() else { break };
        let left = funding.get(left, &key)?.unwrap_or(&zero);
        let right = funding.get(right, &key)?.unwrap_or(&zero);
        let exponent = funding.numeric(|reservation| match operation {
            ExponentOperation::Add => left.add_reserved(right, reservation),
            ExponentOperation::Subtract => left.sub_reserved(right, reservation),
        })?;
        funding.work(1)?;
        if !exponent.is_zero() {
            funding.insert(&mut result, key, exponent)?;
        }
    }
    Ok(result)
}

#[implements("FR-137-AC-2", "FR-137-AC-6")]
fn scale_exponents<E>(
    terms: &OrderedIndex<NodeKey, Integer>,
    exponent: &Integer,
    funding: &NativeFunding<'_, E>,
) -> Result<OrderedIndex<NodeKey, Integer>, FundingFailure<E>> {
    let mut result = OrderedIndex::default();
    funding.work(1)?;
    let mut terms = terms.iter();
    loop {
        funding.work(1)?;
        let Some((key, value)) = terms.next() else {
            break;
        };
        let key = funding.node(key)?;
        let value = funding.numeric(|reservation| value.mul_reserved(exponent, reservation))?;
        funding.work(1)?;
        if !value.is_zero() {
            funding.insert(&mut result, key, value)?;
        }
    }
    Ok(result)
}

// ---- units -------------------------------------------------------------------

/// One exact affine edge `target = scale × source + offset`.
#[allow(
    clippy::derived_hash_with_manual_eq,
    reason = "manual equality shares caller-funded comparison without changing the derived field identity or hash"
)]
#[derive(Debug, Hash)]
pub struct UnitEdge {
    scale: Rational,
    offset: Rational,
}

impl Clone for UnitEdge {
    #[implements("FR-137-AC-6")]
    fn clone(&self) -> Self {
        permitting(|funding| self.copy_native(funding))
    }
}

impl PartialEq for UnitEdge {
    #[implements("FR-137-AC-6")]
    fn eq(&self, other: &Self) -> bool {
        crate::native_funding::permitting(|funding| self.same_with_funding(other, funding))
    }
}
impl Eq for UnitEdge {}

pub(crate) trait AffineArithmetic {
    type Error;
    fn multiply(&mut self, left: &Rational, right: &Rational) -> Result<Rational, Self::Error>;
    fn add(&mut self, left: &Rational, right: &Rational) -> Result<Rational, Self::Error>;
}

struct UnmeteredAffine;
impl AffineArithmetic for UnmeteredAffine {
    type Error = core::convert::Infallible;
    fn multiply(&mut self, left: &Rational, right: &Rational) -> Result<Rational, Self::Error> {
        Ok(left.mul(right))
    }
    fn add(&mut self, left: &Rational, right: &Rational) -> Result<Rational, Self::Error> {
        Ok(left.add(right))
    }
}

impl UnitEdge {
    #[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5")]
    fn copy_native<E>(&self, funding: &NativeFunding<'_, E>) -> Result<Self, FundingFailure<E>> {
        Ok(Self {
            scale: funding.rational(&self.scale)?,
            offset: funding.rational(&self.offset)?,
        })
    }

    #[implements("FR-137-AC-2", "FR-137-AC-5")]
    pub(crate) fn same_with_funding<E>(
        &self,
        other: &Self,
        funding: &crate::native_funding::NativeFunding<'_, E>,
    ) -> Result<bool, crate::native_funding::FundingFailure<E>> {
        Ok(funding.same_rational(&self.scale, &other.scale)?
            && funding.same_rational(&self.offset, &other.offset)?)
    }

    pub(crate) fn from_admitted(scale: Rational, offset: Rational) -> Self {
        Self { scale, offset }
    }

    pub(crate) fn identity() -> Self {
        crate::native_funding::permitting(Self::identity_with_funding)
    }

    #[implements("FR-137-AC-3", "FR-137-AC-4", "FR-137-AC-5")]
    pub(crate) fn identity_with_funding<E>(
        funding: &crate::native_funding::NativeFunding<'_, E>,
    ) -> Result<Self, crate::native_funding::FundingFailure<E>> {
        Ok(Self {
            scale: funding.constant_rational(1)?,
            offset: funding.constant_rational(0)?,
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
        let identity = scale == Rational::from_integer(Integer::one()) && offset.is_zero();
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
#[allow(
    clippy::derived_hash_with_manual_eq,
    reason = "manual equality shares caller-funded comparison without changing the derived field identity or hash"
)]
#[derive(Debug, Hash)]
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

impl Clone for Unit {
    #[implements("FR-137-AC-6")]
    fn clone(&self) -> Self {
        permitting(|funding| self.copy_native(funding))
    }
}

impl PartialEq for Unit {
    #[implements("FR-137-AC-6")]
    fn eq(&self, other: &Self) -> bool {
        crate::native_funding::permitting(|funding| self.same_with_funding(other, funding))
    }
}
impl Eq for Unit {}

impl Unit {
    #[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5")]
    pub(crate) fn copy_native<E>(
        &self,
        funding: &NativeFunding<'_, E>,
    ) -> Result<Self, FundingFailure<E>> {
        funding.initialize(core::mem::size_of::<Self>())?;
        Ok(Self {
            key: funding.node(&self.key)?,
            dimension_node: funding.node(&self.dimension_node)?,
            conversion_class: funding.node(&self.conversion_class)?,
            dimension: self.dimension.copy_native(funding)?,
            root: funding.node(&self.root)?,
            path: self.copy_path(funding)?,
            canonical: self.canonical.copy_native(funding)?,
            coherence: funding.rational(&self.coherence)?,
        })
    }

    #[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5")]
    fn copy_path<E>(
        &self,
        funding: &NativeFunding<'_, E>,
    ) -> Result<Vec<UnitEdge>, FundingFailure<E>> {
        let mut path = funding.vector(self.path.len())?;
        funding.work(1)?;
        let mut source = self.path.iter();
        loop {
            funding.work(1)?;
            let Some(edge) = source.next() else { break };
            path.push(edge.copy_native(funding)?);
        }
        Ok(path)
    }

    #[implements("FR-137-AC-2", "FR-137-AC-6")]
    pub(crate) fn dimension_node_ref(&self) -> &NodeKey {
        &self.dimension_node
    }

    #[cfg(test)]
    pub(crate) fn from_admitted(
        key: NodeKey,
        dimension_node: NodeKey,
        dimension: Dimension,
        root: NodeKey,
        path: Vec<UnitEdge>,
        canonical: UnitEdge,
    ) -> Self {
        crate::native_funding::permitting(|funding| {
            Self::from_admitted_by(funding, || {
                Ok((key, dimension_node, dimension, root, path, canonical))
            })
        })
    }

    #[implements("FR-137-AC-2", "FR-137-AC-5")]
    pub(crate) fn same_with_funding<E>(
        &self,
        other: &Self,
        funding: &crate::native_funding::NativeFunding<'_, E>,
    ) -> Result<bool, crate::native_funding::FundingFailure<E>> {
        for (left, right) in [
            (&self.key, &other.key),
            (&self.dimension_node, &other.dimension_node),
            (&self.conversion_class, &other.conversion_class),
        ] {
            if !funding.compare(left, right)?.is_eq() {
                return Ok(false);
            }
        }
        if !self
            .dimension
            .same_with_funding(&other.dimension, funding)?
            || !funding.compare(&self.root, &other.root)?.is_eq()
        {
            return Ok(false);
        }
        funding.work(1)?;
        if self.path.len() != other.path.len() {
            return Ok(false);
        }
        for index in 0..self.path.len() {
            funding.work(1)?;
            if !self.path[index].same_with_funding(&other.path[index], funding)? {
                return Ok(false);
            }
        }
        Ok(self
            .canonical
            .same_with_funding(&other.canonical, funding)?
            && funding.same_rational(&self.coherence, &other.coherence)?)
    }

    #[implements("FR-137-AC-3", "FR-137-AC-4", "FR-137-AC-5")]
    pub(crate) fn from_admitted_by<E>(
        funding: &crate::native_funding::NativeFunding<'_, E>,
        build: impl FnOnce() -> Result<
            (
                NodeKey,
                NodeKey,
                Dimension,
                NodeKey,
                Vec<UnitEdge>,
                UnitEdge,
            ),
            crate::native_funding::FundingFailure<E>,
        >,
    ) -> Result<Self, crate::native_funding::FundingFailure<E>> {
        funding.initialize(core::mem::size_of::<Self>())?;
        let (key, dimension_node, dimension, root, path, canonical) = build()?;
        let conversion_class = funding.node(&dimension_node)?;
        let coherence = funding.constant_rational(1)?;
        Ok(Self {
            key,
            conversion_class,
            dimension_node,
            dimension,
            root,
            path,
            canonical,
            coherence,
        })
    }

    /// The unit node key.
    pub fn key(&self) -> NodeKey {
        self.key.clone()
    }

    /// The declared-arm [`UnitId`]: this admitted unit's node key under the
    /// `filament.checked-semantic-node/v1` label.
    pub fn id(&self) -> UnitId {
        UnitId::declared(self.key.clone())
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
#[derive(Clone, Debug, Eq, PartialEq)]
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
#[derive(Clone, Debug, Eq, PartialEq)]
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

/// A dimension node after its per-node checks, as read: whether it is a base
/// dimension, its `(base dimension id, exponent)` terms, and its
/// [`NominalDeclaration`]. Each id is an admitted structural node key.
/// Built only by
/// [`DimensionNode::checked`].
#[derive(Clone, Debug, Eq, PartialEq)]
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
#[derive(Clone, Debug, Eq, PartialEq)]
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
#[derive(Clone, Debug, Default, Eq, PartialEq)]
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
    ) -> Result<Self, InvalidSemanticGraph> {
        let dimension_maps = dimension_maps(dimensions)?;
        let resolved = resolve_units(units, dimensions)?;
        let mut nominal = BTreeMap::new();
        for (key, node) in dimensions {
            let terms = match dimension_maps.get(key) {
                Some(map) if !node.terms.is_empty() => map
                    .0
                    .iter()
                    .map(|(base, exponent)| (base.clone(), exponent.clone()))
                    .collect(),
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
                            scale: unit.edge.scale.clone(),
                            offset: unit.edge.offset.clone(),
                        },
                    },
                );
            }
        }
        let units = unit_paths(&resolved, &dimension_maps)?;
        Ok(Self {
            dimensions: dimension_maps,
            units,
            nominal_units: None,
            nominal,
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
    ) -> Result<CompoundUnit, InvalidCompoundUnit> {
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
            dimension = dimension.multiply(&root.dimension.power(exponent));
            compound_terms.insert(key.clone(), exponent.clone());
        }
        Ok(CompoundUnit::new(compound_terms, dimension))
    }
}

/// The refusal: the node key names no admitted unit.
#[derive(Clone, Debug, Eq, Hash, PartialEq, thiserror::Error)]
#[error("node key {key} names no admitted unit")]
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
) -> Result<BTreeMap<NodeKey, Dimension>, InvalidSemanticGraph> {
    dimensions
        .iter()
        .map(|(key, node)| {
            if node.base {
                return Ok((
                    key.clone(),
                    Dimension([(key.clone(), Integer::one())].into()),
                ));
            }
            let mut terms = BTreeMap::new();
            for (term, exponent) in &node.terms {
                let base = dimensions
                    .get_key_value(term)
                    .map(|(key, _)| key.clone())
                    .ok_or(refuse(SemanticGraphCause::UnknownDimension))?;
                if dimensions.get(&base).is_some_and(|base| !base.base) {
                    return Err(refuse(SemanticGraphCause::NonBaseDimensionTerm));
                }
                terms.insert(base, exponent.clone());
            }
            Ok((key.clone(), Dimension(terms.into_iter().collect())))
        })
        .collect()
}

/// Resolve every unit's dimension, then every unit's target, by lookup among
/// the admitted keys.
fn resolve_units(
    units: &BTreeMap<NodeKey, UnitNode>,
    dimensions: &BTreeMap<NodeKey, DimensionNode>,
) -> Result<BTreeMap<NodeKey, ResolvedUnit>, InvalidSemanticGraph> {
    let resolved_dimensions = units
        .values()
        .map(|unit| {
            dimensions
                .get_key_value(&unit.dimension)
                .map(|(key, _)| key.clone())
        })
        .collect::<Option<Vec<_>>>()
        .ok_or(refuse(SemanticGraphCause::UnknownDimension))?;
    units
        .iter()
        .zip(resolved_dimensions)
        .map(|((key, unit), dimension)| {
            let target = unit
                .target
                .as_ref()
                .map(|id| {
                    units
                        .get_key_value(id)
                        .map(|(key, _)| key.clone())
                        .ok_or(refuse(SemanticGraphCause::UnknownTarget))
                })
                .transpose()?;
            Ok((
                key.clone(),
                ResolvedUnit {
                    dimension,
                    target,
                    edge: unit.edge.clone(),
                },
            ))
        })
        .collect()
}

/// Check unit graph topology and compose each unit's exact path to its root.
fn unit_paths(
    units: &BTreeMap<NodeKey, ResolvedUnit>,
    dimensions: &BTreeMap<NodeKey, Dimension>,
) -> Result<BTreeMap<NodeKey, Unit>, InvalidSemanticGraph> {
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
        return Err(refuse(SemanticGraphCause::CrossDimensionTarget));
    }
    let mut roots: BTreeMap<NodeKey, Vec<NodeKey>> = BTreeMap::new();
    for (key, unit) in units {
        let slot = roots.entry(unit.dimension.clone()).or_default();
        if unit.target.is_none() {
            slot.push(key.clone());
        }
    }
    if roots.values().any(Vec::is_empty) {
        return Err(refuse(SemanticGraphCause::MissingRoot));
    }
    if roots.values().any(|found| found.len() > 1) {
        return Err(refuse(SemanticGraphCause::DuplicateRoot));
    }
    units
        .iter()
        .map(|(key, unit)| {
            let mut path = Vec::new();
            let mut canonical = UnitEdge::identity();
            let mut current = (key, unit);
            while let Some(target) = current.1.target.as_ref() {
                if path.len() >= units.len() {
                    return Err(refuse(SemanticGraphCause::TargetCycle));
                }
                let edge = current.1.edge.clone();
                canonical = canonical
                    .followed_by(&edge, &mut UnmeteredAffine)
                    .unwrap_or_else(|never| match never {});
                path.push(edge);
                let next = units
                    .get(target)
                    .ok_or(refuse(SemanticGraphCause::UnknownTarget))?;
                current = (target, next);
            }
            let dimension = dimensions
                .get(&unit.dimension)
                .cloned()
                .ok_or(refuse(SemanticGraphCause::UnknownDimension))?;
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
                    coherence: Rational::from_integer(Integer::one()),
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

/// Reserve `additional` elements and report only the bytes this request adds.
/// The callback lets a test deny the same boundary without a global allocator.
#[cfg(test)]
fn reserve_identity<T, E>(
    values: &mut Vec<T>,
    additional: usize,
    before: &mut impl FnMut(usize) -> Result<(), E>,
    refused: impl FnOnce(usize) -> E,
) -> Result<(), E> {
    if additional <= values.capacity().saturating_sub(values.len()) {
        return Ok(());
    }
    let requested = additional.saturating_mul(core::mem::size_of::<T>());
    before(requested)?;
    values
        .try_reserve(additional)
        .map_err(|_| refused(requested))
}

// RFC 8785 JCS: `quire-canonical` orders members itself, so field
// declaration order carries no meaning.
/// The compound-arm [`UnitId`] of exactly these structural root terms.
/// Their FR-201 `terms` arm is encoded under `limits` solely to bound the
/// work of carrying the identity; neither the bytes nor a digest are retained.
///
/// # Errors
///
/// [`IdentityRefusal::InputBytes`] when the preimage's canonical bytes would
/// exceed `limits` (FSL FR-259 Behavior 4): nothing bounds the number of
/// terms or an exponent's size, so a large enough unit reaches any byte
/// limit. [`IdentityRefusal::Allocation`] reports failed term-vector, encoder
/// stack, structural-node-copy, integer-copy and decimal-text reservations
/// with the requested bytes.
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
) -> Result<UnitId, IdentityRefusal> {
    compound_unit_id_with(
        terms,
        limits,
        Integer::try_clone,
        Integer::try_to_decimal_string,
    )
}

#[implements(
    "FR-129-AC-1",
    "FR-129-AC-2",
    "FR-129-AC-3",
    "FR-137-AC-2",
    "FR-137-AC-6"
)]
fn compound_unit_id_with<'a>(
    terms: impl IntoIterator<Item = (&'a NodeKey, &'a Integer)>,
    limits: Limits,
    copy_exponent: impl Fn(&Integer) -> Result<Integer, IntegerCopyError>,
    render_exponent: impl Fn(&Integer, usize) -> Result<String, IntegerDecimalError>,
) -> Result<UnitId, IdentityRefusal> {
    identity_permitting(|funding| {
        compound_unit_id_core(
            terms,
            limits,
            funding,
            |value| {
                copy_exponent(value)
                    .map_err(|error| IdentityFailure::Identity(integer_copy_refusal(error)))
            },
            &render_exponent,
        )
    })
}

/// Carry the same structural compound identity through the original caller's
/// native work, initialized-length and allocation admission.
///
/// The inner result preserves the ordinary canonical-byte and identity
/// refusals. The outer error preserves the first caller denial or native
/// allocation/capacity failure. `limits` is the caller's original bound.
#[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5", "FR-137-AC-6")]
#[implements("FR-129-AC-1", "FR-129-AC-2", "FR-129-AC-3")]
pub fn compound_unit_id_with_funding<'a, E>(
    terms: impl IntoIterator<Item = (&'a NodeKey, &'a Integer)>,
    limits: Limits,
    before: &mut impl FnMut(filament_exact::ValueFundingRequest) -> Result<(), E>,
) -> Result<Result<UnitId, IdentityRefusal>, filament_exact::ValueFundingError<E>> {
    identity_result(compound_unit_id_native(
        terms,
        limits,
        &NativeFunding::new(before),
    ))
    .map_err(FundingFailure::into_value)
}

pub(crate) enum IdentityFailure<E> {
    Funding(FundingFailure<E>),
    Identity(IdentityRefusal),
}
impl<E> From<FundingFailure<E>> for IdentityFailure<E> {
    #[implements("FR-137-AC-5")]
    fn from(error: FundingFailure<E>) -> Self {
        Self::Funding(error)
    }
}
impl<E> From<IdentityRefusal> for IdentityFailure<E> {
    #[implements("FR-137-AC-5")]
    fn from(error: IdentityRefusal) -> Self {
        Self::Identity(error)
    }
}
#[implements("FR-137-AC-2", "FR-137-AC-6")]
pub(crate) fn identity_permitting<T>(
    operation: impl FnOnce(
        &NativeFunding<'_, core::convert::Infallible>,
    ) -> Result<T, IdentityFailure<core::convert::Infallible>>,
) -> Result<T, IdentityRefusal> {
    let mut permit = |_| Ok::<_, core::convert::Infallible>(());
    match operation(&NativeFunding::new(&mut permit)) {
        Ok(value) => Ok(value),
        Err(IdentityFailure::Identity(error)) => Err(error),
        Err(IdentityFailure::Funding(FundingFailure::Caller(never))) => match never {},
        Err(IdentityFailure::Funding(FundingFailure::Storage(error))) => {
            Err(IdentityRefusal::Allocation {
                requested: match error {
                    crate::declaration::StorageFailure::Allocation(request)
                    | crate::declaration::StorageFailure::Capacity(request) => request.amount(),
                },
            })
        }
    }
}

#[implements("FR-137-AC-5", "FR-137-AC-6")]
pub(crate) fn identity_result<T, E>(
    result: Result<T, IdentityFailure<E>>,
) -> Result<Result<T, IdentityRefusal>, FundingFailure<E>> {
    match result {
        Ok(value) => Ok(Ok(value)),
        Err(IdentityFailure::Identity(error)) => Ok(Err(error)),
        Err(IdentityFailure::Funding(error)) => Err(error),
    }
}

#[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5", "FR-137-AC-6")]
#[implements("FR-129-AC-1", "FR-129-AC-2", "FR-129-AC-3")]
pub(crate) fn compound_unit_id_native<'a, E>(
    terms: impl IntoIterator<Item = (&'a NodeKey, &'a Integer)>,
    limits: Limits,
    funding: &NativeFunding<'_, E>,
) -> Result<UnitId, IdentityFailure<E>> {
    let failure = RefCell::new(None);
    let render = |value: &Integer, bound: usize| match funding.decimal_text(value, bound) {
        Ok(result) => result,
        Err(error) => {
            *failure.borrow_mut() = Some(error);
            Err(IntegerDecimalError::Allocation { requested: 0 })
        }
    };
    let result = compound_unit_id_core(
        terms,
        limits,
        funding,
        |value| funding.integer(value).map_err(IdentityFailure::Funding),
        &render,
    );
    if let Some(error) = failure.into_inner() {
        return Err(IdentityFailure::Funding(error));
    }
    result
}

#[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5", "FR-137-AC-6")]
#[implements("FR-129-AC-1", "FR-129-AC-2", "FR-129-AC-3")]
fn compound_unit_id_core<'a, E>(
    terms: impl IntoIterator<Item = (&'a NodeKey, &'a Integer)>,
    limits: Limits,
    funding: &NativeFunding<'_, E>,
    copy_exponent: impl Fn(&Integer) -> Result<Integer, IdentityFailure<E>>,
    render_exponent: &dyn Fn(&Integer, usize) -> Result<String, IntegerDecimalError>,
) -> Result<UnitId, IdentityFailure<E>> {
    let mut retained = Vec::new();
    funding.work(1)?;
    let mut terms = terms.into_iter();
    loop {
        funding.work(1)?;
        let Some(term) = terms.next() else { break };
        funding.prepare_push(&mut retained)?;
        retained.push(term);
    }
    funding
        .canonical(|reservation| {
            encode_with_reservation(
                &mut CountingSink::default(),
                &StructuralTerms::new(&retained, limits.max_bytes(), render_exponent),
                limits,
                reservation,
            )
        })?
        .map_err(|error| match error {
            Error::Allocation { requested } => IdentityFailure::Funding(FundingFailure::Storage(
                crate::declaration::StorageFailure::Allocation(
                    crate::declaration::StorageRequest::new(
                        requested,
                        crate::declaration::StorageUnit::Bytes,
                    ),
                ),
            )),
            error => IdentityFailure::Identity(error.into()),
        })?;
    // Exact capacity makes the final Vec-to-box ownership transfer a move;
    // it cannot introduce an unadmitted shrink allocation.
    let mut owned = funding.vector(retained.len())?;
    funding.work(1)?;
    let mut retained = retained.into_iter();
    loop {
        funding.work(1)?;
        let Some((unit, exponent)) = retained.next() else {
            break;
        };
        funding.work(1)?;
        let unit = unit.clone();
        let exponent = copy_exponent(exponent)?;
        owned.push((unit, exponent));
    }
    funding.work(1)?;
    Ok(UnitId::compound(owned))
}

#[derive(Default)]
struct CountingSink {
    bytes: u64,
}

#[implements("FR-129-AC-3")]
fn integer_copy_refusal(error: IntegerCopyError) -> IdentityRefusal {
    match error {
        IntegerCopyError::Allocation { requested } => IdentityRefusal::Allocation { requested },
    }
}

#[implements("FR-129-AC-3")]
fn integer_decimal_encoder_error(error: IntegerDecimalError) -> Error {
    match error {
        IntegerDecimalError::Allocation { requested } => Error::Allocation { requested },
        IntegerDecimalError::ByteLimit { .. } => Error::Internal {
            invariant: "decimal byte limit requires a canonical prefix probe",
        },
        // No representable reservation can carry an output longer than usize.
        IntegerDecimalError::OutputSizeOverflow => Error::Allocation {
            requested: usize::MAX,
        },
    }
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
    bound: u64,
    prefix_probe: Option<usize>,
    render_exponent: &'a dyn Fn(&Integer, usize) -> Result<String, IntegerDecimalError>,
}

impl<'a> StructuralTerms<'a> {
    fn new(
        terms: &'a [(&'a NodeKey, &'a Integer)],
        bound: u64,
        render_exponent: &'a dyn Fn(&Integer, usize) -> Result<String, IntegerDecimalError>,
    ) -> Self {
        Self {
            terms,
            bound,
            prefix_probe: None,
            render_exponent,
        }
    }

    #[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5", "FR-137-AC-6")]
    #[implements("FR-129-AC-2")]
    fn prefix_before_decimal<S: Sink + ?Sized>(
        &self,
        term_index: usize,
        writer: &mut Writer<'_, S>,
    ) -> Result<u64, Error> {
        let mut counter = CountingSink::default();
        let mut reservation = crate::model_transition::ReaderOnWriter {
            writer,
            failure: None,
        };
        let result = encode_with_reservation(
            &mut counter,
            &Self {
                terms: self.terms,
                bound: self.bound,
                prefix_probe: Some(term_index),
                render_exponent: self.render_exponent,
            },
            Limits::new(u64::MAX),
            &mut reservation,
        );
        if let Some(error) = reservation.failure {
            return Err(error);
        }
        result?;
        // The probe adds an empty string and closes the term, array and root.
        counter.bytes.checked_sub(5).ok_or(Error::Internal {
            invariant: "a probed compound unit has an exponent string and three closing bytes",
        })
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
        let mut terms = self.terms.iter().enumerate();
        loop {
            writer.admit_work(WorkKind::DocumentVisit, 1)?;
            let Some((index, (unit, exponent))) = terms.next() else {
                break;
            };
            writer.begin_object()?;
            writer.name("exponent")?;
            if self.prefix_probe == Some(index) {
                writer.string("")?;
                writer.end_object()?;
                writer.end_array()?;
                return writer.end_object();
            }
            // The writer measures the complete canonical preimage; the
            // decimal bound avoids reserving more text than it can admit.
            let decimal = match (self.render_exponent)(
                exponent,
                usize::try_from(self.bound).unwrap_or(usize::MAX),
            ) {
                Ok(decimal) => decimal,
                Err(IntegerDecimalError::ByteLimit { required, .. }) => {
                    let prefix = self.prefix_before_decimal(index, writer)?;
                    let opening_quote = prefix.saturating_add(1);
                    let required = if opening_quote > self.bound {
                        opening_quote
                    } else {
                        opening_quote.saturating_add(u64::try_from(required).unwrap_or(u64::MAX))
                    };
                    return Err(Error::Limit(LimitExceeded {
                        kind: LimitKind::CanonicalBytes,
                        bound: self.bound,
                        required,
                    }));
                }
                Err(error) => return Err(integer_decimal_encoder_error(error)),
            };
            writer.string(&decimal)?;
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

impl Clone for CompoundUnit {
    #[implements("FR-137-AC-6")]
    fn clone(&self) -> Self {
        permitting(|funding| self.copy_native(funding))
    }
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
        crate::native_funding::permitting(|funding| self.same_with_funding(other, funding))
    }
}

impl Eq for CompoundUnit {}

impl Hash for CompoundUnit {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.terms.hash(state);
    }
}

impl CompoundUnit {
    #[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5")]
    pub(crate) fn copy_native<E>(
        &self,
        funding: &NativeFunding<'_, E>,
    ) -> Result<Self, FundingFailure<E>> {
        Ok(Self::new(
            copy_terms(&self.terms, funding)?,
            self.dimension.copy_native(funding)?,
        ))
    }

    #[implements("FR-137-AC-2", "FR-137-AC-5")]
    pub(crate) fn same_with_funding<E>(
        &self,
        other: &Self,
        funding: &crate::native_funding::NativeFunding<'_, E>,
    ) -> Result<bool, crate::native_funding::FundingFailure<E>> {
        // Compound identity has always been its normalized terms alone; the
        // separately retained dimension is not an additional identity field.
        funding.same_index(&self.terms, &other.terms, &mut |a, b| {
            a.compare_with_funding(b, &mut |request| funding.request(request))
                .map(core::cmp::Ordering::is_eq)
                .map_err(crate::native_funding::NativeFunding::native_failure)
        })
    }

    #[cfg(test)]
    pub(crate) fn from_admitted(terms: Vec<(NodeKey, Integer)>, dimension: Dimension) -> Self {
        crate::native_funding::permitting(|funding| {
            Self::from_admitted_with_funding(terms, dimension, funding, &mut |_| {})
        })
    }

    #[implements("FR-137-AC-3", "FR-137-AC-4", "FR-137-AC-5")]
    pub(crate) fn from_admitted_with_funding<E>(
        terms: Vec<(NodeKey, Integer)>,
        dimension: Dimension,
        funding: &crate::native_funding::NativeFunding<'_, E>,
        before_term: &mut impl FnMut(usize),
    ) -> Result<Self, crate::native_funding::FundingFailure<E>> {
        Ok(Self::new(funding.index(terms, before_term)?, dimension))
    }

    #[implements("FR-137-AC-2", "FR-137-AC-6")]
    fn new(terms: OrderedIndex<NodeKey, Integer>, dimension: Dimension) -> Self {
        Self { terms, dimension }
    }

    /// The single-term compound unit `root^1` of a declared unit's root.
    #[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5")]
    pub(crate) fn of_root_native<E>(
        unit: &Unit,
        funding: &NativeFunding<'_, E>,
    ) -> Result<Self, FundingFailure<E>> {
        let mut terms = OrderedIndex::default();
        funding.insert(
            &mut terms,
            funding.node(&unit.root)?,
            funding.constant_integer(1)?,
        )?;
        Ok(Self::new(terms, unit.dimension.copy_native(funding)?))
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
    /// the [`IDENTITY_LIMITS`] encoding bound.
    ///
    /// # Errors
    ///
    /// As [`compound_unit_id`].
    #[implements(
        "FR-129-AC-1",
        "FR-129-AC-2",
        "FR-129-AC-3",
        "FR-137-AC-2",
        "FR-137-AC-6"
    )]
    pub fn id(&self) -> Result<UnitId, IdentityRefusal> {
        compound_unit_id(self.terms.iter(), IDENTITY_LIMITS)
    }

    #[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5", "FR-137-AC-6")]
    pub(crate) fn id_native<E>(
        &self,
        limits: Limits,
        funding: &NativeFunding<'_, E>,
    ) -> Result<UnitId, IdentityFailure<E>> {
        funding.work(1)?;
        compound_unit_id_native(self.terms.iter(), limits, funding)
    }

    #[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5")]
    pub(crate) fn multiply_native<E>(
        &self,
        other: &Self,
        funding: &NativeFunding<'_, E>,
    ) -> Result<Self, FundingFailure<E>> {
        Ok(Self::new(
            combine(&self.terms, &other.terms, ExponentOperation::Add, funding)?,
            self.dimension.multiply_native(&other.dimension, funding)?,
        ))
    }

    #[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5")]
    pub(crate) fn divide_native<E>(
        &self,
        other: &Self,
        funding: &NativeFunding<'_, E>,
    ) -> Result<Self, FundingFailure<E>> {
        Ok(Self::new(
            combine(
                &self.terms,
                &other.terms,
                ExponentOperation::Subtract,
                funding,
            )?,
            self.dimension.divide_native(&other.dimension, funding)?,
        ))
    }

    #[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5")]
    pub(crate) fn power_native<E>(
        &self,
        exponent: &Integer,
        funding: &NativeFunding<'_, E>,
    ) -> Result<Self, FundingFailure<E>> {
        Ok(Self::new(
            scale_exponents(&self.terms, exponent, funding)?,
            self.dimension.power_native(exponent, funding)?,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    use ix_trace_rs::trace;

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
        let input = vec![
            (id(3), Integer::from(1_i64)),
            (id(1), Integer::from(-2_i64)),
            (id(3), Integer::from(7_i64)),
        ];
        let expected: BTreeMap<_, _> = input.clone().into_iter().collect();
        let native = super::Dimension::from_admitted(input.clone());
        let oracle = Dimension(expected.clone());
        assert!(native
            .exponents()
            .eq(expected.iter().map(|(key, value)| (key.clone(), value))));
        assert_eq!(native.exponents().count(), oracle.0.len());
        assert_eq!(hash(&native), hash(&oracle));
        assert_eq!(alloc::format!("{native:?}"), alloc::format!("{oracle:?}"));
        assert_eq!(alloc::format!("{native:#?}"), alloc::format!("{oracle:#?}"));
        let compound = super::CompoundUnit::from_admitted(input.clone(), native);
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
            super::CompoundUnit::from_admitted(input, super::Dimension::dimensionless());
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
        assert!(compound_unit_id(terms(), IDENTITY_LIMITS).is_ok());
        let Err(IdentityRefusal::InputBytes { bound, required }) =
            compound_unit_id(terms(), Limits::new(64))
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
            compound_unit_id([(&outer, &exponent)], Limits::new(required)),
            Ok(UnitId::compound(vec![(outer.clone(), exponent.clone())]))
        );
        assert_eq!(
            compound_unit_id([(&outer, &exponent)], Limits::new(required - 1)),
            Err(IdentityRefusal::InputBytes {
                bound: required - 1,
                required,
            })
        );
    }

    /// Large signed exponents retain their exact decimal spellings in the
    /// canonical preimage and the owned structural identity.
    #[trace("TC-928", "FR-129-AC-1", "FR-129-AC-2")]
    #[test]
    fn large_signed_exponent_preserves_canonical_bytes_and_byte_limit() {
        let root = id(1);
        let spellings = [
            (
                "1234567890123456789012345678901234567890",
                b"\"exponent\":\"1234567890123456789012345678901234567890\"".as_slice(),
            ),
            (
                "-1234567890123456789012345678901234567890",
                b"\"exponent\":\"-1234567890123456789012345678901234567890\"".as_slice(),
            ),
        ];
        for (spelling, exponent_member) in spellings {
            let exponent: Integer = spelling.parse().unwrap();
            let terms = [(&root, &exponent)];
            let canonical = quire_canonical::to_vec(
                &StructuralTerms::new(
                    &terms,
                    IDENTITY_LIMITS.max_bytes(),
                    &Integer::try_to_decimal_string,
                ),
                IDENTITY_LIMITS,
            )
            .unwrap();
            assert!(canonical
                .windows(exponent_member.len())
                .any(|bytes| bytes == exponent_member));

            let required = u64::try_from(canonical.len()).unwrap();
            assert_eq!(
                compound_unit_id(terms, Limits::new(required)),
                Ok(UnitId::compound(vec![(
                    root.clone(),
                    exponent.try_clone().unwrap()
                )]))
            );
            assert_eq!(
                compound_unit_id([(&root, &exponent)], Limits::new(required - 1)),
                Err(IdentityRefusal::InputBytes {
                    bound: required - 1,
                    required,
                })
            );
            let exponent_prefix = b"\"exponent\":\"";
            let prefix_at = canonical
                .windows(exponent_prefix.len())
                .position(|bytes| bytes == exponent_prefix)
                .unwrap();
            let attempted =
                u64::try_from(prefix_at + exponent_prefix.len() + spelling.len()).unwrap();
            assert_eq!(
                compound_unit_id([(&root, &exponent)], Limits::new(36)),
                Err(IdentityRefusal::InputBytes {
                    bound: 36,
                    required: attempted,
                })
            );
        }
    }

    /// A later exponent's byte-limit refusal includes every earlier term in
    /// the canonical prefix, even though its decimal text is not allocated.
    #[trace("TC-928", "FR-129-AC-1", "FR-129-AC-2")]
    #[test]
    fn later_exponent_limit_counts_the_prior_canonical_term() {
        let first = id(1);
        let second = id(2);
        let one = Integer::one();
        let mut spelling = "1234567890".repeat(50);
        spelling.insert(0, '-');
        let large: Integer = spelling.parse().unwrap();
        let terms = [(&first, &one), (&second, &large)];
        assert_eq!(
            compound_unit_id(terms, IDENTITY_LIMITS),
            Ok(UnitId::compound(vec![
                (first.try_clone().unwrap(), one.try_clone().unwrap(),),
                (second.try_clone().unwrap(), large.try_clone().unwrap(),)
            ]))
        );
        let canonical = quire_canonical::to_vec(
            &StructuralTerms::new(
                &terms,
                IDENTITY_LIMITS.max_bytes(),
                &Integer::try_to_decimal_string,
            ),
            IDENTITY_LIMITS,
        )
        .unwrap();
        let expected = alloc::format!(
            r#"{{"terms":[{{"exponent":"1","unit":{{"ordinal":0,"package":"fsv-test","path":["00000000000000000001"]}}}},{{"exponent":"{spelling}","unit":{{"ordinal":0,"package":"fsv-test","path":["00000000000000000002"]}}}}]}}"#
        );
        assert_eq!(canonical, expected.as_bytes());
        let complete_len = u64::try_from(canonical.len()).unwrap();
        assert!(compound_unit_id(terms, Limits::new(complete_len)).is_ok());
        assert_eq!(
            compound_unit_id(terms, Limits::new(complete_len - 1)),
            Err(IdentityRefusal::InputBytes {
                bound: complete_len - 1,
                required: complete_len,
            })
        );
        let marker = b"\"exponent\":\"";
        let second_prefix = canonical
            .windows(marker.len())
            .enumerate()
            .filter_map(|(at, bytes)| (bytes == marker).then_some(at))
            .nth(1)
            .unwrap();
        let attempted = u64::try_from(second_prefix + marker.len() + spelling.len()).unwrap();
        assert_eq!(
            compound_unit_id(terms, Limits::new(200)),
            Err(IdentityRefusal::InputBytes {
                bound: 200,
                required: attempted,
            })
        );
    }

    /// Typed failures substituted at the exact result boundaries travel
    /// through the same core and refusal projection as the public call.
    #[trace("TC-928", "FR-129-AC-3")]
    #[test]
    fn exponent_result_refusals_keep_the_requested_bytes() {
        let root = id(1);
        let exponent = Integer::one();
        let terms = [(&root, &exponent)];
        assert_eq!(
            compound_unit_id_with(
                terms,
                IDENTITY_LIMITS,
                |_| Err(IntegerCopyError::Allocation { requested: 4096 }),
                Integer::try_to_decimal_string,
            ),
            Err(IdentityRefusal::Allocation { requested: 4096 })
        );
        assert_eq!(
            compound_unit_id_with(terms, IDENTITY_LIMITS, Integer::try_clone, |_, _| Err(
                IntegerDecimalError::Allocation { requested: 8192 }
            ),),
            Err(IdentityRefusal::Allocation { requested: 8192 })
        );
    }

    /// The failed request is the additional reservation, even after a term or
    /// encoder event is already retained.
    #[trace("TC-728", "FR-259-AC-2")]
    #[test]
    fn a_nonempty_identity_reservation_reports_additional_bytes() {
        let key = id(1);
        let exponent = Integer::one();
        let mut terms = Vec::with_capacity(1);
        terms.push((&key, &exponent));
        let term_bytes = core::mem::size_of::<(&NodeKey, &Integer)>();
        let term_denial = reserve_identity(
            &mut terms,
            1,
            &mut |requested| Err(IdentityRefusal::Allocation { requested }),
            |requested| IdentityRefusal::Allocation { requested },
        );
        assert_eq!(
            term_denial,
            Err(IdentityRefusal::Allocation {
                requested: term_bytes
            })
        );
        assert_eq!(terms.len(), 1);

        let mut events = Vec::with_capacity(1);
        events.push(NodeEvent::EndArray);
        let event_bytes = 3 * core::mem::size_of::<NodeEvent<'_>>();
        let event_denial = reserve_identity(
            &mut events,
            3,
            &mut |requested| Err(Error::Allocation { requested }),
            |requested| Error::Allocation { requested },
        );
        assert!(matches!(
            event_denial,
            Err(Error::Allocation { requested }) if requested == event_bytes
        ));
        assert_eq!(events.len(), 1);

        let mut spare = Vec::with_capacity(4);
        spare.push(NodeEvent::EndArray);
        reserve_identity(
            &mut spare,
            3,
            &mut |_| -> Result<(), Error> { panic!("spare capacity makes no reservation") },
            |requested| Error::Allocation { requested },
        )
        .unwrap();
        assert_eq!(spare.len(), 1);
    }

    fn rational(numerator: i64) -> Rational {
        Rational::from_integer(Integer::from(numerator))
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

        let graph = UnitGraph::from_checked_nodes(&dimensions, &units).unwrap();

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
        let graph = UnitGraph::from_checked_nodes(&dimensions, &BTreeMap::new()).unwrap();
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
            UnitGraph::from_checked_nodes(&invalid_dimensions, &BTreeMap::new()),
            Err(InvalidSemanticGraph {
                cause: SemanticGraphCause::UnknownDimension
            })
        );
    }
}
