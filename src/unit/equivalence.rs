// SPDX-License-Identifier: AGPL-3.0-or-later
//! FR-134 admission of dimension-class projections; runtime values keep using
//! the quantity core's edge-by-edge exact arithmetic.

use super::{
    copy_map, integer_event, Dimension, NominalUnitForm, ScratchAffine, Unit, UnitEdge, UnitGraph,
};
use crate::quantity::rational_event;
use crate::scratch::Scratch;
use alloc::collections::{BTreeMap, BTreeSet};
use filament_exact::{
    Bounds, Integer, IntegerArithmetic, NodeKey, Rational, RationalArithmetic, SemanticStop, Stop,
    StorageBudget, Undefined,
};
use ix_trace_rs::implements;

/// The first malformed membership row, without a projected graph.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
#[error("dimension equivalence for {dimension:?}: {cause}")]
pub struct DimensionEquivalenceRefusal {
    /// The member or referenced dimension that failed admission.
    pub dimension: NodeKey,
    /// The failed membership check.
    pub cause: DimensionEquivalenceCause,
}

/// The closed membership-refusal vocabulary, in row-check precedence order.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum DimensionEquivalenceCause {
    /// A member or its representative is absent from the graph.
    #[error("unknown dimension")]
    UnknownDimension,
    /// A dimension has more than one membership row.
    #[error("duplicate dimension")]
    DuplicateDimension,
    /// A participating dimension has no canonical unit root.
    #[error("missing canonical root")]
    MissingRoot,
    /// The representative has no self-representative row.
    #[error("missing representative row")]
    MissingRepresentative,
    /// The representative is not the least member key.
    #[error("noncanonical representative")]
    NonCanonicalRepresentative,
    /// A root scale is zero or negative.
    #[error("nonpositive root scale")]
    NonPositiveScale,
    /// The representative's scale is not one.
    #[error("nonidentity representative")]
    NonIdentityRepresentative,
    /// A class containing a derived dimension has inconsistent normalized maps.
    #[error("incompatible class")]
    IncompatibleClass,
}

fn refusal(dimension: &NodeKey, cause: DimensionEquivalenceCause) -> DimensionEquivalenceRefusal {
    DimensionEquivalenceRefusal {
        dimension: dimension.clone(),
        cause,
    }
}

/// Why dimension classes were not projected: a malformed row, or the
/// projection stopped.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DimensionEquivalenceError {
    /// The first malformed membership row.
    Refused(DimensionEquivalenceRefusal),
    /// Cancellation, a value limit, a storage bound or an allocator denial.
    Stopped(Stop),
}

impl From<DimensionEquivalenceRefusal> for DimensionEquivalenceError {
    fn from(refusal: DimensionEquivalenceRefusal) -> Self {
        Self::Refused(refusal)
    }
}

impl From<Stop> for DimensionEquivalenceError {
    fn from(stop: Stop) -> Self {
        Self::Stopped(stop)
    }
}

/// The root scale a membership row gives `key`, or one without a row.
fn row_scale(
    members: &[(NodeKey, NodeKey, Rational)],
    key: &NodeKey,
    scratch: &Scratch<'_>,
) -> Result<Rational, Stop> {
    match members.iter().find(|row| &row.0 == key) {
        Some(row) => scratch.rational(&row.2),
        None => scratch.constant_rational(1),
    }
}

/// `left / right`, or `None` for a zero divisor.
fn quotient(
    left: &Rational,
    right: &Rational,
    scratch: &Scratch<'_>,
) -> Result<Option<Rational>, Stop> {
    match rational_event(RationalArithmetic::Divide(left, right), scratch) {
        Ok(value) => Ok(Some(value)),
        Err(Stop::Semantic(SemanticStop::Undefined(Undefined::DivisionByZero))) => Ok(None),
        Err(stop) => Err(stop),
    }
}

