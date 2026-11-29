// SPDX-License-Identifier: AGPL-3.0-or-later
//! FR-400 plain-value closure required by the checked-term provider.

mod common;

use filament_exact::{Integer, Origin, Rational, Role};
use filament_semantic_value::bound::{
    DomainKey, DomainKind, InvalidTimedInterval, InvertedInterval, TemporalInterval, TemporalUpper,
    TimedInterval,
};
use filament_semantic_value::identity_limits::{IdentityLimits, DEFAULT_IDENTITY_INPUT_BYTES};
use filament_semantic_value::memory::MemoryModelName;
use filament_semantic_value::protocol::{
    AccessOrdering, ChannelCapacity, ChannelDelivery, ChannelOverflow, LossSelector,
    ProtocolNodeKind,
};
use filament_semantic_value::provenance::OccurrenceKey;
use filament_semantic_value::selection::{
    DefinitionRef, InvalidDefinitionComponent, ProfileSelection,
};
use filament_semantic_value::temporal::{StateClauseKind, TemporalNodeId, TemporalOperator};
use ix_trace_rs::trace;

#[trace("FR-400-AC-2")]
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
    assert_eq!(local.to_string(), format!("{}/2/0", common::node(1)));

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

#[trace("FR-400-AC-2")]
#[test]
fn temporal_intervals_retain_validation_and_open_end_semantics() {
    let finite = TemporalInterval::new(2, TemporalUpper::Finite(4)).unwrap();
    assert_eq!(finite.lower(), 2);
    assert_eq!(finite.upper(), TemporalUpper::Finite(4));
    let open = TemporalInterval::new(2, TemporalUpper::Open).unwrap();
    assert_eq!(open.upper(), TemporalUpper::Open);
    assert_eq!(
        TemporalInterval::new(4, TemporalUpper::Finite(2)),
        Err(InvertedInterval { lower: 4, upper: 2 })
    );

    let zero = Rational::from_integer(Integer::zero());
    let one = Rational::from_integer(Integer::one());
    let timed = TimedInterval::new(zero.clone(), true, one.clone(), false).unwrap();
    assert_eq!(timed.lower(), &zero);
    assert!(timed.lower_closed());
    assert_eq!(timed.upper(), Some(&one));
    assert!(!timed.upper_closed());
    assert!(timed.is_bounded());
    assert!(!timed.is_whole());
    assert!(!timed.is_punctual());
    assert!(timed.contains(&zero));
    assert!(!timed.contains(&one));
    assert!(!timed.reaches(&one));
    let unbounded = TimedInterval::unbounded(one.clone(), false).unwrap();
    assert_eq!(unbounded.lower(), &one);
    assert!(!unbounded.lower_closed());
    assert_eq!(unbounded.upper(), None);
    assert!(!unbounded.upper_closed());
    assert!(!unbounded.is_bounded());
    assert!(!unbounded.contains(&one));
    assert!(unbounded.contains(&Rational::from_integer(Integer::from(2_u64))));
    assert!(unbounded.reaches(&one));
    assert!(TimedInterval::unbounded(zero.clone(), true)
        .unwrap()
        .is_whole());
    assert_eq!(
        TimedInterval::new(one.clone(), false, one.clone(), true),
        Err(InvalidTimedInterval::EmptyOpenEnd)
    );
    assert_eq!(
        TimedInterval::unbounded(Rational::from_integer(Integer::from(-1_i64)), true),
        Err(InvalidTimedInterval::NegativeLower)
    );
}

#[trace("FR-400-AC-2")]
#[test]
fn selection_values_keep_identity_validation_and_source_free_profile_data() {
    let definition = DefinitionRef::new("agent-ix", "temporal/v1").unwrap();
    assert_eq!(definition.authority(), "agent-ix");
    assert_eq!(definition.identity(), "temporal/v1");
    assert_eq!(
        DefinitionRef::new("", "temporal/v1"),
        Err(InvalidDefinitionComponent::Authority)
    );
    assert_eq!(
        DefinitionRef::new("agent-ix", ""),
        Err(InvalidDefinitionComponent::Identity)
    );
    assert_eq!(
        DefinitionRef::new("agent-ix", "x".repeat(513)),
        Err(InvalidDefinitionComponent::Identity)
    );
    assert_eq!(
        DefinitionRef::new("a".repeat(513), "temporal/v1"),
        Err(InvalidDefinitionComponent::Authority)
    );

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

#[trace("FR-400-AC-2")]
#[test]
fn identity_values_preserve_byte_limits_and_occurrence_identity() {
    assert_eq!(
        IdentityLimits::default().input_bytes,
        DEFAULT_IDENTITY_INPUT_BYTES
    );
    assert_eq!(IdentityLimits::default().with_input_bytes(7).input_bytes, 7);

    let node = common::node(9);
    let origin = Origin::new(Role::new("expression"), 2);
    let occurrence = OccurrenceKey::new(node.clone(), origin.clone());
    assert_eq!(occurrence.node(), &node);
    assert_eq!(occurrence.origin(), &origin);
    assert_eq!(occurrence, OccurrenceKey::new(node.clone(), origin));
    assert_eq!(occurrence.to_string(), format!("({}, expression, 2)", node));
    assert_eq!(
        OccurrenceKey::generated(node.clone()).origin(),
        &Origin::new(Role::new("generated"), 0)
    );
    assert_eq!(
        OccurrenceKey::declaration(node).origin(),
        &Origin::new(Role::new("declaration"), 0)
    );
}

#[trace("FR-400-AC-2")]
#[test]
fn memory_model_names_and_protocol_premises_keep_their_variants() {
    let memory = [
        (MemoryModelName::Sc, "sc", false),
        (MemoryModelName::Tso, "tso", true),
        (MemoryModelName::Ra, "ra", true),
    ];
    for (model, spelling, weak) in memory {
        assert_eq!(model.label(), spelling);
        assert_eq!(model.is_weak(), weak);
    }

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

#[trace("FR-400-AC-2")]
#[test]
fn temporal_and_state_names_remain_closed_and_index_stable() {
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
