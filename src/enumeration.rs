// SPDX-License-Identifier: AGPL-3.0-or-later
//! QSpec FR-141 enumerations at run time: an admitted
//! declaration's structure ([`EnumDeclaration`]), an admitted member as an
//! [`EnumValue`], the checked `VariantId` -> [`EnumValue`] index
//! ([`EnumMemberIndex`]), and the QSpec FR-141 comparison schedule
//! ([`compare_enum`]). Node identity (preimages, digests, owner join and
//! stale-key refusal) stays with the caller.

use crate::declaration::{CheckedAccounting, CheckedValueError, OrderedIndex};
use crate::native_funding::{permitting, FundingFailure, NativeFunding};
use alloc::collections::BTreeSet;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt;
use triomphe::Arc;

use ix_trace_rs::implements;

use crate::semantic_node::{InvalidSemanticGraph, SemanticGraphCause};
use filament_exact::accounting_v2::{Cursor, EventDescriptor, EventKind, SizeIncrement};
use filament_exact::{
    is_identifier, ComparisonOperator, IllTyped, IllTypedCause, LimitKind, NodeKey, Outcome,
    VariantId,
};

/// Whether `members` is a schema member list: nonempty, distinct
/// identifiers. The one statement of the rule, shared by
/// [`EnumDeclaration::new`] and a caller's preimage readers.
pub fn is_member_list(members: &[String]) -> bool {
    let distinct: BTreeSet<_> = members.iter().collect();
    !members.is_empty()
        && distinct.len() == members.len()
        && members.iter().all(|case| is_identifier(case))
}

/// An admitted enum declaration node: its key, its ordering and its member
/// cases. This type checks the structural rules a declaration is compared
/// under. It does not mint or verify the key: this type takes the declaration key
/// the caller admitted as given (only the checking stage mints and
/// verifies node keys).
#[derive(Clone, Debug)]
pub struct EnumDeclaration {
    key: NodeKey,
    ordered: bool,
    members: Arc<Vec<String>>,
}

impl PartialEq for EnumDeclaration {
    #[implements("FR-137-AC-6")]
    fn eq(&self, other: &Self) -> bool {
        permitting(|funding| self.same_with_funding(other, funding))
    }
}
impl Eq for EnumDeclaration {}

impl EnumDeclaration {
    #[implements("FR-137-AC-1", "FR-137-AC-5")]
    pub(crate) fn same_with_funding<E>(
        &self,
        other: &Self,
        funding: &NativeFunding<'_, E>,
    ) -> Result<bool, FundingFailure<E>> {
        if !funding.compare(&self.key, &other.key)?.is_eq() {
            return Ok(false);
        }
        funding.work(1)?;
        if self.ordered != other.ordered {
            return Ok(false);
        }
        same_member_lists(&self.members, &other.members, funding)
    }

    #[implements("FR-137-AC-3", "FR-137-AC-4", "FR-137-AC-5")]
    pub(crate) fn from_admitted_with_funding<E>(
        key: NodeKey,
        ordered: bool,
        members: Vec<String>,
        funding: &NativeFunding<'_, E>,
    ) -> Result<Self, FundingFailure<E>> {
        Ok(Self {
            key,
            ordered,
            members: funding.shared(members)?,
        })
    }

    /// The declaration node `key` with its member cases, in declaration
    /// order for an `ordered enum` and sorted by case name otherwise
    /// (QSpec FR-141).
    ///
    /// An empty, repeated or non-identifier member list is
    /// `NonCanonicalPreimage`; an unordered declaration whose cases are not
    /// sorted is `UnsortedUnorderedMembers`. `key` is taken as given: it is
    /// the caller's admitted declaration key, not checked against the
    /// members.
    pub fn new(
        key: NodeKey,
        ordered: bool,
        members: Vec<String>,
    ) -> Result<Self, InvalidSemanticGraph> {
        if !is_member_list(&members) {
            return Err(InvalidSemanticGraph {
                cause: SemanticGraphCause::NonCanonicalPreimage,
            });
        }
        Self::sorted_if_unordered(key, ordered, members)
    }

    /// The declaration node `key` of a model-owned variant type (QSpec
    /// FR-141, FR-144): an unordered enumeration whose case names are any
    /// non-empty strings, kept verbatim. The caller supplies the cases in
    /// ascending UTF-8 byte order of their names.
    ///
    /// An empty list, an empty case name or a repeated case is
    /// `NonCanonicalPreimage`; cases not in ascending byte order are
    /// `UnsortedUnorderedMembers`. Names are never normalized, so names that
    /// differ in any byte are distinct cases. `key` is taken as given, as in
    /// [`Self::new`]. Source-declared enums use [`Self::new`], which still
    /// requires identifier cases.
    pub fn model_owned(key: NodeKey, members: Vec<String>) -> Result<Self, InvalidSemanticGraph> {
        let distinct: BTreeSet<_> = members.iter().collect();
        if members.is_empty()
            || distinct.len() != members.len()
            || members.iter().any(String::is_empty)
        {
            return Err(InvalidSemanticGraph {
                cause: SemanticGraphCause::NonCanonicalPreimage,
            });
        }
        Self::sorted_if_unordered(key, false, members)
    }

    #[implements("FR-136-AC-5", "FR-137-AC-6")]
    fn sorted_if_unordered(
        key: NodeKey,
        ordered: bool,
        members: Vec<String>,
    ) -> Result<Self, InvalidSemanticGraph> {
        if !ordered && !members.is_sorted() {
            return Err(InvalidSemanticGraph {
                cause: SemanticGraphCause::UnsortedUnorderedMembers,
            });
        }
        Ok(Self {
            key,
            ordered,
            members: permitting(|funding| funding.shared(members)),
        })
    }

    /// The declaration node key.
    pub fn key(&self) -> NodeKey {
        self.key.clone()
    }

    pub(crate) fn key_ref(&self) -> &NodeKey {
        &self.key
    }

    /// Whether the declaration selects ordered semantics.
    pub fn is_ordered(&self) -> bool {
        self.ordered
    }

    /// Declaration-ordered (or case-sorted, if unordered) member cases.
    pub fn members(&self) -> &[String] {
        &self.members
    }

