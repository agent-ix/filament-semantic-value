// SPDX-License-Identifier: AGPL-3.0-or-later
//! Original-caller control at the existing relationship materialization owner.

use alloc::vec::Vec;
use core::cell::RefCell;
use core::cmp::Ordering;
use filament_exact::{
    EffectiveId, ObjectReference, ValueFundingError, ValueFundingRequest, ValueRetention,
};
use ix_trace_rs::implements;

use crate::declaration::{
    AdmissionWorkError, EnvironmentFailure, OrderedIndex, ReservationPolicy, StorageFailure,
    StorageRequest, StorageUnit, TypeEnvironment,
};
use crate::native_funding::{FundingFailure, NativeFunding};

pub(super) trait Policy<K: Ord>: ReservationPolicy {
    #[implements("FR-138-AC-5", "FR-138-AC-6")]
    fn work(&self, _units: usize) -> Result<(), StorageFailure> {
        Ok(())
    }
    #[implements("FR-138-AC-5", "FR-138-AC-6")]
    fn keys(&self, left: &K, right: &K) -> Result<Ordering, StorageFailure> {
        Ok(left.cmp(right))
    }
    #[implements("FR-138-AC-5", "FR-138-AC-6")]
    fn effective(
        &self,
        left: &EffectiveId,
        right: &EffectiveId,
    ) -> Result<Ordering, StorageFailure> {
        Ok(left.cmp(right))
    }
    #[implements("FR-138-AC-5", "FR-138-AC-6")]
    fn copy_effective(&self, source: &EffectiveId) -> Result<EffectiveId, StorageFailure> {
        Ok(source.clone())
    }
    #[implements("FR-138-AC-5", "FR-138-AC-6")]
    fn references(
        &self,
        left: &ObjectReference,
        right: &ObjectReference,
    ) -> Result<Ordering, StorageFailure> {
        Ok(left.cmp(right))
    }
    #[implements("FR-138-AC-5", "FR-138-AC-6")]
    fn known(&self, types: &TypeEnvironment, key: &EffectiveId) -> Result<bool, StorageFailure> {
        Ok(types.object_type(key.clone()).is_some())
    }
    #[implements("FR-138-AC-5", "FR-138-AC-6")]
    fn conforms(
        &self,
        types: &TypeEnvironment,
        sub: &EffectiveId,
        sup: &EffectiveId,
    ) -> Result<bool, StorageFailure> {
        Ok(types.conforms(sub.clone(), sup.clone()))
    }
    #[implements("FR-138-AC-5", "FR-138-AC-6")]
    fn begin<I: IntoIterator>(&self, source: I) -> Result<I::IntoIter, StorageFailure> {
        self.work(1)?;
        Ok(source.into_iter())
    }
    #[implements("FR-138-AC-5", "FR-138-AC-6")]
    fn next<I: Iterator>(&self, source: &mut I) -> Result<Option<I::Item>, StorageFailure> {
        self.work(1)?;
        Ok(source.next())
    }
    #[implements("FR-138-AC-5", "FR-138-AC-6")]
    fn get<'a, V>(
        &self,
        index: &'a OrderedIndex<K, V>,
        key: &K,
    ) -> Result<Option<&'a V>, StorageFailure> {
        index.get_with_comparison(key, &mut || self.work(1), &mut |a, b| self.keys(a, b))
    }
    #[implements("FR-138-AC-5", "FR-138-AC-6")]
    fn insert<V>(
        &self,
        index: &mut OrderedIndex<K, V>,
        key: K,
        value: V,
    ) -> Result<(), StorageFailure> {
        index.insert_controlled(
            key,
            value,
            &mut |units| self.work(units),
            &mut |a, b| self.keys(a, b),
            (
                |entries| crate::declaration::reserve_elements(entries, 1, self),
                &mut |bytes| self.initialize_payload(ValueRetention::Kept, bytes),
            ),
            crate::declaration::ExistingEntry::Replace,
        )?;
        Ok(())
    }
    #[implements("FR-138-AC-5", "FR-138-AC-6")]
    fn push<T>(
        &self,
        values: &mut Vec<T>,
        value: T,
        retention: ValueRetention,
    ) -> Result<(), StorageFailure> {
        self.work(1)?;
        self.initialize_payload(retention, core::mem::size_of::<T>())?;
        crate::declaration::reserve_elements(values, 1, self)?;
        values.push(value);
        Ok(())
    }
}