/// `base ^ exponent`, or `None` for zero under a negative exponent.
fn power(
    base: &Rational,
    exponent: &Integer,
    scratch: &Scratch<'_>,
) -> Result<Option<Rational>, Stop> {
    match base.pow(exponent, scratch.bounds(), scratch.storage()) {
        Ok(value) => Ok(Some(value)),
        Err(Stop::Semantic(SemanticStop::Undefined(Undefined::DivisionByZero))) => Ok(None),
        Err(stop) => Err(stop),
    }
}

fn product(left: &Rational, right: &Rational, scratch: &Scratch<'_>) -> Result<Rational, Stop> {
    rational_event(RationalArithmetic::Multiply(left, right), scratch)
}

impl UnitGraph {
    /// Project admitted dimension classes onto this graph's nominal unit nodes.
    ///
    /// Rows contain `(dimension, representative, positive root scale)`. The
    /// caller admits declaration cycles and implied ratios; this method checks
    /// the row contract of FR-134 and preserves nominal identities. Reprojection
    /// starts from the nominal graph, so identification edges never accumulate.
    /// An empty row slice leaves the graph unchanged.
    ///
    /// # Errors
    /// Returns the first invalid row and its first applicable typed cause, or
    /// the kernel stop of the exact arithmetic the projection runs.
    pub fn with_dimension_equivalences(
        &self,
        members: &[(NodeKey, NodeKey, Rational)],
        bounds: &Bounds,
        storage: &StorageBudget,
    ) -> Result<Self, DimensionEquivalenceError> {
        let scratch = Scratch::new(bounds, storage);
        scratch.poll()?;
        if members.is_empty() {
            return Ok(self.copy(&scratch)?);
        }
        let original = self.nominal_dimensions(&scratch)?;
        let base_classes = self.base_classes(members);
        let mut dimensions = BTreeMap::new();
        for (key, map) in &original {
            dimensions.insert(key.clone(), normalize(map, &base_classes, &scratch)?);
        }
        let coherence = self.coherent_scales(&original, &base_classes, members, &scratch)?;
        let pivot = self.pivot_factors(&original, members, &scratch)?;
        self.check_equivalences(members, &dimensions, &coherence, &scratch)?;
        let nominal_units = self.nominal_units.as_ref().unwrap_or(&self.units);
        let mut projected = self.copy(&scratch)?;
        projected.units = copy_map(nominal_units, &scratch, Unit::copy)?;
        projected.nominal_units = Some(copy_map(nominal_units, &scratch, Unit::copy)?);
        projected.dimensions = dimensions;
        for unit in projected.units.values_mut() {
            scratch.poll()?;
            let nominal_dimension = scratch.node(&unit.dimension_node)?;
            if let Some(dimension) = projected.dimensions.get(&nominal_dimension) {
                unit.dimension = dimension.copy(&scratch)?;
            }
            if let Some((_, representative, scale)) =
                members.iter().find(|row| row.0 == nominal_dimension)
            {
                unit.conversion_class = scratch.node(representative)?;
                if representative != &nominal_dimension {
                    let edge = UnitEdge::from_admitted(
                        scratch.rational(scale)?,
                        scratch.constant_rational(0)?,
                    );
                    unit.canonical = unit
                        .canonical
                        .followed_by(&edge, &mut ScratchAffine(&scratch))?;
                    unit.path.push(edge);
                    unit.root = self.nominal_root(representative).ok_or_else(|| {
                        refusal(representative, DimensionEquivalenceCause::MissingRoot)
                    })?;
                }
            }
            // A derived class root is coherent with the product of its base
            // class roots at their exponents; compound values meet it there.
            if let Some(factor) = pivot.get(&unit.conversion_class) {
                unit.coherence = scratch.rational(factor)?;
            }
        }
        Ok(projected)
    }

