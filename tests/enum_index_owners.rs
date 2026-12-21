// SPDX-License-Identifier: AGPL-3.0-or-later
//! A consumer retaining genuine enum owners through its original ledger.
mod common;

use std::cell::Cell;
use triomphe::Arc;

use filament_exact::{Bounds, Cancel, StorageBudget, StorageClass, ValueLimits};
use filament_semantic_value::enumeration::{EnumDeclaration, EnumMemberIndex, EnumValue};
use ix_trace_rs::trace;

#[derive(Debug, Eq, PartialEq)]
struct Declined(usize);

struct Retention {
    consumed: Cell<usize>,
    ceiling: usize,
    index_payloads: usize,
    member_payloads: usize,
    indexes: Vec<EnumMemberIndex>,
    members: Vec<Arc<Vec<String>>>,
}

impl Retention {
    fn admit(consumed: &Cell<usize>, ceiling: usize, units: usize) -> Result<(), Declined> {
        if consumed.get() + units > ceiling {
            return Err(Declined(consumed.get()));
        }
        consumed.set(consumed.get() + units);
        Ok(())
    }

    fn retain(&mut self, index: &EnumMemberIndex) -> Result<(), Declined> {
        let new_payload = !self
            .indexes
            .iter()
            .any(|pin| index.shares_storage_with(pin));
        let pin = index.pin_with_admission(&mut || {
            Self::admit(&self.consumed, self.ceiling, 1 + usize::from(new_payload))?;
            self.index_payloads += usize::from(new_payload);
            Ok(())
        })?;
        self.indexes.push(pin);
        if new_payload {
            // The same already-consumed caller ledger controls every cursor
            // visit and each pin. The retained items are actual native owners.
            let consumed = &self.consumed;
            let ceiling = self.ceiling;
            let mut before = || Self::admit(consumed, ceiling, 1);
            let rows = index.entries_with_admission(&mut before)?;
            for row in rows {
                let (_, value) = row?;
                let new_members = !self
                    .members
                    .iter()
                    .any(|pin| Arc::ptr_eq(pin, value.declaration_members_owner()));
                // Use the same ledger while the controlled cursor borrows it.
                // Reference policy is independent of payload policy.
                let member_pin = value.pin_declaration_members_with_admission(&mut || {
                    Self::admit(consumed, ceiling, 1 + usize::from(new_members))?;
                    Ok::<_, Declined>(())
                })?;
                self.member_payloads += usize::from(new_members);
                self.members.push(member_pin);
            }
        }
        Ok(())
    }
}

fn member(declaration: &EnumDeclaration, case: &str, key: filament_exact::NodeKey) -> EnumValue {
    let bounds = Bounds::new(
        ValueLimits {
            integer_bits: 1 << 20,
            decimal_digits: 1 << 20,
            scale_expansion: 1 << 20,
            text_input_bytes: 1 << 20,
            text_scalars: 1 << 20,
            normalized_scalars: 1 << 20,
            unit_edges: 1 << 20,
            value_occurrences: 1 << 20,
        },
        Cancel::new(),
    );
    let storage = StorageBudget::new(StorageClass::Workspace, 1 << 30);
    declaration
        .member(case, key, &bounds, &storage)
        .expect("generous bounds")
        .unwrap()
}

fn record(index: &mut EnumMemberIndex, member: EnumValue) {
    index
        .record(member, &common::bounds(), &common::storage())
        .expect("generous bounds");
}

fn index() -> EnumMemberIndex {
    let declaration =
        EnumDeclaration::model_owned(common::node(1), vec!["A".into(), "é".into()]).unwrap();
    let mut index = EnumMemberIndex::default();
    record(&mut index, member(&declaration, "A", common::node(2)));
    record(&mut index, member(&declaration, "é", common::node(3)));
    index
}

#[trace("FR-136-AC-1", "FR-136-AC-2", "FR-136-AC-4", "FR-136-AC-5")]
#[test]
fn caller_ledger_retains_each_native_payload_once_and_each_outgoing_reference_separately() {
    let original = index();
    let clone = original.clone();
    let independent = index();
    let mut changed = original.clone();
    let extra = EnumDeclaration::model_owned(common::node(4), vec!["new case".into()]).unwrap();
    record(&mut changed, member(&extra, "new case", common::node(5)));
    let mut ledger = Retention {
        consumed: Cell::new(17),
        ceiling: 100,
        index_payloads: 0,
        member_payloads: 0,
        indexes: Vec::new(),
        members: Vec::new(),
    };
    ledger.retain(&original).unwrap();
    assert_eq!(
        (
            ledger.index_payloads,
            ledger.member_payloads,
            ledger.indexes.len(),
            ledger.members.len()
        ),
        (1, 1, 1, 2)
    );
    let prefix = ledger.consumed.get();
    ledger.retain(&clone).unwrap();
    assert_eq!(
        ledger.consumed.get(),
        prefix + 1,
        "shared root still admits its new outgoing reference"
    );
    ledger.retain(&changed).unwrap();
    assert_eq!(
        (
            ledger.index_payloads,
            ledger.member_payloads,
            ledger.indexes.len(),
            ledger.members.len()
        ),
        (2, 2, 3, 5)
    );
    ledger.retain(&independent).unwrap();
    ledger.retain(&EnumMemberIndex::default()).unwrap();
    ledger.retain(&EnumMemberIndex::default()).unwrap();
    assert_eq!(
        (
            ledger.index_payloads,
            ledger.member_payloads,
            ledger.indexes.len(),
            ledger.members.len()
        ),
        (5, 3, 6, 7)
    );
    assert!(ledger.consumed.get() > 17);
    let consumed = ledger.consumed.get();
    ledger.ceiling = consumed;
    assert_eq!(ledger.retain(&clone), Err(Declined(consumed)));
    assert_eq!(ledger.consumed.get(), consumed);
    assert_eq!(
        ledger.indexes.len(),
        6,
        "a refused outgoing reference is never retained"
    );
    drop((original, clone, changed, independent));
    assert_eq!(ledger.indexes[0].entries().count(), 2);
    assert_eq!(ledger.members[0].as_slice(), ["A", "é"]);
}