    /// The value of member `case`, whose admitted member node key is
    /// `member`. A case outside the declaration is `UndeclaredCase`.
    ///
    /// The position and the ordered flag come from this declaration. The
    /// member key is taken as given: it is the caller's admitted
    /// `filament.enum-member-node/v1` key for `case`, and nothing here checks
    /// it against the case (this crate mints and verifies no key). A wrong key gives
    /// a value whose `=` (member keys) and ordering (positions) disagree.
    pub fn member(&self, case: &str, member: NodeKey) -> Result<EnumValue, InvalidSemanticGraph> {
        let position = self
            .members
            .iter()
            .position(|declared| declared == case)
            .ok_or(InvalidSemanticGraph {
                cause: SemanticGraphCause::UndeclaredCase,
            })?;
        Ok(EnumValue {
            declaration: self.key.clone(),
            member,
            ordered: self.ordered,
            members: self.members.clone(),
            position,
            case: case.into(),
        })
    }
}

/// An enumeration value with its admitted declaration key, ordered flag and
/// complete member list, plus the selected member identity and position.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EnumValue {
    declaration: NodeKey,
    member: NodeKey,
    ordered: bool,
    members: Arc<Vec<String>>,
    position: usize,
    case: String,
}

impl EnumValue {
    #[implements("FR-137-AC-3", "FR-137-AC-4", "FR-137-AC-5")]
    pub(crate) fn from_admitted_with_funding<E>(
        declaration: &EnumDeclaration,
        member: NodeKey,
        position: usize,
        case: String,
        funding: &NativeFunding<'_, E>,
    ) -> Result<Self, FundingFailure<E>> {
        let declaration_key = funding.node(&declaration.key)?;
        funding.work(1)?;
        let members = Arc::clone(&declaration.members);
        Ok(Self {
            declaration: declaration_key,
            member,
            ordered: declaration.ordered,
            members,
            position,
            case,
        })
    }

    /// Declaration node key.
    pub fn declaration(&self) -> NodeKey {
        self.declaration.clone()
    }

    /// The original declaration key, without cloning its shared node reference.
    #[implements("FR-136-AC-3")]
    pub fn declaration_ref(&self) -> &NodeKey {
        &self.declaration
    }

    /// Member node key.
    pub fn member(&self) -> NodeKey {
        self.member.clone()
    }

    /// The original member key, without cloning its shared node reference.
    #[implements("FR-136-AC-3")]
    pub fn member_ref(&self) -> &NodeKey {
        &self.member
    }

    /// Zero-based QSpec FR-141 canonical-list position of the member: the same
    /// value `filament_exact::EnumMember::rank` carries once a caller
    /// pairs it with this member's [`Self::variant`]. A caller building an
    /// `EnumShape`/`Value::Enum` from an admitted [`EnumValue`] needs it.
    pub fn position(&self) -> usize {
        self.position
    }

    /// Whether the declaration is an `ordered enum`.
    pub fn is_ordered(&self) -> bool {
        self.ordered
    }

    /// Exact member cases retained from the admitted declaration, in canonical order.
    pub fn declaration_members(&self) -> &[String] {
        &self.members
    }

    /// The actual native member-list owner, borrowed without acquiring a reference.
    /// `Arc::ptr_eq` against another such owner or a retained native pin tests
    /// shared payload independently of equal contents.
    #[implements("FR-136-AC-2", "FR-136-AC-3", "FR-136-AC-5")]
    pub fn declaration_members_owner(&self) -> &Arc<Vec<String>> {
        &self.members
    }

    /// Retain this actual member-list owner after the original caller permits
    /// its outgoing reference. The payload and its strings are not copied.
    ///
    /// # Errors
    ///
    /// Returns the caller's error unchanged, before acquiring the reference.
    #[implements("FR-136-AC-4", "FR-136-AC-5")]
    pub fn pin_declaration_members_with_admission<E>(
        &self,
        before: &mut impl FnMut() -> Result<(), E>,
    ) -> Result<Arc<Vec<String>>, E> {
        before()?;
        Ok(Arc::clone(&self.members))
    }

    /// The case identifier.
    pub fn case(&self) -> &str {
        &self.case
    }

    /// This member's kernel `VariantId`: its admitted declaration node and
    /// exact case name, with no digest or fresh node identity computation.
    /// The caller checks that the member node belongs to that declaration.
    pub fn variant(&self) -> VariantId {
        VariantId::new(self.declaration.clone(), self.case.to_string())
            .expect("admitted enumeration cases are nonempty")
    }
}

/// The checked `VariantId` -> [`EnumValue`]
/// index, built once as the checking stage admits each enum member and consulted
/// wherever an evaluated kernel `Value::Enum` (a bare `VariantId` and rank)
/// needs its declaration, ordered flag, position or case name back. The
/// kernel is a leaf and carries none of this (`filament_exact::value`'s own
/// module doc); the QSpec FR-141 enum-specific `=`/ordering schedule
/// ([`compare_enum`], `declaration::CheckedEquality`'s `Enum`
/// schedule, and an evaluator's ordered-enum arm)
/// resolves a `VariantId` back to its full [`EnumValue`] through this index
/// rather than the kernel ever holding one.
///
/// The table is shared behind an `Arc`: a clone is a reference
/// count, so every checked equality over one enum can hold that enum's
/// table without copying it.
#[derive(Clone, Eq, PartialEq)]
pub struct EnumMemberIndex(Arc<OrderedIndex<VariantId, EnumValue>>);

impl Default for EnumMemberIndex {
    #[implements("FR-136-AC-1", "FR-136-AC-5", "FR-137-AC-6")]
    fn default() -> Self {
        permitting(Self::empty_with_funding)
    }
}

impl fmt::Debug for EnumMemberIndex {
    #[implements("FR-136-AC-5", "FR-137-AC-6")]
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_tuple("EnumMemberIndex")
            .field(&self.0.debug_as_map())
            .finish()
    }
}

impl EnumMemberIndex {
    #[implements("FR-136-AC-1", "FR-137-AC-3", "FR-137-AC-5")]
    pub(crate) fn empty_with_funding<E>(
        funding: &NativeFunding<'_, E>,
    ) -> Result<Self, FundingFailure<E>> {
        funding.shared(OrderedIndex::default()).map(Self)
    }

    #[implements("FR-136-AC-5", "FR-137-AC-5")]
    pub(crate) fn record_with_funding<E>(
        &mut self,
        variant: VariantId,
        member: EnumValue,
        funding: &NativeFunding<'_, E>,
    ) -> Result<(), FundingFailure<E>> {
        self.record_with_storage(variant, member, funding, &mut |left, right| {
            funding.compare(left, right)
        })
    }