pub(super) struct Legacy<'a, R>(pub &'a R);
impl<R: ReservationPolicy> ReservationPolicy for Legacy<'_, R> {
    #[implements("FR-138-AC-5", "FR-138-AC-6")]
    fn permit(&self, request: StorageRequest) -> bool {
        self.0.permit(request)
    }
    #[implements("FR-138-AC-5", "FR-138-AC-6")]
    fn check_request(&self, request: StorageRequest) -> Result<(), StorageFailure> {
        self.0.check_request(request)
    }
    #[implements("FR-138-AC-5", "FR-138-AC-6")]
    fn check_reservation(
        &self,
        request: StorageRequest,
        bytes: usize,
        moved: usize,
    ) -> Result<(), StorageFailure> {
        self.0.check_reservation(request, bytes, moved)
    }
    #[implements("FR-138-AC-5", "FR-138-AC-6")]
    fn initialize(&self, bytes: usize) -> Result<(), StorageFailure> {
        self.0.initialize(bytes)
    }
    #[implements("FR-138-AC-5", "FR-138-AC-6")]
    fn initialize_payload(
        &self,
        retention: ValueRetention,
        bytes: usize,
    ) -> Result<(), StorageFailure> {
        self.0.initialize_payload(retention, bytes)
    }
}
impl<K: Ord, R: ReservationPolicy> Policy<K> for Legacy<'_, R> {}

type KeyComparison<'a, K, E> = &'a mut dyn FnMut(&K, &K) -> Result<Ordering, E>;

