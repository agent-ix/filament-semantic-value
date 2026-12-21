// SPDX-License-Identifier: AGPL-3.0-or-later
//! Native provider contracts; consumer preparation and source loci remain external.
mod common;

use filament_exact::{
    Bounds, Cancel, Integer, PhysicalStop, Rational, StorageBudget, StorageClass, ValueLimits,
};
use filament_semantic_value::catalog::projection::{
    catalog_fields, incomplete_fields, undefined_catalog_code, undefined_record, FieldFormatter,
    ProjectionError, ProjectionFailure, ProjectionUnavailable,
};
use filament_semantic_value::catalog::{
    CatalogCode, CatalogCoded, UndefinedCoded, UndefinedReason, UndefinedRecord,
};
use filament_semantic_value::incomplete::{IncompleteCoded, UnavailableObservation};
use filament_semantic_value::quantity::{IdentifiedUnit, QuantityUnit, UnitScope, UnitTable};
use filament_semantic_value::semantic_node::IDENTITY_LIMITS;
use filament_semantic_value::unit::{DimensionNode, NominalDeclaration, UnitGraph, UnitNode};
use ix_trace_rs::trace;
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};

#[global_allocator]
static ALLOCATOR: fsv_failing_allocator::FailingAllocator = fsv_failing_allocator::FailingAllocator;

#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
#[error("original {channel} stopped at {prefix}")]
struct Stop {
    channel: &'static str,
    prefix: usize,
}

struct Ledger {
    events: Vec<usize>,
    spent: usize,
    max_bytes: usize,
    deny: Option<usize>,
    sentinel: bool,
    stopped: Rc<Cell<bool>>,
}
impl Ledger {
    fn new() -> Self {
        Self {
            events: Vec::with_capacity(30_000),
            spent: 0,
            max_bytes: usize::MAX,
            deny: None,
            sentinel: false,
            stopped: Rc::new(Cell::new(false)),
        }
    }
    fn event(&mut self, bytes: usize) -> Result<(), Stop> {
        let at = self.events.len();
        self.events.push(bytes);
        let stop = if self.deny == Some(at) {
            Some(Stop {
                channel: "event",
                prefix: at,
            })
        } else if bytes > self.max_bytes - self.spent {
            Some(Stop {
                channel: "bytes",
                prefix: self.spent,
            })
        } else {
            self.spent += bytes;
            None
        };
        if let Some(stop) = stop {
            self.stopped.set(true);
            if self.sentinel {
                fsv_failing_allocator::arm(0);
            }
            Err(stop)
        } else {
            Ok(())
        }
    }
}
fn ledger() -> Rc<RefCell<Ledger>> {
    Rc::new(RefCell::new(Ledger::new()))
}
fn bounds() -> Bounds {
    Bounds::new(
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
    )
}
fn storage() -> StorageBudget {
    StorageBudget::new(StorageClass::Workspace, 1 << 30)
}
/// The physical native blocks the caller was asked to admit, in bytes.
fn physical(events: &[usize]) -> Vec<usize> {
    events.to_vec()
}

/// `10^39`: wider than 128 bits, so no native integer word holds it.
const BIG: &str = "1000000000000000000000000000000000000000";
fn big() -> Integer {
    Integer::power_of_ten(39, &bounds(), &storage()).expect("generous bounds")
}