    /// Borrow the actual member after the original caller admits the native
    /// index lookup and identity comparisons; no VariantId is copied.
    /// # Errors
    /// Returns the original caller or native storage failure.
    #[implements("FR-137-AC-1", "FR-137-AC-5")]
    pub fn resolve_with_funding<E>(
        &self,
        variant: &VariantId,
        before: &mut impl FnMut(filament_exact::ValueFundingRequest) -> Result<(), E>,
    ) -> Result<Option<&EnumValue>, filament_exact::ValueFundingError<E>> {
        self.resolve_native(variant, &NativeFunding::new(before))
            .map_err(FundingFailure::into_value)
    }

    #[implements("FR-137-AC-1", "FR-137-AC-5")]
    pub(crate) fn resolve_native<E>(
        &self,
        variant: &VariantId,
        funding: &NativeFunding<'_, E>,
    ) -> Result<Option<&EnumValue>, FundingFailure<E>> {
        funding.get(&self.0, variant)
    }

    /// Whether both indexes retain the same actual native map owner.
    /// Independent empty or equal maps are distinct; native clones share until
    /// a write through the existing copy-on-write owner detaches one root.
    #[implements("FR-136-AC-1", "FR-136-AC-2")]
    pub fn shares_storage_with(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    /// Retain this native index owner after the caller permits its outgoing
    /// reference. This is the existing shallow native clone, with no allocation
    /// or row/key/value copies.
    ///
    /// # Errors
    ///
    /// Returns the caller's error unchanged, before acquiring the reference.
    #[implements("FR-136-AC-1", "FR-136-AC-4", "FR-136-AC-5")]
    pub fn pin_with_admission<E>(
        &self,
        before: &mut impl FnMut() -> Result<(), E>,
    ) -> Result<Self, E> {
        before()?;
        Ok(self.clone())
    }

    /// Every actual stored key and value, in native `VariantId` order.
    /// The iterator borrows the complete index without filtering, allocation,
    /// cloning or key reconstruction. Callers on the Cursor admit acquisition and
    /// each advance through [`Self::entries_with_admission`].
    #[implements("FR-136-AC-1", "FR-136-AC-3")]
    pub fn entries(
        &self,
    ) -> impl DoubleEndedIterator<Item = (&VariantId, &EnumValue)>
           + ExactSizeIterator
           + core::iter::FusedIterator
           + Clone {
        self.0.iter()
    }

    /// Borrow the native cursor after admission, then ask the same original
    /// caller before every advance, including the advance finding exhaustion.
    /// A declined advance returns its error once and fuses the cursor: later
    /// advances neither visit rows nor request more admission.
    ///
    /// The callback retains the original ledger, consumed prefix and
    /// cancellation context; this iterator creates no allowance or counter.
    ///
    /// # Errors
    ///
    /// Initial denial returns the caller's error before cursor acquisition.
    /// A later denial is the next iterator item, unchanged.
    #[implements("FR-136-AC-4")]
    pub fn entries_with_admission<'s, 'p, E: 'p>(
        &'s self,
        before: &'p mut impl FnMut() -> Result<(), E>,
    ) -> Result<
        impl core::iter::FusedIterator<Item = Result<(&'s VariantId, &'s EnumValue), E>> + 'p,
        E,
    >
    where
        's: 'p,
    {
        before()?;
        let mut entries = self.entries();
        let mut denied = false;
        Ok(core::iter::from_fn(move || {
            if denied {
                return None;
            }
            if let Err(error) = before() {
                denied = true;
                return Some(Err(error));
            }
            entries.next().map(Ok)
        })
        .fuse())
    }

    #[implements("FR-136-AC-2", "FR-136-AC-5", "FR-137-AC-6")]
    pub(crate) fn record_admitted(&mut self, variant: VariantId, member: EnumValue) {
        permitting(|funding| self.record_with_funding(variant, member, funding))
    }

    #[implements("FR-136-AC-2", "FR-136-AC-5", "FR-137-AC-6")]
    fn record_with_storage<E>(
        &mut self,
        variant: VariantId,
        member: EnumValue,
        funding: &NativeFunding<'_, E>,
        compare: &mut impl FnMut(
            &VariantId,
            &VariantId,
        ) -> Result<core::cmp::Ordering, FundingFailure<E>>,
    ) -> Result<(), FundingFailure<E>> {
        self.record_candidate(
            (variant, member),
            funding,
            &mut |left, pair| compare(left, &pair.0),
            Ok,
        )
    }

    #[implements("FR-137-AC-3", "FR-137-AC-4", "FR-137-AC-5")]
    pub(crate) fn record_materialized<E>(
        &mut self,
        variant: &VariantId,
        funding: &NativeFunding<'_, E>,
        build: impl FnOnce() -> Result<EnumValue, FundingFailure<E>>,
    ) -> Result<(), FundingFailure<E>> {
        self.record_candidate(
            variant,
            funding,
            &mut |left, right| funding.compare(left, *right),
            |variant| Ok((funding.variant(variant)?, build()?)),
        )
    }

    #[implements("FR-136-AC-5", "FR-137-AC-3", "FR-137-AC-4", "FR-137-AC-5")]
    fn record_candidate<C, E>(
        &mut self,
        candidate: C,
        funding: &NativeFunding<'_, E>,
        compare: &mut impl FnMut(&VariantId, &C) -> Result<core::cmp::Ordering, FundingFailure<E>>,
        build: impl FnOnce(C) -> Result<(VariantId, EnumValue), FundingFailure<E>>,
    ) -> Result<(), FundingFailure<E>> {
        funding.work(1)?;
        if let Some(index) = Arc::get_mut(&mut self.0) {
            index.insert_candidate(
                candidate,
                &mut |amount| funding.work(amount),
                compare,
                (|entries| funding.reserve(entries, 1), &mut |bytes| {
                    funding.initialize(filament_exact::ValueRetention::Kept, bytes)
                }),
                build,
                crate::declaration::ExistingEntry::Replace,
            )?;
            return Ok(());
        }
        let mut detached = self.0.try_copy_with(
            &mut || funding.work(1),
            &mut |key, value| {
                let key = funding.variant(key)?;
                let declaration = funding.node(&value.declaration)?;
                let member = funding.node(&value.member)?;
                funding.work(1)?;
                let members = Arc::clone(&value.members);
                let case = funding.text(&value.case)?;
                Ok((
                    key,
                    EnumValue {
                        declaration,
                        member,
                        ordered: value.ordered,
                        members,
                        position: value.position,
                        case,
                    },
                ))
            },
            (
                |entries, additional| funding.reserve(entries, additional),
                &mut |bytes| funding.initialize(filament_exact::ValueRetention::Kept, bytes),
            ),
        )?;
        detached.insert_candidate(
            candidate,
            &mut |amount| funding.work(amount),
            compare,
            (|entries| funding.reserve(entries, 1), &mut |bytes| {
                funding.initialize(filament_exact::ValueRetention::Kept, bytes)
            }),
            build,
            crate::declaration::ExistingEntry::Replace,
        )?;
        let root = funding.shared(detached)?;
        self.0 = root;
        Ok(())
    }

