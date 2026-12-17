// SPDX-License-Identifier: AGPL-3.0-or-later
//! Original-caller admission shared by native semantic-value owners.

use crate::declaration::{
    ExistingEntry, OrderedIndex, StorageFailure, StorageRequest, StorageUnit,
};
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use core::alloc::Layout;
use core::cell::RefCell;
use core::sync::atomic::AtomicUsize;
use filament_exact::{
    compare_bytes_with_funding, compare_keys_with_funding, length_amount, EffectiveId,
    IdentityCopyError, NodeKey, ObjectReference, UnitId, Value, ValueFundingRequest, ValueRetention,
    ValueType, VariantId,
};
use ix_trace_rs::implements;
use triomphe::Arc;

pub(crate) enum FundingFailure<E> {
    Caller(E),
    Storage(StorageFailure),
}

impl<E> FundingFailure<E> {
    #[implements("FR-137-AC-5")]
    pub(crate) fn into_value(self) -> filament_exact::ValueFundingError<E> {
        match self {
            Self::Caller(cause) => filament_exact::ValueFundingError::Policy(cause),
            Self::Storage(StorageFailure::Allocation(request)) => {
                filament_exact::ValueFundingError::Allocation {
                    requested: request.amount(),
                }
            }
            Self::Storage(StorageFailure::Capacity(request)) => {
                filament_exact::ValueFundingError::Capacity {
                    requested: request.amount(),
                }
            }
        }
    }

    #[implements("FR-137-AC-5")]
    pub(crate) fn into_admission(self) -> crate::declaration::AdmissionWorkError<E> {
        match self {
            Self::Caller(error) => crate::declaration::AdmissionWorkError::Caller(error),
            Self::Storage(error) => {
                crate::declaration::AdmissionWorkError::Environment(error.into())
            }
        }
    }
}

pub(crate) enum FundedStop<E> {
    Funding(FundingFailure<E>),
    Semantic(crate::stop::Stop),
}
impl<E> From<FundingFailure<E>> for FundedStop<E> {
    #[implements("FR-137-AC-5")]
    fn from(error: FundingFailure<E>) -> Self {
        Self::Funding(error)
    }
}
impl<E> From<crate::stop::Stop> for FundedStop<E> {
    #[implements("FR-137-AC-5")]
    fn from(error: crate::stop::Stop) -> Self {
        Self::Semantic(error)
    }
}
impl<E> From<filament_exact::Incomplete> for FundedStop<E> {
    #[implements("FR-137-AC-5")]
    fn from(error: filament_exact::Incomplete) -> Self {
        Self::Semantic(error.into())
    }
}
impl<E> FundedStop<E> {
    #[implements("FR-137-AC-1", "FR-137-AC-5")]
    pub(crate) fn split<T>(
        result: Result<T, Self>,
    ) -> Result<Result<T, crate::stop::Stop>, FundingFailure<E>> {
        match result {
            Ok(value) => Ok(Ok(value)),
            Err(Self::Semantic(stop)) => Ok(Err(stop)),
            Err(Self::Funding(error)) => Err(error),
        }
    }
}

#[implements("FR-137-AC-6")]
pub(crate) fn semantic_permitting<T>(
    operation: impl FnOnce(
        &NativeFunding<'_, core::convert::Infallible>,
    ) -> Result<T, FundedStop<core::convert::Infallible>>,
) -> Result<T, crate::stop::Stop> {
    permitting(|funding| FundedStop::split(operation(funding)))
}

impl<E> From<StorageFailure> for FundingFailure<E> {
    #[implements("FR-106-AC-17")]
    fn from(failure: StorageFailure) -> Self {
        Self::Storage(failure)
    }
}

pub(crate) struct NativeFunding<'a, E> {
    before: RefCell<&'a mut dyn FnMut(ValueFundingRequest) -> Result<(), E>>,
    storage_route: StorageRoute,
}

#[derive(Clone, Copy)]
enum StorageRoute {
    Native,
    Attribute,
}

impl<'a, E> NativeFunding<'a, E> {
    #[implements("FR-106-AC-17")]
    pub(crate) fn new(before: &'a mut dyn FnMut(ValueFundingRequest) -> Result<(), E>) -> Self {
        Self {
            before: RefCell::new(before),
            storage_route: StorageRoute::Native,
        }
    }

    #[implements("FR-106-AC-17")]
    pub(crate) fn legacy(before: &'a mut impl FnMut(ValueFundingRequest) -> Result<(), E>) -> Self {
        let mut funding = Self::new(before);
        funding.storage_route = StorageRoute::Attribute;
        funding
    }

    #[implements("FR-106-AC-17")]
    pub(crate) fn attribute_storage_refusals(&self) -> bool {
        matches!(self.storage_route, StorageRoute::Attribute)
    }

    #[implements("FR-106-AC-17")]
    pub(crate) fn work(&self, amount: usize) -> Result<(), FundingFailure<E>> {
        self.request(ValueFundingRequest::Work {
            units: length_amount(amount),
        })
    }

    #[implements("FR-106-AC-17")]
    pub(crate) fn allocation(&self, bytes: usize) -> Result<(), FundingFailure<E>> {
        self.request(ValueFundingRequest::Reserve { bytes })
    }

