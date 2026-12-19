// SPDX-License-Identifier: AGPL-3.0-or-later
//! Native provider contracts; consumer preparation and source loci remain external.
mod common;

use filament_exact::{
    Integer, ObjectId, ObjectReference, Rational, ValueFundingError, ValueFundingRequest,
};
use filament_semantic_value::catalog::projection::{
    catalog_fields_with_funding, incomplete_fields_with_funding,
    undefined_catalog_code_with_funding, undefined_record_with_funding, FieldFormatter,
    ProjectionFailure, ProjectionUnavailable,
};
use filament_semantic_value::catalog::{
    CatalogCode, CatalogCoded, UndefinedCoded, UndefinedReason, UndefinedRecord,
};
use filament_semantic_value::declaration::{ObjectTypeDeclaration, TypeEnvironment};
use filament_semantic_value::incomplete::{IncompleteCoded, UnavailableObservation};
use filament_semantic_value::quantity::{IdentifiedUnit, QuantityUnit, UnitScope, UnitTable};
use filament_semantic_value::relationship_extent::{
    ClosedPopulationManifest, ManifestState, NavigationRelationship, NavigationRelationshipTable,
    PopulationEntry, PopulationEnumerator, RelationshipEnd, RelationshipExtent,
    RelationshipExtentStore, RelationshipInstance, RelationshipPositions, StopReason,
    TypeEnvironmentOwner,
};
use filament_semantic_value::unit::{DimensionNode, NominalDeclaration, UnitGraph, UnitNode};
use ix_trace_rs::trace;
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};

#[global_allocator]
static ALLOCATOR: fsv_failing_allocator::FailingAllocator = fsv_failing_allocator::FailingAllocator;

#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
#[error("original {channel} stopped at {prefix}")]
struct Stop {
    channel: &'static str,
    prefix: usize,
}

struct Ledger {
    events: Vec<ValueFundingRequest>,
    work: u64,
    init: usize,
    max_work: u64,
    max_init: usize,
    deny: Option<usize>,
    sentinel: bool,
    stopped: Rc<Cell<bool>>,
}
impl Ledger {
    fn new() -> Self {
        Self {
            events: Vec::with_capacity(30_000),
            work: 13,
            init: 17,
            max_work: u64::MAX,
            max_init: usize::MAX,
            deny: None,
            sentinel: false,
            stopped: Rc::new(Cell::new(false)),
        }
    }
    fn event(&mut self, request: ValueFundingRequest) -> Result<(), Stop> {
        let at = self.events.len();
        self.events.push(request);
        let stop = if self.deny == Some(at) {
            Some(Stop {
                channel: "event",
                prefix: at,
            })
        } else {
            match request {
                ValueFundingRequest::Work { units } => {
                    if units > self.max_work - self.work {
                        Some(Stop {
                            channel: "work",
                            prefix: self.work as usize,
                        })
                    } else {
                        self.work += units;
                        None
                    }
                }
                ValueFundingRequest::InitializePayload { initialized_bytes, .. } => {
                    if initialized_bytes > self.max_init - self.init {
                        Some(Stop {
                            channel: "init",
                            prefix: self.init,
                        })
                    } else {
                        self.init += initialized_bytes;
                        None
                    }
                }
                ValueFundingRequest::InitializeInteger {
                    previous_limbs32,
                    initialized_limbs32,
                } => {
                    let bytes = ((previous_limbs32 + initialized_limbs32).div_ceil(2)
                        - previous_limbs32.div_ceil(2))
                        * 8;
                    if bytes > self.max_init - self.init {
                        Some(Stop {
                            channel: "init",
                            prefix: self.init,
                        })
                    } else {
                        self.init += bytes;
                        None
                    }
                }
                ValueFundingRequest::Reserve { .. } => None,
            }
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
fn byte_order(
    budget: &Rc<RefCell<Ledger>>,
    left: &&str,
    right: &&str,
) -> Result<std::cmp::Ordering, Stop> {
    match filament_exact::compare_bytes_with_funding(
        left.as_bytes(),
        right.as_bytes(),
        &mut |event| budget.borrow_mut().event(event),
    ) {
        Ok(order) => Ok(order),
        Err(ValueFundingError::Policy(error)) => Err(error),
        Err(_) => unreachable!("borrowed byte comparison requests no native allocation"),
    }
}
fn physical(events: &[ValueFundingRequest]) -> Vec<usize> {
    events
        .iter()
        .filter_map(|event| match event {
            ValueFundingRequest::Reserve { bytes } => Some(*bytes),
            _ => None,
        })
        .collect()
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
            ("actual", self.count.to_string()),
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
        count: Integer::one().shifted_left(129),
        legacy: AtomicUsize::new(0),
    });
    let expected = cause.catalog_fields().unwrap();
    let budget = ledger();
    fsv_failing_allocator::begin_counting();
    let result =
        catalog_fields_with_funding(&*cause, &mut |event| budget.borrow_mut().event(event))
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
    assert_eq!(allocated, physical(&budget.borrow().events).len());
    assert!(allocated > 2);
    assert!(budget
        .borrow()
        .events
        .iter()
        .any(|event| matches!(event, ValueFundingRequest::InitializeInteger { .. })));
    assert!(budget.borrow().events.len() < budget.borrow().events.capacity());

    let cause: Box<dyn UndefinedCoded> = Box::new(NativeUndefined {
        prefix_calls: AtomicUsize::new(0),
        population: "航路/e\u{301}".repeat(25),
        missing: false,
    });
    let expected = cause.undefined_record();
    let expected_code = cause.catalog_code();
    let record = undefined_record_with_funding(&*cause, &mut |_| Ok::<_, Stop>(()))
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
        undefined_catalog_code_with_funding(&*cause, &mut |_| Ok::<_, Stop>(()))
            .unwrap()
            .unwrap(),
        expected_code
    );
}

