// SPDX-License-Identifier: AGPL-3.0-or-later
//! FR-134 admission of dimension-class projections; runtime values keep using
//! the quantity core's edge-by-edge Cursor events.

use super::{Dimension, NominalUnitForm, UnitEdge, UnitGraph, UnmeteredAffine};
use alloc::collections::{BTreeMap, BTreeSet};
use filament_exact::{Integer, NodeKey, Rational};
use ix_trace_rs::implements;

/// The first malformed membership row, without a projected graph.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
#[error("dimension equivalence for {dimension}: {cause}")]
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
    /// Returns the first invalid row and its first applicable typed cause.
    pub fn with_dimension_equivalences(
        &self,
        members: &[(NodeKey, NodeKey, Rational)],
    ) -> Result<Self, DimensionEquivalenceRefusal> {
        if members.is_empty() {
            return Ok(self.clone());
        }
        let original = self.nominal_dimensions();
        let base_classes = self.base_classes(members);
        let dimensions: BTreeMap<_, _> = original
            .iter()
            .map(|(key, map)| (key.clone(), normalize(map, &base_classes)))
            .collect();
        let coherence = self.coherent_scales(&original, &base_classes, members);
        let pivot = self.pivot_factors(&original, members);
        self.check_equivalences(members, &dimensions, &coherence)?;
        let nominal_units = self.nominal_units.as_ref().unwrap_or(&self.units);
        let mut projected = self.clone();
        projected.units = nominal_units.clone();
        projected.nominal_units = Some(nominal_units.clone());
        projected.dimensions = dimensions;
        for unit in projected.units.values_mut() {
            let nominal_dimension = unit.dimension_node.clone();
            if let Some(dimension) = projected.dimensions.get(&nominal_dimension) {
                unit.dimension = dimension.clone();
            }
            if let Some((_, representative, scale)) =
                members.iter().find(|row| row.0 == nominal_dimension)
            {
                unit.conversion_class = representative.clone();
                if representative != &nominal_dimension {
                    let edge = UnitEdge::from_admitted(
                        scale.clone(),
                        Rational::from_integer(Integer::zero()),
                    );
                    unit.canonical = unit
                        .canonical
                        .followed_by(&edge, &mut UnmeteredAffine)
                        .unwrap_or_else(|never| match never {});
                    unit.path.push(edge);
                    unit.root = self.nominal_root(representative).ok_or_else(|| {
                        refusal(representative, DimensionEquivalenceCause::MissingRoot)
                    })?;
                }
            }
            // A derived class root is coherent with the product of its base
            // class roots at their exponents; compound values meet it there.
            if let Some(factor) = pivot.get(&unit.conversion_class) {
                unit.coherence = factor.clone();
            }
        }
        Ok(projected)
    }

    fn nominal_dimensions(&self) -> BTreeMap<NodeKey, Dimension> {
        self.nominal
            .values()
            .filter_map(|node| match &node.form {
                NominalUnitForm::Dimension { base, terms } => Some((
                    node.key.clone(),
                    Dimension::from_admitted(if *base {
                        alloc::vec![(node.key.clone(), Integer::one())]
                    } else {
                        terms.clone()
                    }),
                )),
                NominalUnitForm::Unit { .. } => None,
            })
            .collect()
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
    ) -> BTreeMap<NodeKey, Rational> {
        let one = Rational::from_integer(Integer::one());
        let row_scale = |key: &NodeKey| {
            members
                .iter()
                .find(|row| &row.0 == key)
                .map_or_else(|| one.clone(), |row| row.2.clone())
        };
        let base_scale = |base: &NodeKey| {
            let class = base_classes.get(base).unwrap_or(base);
            row_scale(base)
                .div(&row_scale(class))
                .unwrap_or_else(|| one.clone())
        };
        original
            .iter()
            .filter(|(key, _)| !self.is_base(key))
            .map(|(key, map)| {
                let scale = map.0.iter().fold(one.clone(), |scale, (base, exponent)| {
                    let factor = base_scale(base)
                        .pow(exponent)
                        .unwrap_or_else(|| one.clone());
                    scale.mul(&factor)
                });
                (key.clone(), scale)
            })
            .collect()
    }

    /// The factor between a class root and the compound of its base-class
    /// roots, for each class without a base member, keyed by representative.
    /// Every other class is already in base-class roots through its
    /// identification edges.
    fn pivot_factors(
        &self,
        original: &BTreeMap<NodeKey, Dimension>,
        members: &[(NodeKey, NodeKey, Rational)],
    ) -> BTreeMap<NodeKey, Rational> {
        let one = Rational::from_integer(Integer::one());
        let row_scale = |key: &NodeKey| {
            members
                .iter()
                .find(|row| &row.0 == key)
                .map_or_else(|| one.clone(), |row| row.2.clone())
        };
        original
            .iter()
            .filter(|(key, _)| !self.is_base(key))
            .filter(|(key, _)| {
                let represented = members.iter().find(|row| &row.0 == *key);
                represented.is_none_or(|row| &row.1 == *key)
                    && !members
                        .iter()
                        .any(|row| &row.1 == *key && self.is_base(&row.0))
            })
            .map(|(key, map)| {
                let factor = map.0.iter().fold(one.clone(), |factor, (base, exponent)| {
                    let part = row_scale(base).pow(exponent).unwrap_or_else(|| one.clone());
                    factor.mul(&part)
                });
                (key.clone(), factor)
            })
            .collect()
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
    ) -> Result<(), DimensionEquivalenceRefusal> {
        use DimensionEquivalenceCause as Cause;
        let mut seen = BTreeSet::new();
        let one = Rational::from_integer(Integer::one());
        let zero = Rational::from_integer(Integer::zero());
        for (dimension, representative, scale) in members {
            for key in [dimension, representative] {
                if !self.dimensions.contains_key(key) {
                    return Err(refusal(key, Cause::UnknownDimension));
                }
            }
            if !seen.insert(dimension) {
                return Err(refusal(dimension, Cause::DuplicateDimension));
            }
            for key in [dimension, representative] {
                if self.nominal_root(key).is_none() {
                    return Err(refusal(key, Cause::MissingRoot));
                }
            }
            if !members
                .iter()
                .any(|row| &row.0 == representative && &row.1 == representative)
            {
                return Err(refusal(representative, Cause::MissingRepresentative));
            }
            if members
                .iter()
                .any(|row| &row.1 == representative && &row.0 < representative)
            {
                return Err(refusal(dimension, Cause::NonCanonicalRepresentative));
            }
            if scale <= &zero {
                return Err(refusal(dimension, Cause::NonPositiveScale));
            }
            if dimension == representative && scale != &one {
                return Err(refusal(dimension, Cause::NonIdentityRepresentative));
            }
            let has_derived = members
                .iter()
                .any(|row| &row.1 == representative && !self.is_base(&row.0));
            if has_derived
                && members.iter().any(|row| {
                    &row.1 == representative && dimensions.get(&row.0) != dimensions.get(dimension)
                })
            {
                return Err(refusal(dimension, Cause::IncompatibleClass));
            }
        }
        // A derived member's root scale is fixed by the base roots (FSpec
        // FR-142 step 6), checked once every row is otherwise valid.
        for (dimension, representative, scale) in members {
            let Some(coherent) = coherence.get(dimension) else {
                continue;
            };
            let least_base = members
                .iter()
                .filter(|row| &row.1 == representative && self.is_base(&row.0))
                .min_by(|left, right| left.0.cmp(&right.0));
            let expected = match least_base {
                Some((_, _, base_scale)) => Some(coherent.mul(base_scale)),
                None => coherent.div(coherence.get(representative).unwrap_or(&one)),
            };
            if expected.as_ref() != Some(scale) {
                return Err(refusal(dimension, Cause::IncompatibleClass));
            }
        }
        Ok(())
    }
}

#[implements("FR-137-AC-2", "FR-137-AC-6")]
fn normalize(dimension: &Dimension, base_classes: &BTreeMap<NodeKey, NodeKey>) -> Dimension {
    let mut normalized = BTreeMap::new();
    for (base, exponent) in &dimension.0 {
        let key = base_classes.get(base).unwrap_or(base).clone();
        let prior = normalized.entry(key).or_insert_with(Integer::zero);
        *prior = prior.add(exponent);
    }
    normalized.retain(|_, exponent| !exponent.is_zero());
    Dimension(normalized.into_iter().collect())
}