#[derive(Debug)]
struct FamilyCause {
    text: String,
    count: Integer,
    legacy: AtomicUsize,
}
impl CatalogCoded for FamilyCause {
    fn catalog_code(&self) -> CatalogCode {
        CatalogCode::new("stage_limit_exceeded", "work-exceeded")
    }
    fn catalog_fields(&self) -> Option<BTreeMap<&'static str, String>> {
        self.legacy.fetch_add(1, Ordering::Relaxed);
        Some(BTreeMap::from([
            ("kind", "work-exceeded".into()),
            ("bound", u64::MAX.to_string()),
            ("actual", BIG.to_string()),
            ("setting", self.text.clone()),
        ]))
    }
    fn project_catalog_fields(
        &self,
        out: &mut FieldFormatter<'_>,
    ) -> Result<Option<()>, ProjectionFailure> {
        out.text("kind", "work-exceeded")?;
        out.field("bound", &mut |out| out.unsigned(u128::from(u64::MAX)))?;
        out.field("actual", &mut |out| out.integer(&self.count))?;
        out.text("setting", &self.text)?;
        Ok(Some(()))
    }
}
#[derive(Debug)]
struct Single;
impl CatalogCoded for Single {
    fn catalog_code(&self) -> CatalogCode {
        CatalogCode::new("invalid_runtime_input", "wrong-value-kind")
    }
    fn catalog_fields(&self) -> Option<BTreeMap<&'static str, String>> {
        Some(BTreeMap::from([("field", "π".into())]))
    }
    fn project_catalog_fields(
        &self,
        out: &mut FieldFormatter<'_>,
    ) -> Result<Option<()>, ProjectionFailure> {
        out.text("field", "π")?;
        Ok(Some(()))
    }
}
#[derive(Debug)]
struct NativeUndefined {
    prefix_calls: AtomicUsize,
    population: String,
    missing: bool,
}
impl UndefinedCoded for NativeUndefined {
    fn undefined_record(&self) -> UndefinedRecord {
        UndefinedRecord {
            reason: UndefinedReason::OnlyNotOne,
            fields: BTreeMap::from([("population", self.population.clone())]),
        }
    }
    fn catalog_prefix(&self) -> Option<&'static str> {
        self.prefix_calls.fetch_add(1, Ordering::Relaxed);
        Some("state-model")
    }
    fn project_undefined_record(
        &self,
        out: &mut FieldFormatter<'_>,
    ) -> Result<UndefinedReason, ProjectionFailure> {
        if !self.missing {
            out.text("population", &self.population)?;
        }
        Ok(UndefinedReason::OnlyNotOne)
    }
}

#[trace("FR-138-AC-3", "FR-138-AC-4")]
#[test]
fn opaque_projection_keeps_native_payload_scalar_reason_and_default_code() {
    let cause: Box<dyn CatalogCoded> = Box::new(FamilyCause {
        text: "analysis.雪/e\u{301}".repeat(40),
        count: big(),
        legacy: AtomicUsize::new(0),
    });
    let expected = cause.catalog_fields().unwrap();
    let budget = ledger();
    fsv_failing_allocator::begin_counting();
    let result = catalog_fields(&*cause, &bounds(), &storage(), &mut |event| {
        budget.borrow_mut().event(event)
    })
    .unwrap()
    .unwrap()
    .unwrap();
    let allocated = fsv_failing_allocator::end_counting();
    assert_eq!(
        result
            .iter()
            .map(|(key, value)| (key, value.to_owned()))
            .collect::<BTreeMap<_, _>>(),
        expected
    );
    assert_eq!(
        cause.catalog_code(),
        CatalogCode::new("stage_limit_exceeded", "work-exceeded")
    );
    assert!(allocated >= physical(&budget.borrow().events).len());
    assert!(allocated > 2);
    assert!(budget.borrow().events.len() < budget.borrow().events.capacity());

    let cause: Box<dyn UndefinedCoded> = Box::new(NativeUndefined {
        prefix_calls: AtomicUsize::new(0),
        population: "航路/e\u{301}".repeat(25),
        missing: false,
    });
    let expected = cause.undefined_record();
    let expected_code = cause.catalog_code();
    let record = undefined_record(&*cause, &bounds(), &storage(), &mut |_| Ok::<_, Stop>(()))
        .unwrap()
        .unwrap();
    assert_eq!(record.reason, expected.reason);
    assert_eq!(
        record
            .fields
            .iter()
            .map(|(key, value)| (key, value.to_owned()))
            .collect::<BTreeMap<_, _>>(),
        expected.fields
    );
    assert_eq!(
        undefined_catalog_code(&*cause, &bounds(), &storage(), &mut |_| Ok::<_, Stop>(()))
            .unwrap()
            .unwrap(),
        expected_code
    );
}

#[trace("FR-138-AC-3", "FR-138-AC-4")]
#[test]
fn projection_budget_has_an_exact_byte_bound() {
    let measured = ledger();
    catalog_fields(&Single, &bounds(), &storage(), &mut |bytes| {
        measured.borrow_mut().event(bytes)
    })
    .unwrap()
    .unwrap()
    .unwrap();
    let total = measured.borrow().spent;
    assert!(total > 0);
    for extra in [0, total - 1, total, total + 1] {
        let budget = ledger();
        budget.borrow_mut().max_bytes = extra;
        let result = catalog_fields(&Single, &bounds(), &storage(), &mut |bytes| {
            budget.borrow_mut().event(bytes)
        });
        if extra < total {
            assert!(matches!(
                result,
                Err(ProjectionError::Caller(Stop {
                    channel: "bytes",
                    ..
                }))
            ));
        } else {
            assert_eq!(result.unwrap().unwrap().unwrap().get("field"), Some("π"));
            assert_eq!(budget.borrow().spent, total);
        }
    }
}