#[trace("FR-138-AC-3", "FR-138-AC-4", "FR-138-AC-7")]
#[test]
fn projection_budget_has_independent_exact_written_length_and_work_bounds() {
    // One native dispatch, two copied UTF8 bytes, and one insertion action.
    let work = 4;
    let initialized = 2 + std::mem::size_of::<(&'static str, String)>();
    for extra in [0, work - 1, work, work + 1] {
        let budget = ledger();
        budget.borrow_mut().max_work = 13 + extra;
        let result =
            catalog_fields_with_funding(&Single, &mut |event| budget.borrow_mut().event(event));
        if extra < work {
            assert!(matches!(
                result,
                Err(ValueFundingError::Policy(Stop {
                    channel: "work",
                    ..
                }))
            ));
        } else {
            assert_eq!(result.unwrap().unwrap().unwrap().get("field"), Some("π"));
            assert_eq!(budget.borrow().work, 13 + work);
        }
    }
    for extra in [0, initialized - 1, initialized, initialized + 1] {
        let budget = ledger();
        budget.borrow_mut().max_init = 17 + extra;
        let result =
            catalog_fields_with_funding(&Single, &mut |event| budget.borrow_mut().event(event));
        if extra < initialized {
            assert!(matches!(
                result,
                Err(ValueFundingError::Policy(Stop {
                    channel: "init",
                    ..
                }))
            ));
        } else {
            assert_eq!(result.unwrap().unwrap().unwrap().get("field"), Some("π"));
            assert_eq!(budget.borrow().init, 17 + initialized);
        }
    }

    use filament_exact::accounting_v2::{AdmissionResult, EventKind};
    use filament_exact::LimitKind;
    use filament_semantic_value::accounting::GrantStop;
    use filament_semantic_value::catalog::projection::{
        catalog_fields_with_cursor, ProjectionAdmission,
    };
    let describe = |_, ordinal| common::construction_event(ordinal);
    let projection = u64::try_from("π".len()).unwrap();
    let mut exact = common::account(0, 0, projection);
    let permit = &mut |_| Ok::<(), core::convert::Infallible>(());
    let fields = catalog_fields_with_cursor(&Single, &mut exact.cursor(), &describe, permit)
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(fields.get("field"), Some("π"));
    assert_eq!(
        exact
            .cursor()
            .snapshot()
            .consumed(LimitKind::ProjectionBytes),
        Some(projection)
    );
    assert_eq!(
        exact.cursor().snapshot().consumed(LimitKind::WorkUnits),
        Some(0)
    );
    let mut short = common::account(0, 0, projection - 1);
    let denied = catalog_fields_with_cursor(&Single, &mut short.cursor(), &describe, permit);
    assert!(
        matches!(denied, Err(ValueFundingError::Policy(ProjectionAdmission::Accounting(GrantStop::Commit {
        result: AdmissionResult::Denied(ref denial), ..
    }))) if denial.event.kind == EventKind::ProjectionRetention)
    );
    assert_eq!(
        short
            .cursor()
            .snapshot()
            .consumed(LimitKind::ProjectionBytes),
        Some(0)
    );
}

#[trace("FR-138-AC-7")]
#[test]
fn projection_field_grant_is_independent_of_formatter_fragments() {
    use filament_exact::accounting_v2::{AdmissionResult, EventKind};
    use filament_exact::LimitKind;
    use filament_semantic_value::accounting::GrantStop;
    use filament_semantic_value::catalog::projection::{
        catalog_fields_with_cursor, ProjectionAdmission,
    };

    #[derive(Debug)]
    struct Fragments(bool);
    impl CatalogCoded for Fragments {
        fn catalog_code(&self) -> CatalogCode {
            CatalogCode::new("invalid_runtime_input", "wrong-value-kind")
        }
        fn catalog_fields(&self) -> Option<BTreeMap<&'static str, String>> {
            Some(BTreeMap::from([("field", "abc".into())]))
        }
        fn project_catalog_fields(
            &self,
            out: &mut FieldFormatter<'_>,
        ) -> Result<Option<()>, ProjectionFailure> {
            if self.0 {
                out.field("field", &mut |formatter| {
                    formatter.text("a")?;
                    formatter.text("bc")
                })?;
            } else {
                out.text("field", "abc")?;
            }
            Ok(Some(()))
        }
    }

    let describe = |_, ordinal| common::construction_event(ordinal);
    let mut stops = Vec::new();
    for split in [false, true] {
        let mut exact = common::account(0, 0, 3);
        let fields = catalog_fields_with_cursor(
            &Fragments(split),
            &mut exact.cursor(),
            &describe,
            &mut |_| Ok::<(), core::convert::Infallible>(()),
        )
        .unwrap()
        .unwrap()
        .unwrap();
        assert_eq!(fields.get("field"), Some("abc"));
        assert_eq!(
            exact
                .cursor()
                .snapshot()
                .consumed(LimitKind::ProjectionBytes),
            Some(3)
        );
        assert_eq!(exact.cursor().pending().stream_ordinal, 1);
        let mut short = common::account(0, 0, 2);
        let Err(ValueFundingError::Policy(ProjectionAdmission::Accounting(stop))) =
            catalog_fields_with_cursor(
                &Fragments(split),
                &mut short.cursor(),
                &describe,
                &mut |_| Ok::<(), core::convert::Infallible>(()),
            )
        else {
            panic!("one-short projection must stop before retaining the field")
        };
        assert!(
            matches!(&stop, GrantStop::Commit { result: AdmissionResult::Denied(denial), .. }
            if denial.event.kind == EventKind::ProjectionRetention && denial.denied.next == 3)
        );
        assert_eq!(
            short
                .cursor()
                .snapshot()
                .consumed(LimitKind::ProjectionBytes),
            Some(0)
        );
        stops.push(stop);
    }
    assert_eq!(stops[0], stops[1]);
}

