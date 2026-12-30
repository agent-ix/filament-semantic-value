// SPDX-License-Identifier: AGPL-3.0-or-later
//! QSpec FR-141 enumerations at run time: an admitted
//! declaration's structure ([`EnumDeclaration`]), an admitted member as an
//! [`EnumValue`], the checked `VariantId` -> [`EnumValue`] index
//! ([`EnumMemberIndex`]), and the QSpec FR-141 comparison schedule
//! ([`compare_enum`]). Node identity (preimages, digests, owner join and
//! stale-key refusal) stays with the caller.

use crate::declaration::OrderedIndex;
use crate::scratch::Scratch;
use alloc::collections::BTreeSet;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;
use triomphe::Arc;

use ix_trace_rs::implements;

use crate::semantic_node::{InvalidSemanticGraph, SemanticGraphCause};
use filament_exact::{
    is_identifier, Bounds, ComparisonOperator, IllTyped, IllTypedCause, NodeKey, Outcome, Stop,
    StorageBudget, VariantId,
};

/// Whether `members` is a schema member list: nonempty, distinct
/// identifiers. The one statement of the rule, shared by
/// [`EnumDeclaration::new`] and a caller's preimage readers.
#[implements("FR-116-AC-6")]
pub fn is_member_list(
    members: &[String],
    bounds: &Bounds,
    _storage: &StorageBudget,
) -> Result<bool, Stop> {
    let distinct: BTreeSet<_> = members.iter().collect();
    if members.is_empty() || distinct.len() != members.len() {
        return Ok(false);
    }
    for case in members {
        if !is_identifier(case, bounds)? {
            return Ok(false);
        }
    }
    Ok(true)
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
        self.key == other.key
            && self.ordered == other.ordered
            && (Arc::ptr_eq(&self.members, &other.members) || self.members == other.members)
    }
}
impl Eq for EnumDeclaration {}

impl EnumDeclaration {
    #[implements("FR-137-AC-1", "FR-137-AC-5")]
    pub(crate) fn same(&self, other: &Self, scratch: &Scratch<'_>) -> Result<bool, Stop> {
        if !scratch.compare(&self.key, &other.key)?.is_eq() {
            return Ok(false);
        }
        if self.ordered != other.ordered {
            return Ok(false);
        }
        same_member_lists(&self.members, &other.members, scratch)
    }