    #[implements("FR-137-AC-4", "FR-137-AC-5")]
    pub(crate) fn initialize(
        &self,
        retention: ValueRetention,
        initialized_bytes: usize,
    ) -> Result<(), FundingFailure<E>> {
        self.request(ValueFundingRequest::InitializePayload {
            retention,
            initialized_bytes,
        })
    }

    #[implements("FR-137-AC-4", "FR-137-AC-5")]
    pub(crate) fn vector<T>(&self, count: usize) -> Result<Vec<T>, FundingFailure<E>> {
        let mut values = Vec::new();
        if count != 0 {
            Layout::array::<T>(count).map_err(|_| {
                StorageFailure::Capacity(StorageRequest::new(usize::MAX, StorageUnit::Bytes))
            })?;
            // Capacity has no initialized slots. Each subsequent push admits
            // its actual new slot after any fallible child construction.
            self.reserve(&mut values, count)?;
        }
        Ok(values)
    }

    #[implements("FR-137-AC-4", "FR-137-AC-5")]
    pub(crate) fn prepare_push<T>(&self, values: &mut Vec<T>) -> Result<(), FundingFailure<E>> {
        self.prepare_push_with_retention(values, ValueRetention::Kept)
    }

    #[implements("FR-137-AC-4", "FR-137-AC-5")]
    pub(crate) fn prepare_push_with_retention<T>(
        &self,
        values: &mut Vec<T>,
        retention: ValueRetention,
    ) -> Result<(), FundingFailure<E>> {
        self.work(1)?;
        // The native request contract grants initialization before associated
        // growth; a refused reserve retains that granted caller prefix.
        self.initialize(retention, core::mem::size_of::<T>())?;
        self.reserve(values, 1)
    }

    #[implements("FR-106-AC-17", "FR-137-AC-5")]
    pub(crate) fn compare<K: NativeKey + ?Sized>(
        &self,
        left: &K,
        right: &K,
    ) -> Result<core::cmp::Ordering, FundingFailure<E>> {
        left.compare_native(right, self)
    }