    fn nominal_dimensions(
        &self,
        scratch: &Scratch<'_>,
    ) -> Result<BTreeMap<NodeKey, Dimension>, Stop> {
        let mut dimensions = BTreeMap::new();
        for node in self.nominal.values() {
            scratch.poll()?;
            if let NominalUnitForm::Dimension { base, terms } = &node.form {
                let terms = if *base {
                    alloc::vec![(node.key.clone(), scratch.constant_integer(1)?)]
                } else {
                    let mut copied = scratch.vector(terms.len())?;
                    for (key, exponent) in terms {
                        scratch.push(&mut copied, (key.clone(), scratch.integer(exponent)?))?;
                    }
                    copied
                };
                dimensions.insert(node.key.clone(), Dimension::from_admitted(terms));
            }
        }
        Ok(dimensions)
    }

    fn is_base(&self, dimension: &NodeKey) -> bool {
        matches!(
            self.nominal.get(dimension).map(|node| &node.form),
            Some(NominalUnitForm::Dimension { base: true, .. })
        )
    }

    fn base_classes(&self, members: &[(NodeKey, NodeKey, Rational)]) -> BTreeMap<NodeKey, NodeKey> {
        members
            .iter()
            .filter(|row| self.is_base(&row.0))
            .filter_map(|(dimension, representative, _)| {
                members
                    .iter()
                    .filter(|row| &row.1 == representative && self.is_base(&row.0))
                    .map(|row| &row.0)
                    .min()
                    .map(|base| (dimension.clone(), base.clone()))
            })
            .collect()
    }

    /// For each derived dimension, the size of its canonical root in the
    /// product of its base-class roots at their exponents: the product of the
    /// base classes' root scales raised to the exponents, exactly.
    fn coherent_scales(
        &self,
        original: &BTreeMap<NodeKey, Dimension>,
        base_classes: &BTreeMap<NodeKey, NodeKey>,
        members: &[(NodeKey, NodeKey, Rational)],
        scratch: &Scratch<'_>,
    ) -> Result<BTreeMap<NodeKey, Rational>, Stop> {
        let one = scratch.constant_rational(1)?;
        let mut scales = BTreeMap::new();
        for (key, map) in original.iter().filter(|(key, _)| !self.is_base(key)) {
            let mut scale = scratch.rational(&one)?;
            for (base, exponent) in &map.0 {
                scratch.poll()?;
                let class = base_classes.get(base).unwrap_or(base);
                let base_scale = match quotient(
                    &row_scale(members, base, scratch)?,
                    &row_scale(members, class, scratch)?,
                    scratch,
                )? {
                    Some(value) => value,
                    None => scratch.rational(&one)?,
                };
                let factor = match power(&base_scale, exponent, scratch)? {
                    Some(value) => value,
                    None => scratch.rational(&one)?,
                };
                scale = product(&scale, &factor, scratch)?;
            }
            scales.insert(key.clone(), scale);
        }
        Ok(scales)
    }

    /// The factor between a class root and the compound of its base-class
    /// roots, for each class without a base member, keyed by representative.
    /// Every other class is already in base-class roots through its
    /// identification edges.
    fn pivot_factors(
        &self,
        original: &BTreeMap<NodeKey, Dimension>,
        members: &[(NodeKey, NodeKey, Rational)],
        scratch: &Scratch<'_>,
    ) -> Result<BTreeMap<NodeKey, Rational>, Stop> {
        let one = scratch.constant_rational(1)?;
        let mut factors = BTreeMap::new();
        for (key, map) in original
            .iter()
            .filter(|(key, _)| !self.is_base(key))
            .filter(|(key, _)| {
                let represented = members.iter().find(|row| &row.0 == *key);
                represented.is_none_or(|row| &row.1 == *key)
                    && !members
                        .iter()
                        .any(|row| &row.1 == *key && self.is_base(&row.0))
            })
        {
            let mut factor = scratch.rational(&one)?;
            for (base, exponent) in &map.0 {
                scratch.poll()?;
                let part = match power(&row_scale(members, base, scratch)?, exponent, scratch)? {
                    Some(value) => value,
                    None => scratch.rational(&one)?,
                };
                factor = product(&factor, &part, scratch)?;
            }
            factors.insert(key.clone(), factor);
        }
        Ok(factors)
    }