#[trace("FR-138-AC-3", "FR-138-AC-4")]
#[test]
fn every_projection_stop_precedes_later_actions_and_real_allocations() {
    let cause = FamilyCause {
        text: "original/雪".repeat(4),
        count: Integer::one().shifted_left(129),
        legacy: AtomicUsize::new(0),
    };
    let budget = ledger();
    let expected =
        catalog_fields_with_funding(&cause, &mut |event| budget.borrow_mut().event(event))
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
        let result =
            catalog_fields_with_funding(&cause, &mut |event| budget.borrow_mut().event(event));
        assert_eq!(
            fsv_failing_allocator::disarm(),
            None,
            "no native allocation after event {denied}"
        );
        assert_eq!(
            result,
            Err(ValueFundingError::Policy(Stop {
                channel: "event",
                prefix: denied
            }))
        );
        assert_eq!(budget.borrow().events, events[..=denied]);
    }
    let blocks = physical(&events);
    for denied in 0..blocks.len() {
        let budget = ledger();
        fsv_failing_allocator::arm(denied);
        let result =
            catalog_fields_with_funding(&cause, &mut |event| budget.borrow_mut().event(event));
        let actual = fsv_failing_allocator::disarm().expect("real native block reached");
        assert_eq!(actual, *physical(&budget.borrow().events).last().unwrap());
        assert!(
            matches!(result, Err(ValueFundingError::Allocation { requested }) if requested > 0)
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
        catalog_fields_with_funding(&BadFamily, &mut |event| budget.borrow_mut().event(event)),
        Err(ValueFundingError::Policy(Stop {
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
        catalog_fields_with_funding(&LegacyOnly, &mut |_| Ok::<_, Stop>(())),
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
        catalog_fields_with_funding(&Empty(false), &mut |_| Ok::<_, Stop>(())),
        Ok(Ok(None))
    );
    assert!(
        catalog_fields_with_funding(&Empty(true), &mut |_| Ok::<_, Stop>(()))
            .unwrap()
            .unwrap()
            .unwrap()
            .is_empty()
    );
    let cause: &dyn IncompleteCoded = &UnavailableObservation::new(37);
    fsv_failing_allocator::begin_counting();
    assert_eq!(
        incomplete_fields_with_funding(cause, &mut |_| Ok::<_, Stop>(())),
        Ok(Ok(None))
    );
    assert_eq!(cause.occurrence_index(), Some(37));
    assert_eq!(fsv_failing_allocator::end_counting(), 0);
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
        let fields =
            catalog_fields_with_funding(&cause, &mut |event| budget.borrow_mut().event(event))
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
                catalog_fields_with_funding(&cause, &mut |event| budget.borrow_mut().event(event)),
                Err(ValueFundingError::Policy(Stop {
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
    let one = Rational::from_integer(Integer::one());
    let zero = Rational::from_integer(Integer::zero());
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
                    one.clone(),
                    zero.clone(),
                    NominalDeclaration::default(),
                )
                .unwrap(),
            ),
            (
                derived,
                UnitNode::checked(
                    dimension,
                    Some(root),
                    Rational::from_integer(Integer::from(scale)),
                    zero,
                    NominalDeclaration::default(),
                )
                .unwrap(),
            ),
        ]),
    )
    .unwrap()
}
fn seed_rows(graph: &UnitGraph) -> Vec<IdentifiedUnit> {
    let declared = IdentifiedUnit::new(QuantityUnit::Declared(Box::new(
        graph.unit(common::node(3)).unwrap().clone(),
    )))
    .unwrap();
    let compound = IdentifiedUnit::new(QuantityUnit::Compound(
        graph
            .compound_unit(&[(common::node(2), Integer::from(2u64))])
            .unwrap(),
    ))
    .unwrap();
    vec![declared, compound.clone(), compound]
}

#[trace("FR-138-AC-1", "FR-138-AC-2")]
#[test]
fn genuinely_borrowed_seed_keeps_package_order_duplicates_and_owned_move_distinct() {
    let graph = graph();
    let package = UnitTable::declared(&graph);
    let rows = seed_rows(&graph);
    let unchanged = rows.clone();
    let mut ordinary = UnitScope::new(&package);
    for row in &rows {
        ordinary.form(row.clone());
    }
    let budget = ledger();
    fsv_failing_allocator::begin_counting();
    let funded = UnitScope::new(&package)
        .seed_with_funding(&rows, &mut |event| budget.borrow_mut().event(event))
        .unwrap();
    let blocks = fsv_failing_allocator::end_counting();
    assert_eq!(blocks, physical(&budget.borrow().events).len());
    for row in &rows {
        assert_eq!(funded.get(row.id()), ordinary.get(row.id()));
    }
    assert_eq!(funded.into_formed(), ordinary.into_formed());
    assert_eq!(rows, unchanged);
    let owned = rows[0].clone();
    let budget = ledger();
    UnitScope::new(&package)
        .form_with_funding(owned, &mut |event| budget.borrow_mut().event(event))
        .unwrap();
    let owned_blocks = physical(&budget.borrow().events).len();
    let budget = ledger();
    UnitScope::new(&package)
        .seed_with_funding(&rows[..1], &mut |event| budget.borrow_mut().event(event))
        .unwrap();
    assert!(
        physical(&budget.borrow().events).len() > owned_blocks,
        "the genuinely borrowed declared body is copied; an owned move does not pay it"
    );
    let alternate = graph_with_scale(3);
    let different = IdentifiedUnit::new(QuantityUnit::Declared(Box::new(
        alternate.unit(common::node(3)).unwrap().clone(),
    )))
    .unwrap();
    let package_value = package.get(different.id()).unwrap().clone();
    assert_ne!(&package_value, different.unit());
    let seeded = UnitScope::new(&package)
        .seed_with_funding([&different], &mut |_| Ok::<_, Stop>(()))
        .unwrap();
    assert_eq!(
        seeded.get(different.id()),
        Some(&package_value),
        "package wins even when the formed value differs"
    );
    assert_eq!(
        seeded.into_formed().get(different.id()),
        None,
        "package-held ids never enter the stage's formed table"
    );
}

#[trace("FR-138-AC-1", "FR-138-AC-2")]
#[test]
fn borrowed_seed_denials_preserve_original_prefix_and_never_return_partial_success() {
    let graph = graph();
    let package = UnitTable::declared(&graph);
    let rows = seed_rows(&graph);
    let budget = ledger();
    let result = UnitScope::new(&package)
        .seed_with_funding(&rows, &mut |event| budget.borrow_mut().event(event))
        .unwrap()
        .into_formed();
    let events = budget.borrow().events.clone();
    let blocks = physical(&events);
    for denied in 0..events.len() {
        let budget = ledger();
        {
            let mut b = budget.borrow_mut();
            b.deny = Some(denied);
            b.sentinel = true;
        }
        let outcome = UnitScope::new(&package)
            .seed_with_funding(&rows, &mut |event| budget.borrow_mut().event(event));
        assert_eq!(fsv_failing_allocator::disarm(), None);
        assert!(
            matches!(outcome,Err(ValueFundingError::Policy(Stop{channel:"event",prefix}))if prefix==denied)
        );
        assert_eq!(budget.borrow().events, events[..=denied]);
    }
    for denied in 0..blocks.len() {
        let budget = ledger();
        fsv_failing_allocator::arm(denied);
        let result = UnitScope::new(&package)
            .seed_with_funding(&rows, &mut |event| budget.borrow_mut().event(event));
        let bytes = fsv_failing_allocator::disarm().expect("real copied native block reached");
        assert_eq!(physical(&budget.borrow().events).last(), Some(&bytes));
        assert!(matches!(result, Err(ValueFundingError::Allocation { .. })));
    }
    for (work, init) in [
        (13, usize::MAX),
        (u64::MAX, 17),
        (budget.borrow().work - 1, usize::MAX),
        (budget.borrow().work, usize::MAX),
        (budget.borrow().work + 1, usize::MAX),
        (u64::MAX, budget.borrow().init - 1),
        (u64::MAX, budget.borrow().init),
        (u64::MAX, budget.borrow().init + 1),
    ] {
        let budget = ledger();
        {
            let mut b = budget.borrow_mut();
            b.max_work = work;
            b.max_init = init;
        }
        let outcome = UnitScope::new(&package)
            .seed_with_funding(&rows, &mut |event| budget.borrow_mut().event(event));
        if work
            < 13 + events
                .iter()
                .filter_map(|e| {
                    if let ValueFundingRequest::Work { units } = e {
                        Some(*units)
                    } else {
                        None
                    }
                })
                .sum::<u64>()
            || init
                < 17 + events
                    .iter()
                    .filter_map(|e| {
                        if let ValueFundingRequest::InitializePayload { initialized_bytes, .. } = e {
                            Some(*initialized_bytes)
                        } else if let ValueFundingRequest::InitializeInteger {
                            previous_limbs32,
                            initialized_limbs32,
                        } = e
                        {
                            Some(
                                ((previous_limbs32 + initialized_limbs32).div_ceil(2)
                                    - previous_limbs32.div_ceil(2))
                                    * 8,
                            )
                        } else {
                            None
                        }
                    })
                    .sum::<usize>()
        {
            assert!(outcome.is_err());
        } else {
            assert_eq!(outcome.unwrap().into_formed(), result);
        }
    }
}

fn types() -> TypeEnvironment {
    TypeEnvironment::new(
        [],
        [
            ObjectTypeDeclaration::new(common::effective(1), "Base", vec![]),
            ObjectTypeDeclaration::new(common::effective(2), "Child", vec![])
                .with_supertypes(vec![common::effective(1)]),
            ObjectTypeDeclaration::new(common::effective(3), "Other", vec![]),
        ],
    )
    .unwrap()
}
fn reference(kind: u64, object: &str) -> ObjectReference {
    ObjectReference::new(
        common::universe(9),
        common::effective(kind),
        ObjectId::new(object).unwrap(),
    )
}
fn end(kind: u64, ordered: bool) -> RelationshipEnd {
    RelationshipEnd {
        object_type: common::effective(kind),
        unique: true,
        ordered,
        multi_valued: true,
    }
}
fn declarations() -> Vec<NavigationRelationship<&'static str>> {
    vec![
        NavigationRelationship {
            key: "ordered",
            source: end(1, false),
            target: end(2, true),
        },
        NavigationRelationship {
            key: "empty",
            source: end(1, false),
            target: end(3, false),
        },
    ]
}
fn extents() -> Vec<RelationshipExtent<&'static str>> {
    vec![
        RelationshipExtent {
            relationship: "ordered",
            complete: true,
            instances: vec![
                RelationshipInstance {
                    source: reference(1, "source"),
                    target: reference(2, "a"),
                    positions: RelationshipPositions {
                        source: None,
                        target: Some(8),
                    },
                },
                RelationshipInstance {
                    source: reference(2, "source"),
                    target: reference(2, "c"),
                    positions: RelationshipPositions {
                        source: None,
                        target: Some(2),
                    },
                },
                RelationshipInstance {
                    source: reference(1, "source"),
                    target: reference(2, "b"),
                    positions: RelationshipPositions {
                        source: None,
                        target: Some(1),
                    },
                },
            ],
        },
        RelationshipExtent {
            relationship: "empty",
            complete: true,
            instances: vec![],
        },
    ]
}
fn population(
    name: &'static str,
    covered: &[u64],
    complete: bool,
) -> PopulationEntry<&'static str> {
    PopulationEntry::try_new(
        name,
        covered.iter().map(|id| common::effective(*id)),
        complete,
    )
    .unwrap()
}
struct Rows {
    values: std::vec::IntoIter<PopulationEntry<&'static str>>,
    pulls: Rc<Cell<usize>>,
    failure: bool,
    stopped: Option<Rc<Cell<bool>>>,
}
impl Rows {
    fn new(values: Vec<PopulationEntry<&'static str>>) -> Self {
        Self {
            values: values.into_iter(),
            pulls: Rc::new(Cell::new(0)),
            failure: false,
            stopped: None,
        }
    }
}
impl PopulationEnumerator<&'static str> for Rows {
    type Error = Stop;
    fn next_row(&mut self) -> Result<Option<PopulationEntry<&'static str>>, Stop> {
        assert!(
            !self.stopped.as_ref().is_some_and(|stopped| stopped.get()),
            "original iterator must not run after denial"
        );
        self.pulls.set(self.pulls.get() + 1);
        match self.values.next() {
            Some(row) => Ok(Some(row)),
            None if self.failure => Err(Stop {
                channel: "enumerator",
                prefix: self.pulls.get(),
            }),
            None => Ok(None),
        }
    }
}
fn populations() -> Vec<PopulationEntry<&'static str>> {
    vec![
        population("z", &[2], false),
        population("a", &[1], false),
        population("empty", &[3], true),
    ]
}