    #[implements("FR-106-AC-17", "FR-137-AC-5")]
    pub(crate) fn get<'v, K: NativeKey, V>(
        &self,
        index: &'v OrderedIndex<K, V>,
        key: &K,
    ) -> Result<Option<&'v V>, FundingFailure<E>> {
        self.work(1)?;
        index.get_with_comparison(key, &mut || self.work(1), &mut |left, right| {
            self.compare(left, right)
        })
    }

    #[implements("FR-106-AC-17")]
    pub(crate) fn request(&self, request: ValueFundingRequest) -> Result<(), FundingFailure<E>> {
        (self.before.borrow_mut())(request).map_err(FundingFailure::Caller)
    }

    #[implements("FR-106-AC-17")]
    pub(crate) fn native_failure(error: IdentityCopyError<FundingFailure<E>>) -> FundingFailure<E> {
        match error {
            IdentityCopyError::Policy(error) => error,
            IdentityCopyError::Allocation { requested } => FundingFailure::Storage(
                StorageFailure::Allocation(StorageRequest::new(requested, StorageUnit::Bytes)),
            ),
            IdentityCopyError::Capacity { requested } => FundingFailure::Storage(
                StorageFailure::Capacity(StorageRequest::new(requested, StorageUnit::Bytes)),
            ),
        }
    }

    #[implements("FR-137-AC-2", "FR-137-AC-5")]
    pub(crate) fn same_index<K: NativeKey, V>(
        &self,
        left: &OrderedIndex<K, V>,
        right: &OrderedIndex<K, V>,
        same_value: &mut impl FnMut(&V, &V) -> Result<bool, FundingFailure<E>>,
    ) -> Result<bool, FundingFailure<E>> {
        left.same_with_comparison(
            right,
            &mut || self.work(1),
            &mut |a, b| self.compare(a, b).map(core::cmp::Ordering::is_eq),
            same_value,
        )
    }

    #[implements("FR-137-AC-2", "FR-137-AC-5")]
    pub(crate) fn same_rational(
        &self,
        left: &filament_exact::Rational,
        right: &filament_exact::Rational,
    ) -> Result<bool, FundingFailure<E>> {
        left.same_with_funding(right, &mut |request| self.request(request))
            .map_err(Self::native_failure)
    }

    #[implements("FR-137-AC-4", "FR-137-AC-5")]
    pub(crate) fn numeric<T>(
        &self,
        operation: impl FnOnce(
            &mut NumericReservation<'_, '_, E>,
        ) -> Result<T, filament_exact::IntegerReserveError>,
    ) -> Result<T, FundingFailure<E>> {
        let mut reservation = NumericReservation {
            funding: self,
            failure: None,
        };
        let result = operation(&mut reservation);
        if let Some(error) = reservation.failure {
            return Err(error);
        }
        result.map_err(|error| match error {
            filament_exact::IntegerReserveError::Allocation { requested } => {
                StorageFailure::Allocation(StorageRequest::new(requested, StorageUnit::Bytes))
                    .into()
            }
            filament_exact::IntegerReserveError::Denied => {
                unreachable!("a numeric admission denial retains its original caller error")
            }
        })
    }

    #[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5", "FR-137-AC-6")]
    pub(crate) fn decimal_text(
        &self,
        value: &filament_exact::Integer,
        bound: usize,
    ) -> Result<Result<String, filament_exact::IntegerDecimalError>, FundingFailure<E>> {
        let mut reservation = NumericReservation {
            funding: self,
            failure: None,
        };
        let result = value.try_to_decimal_string_with_budget(bound, &mut reservation);
        if let Some(error) = reservation.failure {
            return Err(error);
        }
        match result {
            Ok(text) => Ok(Ok(text)),
            Err(filament_exact::IntegerDecimalBudgetError::Decimal(
                filament_exact::IntegerDecimalError::Allocation { requested },
            )) => Err(FundingFailure::Storage(StorageFailure::Allocation(
                StorageRequest::new(requested, StorageUnit::Bytes),
            ))),
            Err(filament_exact::IntegerDecimalBudgetError::Decimal(error)) => Ok(Err(error)),
            Err(filament_exact::IntegerDecimalBudgetError::Denied) => {
                unreachable!("a numeric admission denial retains its original caller error")
            }
        }
    }

    #[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5", "FR-137-AC-6")]
    pub(crate) fn canonical<T>(
        &self,
        operation: impl FnOnce(
            &mut dyn filament_canonical::Reservation,
        ) -> Result<T, filament_canonical::Error>,
    ) -> Result<Result<T, filament_canonical::Error>, FundingFailure<E>> {
        let mut reservation = CanonicalReservation {
            funding: self,
            failure: None,
        };
        let result = operation(&mut reservation);
        if let Some(error) = reservation.failure {
            return Err(error);
        }
        Ok(result)
    }

    #[implements("FR-137-AC-4", "FR-137-AC-5")]
    pub(crate) fn constant_integer(
        &self,
        value: i128,
    ) -> Result<filament_exact::Integer, FundingFailure<E>> {
        self.work(1)?;
        let limbs = (128 - value.unsigned_abs().leading_zeros())
            .max(1)
            .div_ceil(32) as usize;
        self.request(ValueFundingRequest::InitializeInteger {
            previous_limbs32: 0,
            initialized_limbs32: limbs,
        })?;
        Ok(filament_exact::Integer::from(value))
    }

    #[implements("FR-137-AC-4", "FR-137-AC-5")]
    pub(crate) fn constant_rational(
        &self,
        value: i64,
    ) -> Result<filament_exact::Rational, FundingFailure<E>> {
        let value = self.constant_integer(i128::from(value))?;
        self.integer_rational(value)
    }

    #[implements("FR-137-AC-4", "FR-137-AC-5", "FR-137-AC-6")]
    pub(crate) fn integer_rational(
        &self,
        value: filament_exact::Integer,
    ) -> Result<filament_exact::Rational, FundingFailure<E>> {
        // The public from_integer contract moves the admitted numerator and
        // initializes only its fixed canonical denominator, exactly one limb.
        self.work(1)?;
        self.request(ValueFundingRequest::InitializeInteger {
            previous_limbs32: 0,
            initialized_limbs32: 1,
        })?;
        Ok(filament_exact::Rational::from_integer(value))
    }

    #[implements("FR-137-AC-4", "FR-137-AC-5")]
    pub(crate) fn integer(
        &self,
        value: &filament_exact::Integer,
    ) -> Result<filament_exact::Integer, FundingFailure<E>> {
        let footprint = value.copy_footprint();
        let limbs = usize::try_from(value.magnitude_bits().div_ceil(32).max(1)).map_err(|_| {
            StorageFailure::Capacity(StorageRequest::new(usize::MAX, StorageUnit::Bytes))
        })?;
        if footprint.bytes == usize::MAX {
            return Err(StorageFailure::Capacity(StorageRequest::new(
                usize::MAX,
                StorageUnit::Bytes,
            ))
            .into());
        }
        self.work(limbs)?;
        self.request(ValueFundingRequest::InitializeInteger {
            previous_limbs32: 0,
            initialized_limbs32: limbs,
        })?;
        if footprint.bytes != 0 {
            self.allocation(footprint.bytes)?;
        }
        value.try_clone().map_err(|error| match error {
            filament_exact::IntegerCopyError::Allocation { requested } => {
                StorageFailure::Allocation(StorageRequest::new(requested, StorageUnit::Bytes))
                    .into()
            }
        })
    }

    #[implements("FR-137-AC-4", "FR-137-AC-5")]
    pub(crate) fn rational(
        &self,
        value: &filament_exact::Rational,
    ) -> Result<filament_exact::Rational, FundingFailure<E>> {
        self.numeric(|budget| value.try_clone_with_budget(budget))
    }

    #[implements("FR-137-AC-4", "FR-137-AC-5")]
    pub(crate) fn unit_id(&self, value: &UnitId) -> Result<UnitId, FundingFailure<E>> {
        self.numeric(|budget| value.try_clone_with_budget(budget))
    }

    #[implements("FR-137-AC-1", "FR-137-AC-5")]
    pub(crate) fn charge(
        &self,
        meter: &mut filament_exact::Meter,
        charge: filament_exact::Charge,
    ) -> Result<(), FundedStop<E>> {
        meter
            .charge_with_funding(charge, &mut |request| self.request(request))
            .map_err(Self::native_failure)??;
        Ok(())
    }

    #[implements("FR-106-AC-17")]
    pub(crate) fn compare_keys(
        &self,
        left: &Value,
        right: &Value,
    ) -> Result<Option<core::cmp::Ordering>, FundingFailure<E>> {
        compare_keys_with_funding(left, right, &mut |request| self.request(request))
            .map_err(Self::native_failure)
    }

    #[implements("FR-106-AC-17")]
    pub(crate) fn admits(
        &self,
        expected: &ValueType,
        value: &Value,
    ) -> Result<bool, FundingFailure<E>> {
        expected
            .admits_with_funding(value, &mut |request| self.request(request))
            .map_err(Self::native_failure)
    }

    #[implements("FR-106-AC-17")]
    pub(crate) fn same_type(
        &self,
        left: &ValueType,
        right: &ValueType,
    ) -> Result<bool, FundingFailure<E>> {
        left.same_with_funding(right, &mut |request| self.request(request))
            .map_err(Self::native_failure)
    }

    #[implements("FR-106-AC-17")]
    pub(crate) fn reserve<T>(
        &self,
        values: &mut Vec<T>,
        additional: usize,
    ) -> Result<(), FundingFailure<E>> {
        let bytes =
            additional
                .checked_mul(core::mem::size_of::<T>())
                .ok_or(StorageFailure::Capacity(StorageRequest::new(
                    usize::MAX,
                    StorageUnit::Bytes,
                )))?;
        let request = StorageRequest::new(bytes, StorageUnit::Bytes);
        let Some((additional, bytes)) = crate::declaration::native_growth::<T>(
            values.len(),
            values.capacity(),
            additional,
            request,
        )?
        else {
            return Ok(());
        };
        let request = StorageRequest::new(bytes, StorageUnit::Bytes);
        if !values.is_empty() {
            self.work(values.len())?;
        }
        self.allocation(bytes)?;
        values
            .try_reserve_exact(additional)
            .map_err(|_| StorageFailure::Allocation(request))?;
        Ok(())
    }

    #[implements("FR-106-AC-17")]
    pub(crate) fn push<T>(&self, values: &mut Vec<T>, value: T) -> Result<(), FundingFailure<E>> {
        self.prepare_push(values)?;
        values.push(value);
        Ok(())
    }

    #[implements("FR-106-AC-17")]
    pub(crate) fn push_with_retention<T>(
        &self,
        values: &mut Vec<T>,
        value: T,
        retention: ValueRetention,
    ) -> Result<(), FundingFailure<E>> {
        self.prepare_push_with_retention(values, retention)?;
        values.push(value);
        Ok(())
    }

    #[implements("FR-137-AC-4", "FR-137-AC-5", "FR-137-AC-6")]
    pub(crate) fn shared<T>(&self, value: T) -> Result<Arc<T>, FundingFailure<E>> {
        let bytes = Layout::new::<AtomicUsize>()
            .extend(Layout::new::<T>())
            .map_err(|_| {
                StorageFailure::Capacity(StorageRequest::new(usize::MAX, StorageUnit::Bytes))
            })?
            .0
            .pad_to_align()
            .size();
        self.work(1)?;
        self.allocation(bytes)?;
        Arc::try_new(value).map_err(|_| {
            StorageFailure::Allocation(StorageRequest::new(bytes, StorageUnit::Bytes)).into()
        })
    }

    #[implements("FR-137-AC-4", "FR-137-AC-5", "FR-137-AC-6")]
    pub(crate) fn boxed<T>(&self, value: T) -> Result<Box<T>, FundingFailure<E>> {
        let bytes = core::mem::size_of::<T>();
        self.work(1)?;
        if bytes != 0 {
            self.allocation(bytes)?;
        }
        trybox::or_drop(value).map_err(|_| {
            StorageFailure::Allocation(StorageRequest::new(bytes, StorageUnit::Bytes)).into()
        })
    }

    #[implements("FR-137-AC-6")]
    pub(crate) fn node(&self, key: &NodeKey) -> Result<NodeKey, FundingFailure<E>> {
        self.work(1)?;
        Ok(key.clone())
    }

    #[implements("FR-137-AC-6")]
    pub(crate) fn variant(&self, key: &VariantId) -> Result<VariantId, FundingFailure<E>> {
        let owner = self.node(key.owner())?;
        let case = self.text(key.case())?;
        Ok(VariantId::new(owner, case).expect("an admitted variant name is nonempty"))
    }

    #[implements("FR-106-AC-17")]
    pub(crate) fn text(&self, text: &str) -> Result<String, FundingFailure<E>> {
        let mut copy = String::new();
        if !text.is_empty() {
            let request = StorageRequest::new(text.len(), StorageUnit::Bytes);
            Layout::array::<u8>(text.len()).map_err(|_| StorageFailure::Capacity(request))?;
            self.work(text.len())?;
            self.initialize(ValueRetention::Kept, text.len())?;
            self.allocation(text.len())?;
            copy.try_reserve_exact(text.len())
                .map_err(|_| StorageFailure::Allocation(request))?;
            copy.push_str(text);
        }
        Ok(copy)
    }

    #[implements("FR-106-AC-17")]
    pub(crate) fn effective(&self, key: &EffectiveId) -> Result<EffectiveId, FundingFailure<E>> {
        key.try_clone_with_funding(&mut |request| self.request(request))
            .map_err(Self::native_failure)
    }

    #[implements("FR-137-AC-3", "FR-137-AC-4", "FR-137-AC-5")]
    pub(crate) fn index<K: NativeKey, V>(
        &self,
        entries: Vec<(K, V)>,
        before_row: &mut impl FnMut(usize),
    ) -> Result<OrderedIndex<K, V>, FundingFailure<E>> {
        let count = entries.len();
        let mut source = entries.into_iter();
        let mut result = OrderedIndex::default();
        while !source.as_slice().is_empty() {
            before_row(count - source.len());
            self.work(1)?;
            let (key, value) = source.next().expect("the original native row remains");
            self.insert(&mut result, key, value)?;
        }
        Ok(result)
    }

    #[implements("FR-106-AC-17")]
    pub(crate) fn insert<K: NativeKey, V>(
        &self,
        index: &mut OrderedIndex<K, V>,
        key: K,
        value: V,
    ) -> Result<Option<V>, FundingFailure<E>> {
        self.insert_with_retention(index, key, value, ValueRetention::Kept)
    }

    #[implements("FR-106-AC-17")]
    pub(crate) fn insert_with_retention<K: NativeKey, V>(
        &self,
        index: &mut OrderedIndex<K, V>,
        key: K,
        value: V,
        retention: ValueRetention,
    ) -> Result<Option<V>, FundingFailure<E>> {
        self.work(1)?;
        index.insert_controlled(
            key,
            value,
            &mut |amount| self.work(amount),
            &mut |left, right| self.compare(left, right),
            (|entries| self.reserve(entries, 1), &mut |bytes| self.initialize(retention, bytes)),
            ExistingEntry::Replace,
        )
    }
}

