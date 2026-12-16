// SPDX-License-Identifier: AGPL-3.0-or-later
//! Original caller work admission inside opaque family projection hooks.
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};

use filament_exact::funding_replay::{
    assert_deny_each, assert_limit_sweep, assert_step_order, record_all_permit, Gate, StepClass,
};
use filament_exact::{ValueFundingError, ValueFundingRequest};
use filament_semantic_value::catalog::projection::{
    catalog_fields_with_funding, undefined_record_with_funding, FieldFormatter, ProjectedFields,
    ProjectionFailure,
};
use filament_semantic_value::catalog::{
    CatalogCode, CatalogCoded, UndefinedCoded, UndefinedReason, UndefinedRecord,
};
use ix_trace_rs::trace;

#[global_allocator]
static ALLOCATOR: fsv_failing_allocator::FailingAllocator = fsv_failing_allocator::FailingAllocator;

type Rows = BTreeMap<&'static str, String>;

/// A family that owns a variable borrowed-style map and admits its iterator
/// acquisition and every advance before performing them.
#[derive(Debug)]
struct MapFamily {
    rows: Rows,
    legacy: AtomicUsize,
}
impl MapFamily {
    fn new(rows: &[(&'static str, &str)]) -> Self {
        Self {
            rows: rows.iter().map(|(k, v)| (*k, (*v).to_string())).collect(),
            legacy: AtomicUsize::new(0),
        }
    }
}
impl CatalogCoded for MapFamily {
    fn catalog_code(&self) -> CatalogCode {
        CatalogCode::new("invalid_runtime_input", "wrong-value-kind")
    }
    fn catalog_fields(&self) -> Option<Rows> {
        self.legacy.fetch_add(1, Ordering::Relaxed);
        Some(self.rows.clone())
    }
    fn project_catalog_fields(
        &self,
        out: &mut FieldFormatter<'_>,
    ) -> Result<Option<()>, ProjectionFailure> {
        out.work(1)?;
        let mut rows = self.rows.iter();
        loop {
            out.work(1)?;
            let Some((name, value)) = rows.next() else {
                break;
            };
            out.text(name, value)?;
        }
        Ok(Some(()))
    }
}

/// A family that renders a retained path one step at a time inside one field.
#[derive(Debug)]
struct PathFamily {
    path: Vec<&'static str>,
    legacy: AtomicUsize,
}
impl UndefinedCoded for PathFamily {
    fn undefined_record(&self) -> UndefinedRecord {
        self.legacy.fetch_add(1, Ordering::Relaxed);
        UndefinedRecord {
            reason: UndefinedReason::OnlyNotOne,
            fields: BTreeMap::from([("path", self.path.join("/"))]),
        }
    }
    fn project_undefined_record(
        &self,
        out: &mut FieldFormatter<'_>,
    ) -> Result<UndefinedReason, ProjectionFailure> {
        out.field("path", &mut |text| {
            for (at, step) in self.path.iter().enumerate() {
                text.work(1)?;
                if at > 0 {
                    text.text("/")?;
                }
                text.text(step)?;
            }
            Ok(())
        })?;
        Ok(UndefinedReason::OnlyNotOne)
    }
}

fn inputs() -> [Vec<(&'static str, &'static str)>; 3] {
    [
        vec![],
        vec![("kind", "only")],
        vec![
            ("bound", "雪 snow"),
            ("kind", "only-not-one"),
            ("setting", ""),
        ],
    ]
}

type Projected = Result<
    Option<ProjectedFields>,
    filament_semantic_value::catalog::projection::ProjectionUnavailable,
>;

fn project(
    family: &MapFamily,
    gate: &mut Gate<'_, ValueFundingRequest>,
) -> Result<Projected, ValueFundingError<usize>> {
    catalog_fields_with_funding(family, &mut |request| gate(request))
}

fn fields(projected: &ProjectedFields) -> Rows {
    projected.iter().map(|(k, v)| (k, v.to_string())).collect()
}

fn work_units(events: &[ValueFundingRequest]) -> Vec<u64> {
    events
        .iter()
        .filter_map(|event| match event {
            ValueFundingRequest::Work { units } => Some(*units),
            _ => None,
        })
        .collect()
}

#[trace("FR-139-AC-1")]
#[test]
fn permitting_admission_matches_the_ordinary_getter_for_empty_one_and_many() {
    for rows in inputs() {
        let family = MapFamily::new(&rows);
        let recorded = record_all_permit(|gate| project(&family, gate));
        let projected = recorded
            .outcome
            .unwrap()
            .unwrap()
            .expect("Some, even when empty");
        assert_eq!(Some(fields(&projected)), family.catalog_fields());
        assert_eq!(
            projected.iter().map(|(k, _)| k).collect::<Vec<_>>(),
            family.rows.keys().copied().collect::<Vec<_>>()
        );
        assert_eq!(projected.is_empty(), rows.is_empty());
        assert_eq!(
            family.catalog_code(),
            CatalogCode::new("invalid_runtime_input", "wrong-value-kind")
        );
        // Iterator acquisition and one advance per row plus the end probe.
        let ones = work_units(&recorded.events)
            .iter()
            .filter(|u| **u == 1)
            .count();
        assert!(
            ones > 1 + rows.len(),
            "{} rows, {ones} unit steps",
            rows.len()
        );
    }
    let family = MapFamily::new(&[("a", "b")]);
    assert_eq!(family.legacy.load(Ordering::Relaxed), 0);
}

#[trace("FR-139-AC-1")]
#[test]
fn a_path_family_matches_its_ordinary_record_through_native_formatter_admission() {
    for path in [vec![], vec!["雪"], vec!["雪", "ab", "cde"]] {
        let family = PathFamily {
            path,
            legacy: AtomicUsize::new(0),
        };
        let recorded = record_all_permit(|gate| {
            undefined_record_with_funding(&family, &mut |request| gate(request))
                .map_err(|error: ValueFundingError<usize>| error)
        });
        let record = recorded.outcome.unwrap().unwrap();
        let ordinary = family.undefined_record();
        assert_eq!(record.reason, ordinary.reason);
        assert_eq!(fields(&record.fields), ordinary.fields);
        let steps = work_units(&recorded.events)
            .iter()
            .filter(|u| **u == 1)
            .count();
        // One dispatch, one field slot insertion, one admitted step per path
        // element and one unit-sized
        // separator copy between elements; every step is multi-byte, so a
        // missing `work(1)` changes this count.
        let k = family.path.len();
        assert_eq!(steps, 2 + k + k.saturating_sub(1));
    }
}

#[trace("FR-139-AC-2")]
#[test]
fn denying_each_admission_event_returns_the_original_error_and_stops() {
    for rows in inputs() {
        let family = MapFamily::new(&rows);
        let all = assert_deny_each(
            |gate| {
                let mut armed = false;
                let result = project(&family, &mut |request| {
                    let outcome = gate(request);
                    if outcome.is_err() && !armed {
                        armed = true;
                        fsv_failing_allocator::arm(0);
                    }
                    outcome
                });
                assert_eq!(
                    fsv_failing_allocator::disarm(),
                    None,
                    "no native allocation after the denial"
                );
                result
            },
            ValueFundingError::Policy,
        );
        assert!(all.events.len() > 2 + rows.len());
        assert_eq!(family.legacy.load(Ordering::Relaxed), 0);
    }
}

#[trace("FR-139-AC-2")]
#[test]
fn a_denied_path_step_returns_the_original_error() {
    let family = PathFamily {
        path: vec!["a", "b", "c"],
        legacy: AtomicUsize::new(0),
    };
    assert_deny_each(
        |gate| undefined_record_with_funding(&family, &mut |request| gate(request)),
        ValueFundingError::Policy,
    );
    assert_eq!(family.legacy.load(Ordering::Relaxed), 0);
}

#[derive(Debug, Eq, PartialEq)]
struct Cancelled(&'static str);

#[trace("FR-139-AC-3")]
#[test]
fn work_limits_and_cancellation_charge_only_the_completed_prefix() {
    let family = MapFamily::new(&[("a", "1"), ("b", "2"), ("c", "3"), ("d", "4")]);
    let recorded = record_all_permit(|gate| project(&family, gate));
    let expected = recorded.outcome.unwrap().unwrap().unwrap();
    let total: u64 = work_units(&recorded.events).iter().sum();
    // The first caller step costs one unit, not the four unread rows.
    let steps = work_units(&recorded.events);
    assert_eq!(&steps[..3], &[1, 1, 1]);

    let spent = std::cell::Cell::new(0_u64);
    let run = |limit: u64| {
        spent.set(0);
        let result = catalog_fields_with_funding(&family, &mut |request| {
            if let ValueFundingRequest::Work { units } = request {
                if spent.get() + units > limit {
                    return Err(Cancelled("work"));
                }
                spent.set(spent.get() + units);
            }
            Ok(())
        });
        match result {
            Ok(Ok(Some(fields))) => Ok(fields),
            Err(ValueFundingError::Policy(error)) => {
                assert!(spent.get() <= limit, "usage stays within the grant");
                Err(error)
            }
            other => panic!("{other:?}"),
        }
    };
    assert_limit_sweep(total, run, |error| *error == Cancelled("work"), &expected);

    // Cancel at each caller step in turn: usage is the completed prefix.
    let step_count = steps.len();
    for cancel_at in 0..step_count {
        let seen = std::cell::Cell::new(0_usize);
        let mut used = 0_u64;
        let result = catalog_fields_with_funding(&family, &mut |request| {
            if let ValueFundingRequest::Work { units } = request {
                if seen.get() == cancel_at {
                    return Err(Cancelled("cancel"));
                }
                seen.set(seen.get() + 1);
                used += units;
            }
            Ok(())
        });
        assert!(matches!(
            result,
            Err(ValueFundingError::Policy(Cancelled("cancel")))
        ));
        assert_eq!(used, steps[..cancel_at].iter().sum::<u64>());
    }
}

#[trace("FR-139-AC-4")]
#[test]
fn growth_refusal_keeps_allocation_distinct_and_a_latched_error_blocks_later_actions() {
    let family = MapFamily::new(&[("a", "雪雪雪雪"), ("b", "native text")]);
    let recorded = record_all_permit(|gate| project(&family, gate));
    let blocks: Vec<usize> = recorded
        .events
        .iter()
        .filter_map(|event| match event {
            ValueFundingRequest::Reserve { bytes } => Some(*bytes),
            _ => None,
        })
        .collect();
    assert!(!blocks.is_empty());
    for (denied, expected) in blocks.iter().enumerate() {
        fsv_failing_allocator::arm(denied);
        let mut count = 0;
        let result = catalog_fields_with_funding(&family, &mut |request| {
            count += 1;
            let _ = request;
            Ok::<(), usize>(())
        });
        let actual = fsv_failing_allocator::disarm().expect("real native block reached");
        assert_eq!(actual, *expected);
        assert!(
            matches!(result, Err(ValueFundingError::Allocation { requested }) if requested == *expected),
            "{result:?}"
        );
    }

    // A family that ignores a stop keeps getting the first stop and no action.
    #[derive(Debug)]
    struct Ignores;
    impl CatalogCoded for Ignores {
        fn catalog_code(&self) -> CatalogCode {
            CatalogCode::new("invalid_runtime_input", "wrong-value-kind")
        }
        fn catalog_fields(&self) -> Option<Rows> {
            unreachable!("legacy getter")
        }
        fn project_catalog_fields(
            &self,
            out: &mut FieldFormatter<'_>,
        ) -> Result<Option<()>, ProjectionFailure> {
            let first = out.work(1);
            assert!(first.is_err());
            assert_eq!(out.work(1), first);
            assert_eq!(out.text("a", "later"), first);
            assert_eq!(out.field("b", &mut |text| text.work(1)), first);
            Ok(Some(()))
        }
    }
    let mut events = 0;
    let result = catalog_fields_with_funding(&Ignores, &mut |request| {
        events += 1;
        if matches!(request, ValueFundingRequest::Work { .. }) && events == 2 {
            Err(Cancelled("latched"))
        } else {
            Ok(())
        }
    });
    assert!(matches!(
        result,
        Err(ValueFundingError::Policy(Cancelled("latched")))
    ));
    assert_eq!(events, 2, "no event after the first stop");
}

/// Run the family with every event permitted, counting the real native
/// allocations performed between consecutive events. The trace holds the
/// observed class of each event and one `Allocate` for every group of real
/// allocations that follows an event.
fn observed_trace(family: &MapFamily) -> (Vec<StepClass>, Vec<ValueFundingRequest>) {
    let mut trace = Vec::new();
    let mut events: Vec<ValueFundingRequest> = Vec::new();
    fsv_failing_allocator::begin_counting();
    let result = project(family, &mut |request| {
        let allocated = fsv_failing_allocator::end_counting();
        if allocated > 0 {
            trace.push(StepClass::Allocate);
        }
        trace.push(match request {
            ValueFundingRequest::Work { .. } => StepClass::Work,
            ValueFundingRequest::InitializePayload { .. }
            | ValueFundingRequest::InitializeInteger { .. } => StepClass::Retain,
            ValueFundingRequest::Reserve { .. } => StepClass::Capacity,
        });
        events.push(request);
        fsv_failing_allocator::begin_counting();
        Ok(())
    });
    if fsv_failing_allocator::end_counting() > 0 {
        trace.push(StepClass::Allocate);
    }
    result.unwrap().unwrap().unwrap();
    assert_eq!(
        trace
            .iter()
            .filter(|class| **class == StepClass::Capacity)
            .count(),
        events
            .iter()
            .filter(|event| matches!(event, ValueFundingRequest::Reserve { .. }))
            .count()
    );
    (trace, events)
}

#[trace("FR-139-AC-5")]
#[test]
fn observed_allocations_follow_retain_and_capacity_in_the_exact_step_order() {
    let family = MapFamily::new(&[("a", "雪雪雪雪"), ("b", "native text")]);
    let (trace, events) = observed_trace(&family);
    // Three caller Work{1} (dispatch, iterator, first advance), then the
    // first text append: copy Work, Retain, growth Work, Capacity.
    assert_eq!(
        events[3..7],
        [
            ValueFundingRequest::Work { units: 12 },
            ValueFundingRequest::InitializePayload {
                retention: filament_exact::ValueRetention::Kept,
                initialized_bytes: 12
            },
            ValueFundingRequest::Work { units: 0 },
            ValueFundingRequest::Reserve { bytes: 12 },
        ]
    );
    assert_eq!(events[..3], [ValueFundingRequest::Work { units: 1 }; 3]);
    assert!(trace.contains(&StepClass::Work));
    assert!(trace.contains(&StepClass::Retain));
    assert!(trace.contains(&StepClass::Capacity));
    assert!(trace.contains(&StepClass::Allocate));
    assert_step_order(&trace, |class| Some(*class));
    // Every real allocation follows a Capacity grant and is not first.
    assert_ne!(trace.first(), Some(&StepClass::Allocate));
}

#[trace("FR-139-AC-3")]
#[test]
fn initialized_and_reserved_byte_limits_deny_below_and_permit_at_the_measured_total() {
    let family = MapFamily::new(&[("a", "雪雪"), ("b", "native text"), ("c", "")]);
    let recorded = record_all_permit(|gate| project(&family, gate));
    let expected = recorded.outcome.unwrap().unwrap().unwrap();
    let initialized: u64 = recorded
        .events
        .iter()
        .map(|event| match event {
            ValueFundingRequest::InitializePayload { initialized_bytes, .. } => {
                *initialized_bytes as u64
            }
            _ => 0,
        })
        .sum();
    let reserved: u64 = recorded
        .events
        .iter()
        .map(|event| match event {
            ValueFundingRequest::Reserve { bytes } => *bytes as u64,
            _ => 0,
        })
        .sum();
    assert!(initialized > 0 && reserved > 0);
    for (total, pick) in [
        (
            initialized,
            (|event: &ValueFundingRequest| match event {
                ValueFundingRequest::InitializePayload { initialized_bytes, .. } => {
                    Some(*initialized_bytes as u64)
                }
                _ => None,
            }) as fn(&ValueFundingRequest) -> Option<u64>,
        ),
        (reserved, |event| match event {
            ValueFundingRequest::Reserve { bytes } => Some(*bytes as u64),
            _ => None,
        }),
    ] {
        let run = |limit: u64| {
            let mut spent = 0_u64;
            let result = catalog_fields_with_funding(&family, &mut |request| {
                if let Some(bytes) = pick(&request) {
                    if spent + bytes > limit {
                        return Err(Cancelled("bytes"));
                    }
                    spent += bytes;
                }
                Ok(())
            });
            match result {
                Ok(Ok(Some(fields))) => Ok(fields),
                Err(ValueFundingError::Policy(error)) => {
                    assert!(spent <= limit, "usage stays within the grant");
                    Err(error)
                }
                other => panic!("{other:?}"),
            }
        };
        assert_limit_sweep(total, run, |error| *error == Cancelled("bytes"), &expected);
    }
}
