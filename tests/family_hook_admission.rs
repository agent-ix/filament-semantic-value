// SPDX-License-Identifier: AGPL-3.0-or-later
//! Original caller allocation admission inside opaque family projection hooks.
use std::cell::Cell;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};

use filament_exact::{
    Bounds, Cancel, CancelCause, PhysicalStop, Stop, StorageBudget, StorageClass, ValueLimits,
};
use filament_semantic_value::catalog::projection::{
    catalog_fields, undefined_record, FieldFormatter, ProjectedFields, ProjectionError,
    ProjectionFailure, ProjectionUnavailable,
};
use filament_semantic_value::catalog::{
    CatalogCode, CatalogCoded, UndefinedCoded, UndefinedReason, UndefinedRecord,
};
use ix_trace_rs::trace;

#[global_allocator]
static ALLOCATOR: fsv_failing_allocator::FailingAllocator = fsv_failing_allocator::FailingAllocator;

type Rows = BTreeMap<&'static str, String>;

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

fn storage(bound: u64) -> StorageBudget {
    StorageBudget::new(StorageClass::Workspace, bound)
}

/// A family that owns a variable borrowed-style map.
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
        for (name, value) in &self.rows {
            out.text(name, value)?;
        }
        Ok(Some(()))
    }
}

/// A family that renders a retained path one step at a time inside one field.
#[derive(Debug)]
struct PathFamily {
    path: Vec<&'static str>,
}
impl UndefinedCoded for PathFamily {
    fn undefined_record(&self) -> UndefinedRecord {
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

type Projected = Result<Option<ProjectedFields>, ProjectionUnavailable>;

fn project<E>(
    family: &MapFamily,
    bounds: &Bounds,
    storage: &StorageBudget,
    grant: &mut impl FnMut(usize) -> Result<(), E>,
) -> Result<Projected, ProjectionError<E>> {
    catalog_fields(family, bounds, storage, grant)
}

fn fields(projected: &ProjectedFields) -> Rows {
    projected.iter().map(|(k, v)| (k, v.to_string())).collect()
}

/// Every byte grant the family's projection asks for, in order.
fn grants(family: &MapFamily) -> (ProjectedFields, Vec<usize>) {
    let mut asked = Vec::new();
    let projected = project(family, &bounds(), &storage(1 << 30), &mut |bytes| {
        asked.push(bytes);
        Ok::<(), ()>(())
    })
    .unwrap()
    .unwrap()
    .expect("Some, even when empty");
    (projected, asked)
}

#[trace("FR-139-AC-1")]
#[test]
fn permitting_admission_matches_the_ordinary_getter_for_empty_one_and_many() {
    for rows in inputs() {
        let family = MapFamily::new(&rows);
        let (projected, asked) = grants(&family);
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
        assert_eq!(asked.is_empty(), rows.is_empty());
        assert!(asked.iter().all(|bytes| *bytes > 0));
    }
    let family = MapFamily::new(&[("a", "b")]);
    assert_eq!(family.legacy.load(Ordering::Relaxed), 0);
}

#[trace("FR-139-AC-1")]
#[test]
fn a_path_family_matches_its_ordinary_record_through_native_formatter_admission() {
    for path in [vec![], vec!["雪"], vec!["雪", "ab", "cde"]] {
        let family = PathFamily { path };
        let record = undefined_record(&family, &bounds(), &storage(1 << 30), &mut |_| {
            Ok::<(), ()>(())
        })
        .unwrap()
        .unwrap();
        let ordinary = family.undefined_record();
        assert_eq!(record.reason, ordinary.reason);
        assert_eq!(fields(&record.fields), ordinary.fields);
    }
}

#[trace("FR-139-AC-2")]
#[test]
fn denying_each_grant_returns_the_original_error_and_stops() {
    for rows in inputs() {
        let family = MapFamily::new(&rows);
        let (_, asked) = grants(&family);
        for denied_at in 0..asked.len() {
            let mut seen = 0_usize;
            let result = project(&family, &bounds(), &storage(1 << 30), &mut |_| {
                let index = seen;
                seen += 1;
                if index == denied_at {
                    fsv_failing_allocator::arm(0);
                    Err(index)
                } else {
                    Ok(())
                }
            });
            assert_eq!(
                fsv_failing_allocator::disarm(),
                None,
                "no native allocation after the denial"
            );
            assert_eq!(result, Err(ProjectionError::Caller(denied_at)));
            assert_eq!(seen, denied_at + 1, "no grant after the first denial");
        }
        assert_eq!(family.legacy.load(Ordering::Relaxed), 0);
    }
}

#[trace("FR-139-AC-2")]
#[test]
fn a_denied_path_grant_returns_the_original_error() {
    let family = PathFamily {
        path: vec!["a", "b", "c"],
    };
    let mut total = 0_usize;
    undefined_record(&family, &bounds(), &storage(1 << 30), &mut |_| {
        total += 1;
        Ok::<(), usize>(())
    })
    .unwrap()
    .unwrap();
    assert!(total > 0);
    for denied_at in 0..total {
        let mut seen = 0_usize;
        let result = undefined_record(&family, &bounds(), &storage(1 << 30), &mut |_| {
            let index = seen;
            seen += 1;
            if index == denied_at {
                Err(index)
            } else {
                Ok(())
            }
        });
        assert_eq!(result.unwrap_err(), ProjectionError::Caller(denied_at));
    }
}

#[trace("FR-139-AC-3")]
#[test]
fn byte_limits_deny_below_and_permit_at_the_measured_total() {
    let family = MapFamily::new(&[("a", "雪雪"), ("b", "native text"), ("c", "")]);
    let (expected, asked) = grants(&family);
    let total: usize = asked.iter().sum();
    assert!(total > 0);
    for limit in 0..=total {
        let mut spent = 0_usize;
        let result = project(&family, &bounds(), &storage(1 << 30), &mut |bytes| {
            if spent + bytes > limit {
                return Err("bytes");
            }
            spent += bytes;
            Ok(())
        });
        assert!(spent <= limit, "usage stays within the grant");
        if limit == total {
            assert_eq!(
                fields(&result.unwrap().unwrap().unwrap()),
                fields(&expected)
            );
        } else {
            assert_eq!(result, Err(ProjectionError::Caller("bytes")));
        }
    }
}

#[trace("FR-139-AC-3")]
#[test]
fn a_cancel_tripped_inside_the_grant_reports_its_cause_and_stops() {
    let family = MapFamily::new(&[("a", "1"), ("b", "2"), ("c", "3")]);
    let (_, asked) = grants(&family);
    for cause in [CancelCause::Requested, CancelCause::Deadline] {
        for trip_at in 0..asked.len() {
            let bounds = bounds();
            let budget = storage(1 << 30);
            let seen = Cell::new(0_usize);
            let result = project(&family, &bounds, &budget, &mut |_| {
                if seen.get() == trip_at {
                    bounds.cancel().cancel(cause);
                }
                seen.set(seen.get() + 1);
                Ok::<(), ()>(())
            });
            assert_eq!(
                result,
                Err(ProjectionError::Stopped(Stop::Cancelled { cause }))
            );
            assert_eq!(seen.get(), trip_at + 1, "no grant after the cancellation");
            assert_eq!(budget.live(), 0);
        }
    }
    let bounds = bounds();
    bounds.cancel().cancel(CancelCause::Requested);
    let mut grants_seen = 0;
    let result = project(&family, &bounds, &storage(1 << 30), &mut |_| {
        grants_seen += 1;
        Ok::<(), ()>(())
    });
    assert_eq!(
        result,
        Err(ProjectionError::Stopped(Stop::Cancelled {
            cause: CancelCause::Requested
        }))
    );
    assert_eq!(grants_seen, 0, "an entry cancellation grants nothing");
}

#[trace("FR-139-AC-4")]
#[test]
fn storage_exact_fit_passes_and_one_byte_under_reports_the_workspace_limit() {
    let family = MapFamily::new(&[("a", "雪雪雪雪"), ("b", "native text")]);
    let mut exact = None;
    for bound in 0..4096_u64 {
        let budget = storage(bound);
        let result = project(&family, &bounds(), &budget, &mut |_| Ok::<(), ()>(()));
        assert_eq!(budget.live(), 0, "every lease is released");
        match result {
            Ok(projected) => {
                assert!(projected.unwrap().is_some());
                exact = Some(bound);
                break;
            }
            Err(ProjectionError::Stopped(Stop::Physical(PhysicalStop::WorkspaceLimit {
                bound: reported,
                ..
            }))) => assert_eq!(reported, bound),
            other => panic!("{other:?}"),
        }
    }
    assert!(exact.expect("a finite storage bound admits the family") > 0);
}

#[trace("FR-139-AC-4")]
#[test]
fn allocator_denial_reports_the_actual_block_in_bytes() {
    let family = MapFamily::new(&[("a", "雪雪雪雪"), ("b", "native text")]);
    let (_, asked) = grants(&family);
    assert!(!asked.is_empty());
    for (denied, expected) in asked.iter().enumerate() {
        let mut count = 0;
        let result = project(&family, &bounds(), &storage(1 << 30), &mut |_| {
            if count == denied {
                fsv_failing_allocator::arm(0);
            }
            count += 1;
            Ok::<(), usize>(())
        });
        let actual = fsv_failing_allocator::disarm().expect("real native block reached");
        assert_eq!(actual, *expected);
        assert_eq!(
            result,
            Err(ProjectionError::Stopped(Stop::Physical(
                PhysicalStop::Allocation {
                    requested_bytes: *expected
                }
            )))
        );
    }
}

#[trace("FR-139-AC-4")]
#[test]
fn a_latched_error_blocks_later_actions() {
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
            let first = out.text("a", "first");
            assert!(first.is_err());
            assert_eq!(out.text("b", "later"), first);
            assert_eq!(out.field("c", &mut |text| text.text("again")), first);
            Ok(Some(()))
        }
    }
    let mut events = 0;
    let result = catalog_fields(&Ignores, &bounds(), &storage(1 << 30), &mut |_| {
        events += 1;
        Err("latched")
    });
    assert_eq!(result, Err(ProjectionError::Caller("latched")));
    assert_eq!(events, 1, "no event after the first stop");
}