struct CanonicalReservation<'f, 'a, E> {
    funding: &'f NativeFunding<'a, E>,
    failure: Option<FundingFailure<E>>,
}
impl<E> filament_canonical::Reservation for CanonicalReservation<'_, '_, E> {
    #[implements("FR-137-AC-4", "FR-137-AC-5")]
    fn reserve(&mut self, bytes: usize) -> Result<(), filament_canonical::ReservationDenied> {
        self.request(filament_canonical::ReservationRequest::Capacity { bytes })
    }
    #[implements("FR-137-AC-4", "FR-137-AC-5")]
    fn request(
        &mut self,
        request: filament_canonical::ReservationRequest,
    ) -> Result<(), filament_canonical::ReservationDenied> {
        if self.failure.is_some() {
            return Err(filament_canonical::ReservationDenied);
        }
        let result = match request {
            filament_canonical::ReservationRequest::Capacity { bytes } => {
                self.funding.allocation(bytes)
            }
            filament_canonical::ReservationRequest::Work { units, .. } => self.funding.work(units),
            filament_canonical::ReservationRequest::Initialized { bytes, .. } => {
                self.funding.initialize(ValueRetention::Temporary, bytes)
            }
            _ => return Err(filament_canonical::ReservationDenied),
        };
        result.map_err(|error| {
            self.failure = Some(error);
            filament_canonical::ReservationDenied
        })
    }
}