#[trace("FR-138-AC-3", "FR-138-AC-4")]
#[test]
fn every_projection_stop_precedes_later_actions_and_real_allocations() {
    let cause = FamilyCause {
        text: "original/雪".repeat(4),
        count: big(),
        legacy: AtomicUsize::new(0),
    };
    let budget = ledger();
    let expected = catalog_fields(&cause, &bounds(), &storage(), &mut |event| {
        budget.borrow_mut().event(event)
    })
    .unwrap()
    .unwrap()
    .unwrap();
    let events = budget.borrow().events.clone();
    for denied in 0..events.len() {
        let budget = ledger();
        {
            let mut budget = budget.borrow_mut();
            budget.deny = Some(denied);
            budget.sentinel = true;
        }
        let result = catalog_fields(&cause, &bounds(), &storage(), &mut |event| {
            budget.borrow_mut().event(event)
        });
        assert_eq!(
            fsv_failing_allocator::disarm(),
            None,
            "no native allocation after event {denied}"
        );
        assert_eq!(
            result,
            Err(ProjectionError::Caller(Stop {
                channel: "event",
                prefix: denied
            }))
        );
        assert_eq!(budget.borrow().events, events[..=denied]);
    }
    let blocks = physical(&events);
    for denied in 0..blocks.len() {
        let budget = ledger();
        let result = catalog_fields(&cause, &bounds(), &storage(), &mut |event| {
            if budget.borrow().events.len() == denied {
                fsv_failing_allocator::arm(0);
            }
            budget.borrow_mut().event(event)
        });
        let actual = fsv_failing_allocator::disarm().expect("real native block reached");
        assert_eq!(actual, *physical(&budget.borrow().events).last().unwrap());
        assert!(
            matches!(result, Err(ProjectionError::Stopped(filament_exact::Stop::Physical(PhysicalStop::Allocation { requested_bytes }))) if requested_bytes > 0)
        );
    }
    assert_eq!(expected.len(), 4);
    assert_eq!(
        cause.legacy.load(Ordering::Relaxed),
        0,
        "no funded projection invoked its opaque legacy method"
    );
}

#[trace("FR-138-AC-3", "FR-138-AC-4", "FSpec-FR-331-AC-87")]
#[test]
fn native_projection_latches_ignored_errors_and_preserves_missing_empty_and_incomplete() {
    #[derive(Debug)]
    struct BadFamily;
    impl CatalogCoded for BadFamily {
        fn catalog_code(&self) -> CatalogCode {
            Single.catalog_code()
        }
        fn catalog_fields(&self) -> Option<BTreeMap<&'static str, String>> {
            unreachable!("opaque legacy projection must not be called")
        }
        fn project_catalog_fields(
            &self,
            out: &mut FieldFormatter<'_>,
        ) -> Result<Option<()>, ProjectionFailure> {
            let _ = out.text("first", "one");
            let _ = out.text("later", "two");
            Ok(Some(()))
        }
    }
    let budget = ledger();
    budget.borrow_mut().deny = Some(1);
    assert_eq!(
        catalog_fields(&BadFamily, &bounds(), &storage(), &mut |event| budget
            .borrow_mut()
            .event(event)),
        Err(ProjectionError::Caller(Stop {
            channel: "event",
            prefix: 1
        }))
    );
    assert_eq!(budget.borrow().events.len(), 2);
    #[derive(Debug)]
    struct LegacyOnly;
    impl CatalogCoded for LegacyOnly {
        fn catalog_code(&self) -> CatalogCode {
            Single.catalog_code()
        }
        fn catalog_fields(&self) -> Option<BTreeMap<&'static str, String>> {
            unreachable!("no legacy fallback")
        }
    }
    assert_eq!(
        catalog_fields(&LegacyOnly, &bounds(), &storage(), &mut |_| Ok::<_, Stop>(
            ()
        )),
        Ok(Err(ProjectionUnavailable))
    );
    #[derive(Debug)]
    struct Empty(bool);
    impl CatalogCoded for Empty {
        fn catalog_code(&self) -> CatalogCode {
            Single.catalog_code()
        }
        fn catalog_fields(&self) -> Option<BTreeMap<&'static str, String>> {
            self.0.then(BTreeMap::new)
        }
        fn project_catalog_fields(
            &self,
            _: &mut FieldFormatter<'_>,
        ) -> Result<Option<()>, ProjectionFailure> {
            Ok(self.0.then_some(()))
        }
    }
    assert_eq!(
        catalog_fields(
            &Empty(false),
            &bounds(),
            &storage(),
            &mut |_| Ok::<_, Stop>(())
        ),
        Ok(Ok(None))
    );
    assert!(
        catalog_fields(&Empty(true), &bounds(), &storage(), &mut |_| Ok::<_, Stop>(
            ()
        ))
        .unwrap()
        .unwrap()
        .unwrap()
        .is_empty()
    );
    let cause: &dyn IncompleteCoded = &UnavailableObservation::new(37);
    fsv_failing_allocator::begin_counting();
    assert_eq!(
        incomplete_fields(cause, &bounds(), &storage(), &mut |_| Ok::<_, Stop>(())),
        Ok(Ok(None))
    );
    assert_eq!(cause.occurrence_index(), Some(37));
    let _ = fsv_failing_allocator::end_counting();
    assert_eq!(
        UnavailableObservation::new(37).category(),
        filament_semantic_value::catalog::Category::Incomplete
    );
}