#[trace("FR-138-AC-5", "FR-138-AC-6")]
#[test]
fn native_relationships_preserve_order_empty_extents_and_refusal_precedence() {
    let types = types();
    let budget = ledger();
    let ordinary = NavigationRelationshipTable::new(&types, declarations()).unwrap();
    let table = NavigationRelationshipTable::new_with_funding(
        &types,
        declarations(),
        &mut |e| budget.borrow_mut().event(e),
        &mut |a, b| byte_order(&budget, a, b),
    )
    .unwrap()
    .unwrap();
    assert_eq!(table, ordinary);
    let ordinary = RelationshipExtentStore::new(&types, &table, extents()).unwrap();
    let extent_event_start = budget.borrow().events.len();
    let store = RelationshipExtentStore::new_with_funding(
        &types,
        &table,
        extents(),
        &mut |e| budget.borrow_mut().event(e),
        &mut |a, b| byte_order(&budget, a, b),
    )
    .unwrap()
    .unwrap();
    assert_eq!(store, ordinary);
    let extent_events = budget.borrow().events[extent_event_start..].to_vec();
    assert!(extent_events.iter().any(|event| matches!(
        event,
        ValueFundingRequest::InitializePayload {
            retention: filament_exact::ValueRetention::Kept,
            ..
        }
    )));
    assert!(
        extent_events
            .iter()
            .filter_map(|event| match event {
                ValueFundingRequest::InitializePayload { retention, .. } => Some(retention),
                _ => None,
            })
            .all(|retention| *retention == filament_exact::ValueRetention::Kept)
    );
    assert_eq!(
        store
            .targets(&"ordered", &reference(1, "source"))
            .cloned()
            .collect::<Vec<_>>(),
        vec![reference(2, "b"), reference(2, "a")]
    );
    assert_eq!(
        store
            .sources(&"ordered", &reference(2, "a"))
            .cloned()
            .collect::<Vec<_>>(),
        vec![reference(1, "source")]
    );
    assert!(store.complete(&"empty"));
    assert!(store
        .targets(&"empty", &reference(1, "source"))
        .next()
        .is_none());
    let mut cases = Vec::new();
    let mut duplicate = extents();
    let repeated = duplicate[0].instances[0].clone();
    duplicate[0].instances.push(repeated);
    cases.push(duplicate);
    let mut unknown = extents();
    unknown[0].relationship = "missing";
    cases.push(unknown);
    let mut mismatch = extents();
    mismatch[0].instances[0].target = reference(3, "wrong");
    cases.push(mismatch);
    let mut duplicate_position = extents();
    duplicate_position[0].instances[2].positions.target = Some(8);
    cases.push(duplicate_position);
    let mut duplicate_extent = extents();
    duplicate_extent.push(duplicate_extent[1].clone());
    cases.push(duplicate_extent);
    for input in cases {
        let expected = RelationshipExtentStore::new(&types, &table, input.clone());
        assert!(expected.is_err());
        assert_eq!(
            RelationshipExtentStore::new_with_funding(
                &types,
                &table,
                input,
                &mut |e| budget.borrow_mut().event(e),
                &mut |a, b| byte_order(&budget, a, b)
            )
            .unwrap(),
            expected
        );
    }
}

