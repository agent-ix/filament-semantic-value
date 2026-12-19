// SPDX-License-Identifier: AGPL-3.0-or-later
//! FR-400 plain-value closure required by the checked-term provider.

mod common;

use filament_exact::{
    Bounds, Cancel, Integer, Origin, Rational, Role, StorageBudget, StorageClass, ValueLimits,
};
use filament_semantic_value::bound::{
    DomainKey, DomainKind, InvalidTimedInterval, InvertedInterval, TemporalInterval, TemporalUpper,
    TimedInterval, TimedIntervalError,
};
use filament_semantic_value::identity_limits::{IdentityLimits, DEFAULT_IDENTITY_INPUT_BYTES};
use filament_semantic_value::memory::MemoryModelName;
use filament_semantic_value::protocol::{
    AccessOrdering, ChannelCapacity, ChannelDelivery, ChannelOverflow, LossSelector,
    ProtocolNodeKind,
};
use filament_semantic_value::provenance::OccurrenceKey;
use filament_semantic_value::selection::ProfileSelection;
use filament_semantic_value::temporal::{StateClauseKind, TemporalNodeId, TemporalOperator};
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
    StorageBudget::new(StorageClass::Workspace, 1 << 20)
}

fn whole(value: i64) -> Rational {
    Rational::from_parts(
        &Integer::from(value),
        &Integer::from(1_i64),
        &bounds(),
        &storage(),
    )
    .unwrap()
}

#[trace("TC-436", "FR-097-AC-1", "FR-097-AC-9")]
#[test]
fn domain_values_keep_structural_keys_and_exact_wire_spelling() {
    let node = common::node(1);
    let local = DomainKey::Node {
        node: node.clone(),
        path: vec![2, 0],
    };
    let same_local = DomainKey::Node {
        node: node.clone(),
        path: vec![2, 0],
    };
    let population = DomainKey::Population {
        member_type: node,
        ordinal: 3,
    };
    assert_eq!(local, same_local);
    assert_ne!(local, population);
    assert!(local < population);
    let later_path = DomainKey::Node {
        node: common::node(1),
        path: vec![2, 1],
    };
    assert!(local < later_path);
    let (bounds, storage) = (bounds(), storage());
    assert_eq!(
        local.render(&bounds, &storage).unwrap(),
        format!(
            "{}/2/0",
            common::node(1)
                .to_identity_text(&bounds, &storage)
                .unwrap()
                .as_str()
        )
    );

    let kinds = [
        (DomainKind::Collection, "collection"),
        (DomainKind::Population, "population"),
        (DomainKind::Integer, "integer"),
        (DomainKind::Recursive, "recursive"),
        (DomainKind::Loop, "loop"),
        (DomainKind::InfiniteTrace, "infinite-trace"),
        (DomainKind::Quantity, "quantity"),
    ];
    for (kind, spelling) in kinds {
        assert_eq!(kind.to_wire(), spelling);
        assert_eq!(DomainKind::from_wire(spelling), Some(kind));
    }
    assert_eq!(DomainKind::from_wire(" Infinite-trace"), None);
}

#[trace("TC-836", "FR-326-AC-2")]
#[test]
fn step_interval_values_retain_order_and_open_end_semantics() {
    let finite = TemporalInterval::new(2, TemporalUpper::Finite(4)).unwrap();
    assert_eq!(finite.lower(), 2);
    assert_eq!(finite.upper(), TemporalUpper::Finite(4));
    let open = TemporalInterval::new(2, TemporalUpper::Open).unwrap();
    assert_eq!(open.upper(), TemporalUpper::Open);
    assert_eq!(
        TemporalInterval::new(4, TemporalUpper::Finite(2)),
        Err(InvertedInterval { lower: 4, upper: 2 })
    );
}

#[trace("TC-689", "FR-234-AC-2")]
#[test]
fn bounded_timed_intervals_validate_bounds_and_endpoint_semantics() {
    let zero = whole(0);
    let one = whole(1);
    let (bounds, storage) = (bounds(), storage());
    let timed = TimedInterval::new(whole(0), true, whole(1), false, &bounds, &storage).unwrap();
    assert_eq!(timed.lower(), &zero);
    assert!(timed.lower_closed());
    assert_eq!(timed.upper(), Some(&one));
    assert!(!timed.upper_closed());
    assert!(timed.is_bounded());
    assert!(!timed.is_whole());
    assert!(!timed.is_punctual());
    assert!(timed.contains(&zero, &bounds, &storage).unwrap());
    assert!(!timed.contains(&one, &bounds, &storage).unwrap());
    assert!(!timed.reaches(&one, &bounds, &storage).unwrap());
    assert_eq!(
        TimedInterval::new(whole(1), false, whole(1), true, &bounds, &storage),
        Err(TimedIntervalError::Invalid(
            InvalidTimedInterval::EmptyOpenEnd
        ))
    );
    assert_eq!(
        TimedInterval::new(whole(1), true, whole(0), true, &bounds, &storage),
        Err(TimedIntervalError::Invalid(InvalidTimedInterval::Inverted))
    );
}