#[trace("FR-138-AC-3", "FR-138-AC-4", "FR-126-AC-6")]
#[test]
fn native_identity_output_preserves_valid_and_malformed_bytes_without_whole_input_prepay() {
    #[derive(Debug)]
    struct Identity(Vec<u8>);
    impl CatalogCoded for Identity {
        fn catalog_code(&self) -> CatalogCode {
            Single.catalog_code()
        }
        fn catalog_fields(&self) -> Option<BTreeMap<&'static str, String>> {
            Some(BTreeMap::from([(
                "field",
                filament_semantic_value::catalog::render_identity(&self.0),
            )]))
        }
        fn project_catalog_fields(
            &self,
            out: &mut FieldFormatter<'_>,
        ) -> Result<Option<()>, ProjectionFailure> {
            out.field("field", &mut |out| out.identity(&self.0))?;
            Ok(Some(()))
        }
    }
    for bytes in [
        b"".to_vec(),
        "東京/e\u{301}".as_bytes().to_vec(),
        vec![b'a', 0xff, 0xfe],
        vec![0xe2, 0x82],
    ] {
        let cause = Identity(bytes);
        let expected = cause.catalog_fields().unwrap();
        let budget = ledger();
        let fields = catalog_fields(&cause, &bounds(), &storage(), &mut |event| {
            budget.borrow_mut().event(event)
        })
        .unwrap()
        .unwrap()
        .unwrap();
        assert_eq!(
            fields.get("field"),
            expected.get("field").map(String::as_str)
        );
        let events = budget.borrow().events.clone();
        for denied in 0..events.len() {
            let budget = ledger();
            budget.borrow_mut().deny = Some(denied);
            assert_eq!(
                catalog_fields(&cause, &bounds(), &storage(), &mut |event| budget
                    .borrow_mut()
                    .event(event)),
                Err(ProjectionError::Caller(Stop {
                    channel: "event",
                    prefix: denied
                }))
            );
            assert_eq!(budget.borrow().events, events[..=denied]);
        }
    }
}