#[trace("FR-138-AC-5", "FR-138-AC-6")]
#[test]
fn manifests_keep_overlap_probe_partial_and_warm_catalog_semantics() {
    let types = types();
    let budget = ledger();
    let mut source = Rows::new(populations());
    let pulls = source.pulls.clone();
    let outcome = ClosedPopulationManifest::from_enumerator_with_funding(
        &types,
        &mut source,
        3,
        &mut |e| budget.borrow_mut().event(e),
        &mut |a, b| byte_order(&budget, a, b),
    )
    .unwrap()
    .unwrap();
    assert_eq!(pulls.get(), 4);
    assert_eq!(outcome.state(), ManifestState::Closed);
    let ordinary =
        ClosedPopulationManifest::from_enumerator(&types, &mut Rows::new(populations()), 3)
            .unwrap();
    assert_eq!(
        outcome.rows().collect::<Vec<_>>(),
        ordinary.rows().collect::<Vec<_>>()
    );
    let catalog = outcome
        .into_catalog_with_funding(&mut |e| budget.borrow_mut().event(e), &mut |a, b| {
            byte_order(&budget, a, b)
        })
        .unwrap()
        .unwrap()
        .unwrap();
    let ordinary = ordinary.into_catalog().unwrap().unwrap();
    assert_eq!(
        catalog
            .populations_covering(&common::effective(2))
            .copied()
            .collect::<Vec<_>>(),
        vec!["a", "z"]
    );
    let before = budget.borrow().init;
    let view = catalog
        .state_view_with_funding(
            ["z", "a", "empty"],
            &mut |e| budget.borrow_mut().event(e),
            &mut |a, b| byte_order(&budget, a, b),
        )
        .unwrap()
        .unwrap();
    let expected = ordinary.state_view(["z", "a", "empty"]).unwrap();
    // The original view's public completeness semantics are preserved.
    assert_eq!(format!("{view:?}"), format!("{expected:?}"));
    assert_eq!(
        pulls.get(),
        4,
        "warm state view does not repull the original enumerator"
    );
    assert!(
        budget.borrow().init > before,
        "new state cells still have actual initialization"
    );
    assert!(std::ptr::eq(catalog.types(), &types));
    for (limit, failure, expected_pulls) in [(0, false, 1), (2, false, 3), (3, true, 4)] {
        let mut rows = Rows::new(populations());
        rows.failure = failure;
        let result = ClosedPopulationManifest::from_enumerator_with_funding(
            &types,
            &mut rows,
            limit,
            &mut |e| budget.borrow_mut().event(e),
            &mut |a, b| byte_order(&budget, a, b),
        )
        .unwrap()
        .unwrap();
        assert_eq!(rows.pulls.get(), expected_pulls);
        assert_eq!(result.state(), ManifestState::Partial);
        match result.stop().unwrap() {
            StopReason::RowLimit { limit: actual } => assert_eq!(*actual, limit),
            StopReason::EnumeratorError(error) => assert_eq!(error.channel, "enumerator"),
        }
        assert!(result
            .into_catalog_with_funding(&mut |e| budget.borrow_mut().event(e), &mut |a, b| {
                byte_order(&budget, a, b)
            })
            .unwrap()
            .unwrap()
            .is_none());
    }
}