    #[implements("FR-137-AC-3", "FR-137-AC-4", "FR-137-AC-5")]
    pub(crate) fn admitted(
        key: NodeKey,
        ordered: bool,
        members: Vec<String>,
        scratch: &Scratch<'_>,
    ) -> Result<Self, Stop> {
        Ok(Self {
            key,
            ordered,
            members: scratch.shared(members)?,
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
        bounds: &Bounds,
        storage: &StorageBudget,
    ) -> Result<Result<Self, InvalidSemanticGraph>, Stop> {
        if !is_member_list(&members, bounds, storage)? {
            return Ok(Err(InvalidSemanticGraph {
                cause: SemanticGraphCause::NonCanonicalPreimage,
            }));
        }
        Ok(Self::sorted_if_unordered(key, ordered, members))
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
            members: Arc::new(members),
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
    pub fn member(
        &self,
        case: &str,
        member: NodeKey,
        bounds: &Bounds,
        storage: &StorageBudget,
    ) -> Result<Result<EnumValue, InvalidSemanticGraph>, Stop> {
        let scratch = Scratch::new(bounds, storage);
        let Some(position) = self.members.iter().position(|declared| declared == case) else {
            return Ok(Err(InvalidSemanticGraph {
                cause: SemanticGraphCause::UndeclaredCase,
            }));
        };
        EnumValue::admitted(self, member, position, scratch.text(case)?, &scratch).map(Ok)
    }
}

/// An enumeration value with its admitted declaration key, ordered flag and
/// complete member list, plus the selected member identity and position.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EnumValue {
    variant: VariantId,
    declaration: NodeKey,
    member: NodeKey,
    ordered: bool,
    members: Arc<Vec<String>>,
    position: usize,
    case: String,
}

impl EnumValue {
    #[implements("FR-137-AC-3", "FR-137-AC-4", "FR-137-AC-5")]
    pub(crate) fn admitted(
        declaration: &EnumDeclaration,
        member: NodeKey,
        position: usize,
        case: String,
        scratch: &Scratch<'_>,
    ) -> Result<Self, Stop> {
        let declaration_key = scratch.node(&declaration.key)?;
        let members = Arc::clone(&declaration.members);
        let variant = VariantId::construct(
            declaration_key.clone(),
            scratch.text(&case)?,
            scratch.bounds(),
            scratch.storage(),
        )?;
        Ok(Self {
            variant,
            declaration: declaration_key,
            member,
            ordered: declaration.ordered,
            members,
            position,
            case,
        })
    }

    /// A copy whose every owned part is reserved from the scratch.
    #[implements("FR-137-AC-4")]
    pub(crate) fn copy(&self, scratch: &Scratch<'_>) -> Result<Self, Stop> {
        Ok(Self {
            variant: scratch.variant(&self.variant)?,
            declaration: scratch.node(&self.declaration)?,
            member: scratch.node(&self.member)?,
            ordered: self.ordered,
            members: Arc::clone(&self.members),
            position: self.position,
            case: scratch.text(&self.case)?,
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
        self.variant.clone()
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
        Self(Arc::new(OrderedIndex::default()))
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
    pub(crate) fn empty(scratch: &Scratch<'_>) -> Result<Self, Stop> {
        scratch.shared(OrderedIndex::default()).map(Self)
    }

    /// Borrow the actual member under the caller's bounds; no VariantId is copied.
    /// # Errors
    /// Returns the kernel stop of a cancelled operation.
    #[implements("FR-137-AC-1", "FR-137-AC-5")]
    pub fn resolve(
        &self,
        variant: &VariantId,
        bounds: &Bounds,
        storage: &StorageBudget,
    ) -> Result<Option<&EnumValue>, Stop> {
        self.resolve_in(variant, &Scratch::new(bounds, storage))
    }

    #[implements("FR-137-AC-1", "FR-137-AC-5")]
    pub(crate) fn resolve_in(
        &self,
        variant: &VariantId,
        scratch: &Scratch<'_>,
    ) -> Result<Option<&EnumValue>, Stop> {
        scratch.get(&self.0, variant)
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
    /// cloning or key reconstruction. Metered callers admit acquisition and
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

    /// A fresh owner holding a copy of every row, each reserved from the
    /// scratch before it grows.
    #[implements("FR-137-AC-4", "FR-137-AC-5")]
    pub(crate) fn copy_in(&self, scratch: &Scratch<'_>) -> Result<Self, Stop> {
        let copied = self.0.try_copy_with(
            &mut || scratch.poll(),
            &mut |key, value| Ok((scratch.variant(key)?, value.copy(scratch)?)),
            |entries, additional| scratch.reserve(entries, additional),
        )?;
        scratch.shared(copied).map(Self)
    }

    #[implements("FR-137-AC-3", "FR-137-AC-4", "FR-137-AC-5")]
    pub(crate) fn record_materialized(
        &mut self,
        variant: &VariantId,
        scratch: &Scratch<'_>,
        build: impl FnOnce() -> Result<EnumValue, Stop>,
    ) -> Result<(), Stop> {
        self.record_candidate(
            variant,
            scratch,
            &mut |left, right| scratch.compare(left, *right),
            |variant| Ok((scratch.variant(variant)?, build()?)),
        )
    }

    #[implements("FR-136-AC-5", "FR-137-AC-3", "FR-137-AC-4", "FR-137-AC-5")]
    fn record_candidate<C>(
        &mut self,
        candidate: C,
        scratch: &Scratch<'_>,
        compare: &mut impl FnMut(&VariantId, &C) -> Result<core::cmp::Ordering, Stop>,
        build: impl FnOnce(C) -> Result<(VariantId, EnumValue), Stop>,
    ) -> Result<(), Stop> {
        scratch.poll()?;
        if let Some(index) = Arc::get_mut(&mut self.0) {
            index.insert_candidate(
                candidate,
                &mut |_| scratch.poll(),
                compare,
                |entries| scratch.reserve(entries, 1),
                build,
                crate::declaration::ExistingEntry::Replace,
            )?;
            return Ok(());
        }
        let mut detached = self.0.try_copy_with(
            &mut || scratch.poll(),
            &mut |key, value| {
                let key = scratch.variant(key)?;
                Ok((key, value.copy(scratch)?))
            },
            |entries, additional| scratch.reserve(entries, additional),
        )?;
        detached.insert_candidate(
            candidate,
            &mut |_| scratch.poll(),
            compare,
            |entries| scratch.reserve(entries, 1),
            build,
            crate::declaration::ExistingEntry::Replace,
        )?;
        let root = scratch.shared(detached)?;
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
    /// # Errors
    /// The kernel stop of a cancelled operation or a denied growth; the index is unchanged.
    #[implements("FR-136-AC-2", "FR-136-AC-5", "FR-137-AC-6")]
    pub fn record(
        &mut self,
        member: EnumValue,
        bounds: &Bounds,
        storage: &StorageBudget,
    ) -> Result<(), Stop> {
        self.record_in(member, &Scratch::new(bounds, storage))
    }

    #[implements("FR-136-AC-2", "FR-137-AC-4", "FR-137-AC-6")]
    pub(crate) fn record_in(
        &mut self,
        member: EnumValue,
        scratch: &Scratch<'_>,
    ) -> Result<(), Stop> {
        self.record_candidate(
            (member.variant.clone(), member),
            scratch,
            &mut |left, right| scratch.compare(left, &right.0),
            Ok,
        )
    }

    /// The sub-index holding only the entries named by `variants`, silently
    /// skipping any this index never recorded. `declaration::
    /// CheckedEquality` uses this to retain, inside a checked
    /// `Enum`-scheduled equality node, only the compared operands' own enum
    /// declaration -- an `EnumShape::variants()` iterator -- rather than a
    /// clone of the whole package's enum-member index.
    /// # Errors
    /// The kernel stop of a cancelled operation or a denied growth.
    #[implements("FR-137-AC-4", "FR-137-AC-5")]
    pub fn filtered(
        &self,
        variants: impl IntoIterator<Item = VariantId>,
        bounds: &Bounds,
        storage: &StorageBudget,
    ) -> Result<Self, Stop> {
        let scratch = Scratch::new(bounds, storage);
        let mut filtered = Self::empty(&scratch)?;
        for variant in variants {
            scratch.poll()?;
            if let Some(member) = self.resolve_in(&variant, &scratch)? {
                filtered.record_in(member.copy(&scratch)?, &scratch)?;
            }
        }
        Ok(filtered)
    }
}

/// Compare two enum values. Differing admitted declaration keys, ordered flags
/// or complete member lists, and ordering over an unordered declaration, are
/// ill-typed.
///
/// # Errors
/// A cancelled or bounded operation is the `Stopped` outcome with the kernel
/// stop unchanged; ordinary eligibility is the error.
#[implements("FR-137-AC-1", "FR-137-AC-6")]
pub fn compare_enum(
    operator: ComparisonOperator,
    left: &EnumValue,
    right: &EnumValue,
    bounds: &Bounds,
    storage: &StorageBudget,
) -> Result<Outcome<bool>, IllTyped> {
    match compare_enum_in(operator, left, right, &Scratch::new(bounds, storage)) {
        Ok(Ok(holds)) => Ok(Outcome::Completed(holds)),
        Ok(Err(ill_typed)) => Err(ill_typed),
        Err(stop) => Ok(Outcome::Stopped(stop)),
    }
}

#[implements("FR-137-AC-1", "FR-137-AC-5")]
fn same_member_lists(
    left: &Arc<Vec<String>>,
    right: &Arc<Vec<String>>,
    scratch: &Scratch<'_>,
) -> Result<bool, Stop> {
    scratch.poll()?;
    if left.len() != right.len() {
        return Ok(false);
    }
    if Arc::ptr_eq(left, right) {
        return Ok(true);
    }
    for position in 0..left.len() {
        if !scratch
            .compare(left[position].as_str(), right[position].as_str())?
            .is_eq()
        {
            return Ok(false);
        }
    }
    Ok(true)
}

#[implements("FR-137-AC-1", "FR-137-AC-5")]
pub(crate) fn compare_enum_in(
    operator: ComparisonOperator,
    left: &EnumValue,
    right: &EnumValue,
    scratch: &Scratch<'_>,
) -> Result<Result<bool, IllTyped>, Stop> {
    if !scratch
        .compare(&left.declaration, &right.declaration)?
        .is_eq()
    {
        return Ok(Err(IllTyped {
            cause: IllTypedCause::DistinctEnumDeclarations,
        }));
    }
    if left.ordered != right.ordered || !same_member_lists(&left.members, &right.members, scratch)?
    {
        return Ok(Err(IllTyped {
            cause: IllTypedCause::DistinctEnumDeclarations,
        }));
    }
    if operator.is_ordering() && !left.ordered {
        return Ok(Err(IllTyped {
            cause: IllTypedCause::UnorderedEnumOrdering,
        }));
    }
    let ordering = if operator.is_ordering() {
        scratch.poll()?;
        left.position.cmp(&right.position)
    } else {
        scratch.compare(&left.member, &right.member)?
    };
    Ok(Ok(operator.holds(ordering)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    use filament_exact::{Cancel, CancelCause, PhysicalStop, StorageClass, ValueLimits};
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
        let ordered = declare(key(1), true, cases(&["Z", "A"])).unwrap();
        let model = EnumDeclaration::model_owned(key(2), cases(&["Gold Plus", "é"])).unwrap();
        let mut index = EnumMemberIndex::default();
        for (declaration, case, member) in [
            (&model, "é", 6),
            (&ordered, "Z", 3),
            (&model, "Gold Plus", 5),
            (&ordered, "A", 4),
        ] {
            record(
                &mut index,
                declaration.test_member(case, key(member)).unwrap(),
            );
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
        let variant = variant_of(key(1), "A").unwrap();
        let old = member_of(&pin, &variant).unwrap();
        let members = old
            .pin_declaration_members_with_admission(&mut || Ok::<_, ()>(()))
            .unwrap();
        let replacement = declare(key(1), true, cases(&["Z", "A"]))
            .unwrap()
            .test_member("A", key(9))
            .unwrap();
        record(&mut modified, replacement);
        assert!(!modified.shares_storage_with(&pin));
        assert!(original.shares_storage_with(&pin));
        assert_eq!(member_of(&pin, &variant).unwrap().member_ref(), &key(4));
        assert_eq!(
            member_of(&modified, &variant).unwrap().member_ref(),
            &key(9)
        );
        let unchanged = variant_of(key(1), "Z").unwrap();
        assert!(Arc::ptr_eq(
            member_of(&modified, &unchanged)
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
        let filtered = modified
            .filtered(
                [variant_of(key(1), "A").unwrap()],
                &bounds(),
                &storage(1 << 20),
            )
            .unwrap();
        assert_eq!(filtered.entries().count(), 1);
        assert_eq!(filtered.entries().next().unwrap().1.member_ref(), &key(9));
    }

    fn declare(
        key: NodeKey,
        ordered: bool,
        members: Vec<String>,
    ) -> Result<EnumDeclaration, InvalidSemanticGraph> {
        EnumDeclaration::new(key, ordered, members, &bounds(), &storage(1 << 20))
            .expect("generous bounds")
    }

    trait TestMember {
        fn test_member(
            &self,
            case: &str,
            member: NodeKey,
        ) -> Result<EnumValue, InvalidSemanticGraph>;
    }

    impl TestMember for EnumDeclaration {
        fn test_member(
            &self,
            case: &str,
            member: NodeKey,
        ) -> Result<EnumValue, InvalidSemanticGraph> {
            self.member(case, member, &bounds(), &storage(1 << 20))
                .expect("generous bounds")
        }
    }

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

    fn variant_of(owner: NodeKey, case: &str) -> Result<VariantId, Stop> {
        VariantId::construct(owner, case.into(), &bounds(), &storage(1 << 20))
    }

    fn member_of<'i>(index: &'i EnumMemberIndex, variant: &VariantId) -> Option<&'i EnumValue> {
        index
            .resolve(variant, &bounds(), &storage(1 << 20))
            .expect("generous bounds")
    }

    fn record(index: &mut EnumMemberIndex, member: EnumValue) {
        index
            .record(member, &bounds(), &storage(1 << 20))
            .expect("generous bounds");
    }

    fn storage(bound: u64) -> StorageBudget {
        StorageBudget::new(StorageClass::Workspace, bound)
    }

    #[trace("FR-136-AC-2", "FR-136-AC-4", "FR-137-AC-6")]
    #[test]
    fn detachment_is_transactional_at_every_storage_bound() {
        fn replacement() -> (VariantId, EnumValue) {
            let value = declare(key(1), true, cases(&["Z", "A"]))
                .unwrap()
                .test_member("A", key(9))
                .unwrap();
            (value.variant(), value)
        }
        let original = indexed_cases();
        let bounds = bounds();
        let mut passed_at = None;
        for bytes in 0..4096_u64 {
            let budget = storage(bytes);
            let mut changed = original.clone();
            let (_, value) = replacement();
            let result = changed.record_in(value, &Scratch::new(&bounds, &budget));
            assert_eq!(budget.live(), 0, "every lease is released");
            if result.is_ok() {
                passed_at = Some(bytes);
                assert!(!changed.shares_storage_with(&original));
                assert_eq!(
                    member_of(&changed, &variant_of(key(1), "A").unwrap())
                        .unwrap()
                        .member_ref(),
                    &key(9)
                );
                break;
            }
            assert!(matches!(
                result,
                Err(Stop::Physical(PhysicalStop::WorkspaceLimit { .. }))
            ));
            assert!(
                changed.shares_storage_with(&original),
                "a denied detached root is never published"
            );
            assert_eq!(changed, original);
        }
        assert!(passed_at.is_some());
    }

    #[trace("FR-136-AC-4")]
    #[test]
    fn a_cancelled_record_leaves_the_index_unchanged() {
        let original = indexed_cases();
        let bounds = bounds();
        bounds.cancel().cancel(CancelCause::Requested);
        let budget = storage(1 << 20);
        let mut changed = original.clone();
        let value = declare(key(1), true, cases(&["Z", "A"]))
            .unwrap()
            .test_member("A", key(9))
            .unwrap();
        assert_eq!(
            changed.record_in(value, &Scratch::new(&bounds, &budget)),
            Err(Stop::Cancelled {
                cause: CancelCause::Requested
            })
        );
        assert!(changed.shares_storage_with(&original));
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
            .map(|(declaration, _, case, _, _, _)| variant_of(declaration.clone(), case).unwrap())
            .collect();
        let resolved: Vec<_> = variants
            .iter()
            .map(|variant| member_of(&index, variant).unwrap())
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
                declare(key(1), false, members),
                refused(SemanticGraphCause::NonCanonicalPreimage)
            );
        }
        assert_eq!(
            declare(key(1), false, cases(&["Ready", "Done"])),
            refused(SemanticGraphCause::UnsortedUnorderedMembers)
        );
        let ordered = declare(key(1), true, cases(&["Ready", "Done"])).unwrap();
        assert!(ordered.is_ordered());
        assert_eq!(ordered.key(), key(1));
        assert_eq!(ordered.members(), cases(&["Ready", "Done"]).as_slice());
    }

    #[test]
    fn a_member_carries_its_declaration_position_and_case() {
        let status = declare(key(1), true, cases(&["Ready", "Done"])).unwrap();
        let done = status.test_member("Done", key(3)).unwrap();
        assert_eq!(done.declaration(), key(1));
        assert_eq!(done.member(), key(3));
        assert_eq!(done.position(), 1);
        assert!(done.is_ordered());
        assert_eq!(done.case(), "Done");
        assert_eq!(
            status.test_member("Closed", key(4)).unwrap_err().cause,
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
            let value = declaration.test_member(case, key(10 + rank as u8)).unwrap();
            assert_eq!(value.case(), case.as_str());
            assert_eq!(value.position(), rank);
            assert_eq!(value.declaration(), key(1));
            assert!(!value.is_ordered());
        }
        assert_eq!(
            declaration
                .test_member("gold plus", key(9))
                .unwrap_err()
                .cause,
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
        let left = first.test_member("Gold Plus", key(5)).unwrap();
        let right = second.test_member("Gold Plus", key(5)).unwrap();
        assert_eq!(left, right);
        assert_eq!(left.variant(), right.variant());
        let other = first.test_member("Silver", key(6)).unwrap();
        assert_ne!(left, other);
        let mut index = EnumMemberIndex::default();
        record(&mut index, left.clone());
        record(&mut index, other.clone());
        assert_eq!(member_of(&index, &left.variant()), Some(&left));
        assert_eq!(
            member_of(&index, &other.variant()).unwrap().case(),
            "Silver"
        );
        let (bounds, budget) = (bounds(), storage(1 << 20));
        assert_eq!(
            compare_enum(ComparisonOperator::Equal, &left, &right, &bounds, &budget),
            Ok(Outcome::Completed(true))
        );
        assert_eq!(
            compare_enum(ComparisonOperator::Less, &left, &other, &bounds, &budget),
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
                declare(key(1), false, members),
                refused(SemanticGraphCause::NonCanonicalPreimage)
            );
        }
        assert!(!is_member_list(&cases(&["Gold Plus"]), &bounds(), &storage(1 << 20)).unwrap());
    }

    #[trace("FR-131-AC-1", "FR-131-AC-2", "FR-131-AC-3", "FR-131-AC-4")]
    #[test]
    fn enum_comparison_requires_equal_admitted_declaration_structure() {
        let original = declare(key(1), true, cases(&["A", "B"])).unwrap();
        let changed = declare(key(1), true, cases(&["A", "C"])).unwrap();
        let reordered = declare(key(1), true, cases(&["B", "A"])).unwrap();
        let other_owner = declare(key(2), true, cases(&["A", "B"])).unwrap();
        let unordered = declare(key(1), false, cases(&["A", "B"])).unwrap();
        let equal = declare(key(1), true, cases(&["A", "B"])).unwrap();
        let left = original.test_member("A", key(3)).unwrap();
        assert_eq!(left.declaration_members(), cases(&["A", "B"]).as_slice());
        let bounds = bounds();
        let budget = storage(1 << 20);

        for declaration in [&changed, &reordered, &other_owner, &unordered] {
            let right = declaration.test_member("A", key(3)).unwrap();
            assert_eq!(
                compare_enum(ComparisonOperator::Equal, &left, &right, &bounds, &budget),
                Err(IllTyped {
                    cause: IllTypedCause::DistinctEnumDeclarations
                })
            );
        }
        let unordered_value = unordered.test_member("A", key(3)).unwrap();
        assert_eq!(
            compare_enum(
                ComparisonOperator::Less,
                &left,
                &unordered_value,
                &bounds,
                &budget
            ),
            Err(IllTyped {
                cause: IllTypedCause::DistinctEnumDeclarations
            })
        );

        let right = equal.test_member("A", key(3)).unwrap();
        assert_eq!(
            compare_enum(ComparisonOperator::Equal, &left, &right, &bounds, &budget),
            Ok(Outcome::Completed(true))
        );
        let later = equal.test_member("B", key(4)).unwrap();
        assert_eq!(
            compare_enum(ComparisonOperator::Less, &left, &later, &bounds, &budget),
            Ok(Outcome::Completed(true))
        );
        assert_eq!(budget.live(), 0);
    }

    #[trace("FR-131-AC-1")]
    #[test]
    fn a_cancelled_comparison_reports_the_cancel_cause_unchanged() {
        let declaration = declare(key(1), true, cases(&["A", "B"])).unwrap();
        let left = declaration.test_member("A", key(3)).unwrap();
        for cause in [CancelCause::Requested, CancelCause::Deadline] {
            let bounds = bounds();
            bounds.cancel().cancel(cause);
            let budget = storage(1 << 20);
            assert_eq!(
                compare_enum(ComparisonOperator::Equal, &left, &left, &bounds, &budget),
                Ok(Outcome::Stopped(Stop::Cancelled { cause }))
            );
        }
    }
}