fn graph() -> UnitGraph {
    graph_with_scale(2)
}
fn graph_with_scale(scale: u64) -> UnitGraph {
    let dimension = common::node(1);
    let root = common::node(2);
    let derived = common::node(3);
    let rational = |n: u64| {
        Rational::from_parts(&Integer::from(n), &Integer::one(), &bounds(), &storage()).unwrap()
    };
    UnitGraph::from_checked_nodes(
        &BTreeMap::from([(
            dimension.clone(),
            DimensionNode::checked(vec![], NominalDeclaration::default()).unwrap(),
        )]),
        &BTreeMap::from([
            (
                root.clone(),
                UnitNode::checked(
                    dimension.clone(),
                    None,
                    rational(1),
                    rational(0),
                    NominalDeclaration::default(),
                )
                .unwrap(),
            ),
            (
                derived,
                UnitNode::checked(
                    dimension,
                    Some(root),
                    rational(scale),
                    rational(0),
                    NominalDeclaration::default(),
                )
                .unwrap(),
            ),
        ]),
        &bounds(),
        &storage(),
    )
    .unwrap()
}
fn identified(unit: QuantityUnit) -> IdentifiedUnit {
    IdentifiedUnit::new(unit, IDENTITY_LIMITS, &bounds(), &storage())
        .expect("generous bounds")
        .expect("the unit has an identity")
}
fn package(graph: &UnitGraph) -> UnitTable {
    UnitTable::declared(graph, &bounds(), &storage()).expect("the fixture fits its storage")
}
/// The declared unit of node 3, owned.
fn declared_row(graph: &UnitGraph) -> IdentifiedUnit {
    let unit = package(graph)
        .into_iter()
        .find(|unit| matches!(unit, QuantityUnit::Declared(declared) if declared.key() == common::node(3)))
        .expect("the declared unit is in the package");
    identified(unit)
}
fn compound_row(graph: &UnitGraph) -> IdentifiedUnit {
    identified(QuantityUnit::Compound(
        graph
            .compound_unit(
                &[(common::node(2), Integer::from(2u64))],
                &bounds(),
                &storage(),
            )
            .unwrap(),
    ))
}
fn seed_rows(graph: &UnitGraph) -> Vec<IdentifiedUnit> {
    vec![
        declared_row(graph),
        compound_row(graph),
        compound_row(graph),
    ]
}

#[trace("FR-138-AC-1", "FR-138-AC-2")]
#[test]
fn genuinely_borrowed_seed_keeps_package_order_duplicates_and_owned_move_distinct() {
    let graph = graph();
    let package = package(&graph);
    let rows = seed_rows(&graph);
    let (bounds, storage) = (bounds(), storage());
    let mut ordinary = UnitScope::new(&package);
    for row in seed_rows(&graph) {
        ordinary.form(row, &bounds, &storage).unwrap();
    }
    let seeded = UnitScope::new(&package)
        .seed(&rows, &bounds, &storage)
        .unwrap();
    for row in &rows {
        assert_eq!(seeded.get(row.id()), ordinary.get(row.id()));
        assert!(seeded.get(row.id()).is_some());
    }
    let (seeded_formed, ordinary_formed) = (seeded.into_formed(), ordinary.into_formed());
    for row in &rows {
        assert_eq!(seeded_formed.get(row.id()), ordinary_formed.get(row.id()));
    }
    assert_eq!(storage.live(), 0);
    let owned = declared_row(&graph);
    fsv_failing_allocator::begin_counting();
    UnitScope::new(&package)
        .form(owned, &bounds, &storage)
        .unwrap();
    let owned_blocks = fsv_failing_allocator::end_counting();
    fsv_failing_allocator::begin_counting();
    UnitScope::new(&package)
        .seed(&rows[..1], &bounds, &storage)
        .unwrap();
    let borrowed_blocks = fsv_failing_allocator::end_counting();
    assert!(
        borrowed_blocks > owned_blocks,
        "the genuinely borrowed declared body is copied; an owned move does not pay it"
    );
    let alternate = graph_with_scale(3);
    let different = declared_row(&alternate);
    let package_value = package.get(different.id()).unwrap();
    assert_ne!(package_value, different.unit());
    let seeded = UnitScope::new(&package)
        .seed([&different], &bounds, &storage)
        .unwrap();
    assert_eq!(
        seeded.get(different.id()),
        Some(package_value),
        "package wins even when the formed value differs"
    );
    assert!(
        seeded.into_formed().get(different.id()).is_none(),
        "package-held ids never enter the stage's formed table"
    );
}