#[trace("TC-2623", "FR-943-AC-1")]
#[test]
fn timed_intervals_keep_the_open_upper_end() {
    let _zero = whole(0);
    let one = whole(1);
    let (bounds, storage) = (bounds(), storage());
    assert_eq!(
        TimedInterval::unbounded(whole(-1), true, &bounds),
        Err(TimedIntervalError::Invalid(
            InvalidTimedInterval::NegativeLower
        ))
    );
    let unbounded = TimedInterval::unbounded(whole(1), false, &bounds).unwrap();
    assert_eq!(unbounded.lower(), &one);
    assert!(!unbounded.lower_closed());
    assert_eq!(unbounded.upper(), None);
    assert!(!unbounded.upper_closed());
    assert!(!unbounded.is_bounded());
    assert!(!unbounded.contains(&one, &bounds, &storage).unwrap());
    assert!(unbounded.contains(&whole(2), &bounds, &storage).unwrap());
    assert!(unbounded.reaches(&one, &bounds, &storage).unwrap());
    assert!(TimedInterval::unbounded(whole(0), true, &bounds)
        .unwrap()
        .is_whole());
}

#[trace("TC-392", "FR-091-AC-1")]
#[test]
fn profile_selection_values_preserve_alias_and_identity() {
    let profile = ProfileSelection {
        alias: "T".to_owned(),
        identity: "temporal/v1".to_owned(),
    };
    assert_eq!(profile.alias, "T");
    assert_eq!(profile.identity, "temporal/v1");
    assert_eq!(
        profile,
        ProfileSelection {
            alias: "T".to_owned(),
            identity: "temporal/v1".to_owned(),
        }
    );
    assert_ne!(
        profile,
        ProfileSelection {
            alias: "U".to_owned(),
            identity: "temporal/v1".to_owned(),
        }
    );
}

#[trace("TC-721", "FR-255-AC-6")]
#[test]
fn identity_limits_keep_the_published_default_and_caller_bound() {
    assert_eq!(
        IdentityLimits::default().input_bytes,
        DEFAULT_IDENTITY_INPUT_BYTES
    );
    assert_eq!(IdentityLimits::default().with_input_bytes(7).input_bytes, 7);
}

#[trace("TC-420", "FR-095-AC-1")]
#[test]
fn occurrence_keys_distinguish_node_role_and_ordinal() {
    let node = common::node(9);
    let (bounds, storage) = (bounds(), storage());
    let role = |name: &str| Role::construct(name.to_owned(), &bounds, &storage).unwrap();
    let origin_of = |name: &str, ordinal: u64| {
        Origin::construct(role(name), ordinal, &bounds, &storage).unwrap()
    };
    let origin = origin_of("expression", 2);
    let occurrence = OccurrenceKey::new(node.clone(), origin.clone());
    assert_eq!(occurrence.node(), &node);
    assert_eq!(occurrence.origin(), &origin);
    assert_eq!(occurrence, OccurrenceKey::new(node.clone(), origin));
    assert_eq!(
        occurrence.render(&bounds, &storage).unwrap(),
        format!(
            "({}, expression, 2)",
            node.to_identity_text(&bounds, &storage).unwrap().as_str()
        )
    );
    assert_ne!(
        occurrence,
        OccurrenceKey::new(common::node(10), origin_of("expression", 2))
    );
    assert_ne!(
        occurrence,
        OccurrenceKey::new(node.clone(), origin_of("reference", 2))
    );
    assert_ne!(
        occurrence,
        OccurrenceKey::new(node.clone(), origin_of("expression", 3))
    );
    assert_eq!(
        OccurrenceKey::generated(node.clone(), &bounds, &storage)
            .unwrap()
            .origin(),
        &origin_of("generated", 0)
    );
    assert_eq!(
        OccurrenceKey::declaration(node, &bounds, &storage)
            .unwrap()
            .origin(),
        &origin_of("declaration", 0)
    );
}

#[trace("TC-664", "FR-219-AC-1")]
#[test]
fn memory_model_names_keep_their_labels_and_weakness() {
    let memory = [
        (MemoryModelName::Sc, "sc", false),
        (MemoryModelName::Tso, "tso", true),
        (MemoryModelName::Ra, "ra", true),
    ];
    for (model, spelling, weak) in memory {
        assert_eq!(model.label(), spelling);
        assert_eq!(model.is_weak(), weak);
    }
}