pub(crate) struct NumericReservation<'f, 'a, E> {
    funding: &'f NativeFunding<'a, E>,
    failure: Option<FundingFailure<E>>,
}
impl<E> NumericReservation<'_, '_, E> {
    #[implements("FR-137-AC-5")]
    fn admit(
        &mut self,
        request: ValueFundingRequest,
    ) -> Result<(), filament_exact::ReservationDenied> {
        if self.failure.is_some() {
            return Err(filament_exact::ReservationDenied);
        }
        self.funding.request(request).map_err(|error| {
            self.failure = Some(error);
            filament_exact::ReservationDenied
        })
    }
}
impl<E> filament_exact::Reservation for NumericReservation<'_, '_, E> {
    #[implements("FR-137-AC-5")]
    fn reserve(&mut self, bytes: usize) -> Result<(), filament_exact::ReservationDenied> {
        self.admit(ValueFundingRequest::Reserve { bytes })
    }
    #[implements("FR-137-AC-5")]
    fn mechanical_work(&mut self, units: u64) -> Result<(), filament_exact::ReservationDenied> {
        self.admit(ValueFundingRequest::Work { units })
    }
    #[implements("FR-137-AC-4", "FR-137-AC-5")]
    fn initialize_integer(
        &mut self,
        previous_limbs32: usize,
        initialized_limbs32: usize,
    ) -> Result<(), filament_exact::ReservationDenied> {
        self.admit(ValueFundingRequest::InitializeInteger {
            previous_limbs32,
            initialized_limbs32,
        })
    }
    #[implements("FR-137-AC-4", "FR-137-AC-5")]
    fn initialize_payload(
        &mut self,
        retention: ValueRetention,
        initialized_bytes: usize,
    ) -> Result<(), filament_exact::ReservationDenied> {
        self.admit(ValueFundingRequest::InitializePayload {
            retention,
            initialized_bytes,
        })
    }
}
impl<E> filament_exact::IntegerDecimalBudget for NumericReservation<'_, '_, E> {
    #[implements("FR-137-AC-5")]
    fn work(&mut self, units: u64) -> Result<(), filament_exact::ReservationDenied> {
        self.admit(ValueFundingRequest::Work { units })
    }
}

