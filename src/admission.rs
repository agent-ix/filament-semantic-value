// SPDX-License-Identifier: AGPL-3.0-or-later
//! Shared input-path admission diagnostics (FR-130).
//!
//! FSL and call evaluators populate this record where they classify an input
//! defect. Admission decisions and observation check order belong to callers.

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;
use core::ops::Index;

use crate::catalog::CatalogCode;
use crate::catalog::InternalFault;
use filament_exact::ConstructionCause;
use ix_trace_rs::implements;

/// A step from a checked value to a nested value, ordered outermost first.
/// An empty sequence names the checked value itself.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PathStep {
    /// Enter a named field, including names that look like numbers.
    Field(String),
    /// Enter the value held by an option.
    OptionValue,
    /// Enter a positional element.
    Index(usize),
}

/// Named diagnostic fields in canonical key order.
///
/// The vector backing lets an owner reserve and grow field storage fallibly
/// before constructing an [`AdmissionRecord`].
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct AdmissionFields {
    entries: Vec<(&'static str, String)>,
}

/// Why sorted admission fields could not be constructed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AdmissionFieldsError {
    /// The incoming field keys were not strictly increasing.
    NotStrictlySorted,
}

impl AdmissionFields {
    /// Construct fields from a fallibly allocated, strictly sorted vector.
    ///
    /// The vector's backing allocation is retained without copying. Duplicate
    /// and out-of-order names are rejected so lookup and wire order stay
    /// canonical.
    #[implements("FR-130-AC-1")]
    pub fn try_from_sorted(
        entries: Vec<(&'static str, String)>,
    ) -> Result<Self, AdmissionFieldsError> {
        if entries.windows(2).any(|pair| pair[0].0 >= pair[1].0) {
            return Err(AdmissionFieldsError::NotStrictlySorted);
        }
        Ok(Self { entries })
    }

    /// Convert an already-owned ordered map into the public field view.
    pub fn from_map(fields: BTreeMap<&'static str, String>) -> Self {
        Self {
            entries: fields.into_iter().collect(),
        }
    }

    /// Find the value for a named field.
    pub fn get(&self, name: &str) -> Option<&String> {
        self.entries
            .binary_search_by(|(key, _)| (*key).cmp(name))
            .ok()
            .map(|index| &self.entries[index].1)
    }

    /// Insert or replace one producer-side diagnostic field in canonical key order.
    ///
    /// Result decoding uses [`Self::try_from_sorted`] so allocation failure is
    /// reported before a record is published. This convenience method serves
    /// existing in-process producers, whose constructors already own their
    /// allocation policy.
    pub fn insert(&mut self, name: &'static str, value: String) -> Option<String> {
        match self.entries.binary_search_by(|(key, _)| (*key).cmp(name)) {
            Ok(index) => Some(core::mem::replace(&mut self.entries[index].1, value)),
            Err(index) => {
                self.entries.insert(index, (name, value));
                None
            }
        }
    }

    /// Whether a named field is present.
    pub fn contains_key(&self, name: &str) -> bool {
        self.get(name).is_some()
    }

    /// Iterate over canonical field names.
    pub fn keys(&self) -> impl ExactSizeIterator<Item = &'static str> + '_ {
        self.entries.iter().map(|(key, _)| *key)
    }

    /// Iterate over field values in canonical key order.
    pub fn values(&self) -> impl ExactSizeIterator<Item = &String> + '_ {
        self.entries.iter().map(|(_, value)| value)
    }

    /// Iterate over field names and values in canonical key order.
    pub fn iter(&self) -> impl ExactSizeIterator<Item = (&'static str, &String)> + '_ {
        self.entries.iter().map(|(key, value)| (*key, value))
    }

    /// The number of named fields.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether no named fields are present.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

impl Index<&str> for AdmissionFields {
    type Output = String;

    fn index(&self, name: &str) -> &Self::Output {
        self.get(name)
            .unwrap_or_else(|| panic!("no entry found for key"))
    }
}

impl Extend<(&'static str, String)> for AdmissionFields {
    fn extend<T: IntoIterator<Item = (&'static str, String)>>(&mut self, entries: T) {
        for (name, value) in entries {
            self.insert(name, value);
        }
    }
}

impl<'a> IntoIterator for &'a AdmissionFields {
    type Item = (&'static str, &'a String);
    type IntoIter = core::iter::Map<
        core::slice::Iter<'a, (&'static str, String)>,
        fn(&'a (&'static str, String)) -> (&'static str, &'a String),
    >;