#[derive(Debug)]
struct Root {
    types: TypeEnvironment,
    dropped: Arc<AtomicUsize>,
}
impl TypeEnvironmentOwner for Root {
    fn type_environment(&self) -> &TypeEnvironment {
        &self.types
    }
}
impl Drop for Root {
    fn drop(&mut self) {
        self.dropped.fetch_add(1, Ordering::SeqCst);
    }
}
#[trace("FR-138-AC-5", "FR-138-AC-6")]
#[test]
fn static_catalog_retains_actual_broader_root_without_cloning_environment_or_pin() {
    let dropped = Arc::new(AtomicUsize::new(0));
    let root = Arc::new(Root {
        types: types(),
        dropped: dropped.clone(),
    });
    let address = &root.types as *const _;
    let weak = Arc::downgrade(&root);
    let owner: Arc<dyn TypeEnvironmentOwner> = root;
    let budget = ledger();
    let outcome = ClosedPopulationManifest::from_retained_enumerator_with_funding(
        owner,
        &mut Rows::new(populations()),
        3,
        &mut |e| budget.borrow_mut().event(e),
        &mut |a, b| byte_order(&budget, a, b),
    )
    .unwrap()
    .unwrap();
    assert_eq!(
        weak.strong_count(),
        1,
        "original root moves without acquiring another pin"
    );
    let catalog = outcome
        .into_catalog_with_funding(&mut |e| budget.borrow_mut().event(e), &mut |a, b| {
            byte_order(&budget, a, b)
        })
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(catalog.types() as *const _, address);
    assert_eq!(weak.strong_count(), 1);
    assert_eq!(dropped.load(Ordering::SeqCst), 0);
    let view = catalog
        .state_view_with_funding([], &mut |e| budget.borrow_mut().event(e), &mut |a, b| {
            byte_order(&budget, a, b)
        })
        .unwrap()
        .unwrap();
    drop(view);
    drop(catalog);
    assert_eq!(dropped.load(Ordering::SeqCst), 1);
    assert!(weak.upgrade().is_none());
}

#[trace("FR-138-AC-5", "FR-138-AC-6")]
#[test]
fn every_manifest_denial_keeps_original_prefix_and_stops_before_next_pull_or_allocation() {
    let types = types();
    let budget = ledger();
    let outcome = ClosedPopulationManifest::from_enumerator_with_funding(
        &types,
        &mut Rows::new(populations()),
        3,
        &mut |e| budget.borrow_mut().event(e),
        &mut |a, b| byte_order(&budget, a, b),
    )
    .unwrap()
    .unwrap();
    let expected = outcome.rows().cloned().collect::<Vec<_>>();
    let events = budget.borrow().events.clone();
    for denied in 0..events.len() {
        let mut rows = Rows::new(populations());
        let budget = ledger();
        {
            let mut b = budget.borrow_mut();
            b.deny = Some(denied);
            b.sentinel = true;
        }
        rows.stopped = Some(budget.borrow().stopped.clone());
        let result = ClosedPopulationManifest::from_enumerator_with_funding(
            &types,
            &mut rows,
            3,
            &mut |e| budget.borrow_mut().event(e),
            &mut |a, b| byte_order(&budget, a, b),
        );
        assert_eq!(
            fsv_failing_allocator::disarm(),
            None,
            "no allocation after original denial at {denied}"
        );
        assert!(
            matches!(result,Err(ValueFundingError::Policy(Stop{channel:"event",prefix}))if prefix==denied)
        );
        assert_eq!(budget.borrow().events, events[..=denied]);
        assert!(rows.pulls.get() <= 4);
        if denied == 0 {
            assert_eq!(
                rows.pulls.get(),
                0,
                "permission before first enumerator pull"
            );
        }
    }
    for denied in 0..physical(&events).len() {
        let mut rows = Rows::new(populations());
        let budget = ledger();
        fsv_failing_allocator::arm(denied);
        rows.stopped = Some(budget.borrow().stopped.clone());
        let result = ClosedPopulationManifest::from_enumerator_with_funding(
            &types,
            &mut rows,
            3,
            &mut |e| budget.borrow_mut().event(e),
            &mut |a, b| byte_order(&budget, a, b),
        );
        let actual = fsv_failing_allocator::disarm().expect("actual native block");
        assert_eq!(physical(&budget.borrow().events).last(), Some(&actual));
        assert!(matches!(
            result,
            Err(ValueFundingError::Allocation { .. })
                | Ok(Err(
                    filament_semantic_value::relationship_extent::ManifestFailure::Allocation(_)
                ))
        ));
    }
    assert_eq!(
        expected
            .iter()
            .map(PopulationEntry::population)
            .copied()
            .collect::<Vec<_>>(),
        vec!["a", "empty", "z"]
    );
}

fn native_stops<I, T, S>(
    mut prepare: impl FnMut() -> I,
    mut run: impl FnMut(I, &Rc<RefCell<Ledger>>) -> Result<Result<T, S>, ValueFundingError<Stop>>,
    allocation: impl Fn(&S) -> bool,
) where
    T: std::fmt::Debug,
    S: std::fmt::Debug,
{
    let budget = ledger();
    let input = prepare();
    fsv_failing_allocator::begin_counting();
    let expected = run(input, &budget)
        .expect("funding permits")
        .expect("valid native input");
    let blocks = fsv_failing_allocator::end_counting();
    drop(expected);
    let events = budget.borrow().events.clone();
    assert_eq!(
        blocks,
        physical(&events).len(),
        "all actual native allocations have distinct physical grants"
    );
    assert!(!events.is_empty());
    let total_work = budget.borrow().work;
    let total_init = budget.borrow().init;
    for denied in 0..events.len() {
        let input = prepare();
        let budget = ledger();
        {
            let mut b = budget.borrow_mut();
            b.deny = Some(denied);
            b.sentinel = true;
        }
        let result = run(input, &budget);
        assert_eq!(
            fsv_failing_allocator::disarm(),
            None,
            "no native block after original denial at {denied}"
        );
        assert!(
            matches!(result,Err(ValueFundingError::Policy(Stop{channel:"event",prefix}))if prefix==denied)
        );
        assert_eq!(budget.borrow().events, events[..=denied]);
    }
    for denied in 0..blocks {
        let input = prepare();
        let budget = ledger();
        fsv_failing_allocator::arm(denied);
        let result = run(input, &budget);
        let bytes = fsv_failing_allocator::disarm().expect("real allocator refusal reached");
        assert_eq!(physical(&budget.borrow().events).last(), Some(&bytes));
        match result {
            Err(ValueFundingError::Allocation { .. }) => {}
            Ok(Err(error)) => assert!(
                allocation(&error),
                "actual native storage channel: {error:?}"
            ),
            other => panic!("unexpected native allocation outcome: {other:?}"),
        }
    }
    for (work, init, success) in [
        (13, usize::MAX, false),
        (total_work - 1, usize::MAX, false),
        (total_work, usize::MAX, true),
        (total_work + 1, usize::MAX, true),
        (u64::MAX, 17, false),
        (u64::MAX, total_init - 1, false),
        (u64::MAX, total_init, true),
        (u64::MAX, total_init + 1, true),
    ] {
        let budget = ledger();
        {
            let mut b = budget.borrow_mut();
            b.max_work = work;
            b.max_init = init;
        }
        let result = run(prepare(), &budget);
        if success {
            assert!(
                matches!(result, Ok(Ok(_))),
                "exact native allowance: {result:?}"
            );
        } else {
            assert!(
                matches!(
                    result,
                    Err(ValueFundingError::Policy(Stop {
                        channel: "work" | "init",
                        ..
                    }))
                ),
                "original exhausted prefix: {result:?}"
            );
        }
    }
}