    fn nominal_root(&self, dimension: &NodeKey) -> Option<NodeKey> {
        self.nominal.values().find_map(|node| match &node.form {
            NominalUnitForm::Unit {
                dimension: found,
                target: None,
                ..
            } if found == dimension => Some(node.key.clone()),
            _ => None,
        })
    }

    fn check_equivalences(
        &self,
        members: &[(NodeKey, NodeKey, Rational)],
        dimensions: &BTreeMap<NodeKey, Dimension>,
        coherence: &BTreeMap<NodeKey, Rational>,
        scratch: &Scratch<'_>,
    ) -> Result<(), DimensionEquivalenceError> {
        use DimensionEquivalenceCause as Cause;
        let mut seen = BTreeSet::new();
        let one = scratch.constant_rational(1)?;
        for (dimension, representative, scale) in members {
            scratch.poll()?;
            for key in [dimension, representative] {
                if !self.dimensions.contains_key(key) {
                    return Err(refusal(key, Cause::UnknownDimension).into());
                }
            }
            if !seen.insert(dimension) {
                return Err(refusal(dimension, Cause::DuplicateDimension).into());
            }
            for key in [dimension, representative] {
                if self.nominal_root(key).is_none() {
                    return Err(refusal(key, Cause::MissingRoot).into());
                }
            }
            if !members
                .iter()
                .any(|row| &row.0 == representative && &row.1 == representative)
            {
                return Err(refusal(representative, Cause::MissingRepresentative).into());
            }
            if members
                .iter()
                .any(|row| &row.1 == representative && &row.0 < representative)
            {
                return Err(refusal(dimension, Cause::NonCanonicalRepresentative).into());
            }
            if scale.is_zero() || scale.numerator().is_negative() {
                return Err(refusal(dimension, Cause::NonPositiveScale).into());
            }
            if dimension == representative && scale != &one {
                return Err(refusal(dimension, Cause::NonIdentityRepresentative).into());
            }
            let has_derived = members
                .iter()
                .any(|row| &row.1 == representative && !self.is_base(&row.0));
            if has_derived
                && members.iter().any(|row| {
                    &row.1 == representative && dimensions.get(&row.0) != dimensions.get(dimension)
                })
            {
                return Err(refusal(dimension, Cause::IncompatibleClass).into());
            }
        }
        // A derived member's root scale is fixed by the base roots (FSpec
        // FR-142 step 6), checked once every row is otherwise valid.
        for (dimension, representative, scale) in members {
            scratch.poll()?;
            let Some(coherent) = coherence.get(dimension) else {
                continue;
            };
            let least_base = members
                .iter()
                .filter(|row| &row.1 == representative && self.is_base(&row.0))
                .min_by(|left, right| left.0.cmp(&right.0));
            let expected = match least_base {
                Some((_, _, base_scale)) => Some(product(coherent, base_scale, scratch)?),
                None => quotient(
                    coherent,
                    coherence.get(representative).unwrap_or(&one),
                    scratch,
                )?,
            };
            if expected.as_ref() != Some(scale) {
                return Err(refusal(dimension, Cause::IncompatibleClass).into());
            }
        }
        Ok(())
    }
}

#[implements("FR-137-AC-2", "FR-137-AC-6")]
fn normalize(
    dimension: &Dimension,
    base_classes: &BTreeMap<NodeKey, NodeKey>,
    scratch: &Scratch<'_>,
) -> Result<Dimension, Stop> {
    let mut normalized = BTreeMap::new();
    for (base, exponent) in &dimension.0 {
        scratch.poll()?;
        let key = base_classes.get(base).unwrap_or(base).clone();
        let sum = match normalized.get(&key) {
            Some(prior) => integer_event(IntegerArithmetic::Add(prior, exponent), scratch)?,
            None => scratch.integer(exponent)?,
        };
        normalized.insert(key, sum);
    }
    normalized.retain(|_, exponent| !exponent.is_zero());
    Ok(Dimension(normalized.into_iter().collect()))
}