    fn into_iter(self) -> Self::IntoIter {
        fn pair<'a>(entry: &'a (&'static str, String)) -> (&'static str, &'a String) {
            (entry.0, &entry.1)
        }
        self.entries.iter().map(pair)
    }
}

impl IntoIterator for AdmissionFields {
    type Item = (&'static str, String);
    type IntoIter = alloc::vec::IntoIter<(&'static str, String)>;

    fn into_iter(self) -> Self::IntoIter {
        self.entries.into_iter()
    }
}

impl FromIterator<(&'static str, String)> for AdmissionFields {
    fn from_iter<T: IntoIterator<Item = (&'static str, String)>>(iter: T) -> Self {
        Self::from_map(iter.into_iter().collect())
    }
}

impl From<BTreeMap<&'static str, String>> for AdmissionFields {
    fn from(fields: BTreeMap<&'static str, String>) -> Self {
        Self::from_map(fields)
    }
}

/// The original catalog and input-path evidence for an admission defect.
///
/// Callers supply the catalog pair and named fields at the site that classifies
/// the defect. `path` is ordered outermost first; `kernel` retains a typed
/// construction cause when one produced the defect.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AdmissionRecord {
    /// The exact catalog code and cause pair.
    pub catalog: CatalogCode,
    /// Named input fields and their original diagnostic values.
    pub fields: AdmissionFields,
    /// Typed steps from the checked value to the nested defect.
    pub path: Vec<PathStep>,
    /// The originating kernel cause, when construction was attempted.
    pub kernel: Option<ConstructionCause>,
}

/// The result of admitting an observation, retaining its original diagnostic
/// or invariant fault when no checked authority was admitted (FR-130).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ObservationAdmission<T> {
    /// The admitted observation authority.
    Admitted(T),
    /// The observation input was refused.
    Refused(AdmissionRecord),
    /// Admission lacked evidence needed to decide the observation.
    Incomplete(AdmissionRecord),
    /// An admission invariant failed.
    Fault(InternalFault),
}

impl<T> ObservationAdmission<T> {
    /// Return the admitted authority, or the original non-admitted result.
    pub fn authority(&self) -> Result<&T, &Self> {
        match self {
            Self::Admitted(authority) => Ok(authority),
            Self::Refused(_) | Self::Incomplete(_) | Self::Fault(_) => Err(self),
        }
    }
}

#[cfg(test)]
mod tests {
    use alloc::collections::BTreeMap;
    use alloc::string::String;
    use alloc::vec;
    use alloc::vec::Vec;

    use super::{
        AdmissionFields, AdmissionFieldsError, AdmissionRecord, ObservationAdmission, PathStep,
    };
    use crate::catalog::{CatalogCode, InternalFault};
    use filament_exact::ConstructionCause;

    /// Trace: FR-130-AC-1.
    #[test]
    fn admission_record_preserves_catalog_fields_typed_path_and_kernel_cause() {
        let fields = BTreeMap::from([
            ("document", String::from("orders")),
            ("population", String::from("customers")),
            ("object", String::from("customer-7")),
            ("field", String::from("address")),
        ]);
        let record = AdmissionRecord {
            catalog: CatalogCode::new("invalid_runtime_input", "invalid-value"),
            fields: fields.clone().into(),
            path: vec![
                PathStep::Field(String::from("0")),
                PathStep::OptionValue,
                PathStep::Index(2),
            ],
            kernel: Some(ConstructionCause::TypeMismatch),
        };

        assert_eq!(record.catalog.code(), "invalid_runtime_input");
        assert_eq!(record.catalog.cause(), "invalid-value");
        assert_eq!(
            record.fields.iter().collect::<Vec<_>>(),
            fields
                .iter()
                .map(|(key, value)| (*key, value))
                .collect::<Vec<_>>()
        );
        assert_eq!(
            record.path,
            vec![
                PathStep::Field(String::from("0")),
                PathStep::OptionValue,
                PathStep::Index(2),
            ]
        );
        assert_ne!(record.path[0], PathStep::Index(0));
        assert_eq!(record.kernel, Some(ConstructionCause::TypeMismatch));
    }