#[trace("TC-665", "FR-220-AC-1")]
#[test]
fn access_orderings_keep_their_source_labels() {
    let orderings = [
        (AccessOrdering::Relaxed, "relaxed"),
        (AccessOrdering::Acquire, "acquire"),
        (AccessOrdering::Release, "release"),
        (AccessOrdering::AcqRel, "acq_rel"),
        (AccessOrdering::SeqCst, "seq_cst"),
    ];
    for (ordering, spelling) in orderings {
        assert_eq!(ordering.label(), spelling);
    }
}

#[trace("TC-887", "FR-308-AC-1")]
#[test]
fn channel_capacity_and_delivery_premises_keep_their_variants() {
    assert_ne!(ChannelCapacity::Literal(4), ChannelCapacity::Literal(5));
    assert_eq!(
        ChannelCapacity::Symbolic("Bound".to_owned()),
        ChannelCapacity::Symbolic("Bound".to_owned())
    );
    assert_ne!(
        ChannelCapacity::Symbolic("Bound".to_owned()),
        ChannelCapacity::Symbolic("Other".to_owned())
    );
    assert_eq!(
        ChannelDelivery::Between { lower: 2, upper: 5 },
        ChannelDelivery::Between { lower: 2, upper: 5 }
    );
    assert_ne!(
        ChannelDelivery::Between { lower: 2, upper: 5 },
        ChannelDelivery::Between { lower: 2, upper: 6 }
    );
    assert_ne!(ChannelDelivery::AtMostOnce, ChannelDelivery::AtLeastOnce);
    assert_ne!(
        ChannelDelivery::Unknown,
        ChannelDelivery::ExactlyOncePremise
    );
}

#[trace("TC-1065", "FR-308-AC-13")]
#[test]
fn channel_overflow_preserves_loss_selectors() {
    assert_ne!(ChannelOverflow::Reject, ChannelOverflow::Block);
    assert_eq!(
        ChannelOverflow::Loss(LossSelector::Tail),
        ChannelOverflow::Loss(LossSelector::Tail)
    );
    assert_ne!(
        ChannelOverflow::Loss(LossSelector::Head),
        ChannelOverflow::Loss(LossSelector::New)
    );
    assert_ne!(LossSelector::Head, LossSelector::New);
}

#[trace("TC-511", "FR-113-AC-1")]
#[test]
fn protocol_node_kinds_keep_their_labels() {
    let nodes = [
        (ProtocolNodeKind::Send, "send"),
        (ProtocolNodeKind::Receive, "receive"),
        (ProtocolNodeKind::Attempt, "attempt"),
        (ProtocolNodeKind::Effect, "effect"),
        (ProtocolNodeKind::Event, "event"),
        (ProtocolNodeKind::Commit, "commit"),
        (ProtocolNodeKind::Finish, "finish"),
        (ProtocolNodeKind::CompensateTemplate, "compensate"),
        (ProtocolNodeKind::Sequence, "sequence"),
        (ProtocolNodeKind::Choice, "choice"),
        (ProtocolNodeKind::Parallel, "parallel"),
        (ProtocolNodeKind::Repeat, "repeat"),
        (ProtocolNodeKind::Branch, "branch"),
        (ProtocolNodeKind::Case, "case"),
        (ProtocolNodeKind::Await, "await"),
        (ProtocolNodeKind::Check, "check"),
        (ProtocolNodeKind::Fence, "fence"),
    ];
    for (node, spelling) in nodes {
        assert_eq!(node.label(), spelling);
    }
}

#[trace("TC-456", "FR-102-AC-1", "FR-102-AC-2")]
#[test]
fn state_clause_kinds_remain_distinct() {
    let state_kinds = [
        StateClauseKind::Invariant,
        StateClauseKind::Constraint,
        StateClauseKind::Precondition,
        StateClauseKind::Postcondition,
    ];
    for (index, left) in state_kinds.iter().enumerate() {
        for right in &state_kinds[index + 1..] {
            assert_ne!(left, right);
        }
    }
}

#[trace("TC-835", "FR-325-AC-1", "FR-325-AC-2")]
#[test]
fn temporal_operators_remain_distinct_and_index_stable() {
    let operators = [
        TemporalOperator::Not,
        TemporalOperator::And,
        TemporalOperator::Or,
        TemporalOperator::Implies,
        TemporalOperator::Eventually,
        TemporalOperator::Always,
        TemporalOperator::Once,
        TemporalOperator::Historically,
        TemporalOperator::Until,
        TemporalOperator::Release,
        TemporalOperator::Since,
        TemporalOperator::Triggered,
    ];
    for (index, left) in operators.iter().enumerate() {
        for right in &operators[index + 1..] {
            assert_ne!(left, right);
        }
    }

    let node = TemporalNodeId::from_index(17);
    assert_eq!(node.index(), 17);
}