#[trace("FR-138-AC-5", "FR-138-AC-6")]
#[test]
fn native_table_and_extent_stops_cover_comparison_copy_sort_and_allocator_paths() {
    let types = types();
    native_stops(
        declarations,
        |input, budget| {
            NavigationRelationshipTable::new_with_funding(
                &types,
                input,
                &mut |e| budget.borrow_mut().event(e),
                &mut |a, b| byte_order(budget, a, b),
            )
        },
        |error| {
            matches!(
                error,
                filament_semantic_value::relationship_extent::TableRefusal::Allocation(_)
            )
        },
    );
    let table = NavigationRelationshipTable::new(&types, declarations()).unwrap();
    native_stops(
        extents,
        |input, budget| {
            RelationshipExtentStore::new_with_funding(
                &types,
                &table,
                input,
                &mut |e| budget.borrow_mut().event(e),
                &mut |a, b| byte_order(budget, a, b),
            )
        },
        |error| {
            matches!(
                error,
                filament_semantic_value::relationship_extent::ExtentRefusal::Allocation(_)
            )
        },
    );
    let mut rows = declarations();
    rows[1].key = rows[0].key;
    let error = Stop {
        channel: "key-comparison",
        prefix: 83,
    };
    assert_eq!(
        NavigationRelationshipTable::new_with_funding(
            &types,
            rows,
            &mut |_| Ok::<_, Stop>(()),
            &mut |_, _| Err(error.clone())
        ),
        Err(ValueFundingError::Policy(error))
    );
}

#[trace("FR-138-AC-5", "FR-138-AC-6")]
#[test]
fn catalog_conversion_and_warm_state_view_stop_at_every_real_native_action() {
    let types = types();
    native_stops(
        || {
            ClosedPopulationManifest::from_enumerator(&types, &mut Rows::new(populations()), 3)
                .unwrap()
        },
        |input, budget| {
            input.into_catalog_with_funding(&mut |e| budget.borrow_mut().event(e), &mut |a, b| {
                byte_order(budget, a, b)
            })
        },
        |error| {
            matches!(
                error,
                filament_semantic_value::relationship_extent::ManifestFailure::Allocation(_)
            )
        },
    );
    let catalog =
        ClosedPopulationManifest::from_enumerator(&types, &mut Rows::new(populations()), 3)
            .unwrap()
            .into_catalog()
            .unwrap()
            .unwrap();
    native_stops(
        || ["z", "empty", "a"],
        |input, budget| {
            catalog.state_view_with_funding(
                input,
                &mut |e| budget.borrow_mut().event(e),
                &mut |a, b| byte_order(budget, a, b),
            )
        },
        |error| {
            matches!(
                error,
                filament_semantic_value::relationship_extent::PopulationStateRefusal::Allocation(_)
            )
        },
    );
    for complete in [vec!["a", "a"], vec!["not-present"]] {
        let expected = catalog.state_view(complete.clone());
        let budget = ledger();
        let actual = catalog
            .state_view_with_funding(
                complete,
                &mut |e| budget.borrow_mut().event(e),
                &mut |a, b| byte_order(&budget, a, b),
            )
            .unwrap();
        assert_eq!(actual.unwrap_err(), expected.unwrap_err());
    }
    let budget = ledger();
    catalog
        .state_view_with_funding([], &mut |e| budget.borrow_mut().event(e), &mut |a, b| {
            byte_order(&budget, a, b)
        })
        .unwrap()
        .unwrap();
    assert!(
        budget.borrow().work > 13,
        "empty state still admits original iterator/lookup owner"
    );
    assert_eq!(budget.borrow().init, 17, "empty state copies no payload");
    assert!(physical(&budget.borrow().events).is_empty());
}