    /// Trace: FR-130-AC-1.
    #[test]
    fn admission_fields_keep_sorted_fallible_storage_and_lookup() {
        let mut entries = Vec::with_capacity(2);
        entries.push(("field", String::from("address")));
        entries.push(("object", String::from("customer-7")));
        let mut adopted = None;
        let measured = allocation_counter::measure(|| {
            adopted = Some(
                AdmissionFields::try_from_sorted(entries)
                    .expect("strictly sorted fields are admitted"),
            );
        });
        assert_eq!(measured.count_total, 0);
        let fields = adopted.expect("the checked vector is adopted");
        assert_eq!(fields.len(), 2);
        assert_eq!(fields.get("field").map(String::as_str), Some("address"));
        assert_eq!(fields["object"], "customer-7");
        assert_eq!(fields.get("missing"), None);

        let mut extended = AdmissionFields::default();
        extended.extend([
            ("original", String::from("retained")),
            ("reason", String::from("invalid")),
        ]);
        assert_eq!(extended["original"], "retained");

        let mut producer_fields = AdmissionFields::default();
        assert_eq!(
            producer_fields.insert("population", String::from("customers")),
            None
        );
        assert_eq!(
            producer_fields.insert("field", String::from("address")),
            None
        );
        assert_eq!(
            producer_fields.insert("population", String::from("accounts")),
            Some(String::from("customers"))
        );
        assert_eq!(
            producer_fields.iter().collect::<Vec<_>>(),
            vec![
                ("field", &String::from("address")),
                ("population", &String::from("accounts")),
            ]
        );

        assert_eq!(
            AdmissionFields::try_from_sorted(vec![
                ("object", String::from("customer-7")),
                ("field", String::from("address")),
            ]),
            Err(AdmissionFieldsError::NotStrictlySorted)
        );
        assert_eq!(
            AdmissionFields::try_from_sorted(vec![
                ("field", String::from("address")),
                ("field", String::from("other")),
            ]),
            Err(AdmissionFieldsError::NotStrictlySorted)
        );
    }

    /// Trace: FR-130-AC-4, FR-130-AC-5.
    #[test]
    fn observation_authority_query_preserves_each_original_result() {
        let record = AdmissionRecord {
            catalog: CatalogCode::new("invalid_runtime_input", "invalid-value"),
            fields: BTreeMap::from([("field", String::from("address"))]).into(),
            path: vec![PathStep::Field(String::from("0")), PathStep::Index(2)],
            kernel: Some(ConstructionCause::TypeMismatch),
        };
        let admitted = ObservationAdmission::Admitted(17_u8);
        assert_eq!(admitted.authority(), Ok(&17));

        let refused: ObservationAdmission<u8> = ObservationAdmission::Refused(record.clone());
        assert!(
            matches!(refused.authority(), Err(ObservationAdmission::Refused(original))
            if original == &record)
        );

        let incomplete: ObservationAdmission<u8> = ObservationAdmission::Incomplete(record.clone());
        assert!(
            matches!(incomplete.authority(), Err(ObservationAdmission::Incomplete(original))
            if original == &record)
        );

        let fault = InternalFault::new("admission", "missing-observation-authority");
        let failed: ObservationAdmission<u8> = ObservationAdmission::Fault(fault.clone());
        assert!(
            matches!(failed.authority(), Err(ObservationAdmission::Fault(original))
            if original == &fault)
        );
    }
}