pub(super) struct Controlled<'a, K, E> {
    funding: NativeFunding<'a, E>,
    compare: RefCell<KeyComparison<'a, K, E>>,
    failure: RefCell<Option<FundingFailure<E>>>,
}
impl<'a, K, E> Controlled<'a, K, E> {
    #[implements("FR-138-AC-5", "FR-138-AC-6")]
    pub fn new(
        before: &'a mut dyn FnMut(ValueFundingRequest) -> Result<(), E>,
        compare: &'a mut dyn FnMut(&K, &K) -> Result<Ordering, E>,
    ) -> Self {
        Self {
            funding: NativeFunding::new(before),
            compare: RefCell::new(compare),
            failure: RefCell::new(None),
        }
    }
    #[implements("FR-138-AC-5", "FR-138-AC-6")]
    fn admitted<T>(&self, result: Result<T, FundingFailure<E>>) -> Result<T, StorageFailure> {
        result.map_err(|failure| {
            self.failure.borrow_mut().get_or_insert(failure);
            StorageFailure::Allocation(StorageRequest::new(0, StorageUnit::Bytes))
        })
    }
    #[implements("FR-138-AC-5", "FR-138-AC-6")]
    fn query<T>(
        &self,
        result: Result<T, AdmissionWorkError<FundingFailure<E>>>,
    ) -> Result<T, StorageFailure> {
        let result = result.map_err(|failure| match failure {
            AdmissionWorkError::Caller(failure) => failure,
            AdmissionWorkError::Environment(EnvironmentFailure::Allocation(request)) => {
                FundingFailure::Storage(StorageFailure::Allocation(request))
            }
            AdmissionWorkError::Environment(EnvironmentFailure::Capacity(request)) => {
                FundingFailure::Storage(StorageFailure::Capacity(request))
            }
            AdmissionWorkError::Environment(
                EnvironmentFailure::Limit(_) | EnvironmentFailure::Refused(_),
            ) => unreachable!(
                "borrowed funded queries do not admit declarations or impose environment limits"
            ),
        });
        self.admitted(result)
    }
    #[implements("FR-138-AC-5", "FR-138-AC-6")]
    pub fn finish<T, S>(&self, result: Result<T, S>) -> Result<Result<T, S>, ValueFundingError<E>> {
        match self.failure.borrow_mut().take() {
            Some(failure) => Err(failure.into_value()),
            None => Ok(result),
        }
    }
}
impl<K, E> ReservationPolicy for Controlled<'_, K, E> {
    #[implements("FR-138-AC-5", "FR-138-AC-6")]
    fn permit(&self, _request: StorageRequest) -> bool {
        true
    }
    #[implements("FR-138-AC-5", "FR-138-AC-6")]
    fn check_reservation(
        &self,
        _request: StorageRequest,
        bytes: usize,
        moved: usize,
    ) -> Result<(), StorageFailure> {
        self.admitted(self.funding.work(moved))?;
        self.admitted(self.funding.allocation(bytes))
    }
    #[implements("FR-138-AC-5", "FR-138-AC-6")]
    fn initialize(&self, bytes: usize) -> Result<(), StorageFailure> {
        self.initialize_payload(ValueRetention::Kept, bytes)
    }
    #[implements("FR-138-AC-5", "FR-138-AC-6")]
    fn initialize_payload(
        &self,
        retention: ValueRetention,
        bytes: usize,
    ) -> Result<(), StorageFailure> {
        self.admitted(self.funding.initialize(retention, bytes))
    }
}
impl<K: Ord, E> Policy<K> for Controlled<'_, K, E> {
    #[implements("FR-138-AC-5", "FR-138-AC-6")]
    fn work(&self, units: usize) -> Result<(), StorageFailure> {
        self.admitted(self.funding.work(units))
    }
    #[implements("FR-138-AC-5", "FR-138-AC-6")]
    fn keys(&self, left: &K, right: &K) -> Result<Ordering, StorageFailure> {
        self.work(1)?;
        self.admitted((self.compare.borrow_mut())(left, right).map_err(FundingFailure::Caller))
    }
    #[implements("FR-138-AC-5", "FR-138-AC-6")]
    fn effective(
        &self,
        left: &EffectiveId,
        right: &EffectiveId,
    ) -> Result<Ordering, StorageFailure> {
        self.admitted(self.funding.compare(left, right))
    }
    #[implements("FR-138-AC-5", "FR-138-AC-6")]
    fn copy_effective(&self, source: &EffectiveId) -> Result<EffectiveId, StorageFailure> {
        self.admitted(self.funding.effective(source))
    }
    #[implements("FR-138-AC-5", "FR-138-AC-6")]
    fn references(
        &self,
        left: &ObjectReference,
        right: &ObjectReference,
    ) -> Result<Ordering, StorageFailure> {
        self.admitted(self.funding.compare(left, right))
    }
    #[implements("FR-138-AC-5", "FR-138-AC-6")]
    fn known(&self, types: &TypeEnvironment, key: &EffectiveId) -> Result<bool, StorageFailure> {
        self.query(
            types.object_type_with_funding(key, &mut |request| self.funding.request(request)),
        )
        .map(|value| value.is_some())
    }
    #[implements("FR-138-AC-5", "FR-138-AC-6")]
    fn conforms(
        &self,
        types: &TypeEnvironment,
        sub: &EffectiveId,
        sup: &EffectiveId,
    ) -> Result<bool, StorageFailure> {
        self.query(
            types.conforms_with_funding_ref(sub, sup, &mut |request| self.funding.request(request)),
        )
    }
}

#[implements("FR-138-AC-5", "FR-138-AC-6")]
pub(super) fn sort<T>(
    values: &mut [T],
    work: &mut impl FnMut(usize) -> Result<(), StorageFailure>,
    compare: &mut impl FnMut(&T, &T) -> Result<Ordering, StorageFailure>,
) -> Result<(), StorageFailure> {
    #[implements("FR-138-AC-5", "FR-138-AC-6")]
    fn sift<T>(
        values: &mut [T],
        mut root: usize,
        end: usize,
        work: &mut impl FnMut(usize) -> Result<(), StorageFailure>,
        compare: &mut impl FnMut(&T, &T) -> Result<Ordering, StorageFailure>,
    ) -> Result<(), StorageFailure> {
        loop {
            work(1)?;
            let Some(mut child) = root
                .checked_mul(2)
                .and_then(|value| value.checked_add(1))
                .filter(|child| *child < end)
            else {
                return Ok(());
            };
            if child + 1 < end && compare(&values[child], &values[child + 1])?.is_lt() {
                child += 1;
            }
            if !compare(&values[root], &values[child])?.is_lt() {
                return Ok(());
            }
            work(1)?;
            values.swap(root, child);
            root = child;
        }
    }
    work(1)?;
    for root in (0..values.len() / 2).rev() {
        sift(values, root, values.len(), work, compare)?;
    }
    for end in (1..values.len()).rev() {
        work(1)?;
        values.swap(0, end);
        sift(values, 0, end, work, compare)?;
    }
    Ok(())
}