    /// Record one admitted member, keyed by its own `VariantId`
    /// ([`EnumValue::variant`], its member key retyped). The last write for
    /// a given `VariantId` wins. When member keys are the verified
    /// content-addressed identities, two structurally
    /// identical members (same declaration, same case) share one
    /// `VariantId`, so recording either is equivalent; with keys taken as
    /// given, the index is keyed by whatever key the caller admitted.
    #[implements("FR-136-AC-2", "FR-136-AC-5", "FR-137-AC-6")]
    pub fn record(&mut self, member: EnumValue) {
        self.record_admitted(member.variant(), member);
    }

    /// The full checked member `variant` names, or `None` when it was never
    /// recorded -- never re-derived by any other means (R-05).
    pub fn resolve(&self, variant: VariantId) -> Option<&EnumValue> {
        self.0.get(&variant)
    }

    /// The sub-index holding only the entries named by `variants`, silently
    /// skipping any this index never recorded. `declaration::
    /// CheckedEquality` uses this to retain, inside a checked
    /// `Enum`-scheduled equality node, only the compared operands' own enum
    /// declaration -- an `EnumShape::variants()` iterator -- rather than a
    /// clone of the whole package's enum-member index.
    pub fn filtered(&self, variants: impl IntoIterator<Item = VariantId>) -> Self {
        let mut filtered = Self::default();
        for variant in variants {
            if let Some(member) = self.resolve(variant) {
                filtered.record(member.clone());
            }
        }
        filtered
    }
}

/// Compare two enum values. Differing admitted declaration keys, ordered flags
/// or complete member lists, and ordering over an unordered declaration, are
/// ill-typed and consume nothing.
#[implements("FR-137-AC-1", "FR-137-AC-6")]
pub fn compare_enum(
    operator: ComparisonOperator,
    left: &EnumValue,
    right: &EnumValue,
    cursor: &mut Cursor<'_>,
    describe: &dyn Fn(u64) -> EventDescriptor,
) -> Result<Result<Outcome<bool>, IllTyped>, CheckedValueError<core::convert::Infallible>> {
    compare_enum_with_funding(operator, left, right, cursor, describe, &mut |_| Ok(()))
}

/// Compare through the original enum schedule and native borrowed identity,
/// list and result owners. Native control does not change semantic charges.
/// # Errors
/// The outer error preserves the first caller or native storage failure;
/// the inner result preserves ordinary eligibility and semantic outcomes.
#[implements("FR-137-AC-1", "FR-137-AC-5")]
pub fn compare_enum_with_funding<E>(
    operator: ComparisonOperator,
    left: &EnumValue,
    right: &EnumValue,
    cursor: &mut Cursor<'_>,
    describe: &dyn Fn(u64) -> EventDescriptor,
    before: &mut impl FnMut(filament_exact::ValueFundingRequest) -> Result<(), E>,
) -> Result<Result<Outcome<bool>, IllTyped>, CheckedValueError<E>> {
    compare_enum_accounted(
        operator,
        left,
        right,
        &CheckedAccounting::new(cursor, describe, before),
    )
}

#[implements("FR-137-AC-1", "FR-137-AC-5")]
fn same_member_lists<E>(
    left: &Arc<Vec<String>>,
    right: &Arc<Vec<String>>,
    funding: &NativeFunding<'_, E>,
) -> Result<bool, FundingFailure<E>> {
    funding.work(1)?;
    if left.len() != right.len() {
        return Ok(false);
    }
    if Arc::ptr_eq(left, right) {
        return Ok(true);
    }
    for position in 0..left.len() {
        funding.work(1)?;
        if !funding
            .compare(left[position].as_str(), right[position].as_str())?
            .is_eq()
        {
            return Ok(false);
        }
    }
    Ok(true)
}

#[implements("FR-137-AC-1", "FR-137-AC-5")]
fn check_enum_comparison<E>(
    operator: ComparisonOperator,
    left: &EnumValue,
    right: &EnumValue,
    funding: &NativeFunding<'_, E>,
) -> Result<Result<(), IllTyped>, FundingFailure<E>> {
    if !funding
        .compare(&left.declaration, &right.declaration)?
        .is_eq()
    {
        return Ok(Err(IllTyped {
            cause: IllTypedCause::DistinctEnumDeclarations,
        }));
    }
    funding.work(1)?;
    if left.ordered != right.ordered || !same_member_lists(&left.members, &right.members, funding)?
    {
        return Ok(Err(IllTyped {
            cause: IllTypedCause::DistinctEnumDeclarations,
        }));
    }
    funding.work(1)?;
    if operator.is_ordering() && !left.ordered {
        return Ok(Err(IllTyped {
            cause: IllTypedCause::UnorderedEnumOrdering,
        }));
    }
    Ok(Ok(()))
}

#[implements("FR-137-AC-1", "FR-137-AC-5", "FR-137-AC-6")]
pub(crate) fn compare_enum_accounted<E>(
    operator: ComparisonOperator,
    left: &EnumValue,
    right: &EnumValue,
    accounting: &CheckedAccounting<'_, '_, E>,
) -> Result<Result<Outcome<bool>, IllTyped>, CheckedValueError<E>> {
    if let Err(error) =
        accounting.native(|funding| check_enum_comparison(operator, left, right, funding))?
    {
        return Ok(Err(error));
    }
    for read in 1..=2 {
        accounting.grant(
            EventKind::ScalarSize,
            0,
            0,
            alloc::vec![SizeIncrement {
                kind: LimitKind::ValueOccurrences,
                amount: read,
            }],
        )?;
    }
    let ordering =
        accounting.native(|funding| enum_ordering_native(operator, left, right, funding))?;
    accounting.grant(EventKind::ResultRetention, 0, 1, Vec::new())?;
    Ok(Ok(Outcome::Completed(operator.holds(ordering))))
}