/// Dispatch index-key comparison to its existing native owner; no fallible
/// route falls back to an opaque variable-sized `Ord` implementation.
pub(crate) trait NativeKey: Ord {
    fn compare_native<E>(
        &self,
        other: &Self,
        funding: &NativeFunding<'_, E>,
    ) -> Result<core::cmp::Ordering, FundingFailure<E>>;
}

impl NativeKey for NodeKey {
    #[implements("FR-137-AC-5", "FR-137-AC-6")]
    fn compare_native<E>(
        &self,
        other: &Self,
        funding: &NativeFunding<'_, E>,
    ) -> Result<core::cmp::Ordering, FundingFailure<E>> {
        self.compare_with_funding(other, &mut |request| funding.request(request))
            .map_err(NativeFunding::native_failure)
    }
}
impl NativeKey for EffectiveId {
    #[implements("FR-137-AC-5", "FR-137-AC-6")]
    fn compare_native<E>(
        &self,
        other: &Self,
        funding: &NativeFunding<'_, E>,
    ) -> Result<core::cmp::Ordering, FundingFailure<E>> {
        self.compare_with_funding(other, &mut |request| funding.request(request))
            .map_err(NativeFunding::native_failure)
    }
}
impl NativeKey for VariantId {
    #[implements("FR-137-AC-5", "FR-137-AC-6")]
    fn compare_native<E>(
        &self,
        other: &Self,
        funding: &NativeFunding<'_, E>,
    ) -> Result<core::cmp::Ordering, FundingFailure<E>> {
        self.compare_with_funding(other, &mut |request| funding.request(request))
            .map_err(NativeFunding::native_failure)
    }
}
impl NativeKey for ObjectReference {
    #[implements("FR-137-AC-5", "FR-137-AC-6")]
    fn compare_native<E>(
        &self,
        other: &Self,
        funding: &NativeFunding<'_, E>,
    ) -> Result<core::cmp::Ordering, FundingFailure<E>> {
        self.compare_with_funding(other, &mut |request| funding.request(request))
            .map_err(NativeFunding::native_failure)
    }
}
impl NativeKey for UnitId {
    #[implements("FR-137-AC-5", "FR-137-AC-6")]
    fn compare_native<E>(
        &self,
        other: &Self,
        funding: &NativeFunding<'_, E>,
    ) -> Result<core::cmp::Ordering, FundingFailure<E>> {
        self.compare_with_funding(other, &mut |request| funding.request(request))
            .map_err(NativeFunding::native_failure)
    }
}

impl NativeKey for str {
    #[implements("FR-137-AC-5", "FR-137-AC-6")]
    fn compare_native<E>(
        &self,
        other: &Self,
        funding: &NativeFunding<'_, E>,
    ) -> Result<core::cmp::Ordering, FundingFailure<E>> {
        compare_bytes_with_funding(self.as_bytes(), other.as_bytes(), &mut |request| {
            funding.request(request)
        })
        .map_err(NativeFunding::native_failure)
    }
}
impl NativeKey for String {
    #[implements("FR-137-AC-5", "FR-137-AC-6")]
    fn compare_native<E>(
        &self,
        other: &Self,
        funding: &NativeFunding<'_, E>,
    ) -> Result<core::cmp::Ordering, FundingFailure<E>> {
        self.as_str().compare_native(other.as_str(), funding)
    }
}
impl<K: NativeKey + ?Sized> NativeKey for &K {
    #[implements("FR-137-AC-5", "FR-137-AC-6")]
    fn compare_native<E>(
        &self,
        other: &Self,
        funding: &NativeFunding<'_, E>,
    ) -> Result<core::cmp::Ordering, FundingFailure<E>> {
        (**self).compare_native(*other, funding)
    }
}
impl NativeKey for usize {
    #[implements("FR-137-AC-5", "FR-137-AC-6")]
    fn compare_native<E>(
        &self,
        other: &Self,
        funding: &NativeFunding<'_, E>,
    ) -> Result<core::cmp::Ordering, FundingFailure<E>> {
        funding.work(1)?;
        Ok(self.cmp(other))
    }
}
impl<A: NativeKey, B: NativeKey> NativeKey for (A, B) {
    #[implements("FR-137-AC-5", "FR-137-AC-6")]
    fn compare_native<E>(
        &self,
        other: &Self,
        funding: &NativeFunding<'_, E>,
    ) -> Result<core::cmp::Ordering, FundingFailure<E>> {
        let first = funding.compare(&self.0, &other.0)?;
        if first.is_eq() {
            funding.compare(&self.1, &other.1)
        } else {
            Ok(first)
        }
    }
}