#[trace("FR-138-AC-1", "FR-138-AC-2")]
#[test]
fn borrowed_seed_stops_never_return_partial_success() {
    let graph = graph();
    let package = package(&graph);
    let rows = seed_rows(&graph);
    let mut exact = None;
    for bound in 0..1_000_000_u64 {
        let budget = StorageBudget::new(StorageClass::Workspace, bound);
        let outcome = UnitScope::new(&package).seed(&rows, &bounds(), &budget);
        assert_eq!(budget.live(), 0, "every lease is released");
        match outcome {
            Ok(scope) => {
                let formed = scope.into_formed();
                for row in &rows[1..] {
                    assert!(formed.get(row.id()).is_some());
                }
                exact = Some(bound);
                break;
            }
            Err(filament_exact::Stop::Physical(PhysicalStop::WorkspaceLimit {
                bound: reported,
                ..
            })) => assert_eq!(reported, bound),
            Err(other) => panic!("{other:?}"),
        }
    }
    assert!(exact.expect("a finite storage bound admits the seed") > 0);
    let cancelled = bounds();
    cancelled
        .cancel()
        .cancel(filament_exact::CancelCause::Deadline);
    assert!(matches!(
        UnitScope::new(&package).seed(&rows, &cancelled, &storage()),
        Err(filament_exact::Stop::Cancelled {
            cause: filament_exact::CancelCause::Deadline
        })
    ));
}

#[trace("FR-138-AC-3", "FR-138-AC-4")]
#[test]
fn projection_replacement_keeps_one_field_slot_and_real_text_copies() {
    #[derive(Debug)]
    struct Repeated;
    impl CatalogCoded for Repeated {
        fn catalog_code(&self) -> CatalogCode {
            Single.catalog_code()
        }
        fn catalog_fields(&self) -> Option<BTreeMap<&'static str, String>> {
            Some(BTreeMap::from([("field", "β".into())]))
        }
        fn project_catalog_fields(
            &self,
            out: &mut FieldFormatter<'_>,
        ) -> Result<Option<()>, ProjectionFailure> {
            out.text("field", "π")?;
            out.text("field", "β")?;
            Ok(Some(()))
        }
    }
    let budget = ledger();
    let fields = catalog_fields(&Repeated, &bounds(), &storage(), &mut |e| {
        budget.borrow_mut().event(e)
    })
    .unwrap()
    .unwrap()
    .unwrap();
    assert_eq!(fields.len(), 1);
    assert_eq!(fields.get("field"), Some("β"));
}

#[trace("FR-138-AC-3", "FR-138-AC-4")]
#[test]
fn projection_default_undefined_code_preserves_every_stop_and_native_block() {
    let cause = NativeUndefined {
        prefix_calls: AtomicUsize::new(0),
        population: "native/航路".repeat(5),
        missing: false,
    };
    let budget = ledger();
    let expected = undefined_catalog_code(&cause, &bounds(), &storage(), &mut |e| {
        budget.borrow_mut().event(e)
    })
    .unwrap()
    .unwrap();
    assert_eq!(expected, "state-model/only-not-one");
    let events = budget.borrow().events.clone();
    let record_budget = ledger();
    undefined_record(&cause, &bounds(), &storage(), &mut |e| {
        record_budget.borrow_mut().event(e)
    })
    .unwrap()
    .unwrap();
    let prefix_dispatch = record_budget.borrow().events.len();
    for denied in 0..events.len() {
        let budget = ledger();
        {
            let mut b = budget.borrow_mut();
            b.deny = Some(denied);
            b.sentinel = true;
        }
        cause.prefix_calls.store(0, Ordering::Relaxed);
        let result = undefined_catalog_code(&cause, &bounds(), &storage(), &mut |e| {
            budget.borrow_mut().event(e)
        });
        assert_eq!(fsv_failing_allocator::disarm(), None);
        assert_eq!(
            cause.prefix_calls.load(Ordering::Relaxed),
            usize::from(denied >= prefix_dispatch),
            "native prefix accessor stops before a declined dispatch"
        );
        assert_eq!(
            result,
            Err(ProjectionError::Caller(Stop {
                channel: "event",
                prefix: denied
            }))
        );
        assert_eq!(budget.borrow().events, events[..=denied]);
    }
    for denied in 0..physical(&events).len() {
        let budget = ledger();
        let result = undefined_catalog_code(&cause, &bounds(), &storage(), &mut |e| {
            if budget.borrow().events.len() == denied {
                fsv_failing_allocator::arm(0);
            }
            budget.borrow_mut().event(e)
        });
        let bytes = fsv_failing_allocator::disarm().expect("actual undefined record/code block");
        assert_eq!(physical(&budget.borrow().events).last(), Some(&bytes));
        assert!(matches!(
            result,
            Err(ProjectionError::Stopped(filament_exact::Stop::Physical(
                PhysicalStop::Allocation { .. }
            )))
        ));
    }
}