fn enum_ordering_native<E>(
    operator: ComparisonOperator,
    left: &EnumValue,
    right: &EnumValue,
    funding: &NativeFunding<'_, E>,
) -> Result<core::cmp::Ordering, FundingFailure<E>> {
    if operator.is_ordering() {
        funding.work(1)?;
        Ok(left.position.cmp(&right.position))
    } else {
        funding.compare(&left.member, &right.member)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::accounting::GrantStop;
    use alloc::vec;
    use filament_exact::accounting_v2::{AdmissionResult, Counter};
    use ix_trace_rs::trace;

    #[allow(
        clippy::disallowed_methods,
        reason = "a test fixture needs a NodeKey; production code mints none"
    )]
    fn key(byte: u8) -> NodeKey {
        crate::test_identity::node(u64::from(byte))
    }

    fn cases(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| String::from(*name)).collect()
    }

    fn refused(cause: SemanticGraphCause) -> Result<EnumDeclaration, InvalidSemanticGraph> {
        Err(InvalidSemanticGraph { cause })
    }

    fn indexed_cases() -> EnumMemberIndex {
        let ordered = EnumDeclaration::new(key(1), true, cases(&["Z", "A"])).unwrap();
        let model = EnumDeclaration::model_owned(key(2), cases(&["Gold Plus", "é"])).unwrap();
        let mut index = EnumMemberIndex::default();
        for (declaration, case, member) in [
            (&model, "é", 6),
            (&ordered, "Z", 3),
            (&model, "Gold Plus", 5),
            (&ordered, "A", 4),
        ] {
            index.record(declaration.member(case, key(member)).unwrap());
        }
        index
    }

    #[trace("FR-136-AC-5", "FR-137-AC-6")]
    #[test]
    fn the_native_enum_owner_keeps_its_original_map_debug_shape() {
        use alloc::collections::BTreeMap;
        #[derive(Debug)]
        struct EnumMemberIndex(BTreeMap<VariantId, EnumValue>);
        let actual = indexed_cases();
        let expected = EnumMemberIndex(
            actual
                .entries()
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect(),
        );
        assert_eq!(actual.entries().count(), expected.0.len());
        assert_eq!(alloc::format!("{actual:?}"), alloc::format!("{expected:?}"));
        assert_eq!(
            alloc::format!("{actual:#?}"),
            alloc::format!("{expected:#?}")
        );
    }

    #[trace("FR-136-AC-1")]
    #[test]
    fn native_empty_and_equal_roots_are_distinct_from_clones_and_pins() {
        let original = EnumMemberIndex::default();
        let independent = EnumMemberIndex::default();
        let clone = original.clone();
        let mut pin = None;
        let measured = allocation_counter::measure(|| {
            assert!(!original.shares_storage_with(&independent));
            assert!(original.shares_storage_with(&clone));
            assert_eq!(original.entries().len(), 0);
            pin = Some(
                original
                    .pin_with_admission(&mut || Ok::<_, ()>(()))
                    .unwrap(),
            );
        });
        assert_eq!(measured.count_total, 0);
        let pin = pin.unwrap();
        assert!(original.shares_storage_with(&pin));
        drop(original);
        drop(clone);
        assert_eq!(pin.entries().count(), 0);

        let original = indexed_cases();
        let independent = indexed_cases();
        assert_eq!(original, independent);
        assert!(!original.shares_storage_with(&independent));
        let pin = original
            .pin_with_admission(&mut || Ok::<_, ()>(()))
            .unwrap();
        drop(original);
        assert_eq!(pin.entries().count(), 4);
    }

    #[trace("FR-136-AC-2", "FR-136-AC-5")]
    #[test]
    fn copy_on_write_detaches_only_the_outer_owner_and_preserves_pinned_rows() {
        let original = indexed_cases();
        let pin = original
            .pin_with_admission(&mut || Ok::<_, ()>(()))
            .unwrap();
        let mut modified = original.clone();
        let variant = VariantId::new(key(1), "A").unwrap();
        let old = pin.resolve(variant.clone()).unwrap();
        let members = old
            .pin_declaration_members_with_admission(&mut || Ok::<_, ()>(()))
            .unwrap();
        let replacement = EnumDeclaration::new(key(1), true, cases(&["Z", "A"]))
            .unwrap()
            .member("A", key(9))
            .unwrap();
        modified.record(replacement);
        assert!(!modified.shares_storage_with(&pin));
        assert!(original.shares_storage_with(&pin));
        assert_eq!(pin.resolve(variant.clone()).unwrap().member_ref(), &key(4));
        assert_eq!(modified.resolve(variant).unwrap().member_ref(), &key(9));
        let unchanged = VariantId::new(key(1), "Z").unwrap();
        assert!(Arc::ptr_eq(
            modified
                .resolve(unchanged)
                .unwrap()
                .declaration_members_owner(),
            &members
        ));
        let independent = indexed_cases();
        assert_eq!(original, independent);
        assert!(!original.shares_storage_with(&independent));
        assert!(!Arc::ptr_eq(
            independent
                .entries()
                .next()
                .unwrap()
                .1
                .declaration_members_owner(),
            &members
        ));
        drop(original);
        drop(pin);
        assert_eq!(&*members, cases(&["Z", "A"]).as_slice());
        let filtered = modified.filtered([VariantId::new(key(1), "A").unwrap()]);
        assert_eq!(filtered.entries().count(), 1);
        assert_eq!(filtered.entries().next().unwrap().1.member_ref(), &key(9));
    }

    #[trace("FR-136-AC-2", "FR-136-AC-4", "FR-137-AC-6")]
    #[test]
    fn controlled_native_detachment_is_transactional_at_every_work_and_block_request() {
        use filament_exact::ValueFundingRequest;
        fn replacement() -> (VariantId, EnumValue) {
            let value = EnumDeclaration::new(key(1), true, cases(&["Z", "A"]))
                .unwrap()
                .member("A", key(9))
                .unwrap();
            (value.variant(), value)
        }
        let original = indexed_cases();
        let mut trace = Vec::new();
        let mut changed = original.clone();
        let (variant, value) = replacement();
        let mut before = |request| {
            trace.push(request);
            Ok::<_, CallerDenial>(())
        };
        let funding = NativeFunding::new(&mut before);
        assert!(changed
            .record_with_storage(variant, value, &funding, &mut |left, right| {
                funding.work(1)?;
                Ok(left.cmp(right))
            })
            .is_ok());
        assert!(!changed.shares_storage_with(&original));
        assert_eq!(
            changed
                .resolve(VariantId::new(key(1), "A").unwrap())
                .unwrap()
                .member_ref(),
            &key(9)
        );
        drop(changed);
        assert!(trace
            .iter()
            .any(|event| matches!(event, ValueFundingRequest::Reserve { .. })));
        for stop in 0..trace.len() {
            let mut changed = original.clone();
            let (variant, value) = replacement();
            let mut calls = 0;
            let mut consumed = 17_u64;
            let stop_prefix = 17 + u64::try_from(stop).unwrap();
            let mut denied = false;
            let expected_blocks = trace[..stop]
                .iter()
                .filter(|request| matches!(request, ValueFundingRequest::Reserve { .. }))
                .count();
            let measured = allocation_counter::measure(|| {
                let mut before = |request| {
                    assert!(!denied, "no request follows the original first refusal");
                    assert_eq!(request, trace[calls]);
                    calls += 1;
                    if consumed == stop_prefix {
                        denied = true;
                        return Err(CallerDenial::Cancelled(consumed));
                    }
                    consumed += 1;
                    Ok(())
                };
                let funding = NativeFunding::new(&mut before);
                assert!(
                    matches!(changed.record_with_storage(variant, value, &funding, &mut |left, right| {
                    funding.work(1)?;
                    Ok(left.cmp(right))
                }), Err(FundingFailure::Caller(CallerDenial::Cancelled(prefix))) if prefix == stop_prefix)
                );
            });
            assert_eq!(calls, stop + 1);
            assert_eq!(consumed, stop_prefix);
            assert_eq!(measured.count_total, u64::try_from(expected_blocks).unwrap(),
                "every native block matches a prior grant; no hidden copy, shrink or failure-cleanup allocation");
            assert!(
                changed.shares_storage_with(&original),
                "a denied detached root is never published"
            );
            assert_eq!(changed, original);
            assert_eq!(
                Arc::strong_count(
                    original
                        .entries()
                        .next()
                        .unwrap()
                        .1
                        .declaration_members_owner()
                ),
                2
            );
        }
    }

    #[trace("FR-136-AC-3")]
    #[test]
    fn complete_borrowed_rows_keep_native_key_order_and_original_enum_data_without_allocation() {
        let index = indexed_cases();
        let expected = [
            (key(1), key(4), "A", true, 1, cases(&["Z", "A"])),
            (key(1), key(3), "Z", true, 0, cases(&["Z", "A"])),
            (
                key(2),
                key(5),
                "Gold Plus",
                false,
                0,
                cases(&["Gold Plus", "é"]),
            ),
            (key(2), key(6), "é", false, 1, cases(&["Gold Plus", "é"])),
        ];
        let variants: Vec<_> = expected
            .iter()
            .map(|(declaration, _, case, _, _, _)| {
                VariantId::new(declaration.clone(), *case).unwrap()
            })
            .collect();
        let resolved: Vec<_> = variants
            .iter()
            .map(|variant| index.resolve(variant.clone()).unwrap())
            .collect();
        let measured = allocation_counter::measure(|| {
            assert_eq!(index.entries().len(), expected.len());
            for (offset, (variant, value)) in index.entries().enumerate() {
                let (declaration, member, case, ordered, position, members) = &expected[offset];
                assert_eq!(variant, &variants[offset]);
                assert_eq!(value, resolved[offset]);
                assert_eq!(value.declaration_ref(), declaration);
                assert_eq!(value.member_ref(), member);
                assert_eq!(value.case(), *case);
                assert_eq!(value.is_ordered(), *ordered);
                assert_eq!(value.position(), *position);
                assert_eq!(value.declaration_members(), members.as_slice());
            }
            assert_eq!(index.entries().next_back().unwrap().1.case(), "é");
        });
        assert_eq!(
            measured.count_total, 0,
            "a native borrowed view must not copy keys, values or text"
        );
    }

    #[derive(Debug, Eq, PartialEq)]
    enum CallerDenial {
        Budget(u64),
        Cancelled(u64),
    }

    #[trace("FR-136-AC-4")]
    #[test]
    fn cursor_admission_preserves_original_prefix_and_fuses_on_exact_denial() {
        use core::cell::Cell;
        let index = indexed_cases();
        for stop_at in 7..=12 {
            for cancel in [false, true] {
                let consumed = Cell::new(7u64);
                let calls = Cell::new(0);
                let mut before = || {
                    calls.set(calls.get() + 1);
                    if consumed.get() == stop_at {
                        return Err(if cancel {
                            CallerDenial::Cancelled(stop_at)
                        } else {
                            CallerDenial::Budget(stop_at)
                        });
                    }
                    consumed.set(consumed.get() + 1);
                    Ok(())
                };
                let measured = allocation_counter::measure(|| {
                    match index.entries_with_admission(&mut before) {
                        Err(error) => {
                            assert_eq!(stop_at, 7);
                            assert_eq!(
                                error,
                                if cancel {
                                    CallerDenial::Cancelled(7)
                                } else {
                                    CallerDenial::Budget(7)
                                }
                            );
                        }
                        Ok(mut cursor) => {
                            let permitted_rows = usize::try_from(stop_at - 8).unwrap();
                            for expected in index.entries().take(permitted_rows) {
                                assert_eq!(cursor.next().unwrap().unwrap(), expected);
                            }
                            assert_eq!(
                                cursor.next(),
                                Some(Err(if cancel {
                                    CallerDenial::Cancelled(stop_at)
                                } else {
                                    CallerDenial::Budget(stop_at)
                                }))
                            );
                            let before_fused = calls.get();
                            assert!(cursor.next().is_none());
                            assert!(cursor.next().is_none());
                            assert_eq!(calls.get(), before_fused);
                        }
                    }
                });
                assert_eq!(measured.count_total, 0);
                assert_eq!(
                    consumed.get(),
                    stop_at,
                    "the original consumed prefix survives denial"
                );
                assert_eq!(calls.get(), stop_at - 7 + 1);
            }
        }
        let calls = Cell::new(0);
        let mut before = || {
            calls.set(calls.get() + 1);
            Ok::<_, CallerDenial>(())
        };
        let mut cursor = index.entries_with_admission(&mut before).unwrap();
        assert_eq!(cursor.by_ref().count(), 4);
        assert_eq!(
            calls.get(),
            6,
            "creation, four rows, and exhaustion each require admission"
        );
        assert!(cursor.next().is_none());
        assert_eq!(calls.get(), 6);
    }

    #[trace("FR-136-AC-4")]
    #[test]
    fn declined_native_pins_never_acquire_the_reference_or_allocate() {
        let index = indexed_cases();
        let member = index.entries().next().unwrap().1;
        let root_refs = Arc::strong_count(&index.0);
        let member_refs = Arc::strong_count(member.declaration_members_owner());
        let measured = allocation_counter::measure(|| {
            assert_eq!(
                index.pin_with_admission(&mut || {
                    assert_eq!(Arc::strong_count(&index.0), root_refs);
                    Err(CallerDenial::Cancelled(19))
                }),
                Err(CallerDenial::Cancelled(19))
            );
            assert_eq!(
                member.pin_declaration_members_with_admission(&mut || {
                    assert_eq!(
                        Arc::strong_count(member.declaration_members_owner()),
                        member_refs
                    );
                    Err(CallerDenial::Budget(23))
                }),
                Err(CallerDenial::Budget(23))
            );
            assert_eq!(Arc::strong_count(&index.0), root_refs);
            assert_eq!(
                Arc::strong_count(member.declaration_members_owner()),
                member_refs
            );
            let pin = index
                .pin_with_admission(&mut || {
                    assert_eq!(Arc::strong_count(&index.0), root_refs);
                    Ok::<_, CallerDenial>(())
                })
                .unwrap();
            assert_eq!(Arc::strong_count(&index.0), root_refs + 1);
            let members = member
                .pin_declaration_members_with_admission(&mut || {
                    assert_eq!(
                        Arc::strong_count(member.declaration_members_owner()),
                        member_refs
                    );
                    Ok::<_, CallerDenial>(())
                })
                .unwrap();
            assert_eq!(
                Arc::strong_count(member.declaration_members_owner()),
                member_refs + 1
            );
            drop((pin, members));
        });
        assert_eq!(measured.count_total, 0);
    }

    #[test]
    fn a_declaration_refuses_a_malformed_member_list_before_an_unsorted_one() {
        for members in [
            vec![],
            cases(&["Ready", "Ready"]),
            cases(&["Ready", "9done"]),
            cases(&["b", "a", "a"]),
        ] {
            assert_eq!(
                EnumDeclaration::new(key(1), false, members),
                refused(SemanticGraphCause::NonCanonicalPreimage)
            );
        }
        assert_eq!(
            EnumDeclaration::new(key(1), false, cases(&["Ready", "Done"])),
            refused(SemanticGraphCause::UnsortedUnorderedMembers)
        );
        let ordered = EnumDeclaration::new(key(1), true, cases(&["Ready", "Done"])).unwrap();
        assert!(ordered.is_ordered());
        assert_eq!(ordered.key(), key(1));
        assert_eq!(ordered.members(), cases(&["Ready", "Done"]).as_slice());
    }

    #[test]
    fn a_member_carries_its_declaration_position_and_case() {
        let status = EnumDeclaration::new(key(1), true, cases(&["Ready", "Done"])).unwrap();
        let done = status.member("Done", key(3)).unwrap();
        assert_eq!(done.declaration(), key(1));
        assert_eq!(done.member(), key(3));
        assert_eq!(done.position(), 1);
        assert!(done.is_ordered());
        assert_eq!(done.case(), "Done");
        assert_eq!(
            status.member("Closed", key(4)).unwrap_err().cause,
            SemanticGraphCause::UndeclaredCase
        );
    }

    #[trace("TC-916", "FR-116-AC-1", "FR-116-AC-2", "FR-116-AC-3")]
    #[test]
    fn a_model_owned_declaration_accepts_any_nonempty_case_name_verbatim() {
        let names = ["  padded ", "2x", "Gold Plus", "Zürich", "日本"];
        let mut sorted = cases(&names);
        sorted.sort();
        let declaration = EnumDeclaration::model_owned(key(1), sorted.clone()).unwrap();
        assert!(!declaration.is_ordered());
        assert_eq!(declaration.key(), key(1));
        assert_eq!(declaration.members(), sorted.as_slice());
        for (rank, case) in sorted.iter().enumerate() {
            let value = declaration.member(case, key(10 + rank as u8)).unwrap();
            assert_eq!(value.case(), case.as_str());
            assert_eq!(value.position(), rank);
            assert_eq!(value.declaration(), key(1));
            assert!(!value.is_ordered());
        }
        assert_eq!(
            declaration.member("gold plus", key(9)).unwrap_err().cause,
            SemanticGraphCause::UndeclaredCase
        );
    }

    #[trace("TC-916", "FR-116-AC-4")]
    #[test]
    fn a_model_owned_declaration_refuses_empty_duplicate_and_unsorted_cases() {
        for members in [
            vec![],
            cases(&[""]),
            cases(&["", "a"]),
            cases(&["Gold Plus", "Gold Plus"]),
            // Malformed and unsorted: the malformed cause wins.
            cases(&["b", "a", "a"]),
        ] {
            assert_eq!(
                EnumDeclaration::model_owned(key(1), members),
                refused(SemanticGraphCause::NonCanonicalPreimage)
            );
        }
        assert_eq!(
            EnumDeclaration::model_owned(key(1), cases(&["b b", "a a"])),
            refused(SemanticGraphCause::UnsortedUnorderedMembers)
        );
        // Names are distinct byte-wise, never normalized: a trailing space
        // and a precomposed versus decomposed letter are different cases.
        let decomposed =
            EnumDeclaration::model_owned(key(1), cases(&["a", "a ", "e\u{301}", "\u{e9}"]))
                .unwrap();
        assert_eq!(decomposed.members().len(), 4);
    }

    #[trace("TC-916", "FR-116-AC-5")]
    #[test]
    fn two_model_owned_declarations_of_one_shape_agree_on_equality_and_variants() {
        let names = cases(&["2x", "Gold Plus", "Silver"]);
        let first = EnumDeclaration::model_owned(key(1), names.clone()).unwrap();
        let second = EnumDeclaration::model_owned(key(1), names).unwrap();
        assert_eq!(first, second);
        let left = first.member("Gold Plus", key(5)).unwrap();
        let right = second.member("Gold Plus", key(5)).unwrap();
        assert_eq!(left, right);
        assert_eq!(left.variant(), right.variant());
        let other = first.member("Silver", key(6)).unwrap();
        assert_ne!(left, other);
        let mut index = EnumMemberIndex::default();
        index.record(left.clone());
        index.record(other.clone());
        assert_eq!(index.resolve(left.variant()), Some(&left));
        assert_eq!(index.resolve(other.variant()).unwrap().case(), "Silver");
        let mut account = crate::test_identity::construction_account(1024, 1024);
        let mut cursor = account.cursor();
        assert_eq!(
            compare_enum(
                ComparisonOperator::Equal,
                &left,
                &right,
                &mut cursor,
                &crate::test_identity::construction_event
            )
            .unwrap(),
            Ok(Outcome::Completed(true))
        );
        assert_eq!(
            compare_enum(
                ComparisonOperator::Less,
                &left,
                &other,
                &mut cursor,
                &crate::test_identity::construction_event
            )
            .unwrap(),
            Err(IllTyped {
                cause: IllTypedCause::UnorderedEnumOrdering
            })
        );
    }

    #[trace("TC-916", "FR-116-AC-6")]
    #[test]
    fn the_identifier_path_still_refuses_non_identifier_cases() {
        for members in [cases(&["Gold Plus"]), cases(&["2x"]), cases(&[""])] {
            assert_eq!(
                EnumDeclaration::new(key(1), false, members),
                refused(SemanticGraphCause::NonCanonicalPreimage)
            );
        }
        assert!(!is_member_list(&cases(&["Gold Plus"])));
    }

    #[trace("FR-131-AC-1", "FR-131-AC-2", "FR-131-AC-3", "FR-131-AC-4")]
    #[test]
    fn enum_comparison_requires_equal_admitted_declaration_structure() {
        let original = EnumDeclaration::new(key(1), true, cases(&["A", "B"])).unwrap();
        let changed = EnumDeclaration::new(key(1), true, cases(&["A", "C"])).unwrap();
        let reordered = EnumDeclaration::new(key(1), true, cases(&["B", "A"])).unwrap();
        let other_owner = EnumDeclaration::new(key(2), true, cases(&["A", "B"])).unwrap();
        let unordered = EnumDeclaration::new(key(1), false, cases(&["A", "B"])).unwrap();
        let equal = EnumDeclaration::new(key(1), true, cases(&["A", "B"])).unwrap();
        let left = original.member("A", key(3)).unwrap();
        assert_eq!(left.declaration_members(), cases(&["A", "B"]).as_slice());
        let mut account = crate::test_identity::construction_account(1024, 1024);
        let mut cursor = account.cursor();

        for declaration in [&changed, &reordered, &other_owner, &unordered] {
            let right = declaration.member("A", key(3)).unwrap();
            let before = cursor.snapshot();
            assert_eq!(
                compare_enum(
                    ComparisonOperator::Equal,
                    &left,
                    &right,
                    &mut cursor,
                    &crate::test_identity::construction_event
                )
                .unwrap(),
                Err(IllTyped {
                    cause: IllTypedCause::DistinctEnumDeclarations
                })
            );
            assert_eq!(cursor.snapshot(), before);
        }
        let unordered_value = unordered.member("A", key(3)).unwrap();
        assert_eq!(
            compare_enum(
                ComparisonOperator::Less,
                &left,
                &unordered_value,
                &mut cursor,
                &crate::test_identity::construction_event,
            )
            .unwrap(),
            Err(IllTyped {
                cause: IllTypedCause::DistinctEnumDeclarations
            })
        );
        assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(0));

        let right = equal.member("A", key(3)).unwrap();
        assert_eq!(
            compare_enum(
                ComparisonOperator::Equal,
                &left,
                &right,
                &mut cursor,
                &crate::test_identity::construction_event
            )
            .unwrap(),
            Ok(Outcome::Completed(true))
        );
        assert_eq!(
            cursor.snapshot().consumed(LimitKind::ValueOccurrences),
            Some(2)
        );
        assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(1));
        // Two operand reads (W 0) and the retention (W 0, R 1): three events,
        // no work, so the refusals above granted nothing before them.
        assert_eq!(cursor.pending().stream_ordinal, 3);
        assert_eq!(cursor.snapshot().consumed(LimitKind::WorkUnits), Some(0));
        let later = equal.member("B", key(4)).unwrap();
        assert_eq!(
            compare_enum(
                ComparisonOperator::Less,
                &left,
                &later,
                &mut cursor,
                &crate::test_identity::construction_event
            )
            .unwrap(),
            Ok(Outcome::Completed(true))
        );
        assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(2));
    }

    /// The comparison's Cursor events carry no work: with a work limit of zero
    /// and a result limit of one it completes, and a result limit of zero
    /// denies its last event, the retention.
    #[trace("FR-131-AC-4")]
    #[test]
    fn enum_comparison_events_need_no_work() {
        let declaration = EnumDeclaration::new(key(1), true, cases(&["A", "B"])).unwrap();
        let (left, right) = (
            declaration.member("A", key(3)).unwrap(),
            declaration.member("A", key(3)).unwrap(),
        );
        let mut account = crate::test_identity::construction_account(0, 1);
        let mut cursor = account.cursor();
        assert_eq!(
            compare_enum(
                ComparisonOperator::Equal,
                &left,
                &right,
                &mut cursor,
                &crate::test_identity::construction_event
            )
            .unwrap(),
            Ok(Outcome::Completed(true))
        );
        assert_eq!(cursor.pending().stream_ordinal, 3);
        assert_eq!(cursor.snapshot().consumed(LimitKind::WorkUnits), Some(0));
        assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(1));

        let mut account = crate::test_identity::construction_account(0, 0);
        let mut cursor = account.cursor();
        let denied = compare_enum(
            ComparisonOperator::Equal,
            &left,
            &right,
            &mut cursor,
            &crate::test_identity::construction_event,
        );
        assert!(matches!(
            denied,
            Err(CheckedValueError::Accounting(GrantStop::Commit {
                result: AdmissionResult::Denied(record),
                ..
            })) if record.event.kind == EventKind::ResultRetention
                && record.event.stream_ordinal == 2
                && record.denied.counter == Counter::Results
        ));
        assert_eq!(
            cursor.snapshot().consumed(LimitKind::ValueOccurrences),
            Some(2)
        );
    }
}