/// Existing infallible entry points share the controlled native owner while
/// retaining their global allocation-failure behavior.
#[implements("FR-137-AC-6")]
pub(crate) fn permitting<T>(
    operation: impl FnOnce(
        &NativeFunding<'_, core::convert::Infallible>,
    ) -> Result<T, FundingFailure<core::convert::Infallible>>,
) -> T {
    let mut permit = |_| Ok(());
    let funding = NativeFunding::new(&mut permit);
    match operation(&funding) {
        Ok(value) => value,
        Err(FundingFailure::Caller(never)) => match never {},
        Err(FundingFailure::Storage(StorageFailure::Allocation(request))) => {
            let layout = Layout::from_size_align(request.amount(), 1)
                .expect("native allocation layout was checked before reservation");
            alloc::alloc::handle_alloc_error(layout)
        }
        Err(FundingFailure::Storage(StorageFailure::Capacity(_))) => {
            panic!("native storage capacity overflow")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ix_trace_rs::trace;

    #[repr(align(64))]
    struct Aligned([u8; 3]);

    #[derive(Debug, Eq, PartialEq)]
    struct Stop(usize);

    #[trace("FR-137-AC-4", "FR-137-AC-5")]
    #[test]
    fn reserved_capacity_does_not_spend_the_written_prefix_initialization_budget() {
        let mut consumed = 8;
        let mut events = Vec::with_capacity(32);
        let mut before = |request| {
            events.push(request);
            if let ValueFundingRequest::InitializePayload { initialized_bytes, .. } = request {
                if consumed + initialized_bytes > 24 {
                    return Err(Stop(consumed));
                }
                consumed += initialized_bytes;
            }
            Ok(())
        };
        let funding = NativeFunding::new(&mut before);
        let mut values = funding.vector::<u64>(4).ok().unwrap();
        assert!(values.is_empty());
        assert_eq!(values.capacity(), 4);
        let mut result = None;
        let measured = allocation_counter::measure(|| {
            funding.push(&mut values, 11).ok().unwrap();
            funding.push(&mut values, 22).ok().unwrap();
            result = Some(funding.push(&mut values, 33));
        });
        assert!(matches!(
            result,
            Some(Err(FundingFailure::Caller(Stop(24))))
        ));
        assert_eq!(values, [11, 22]);
        assert_eq!(values.capacity(), 4);
        assert_eq!(
            measured.count_total, 0,
            "new slots use the reserved capacity"
        );
        assert_eq!(
            consumed, 24,
            "only two new slots extend the original prefix"
        );
        assert_eq!(events[0], ValueFundingRequest::Reserve { bytes: 32 });
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event, ValueFundingRequest::Reserve { .. }))
                .count(),
            1
        );
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(
                    event,
                    ValueFundingRequest::InitializePayload {
                        retention: ValueRetention::Kept,
                        initialized_bytes: 8
                    }
                ))
                .count(),
            3,
            "each attempted new slot has its own grant, including the refused third slot"
        );
    }

    #[trace("FR-137-AC-4", "FR-137-AC-5")]
    #[test]
    fn capacity_refusal_and_push_growth_keep_distinct_native_admission_prefixes() {
        let mut events = Vec::with_capacity(8);
        let mut before = |request| {
            events.push(request);
            match request {
                ValueFundingRequest::Reserve { .. } => Err(Stop(71)),
                _ => Ok(()),
            }
        };
        let funding = NativeFunding::new(&mut before);
        let mut result = None;
        let measured = allocation_counter::measure(|| {
            result = Some(funding.vector::<u64>(4));
        });
        assert!(matches!(
            result,
            Some(Err(FundingFailure::Caller(Stop(71))))
        ));
        assert_eq!(measured.count_total, 0);
        assert_eq!(events, [ValueFundingRequest::Reserve { bytes: 32 }]);

        events.clear();
        let mut before = |request| {
            events.push(request);
            match request {
                ValueFundingRequest::Reserve { .. } => Err(Stop(72)),
                _ => Ok(()),
            }
        };
        let funding = NativeFunding::new(&mut before);
        let mut values = Vec::<u64>::new();
        assert!(matches!(
            funding.push(&mut values, 9),
            Err(FundingFailure::Caller(Stop(72)))
        ));
        assert!(values.is_empty());
        assert_eq!(values.capacity(), 0);
        assert_eq!(events, [ValueFundingRequest::Work { units: 1 }, ValueFundingRequest::InitializePayload { retention: ValueRetention::Kept, initialized_bytes: 8 }, ValueFundingRequest::Reserve { bytes: 8 }],
            "the native push contract admits its one slot before associated allocation; a later denial does not refund that grant");
    }

    #[trace("FR-137-AC-4")]
    #[test]
    fn temporary_push_preserves_its_retention_role_in_the_funding_request() {
        let mut events = Vec::with_capacity(3);
        let mut before = |request| {
            events.push(request);
            Ok::<_, Stop>(())
        };
        let funding = NativeFunding::new(&mut before);
        let mut values = Vec::new();
        funding
            .push_with_retention(&mut values, 9_u64, ValueRetention::Temporary)
            .ok()
            .unwrap();
        assert_eq!(values, [9]);
        assert_eq!(
            events,
            [
                ValueFundingRequest::Work { units: 1 },
                ValueFundingRequest::InitializePayload {
                    retention: ValueRetention::Temporary,
                    initialized_bytes: 8,
                },
                ValueFundingRequest::Reserve { bytes: 8 },
            ]
        );
    }

    #[trace("FR-137-AC-4", "FR-137-AC-5")]
    #[test]
    fn native_index_copy_and_candidate_admit_parent_slots_after_child_success() {
        let mut source = OrderedIndex::default();
        source.insert(1_u64, 11_u64);
        source.insert(2_u64, 22_u64);
        source.insert(3_u64, 33_u64);
        let mut copied = Vec::with_capacity(3);
        let mut initialized = 0;
        let result = source.try_copy_with(
            &mut || Ok(()),
            &mut |key, value| {
                copied.push(*key);
                if *key == 2 {
                    Err(Stop(81))
                } else {
                    Ok((*key, *value))
                }
            },
            (
                |entries, count| {
                    entries.reserve_exact(count);
                    Ok(())
                },
                &mut |bytes| {
                    initialized += bytes;
                    Ok(())
                },
            ),
        );
        assert!(matches!(result, Err(Stop(81))));
        assert_eq!(copied, [1, 2], "the third child is never visited");
        assert_eq!(
            initialized,
            core::mem::size_of::<(u64, u64)>(),
            "only the first copied parent slot was written"
        );
        assert_eq!(
            source
                .iter()
                .map(|(key, value)| (*key, *value))
                .collect::<Vec<_>>(),
            [(1, 11), (2, 22), (3, 33)]
        );

        for candidate in [0_u64, 4] {
            let mut initialized = 0;
            let mut reserve = false;
            let result = source.insert_candidate(
                candidate,
                &mut |_| Ok(()),
                &mut |left, right| Ok(left.cmp(right)),
                (
                    |_| {
                        reserve = true;
                        Ok(())
                    },
                    &mut |bytes| {
                        initialized += bytes;
                        Ok(())
                    },
                ),
                |_| Err(Stop(82)),
                ExistingEntry::Keep,
            );
            assert!(matches!(result, Err(Stop(82))));
            assert_eq!(
                initialized, 0,
                "a failed child cannot claim an append or middle insertion slot"
            );
            assert!(!reserve, "failed construction stops before parent growth");
            assert_eq!(source.len(), 3);
        }
    }

    #[trace("FR-137-AC-4", "FR-137-AC-5", "FR-137-AC-6")]
    #[test]
    fn selected_sized_shared_box_and_text_owners_request_the_actual_native_blocks() {
        let mut events = Vec::with_capacity(16);
        let mut permit = |request| {
            events.push(request);
            Ok::<_, Stop>(())
        };
        let funding = NativeFunding::new(&mut permit);
        let mut result = None;
        let measured = allocation_counter::measure(|| {
            result = Some((
                funding.shared(Aligned([1, 2, 3])).ok().unwrap(),
                funding.boxed(Aligned([4, 5, 6])).ok().unwrap(),
                funding.text("original UTF-8 雪").ok().unwrap(),
            ));
        });
        let (shared, boxed, text) = result.unwrap();
        assert_eq!(shared.0, [1, 2, 3]);
        assert_eq!(boxed.0, [4, 5, 6]);
        assert_eq!(text, "original UTF-8 雪");
        let physical: Vec<_> = events
            .iter()
            .filter_map(|request| match request {
                ValueFundingRequest::Reserve { bytes } => Some(*bytes),
                _ => None,
            })
            .collect();
        assert_eq!(physical.len(), 3);
        assert_eq!(measured.count_total, 3);
        assert_eq!(measured.bytes_total, physical.iter().sum::<usize>() as u64,
            "the selected sized owners admit the allocator's actual blocks, including native alignment");

        for denied_at in 0..events.len() {
            let mut observed = Vec::with_capacity(events.len());
            let mut consumed = 17;
            let mut before = |request| {
                observed.push(request);
                if consumed == 17 + denied_at {
                    return Err(Stop(consumed));
                }
                consumed += 1;
                Ok(())
            };
            let funding = NativeFunding::new(&mut before);
            let mut result = None;
            let measured = allocation_counter::measure(|| {
                result = Some((|| {
                    let shared = funding.shared(Aligned([1, 2, 3]))?;
                    let boxed = funding.boxed(Aligned([4, 5, 6]))?;
                    let text = funding.text("original UTF-8 雪")?;
                    Ok::<_, FundingFailure<Stop>>((shared, boxed, text))
                })());
            });
            assert!(
                matches!(result.unwrap(), Err(FundingFailure::Caller(Stop(prefix))) if prefix == 17 + denied_at)
            );
            assert_eq!(consumed, 17 + denied_at);
            assert_eq!(observed, events[..=denied_at]);
            let granted = events[..denied_at]
                .iter()
                .filter_map(|request| match request {
                    ValueFundingRequest::Reserve { bytes } => Some(*bytes),
                    _ => None,
                });
            assert_eq!(measured.count_total, granted.clone().count() as u64);
            assert_eq!(
                measured.bytes_total,
                granted.sum::<usize>() as u64,
                "the declined or later action initializes no allocated native owner"
            );
        }
    }
}