#[trace("FR-138-AC-5", "FR-138-AC-6")]
#[test]
fn row_copy_admits_actual_children_before_each_written_slot_and_reuses_capacity() {
    let types = types();
    let outcome =
        ClosedPopulationManifest::from_enumerator(&types, &mut Rows::new(populations()), 3)
            .unwrap();
    let budget = ledger();
    let copied = outcome
        .copy_rows_with_funding(&mut |e| budget.borrow_mut().event(e), &mut |key| Ok(*key))
        .unwrap();
    assert_eq!(copied, outcome.rows().cloned().collect::<Vec<_>>());
    let events = budget.borrow().events.clone();
    let blocks = physical(&events);
    for denied in 0..events.len() {
        let budget = ledger();
        {
            let mut b = budget.borrow_mut();
            b.deny = Some(denied);
            b.sentinel = true;
        }
        let result = outcome
            .copy_rows_with_funding(&mut |e| budget.borrow_mut().event(e), &mut |key| Ok(*key));
        assert_eq!(fsv_failing_allocator::disarm(), None);
        assert_eq!(
            result,
            Err(ValueFundingError::Policy(Stop {
                channel: "event",
                prefix: denied
            }))
        );
        assert_eq!(budget.borrow().events, events[..=denied]);
    }
    for denied in 0..blocks.len() {
        let budget = ledger();
        fsv_failing_allocator::arm(denied);
        let result = outcome
            .copy_rows_with_funding(&mut |e| budget.borrow_mut().event(e), &mut |key| Ok(*key));
        let bytes = fsv_failing_allocator::disarm().expect("actual row-copy native block");
        assert_eq!(physical(&budget.borrow().events).last(), Some(&bytes));
        assert!(matches!(result, Err(ValueFundingError::Allocation { .. })));
    }
    // Reserve outer capacity first; copy one complete child, then decline the
    // next population acquisition. No outer slot is initialized for that child.
    let one = ClosedPopulationManifest::from_enumerator(
        &types,
        &mut Rows::new(vec![population("a", &[1], false)]),
        1,
    )
    .unwrap();
    let one_budget = ledger();
    one.copy_rows_with_funding(&mut |e| one_budget.borrow_mut().event(e), &mut |key| {
        Ok(*key)
    })
    .unwrap();
    let budget = ledger();
    let copies = Cell::new(0);
    let error = Stop {
        channel: "population-copy",
        prefix: 1,
    };
    let result =
        outcome.copy_rows_with_funding(&mut |e| budget.borrow_mut().event(e), &mut |key| {
            let n = copies.get();
            copies.set(n + 1);
            if n == 1 {
                Err(error.clone())
            } else {
                Ok(*key)
            }
        });
    assert_eq!(result, Err(ValueFundingError::Policy(error)));
    assert_eq!(
        budget.borrow().init,
        one_budget.borrow().init,
        "only first real outer slot and its child initialization, no reserved unwritten slots"
    );
    assert_eq!(copies.get(), 2);
    assert_eq!(
        physical(&budget.borrow().events).first(),
        Some(&(3 * std::mem::size_of::<PopulationEntry<&str>>())),
        "actual outer capacity is independent of written length"
    );
    // Each row metadata slot is admitted separately even when its reservation
    // leaves spare capacity; identical owned child copies retain their own cost.
    let empty = ClosedPopulationManifest::from_enumerator(
        &types,
        &mut Rows::new(vec![
            population("a", &[1], false),
            population("b", &[1], false),
            population("c", &[1], false),
        ]),
        3,
    )
    .unwrap();
    let budget = ledger();
    empty
        .copy_rows_with_funding(&mut |e| budget.borrow_mut().event(e), &mut |key| Ok(*key))
        .unwrap();
    let slot = std::mem::size_of::<PopulationEntry<&str>>();
    assert_eq!(
        budget.borrow().init,
        17 + 3 * (one_budget.borrow().init - 17)
    );
    let matching = |events: &[ValueFundingRequest]| {
        events.iter().filter(|event| matches!(event, ValueFundingRequest::InitializePayload { initialized_bytes, .. } if *initialized_bytes == slot)).count()
    };
    assert_eq!(matching(&budget.borrow().events), 3 * matching(&one_budget.borrow().events), "each real row and child cell, including equal-size cells, repeats independently of outer capacity");
}

#[trace("FR-138-AC-5", "FR-138-AC-6")]
#[test]
fn population_row_owner_and_empty_catalog_preserve_native_validation_and_storage() {
    native_stops(
        || vec![common::effective(2), common::effective(1)],
        |input, budget| {
            PopulationEntry::try_new_with_funding("actual", input, false, &mut |e| {
                budget.borrow_mut().event(e)
            })
        },
        |error| {
            matches!(
                error,
                filament_semantic_value::relationship_extent::PopulationEntryFailure::Allocation(_)
            )
        },
    );
    for covered in [vec![], vec![common::effective(1), common::effective(1)]] {
        let expected = PopulationEntry::try_new("actual", covered.clone(), true);
        let budget = ledger();
        assert_eq!(
            PopulationEntry::try_new_with_funding("actual", covered, true, &mut |e| budget
                .borrow_mut()
                .event(e))
            .unwrap(),
            expected
        );
    }
    let types = types();
    let budget = ledger();
    let mut rows = Rows::new(vec![]);
    let outcome = ClosedPopulationManifest::from_enumerator_with_funding(
        &types,
        &mut rows,
        0,
        &mut |e| budget.borrow_mut().event(e),
        &mut |a, b| byte_order(&budget, a, b),
    )
    .unwrap()
    .unwrap();
    assert_eq!(outcome.state(), ManifestState::Closed);
    assert_eq!(rows.pulls.get(), 1);
    let catalog = outcome
        .into_catalog_with_funding(&mut |e| budget.borrow_mut().event(e), &mut |a, b| {
            byte_order(&budget, a, b)
        })
        .unwrap()
        .unwrap()
        .unwrap();
    let view = catalog
        .state_view_with_funding([], &mut |e| budget.borrow_mut().event(e), &mut |a, b| {
            byte_order(&budget, a, b)
        })
        .unwrap()
        .unwrap();
    assert!(!view.closed_coverage(&types, &common::effective(1)));
    assert!(budget.borrow().work > 13);
    assert_eq!(budget.borrow().init, 17);
    assert!(physical(&budget.borrow().events).is_empty());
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
    let fields = catalog_fields_with_funding(&Repeated, &mut |e| budget.borrow_mut().event(e))
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(fields.len(), 1);
    assert_eq!(fields.get("field"), Some("β"));
    assert_eq!(
        budget.borrow().init,
        17 + 4 + std::mem::size_of::<(&'static str, String)>(),
        "both actual text copies, one initialized map slot"
    );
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
    let expected =
        undefined_catalog_code_with_funding(&cause, &mut |e| budget.borrow_mut().event(e))
            .unwrap()
            .unwrap();
    assert_eq!(expected, "state-model/only-not-one");
    let events = budget.borrow().events.clone();
    let record_budget = ledger();
    undefined_record_with_funding(&cause, &mut |e| record_budget.borrow_mut().event(e))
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
        let result =
            undefined_catalog_code_with_funding(&cause, &mut |e| budget.borrow_mut().event(e));
        assert_eq!(fsv_failing_allocator::disarm(), None);
        assert_eq!(
            cause.prefix_calls.load(Ordering::Relaxed),
            usize::from(denied > prefix_dispatch),
            "native prefix accessor stops before a declined dispatch"
        );
        assert_eq!(
            result,
            Err(ValueFundingError::Policy(Stop {
                channel: "event",
                prefix: denied
            }))
        );
        assert_eq!(budget.borrow().events, events[..=denied]);
    }
    for denied in 0..physical(&events).len() {
        let budget = ledger();
        fsv_failing_allocator::arm(denied);
        let result =
            undefined_catalog_code_with_funding(&cause, &mut |e| budget.borrow_mut().event(e));
        let bytes = fsv_failing_allocator::disarm().expect("actual undefined record/code block");
        assert_eq!(physical(&budget.borrow().events).last(), Some(&bytes));
        assert!(matches!(result, Err(ValueFundingError::Allocation { .. })));
    }
}
