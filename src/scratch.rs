// SPDX-License-Identifier: AGPL-3.0-or-later
//! The caller's bounds and storage budget as seen by this crate's own
//! allocating helpers.
//!
//! One [`Scratch`] is the pair every public operation receives. Its methods
//! poll cancellation and reserve the logical byte size of a growth from the
//! storage budget before the growth is made. Every failure is the kernel
//! [`Stop`]: cancellation is `Cancelled`, a bound is `Physical(WorkspaceLimit)`,
//! and an allocator denial or unrepresentable size is `Physical(Allocation)` or
//! `Physical(Capacity)` with the size in bytes.

use crate::declaration::{ExistingEntry, OrderedIndex, StorageFailure};
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use core::alloc::Layout;
use core::cell::RefCell;
use core::sync::atomic::AtomicUsize;
use filament_exact::{
    Bounds, EffectiveId, Integer, Needed, NodeKey, PhysicalStop, Rational, Stop, StorageBudget,
    StorageLease, UnitId, Value, VariantId,
};
use ix_trace_rs::implements;
use triomphe::Arc;

impl From<StorageFailure> for Stop {
    fn from(failure: StorageFailure) -> Self {
        match failure {
            StorageFailure::Allocation(bytes) => Self::Physical(PhysicalStop::Allocation {
                requested_bytes: bytes,
            }),
            StorageFailure::Capacity => Self::Physical(PhysicalStop::Capacity {
                requested: Needed::Unrepresentable,
            }),
        }
    }
}

/// The caller's `Bounds` and `StorageBudget` for one operation. The scratch
/// owns one lease that covers every byte it has admitted; dropping the scratch
/// at the end of the operation releases them.
pub(crate) struct Scratch<'a> {
    bounds: &'a Bounds,
    storage: &'a StorageBudget,
    lease: RefCell<Option<StorageLease>>,
}

impl<'a> Scratch<'a> {
    #[implements("FR-137-AC-4")]
    pub(crate) fn new(bounds: &'a Bounds, storage: &'a StorageBudget) -> Self {
        Self {
            bounds,
            storage,
            lease: RefCell::new(None),
        }
    }

    pub(crate) fn bounds(&self) -> &'a Bounds {
        self.bounds
    }

    pub(crate) fn storage(&self) -> &'a StorageBudget {
        self.storage
    }

    /// Observe the original cancellation handle.
    #[implements("FR-137-AC-5")]
    pub(crate) fn poll(&self) -> Result<(), Stop> {
        self.bounds.poll()
    }

    /// Admit a growth of `bytes` against the live storage bound before it is
    /// made. The bytes stay reserved until this scratch is dropped.
    #[implements("FR-137-AC-4")]
    pub(crate) fn allocation(&self, bytes: usize) -> Result<(), Stop> {
        self.poll()?;
        let bytes = u64::try_from(bytes).map_err(|_| StorageFailure::Capacity)?;
        let mut slot = self.lease.borrow_mut();
        match slot.as_mut() {
            Some(lease) => {
                let total = lease
                    .bytes()
                    .checked_add(bytes)
                    .ok_or(StorageFailure::Capacity)?;
                lease.resize(total)
            }
            None => {
                *slot = Some(self.storage.reserve(bytes)?);
                Ok(())
            }
        }
    }

    #[implements("FR-137-AC-4")]
    pub(crate) fn reserve<T>(&self, values: &mut Vec<T>, additional: usize) -> Result<(), Stop> {
        let Some((additional, bytes)) =
            crate::declaration::native_growth::<T>(values.len(), values.capacity(), additional)?
        else {
            return Ok(());
        };
        // The old buffer is released by the growth, so only the difference is new.
        self.allocation(bytes - values.capacity() * core::mem::size_of::<T>())?;
        values
            .try_reserve_exact(additional)
            .map_err(|_| StorageFailure::Allocation(bytes))?;
        Ok(())
    }

    #[implements("FR-137-AC-4")]
    pub(crate) fn vector<T>(&self, count: usize) -> Result<Vec<T>, Stop> {
        let mut values = Vec::new();
        if count != 0 {
            self.reserve(&mut values, count)?;
        }
        Ok(values)
    }

    #[implements("FR-137-AC-4")]
    pub(crate) fn push<T>(&self, values: &mut Vec<T>, value: T) -> Result<(), Stop> {
        self.poll()?;
        self.reserve(values, 1)?;
        values.push(value);
        Ok(())
    }

    #[implements("FR-137-AC-4")]
    pub(crate) fn shared<T>(&self, value: T) -> Result<Arc<T>, Stop> {
        let bytes = Layout::new::<AtomicUsize>()
            .extend(Layout::new::<T>())
            .map_err(|_| StorageFailure::Capacity)?
            .0
            .pad_to_align()
            .size();
        self.allocation(bytes)?;
        Arc::try_new(value).map_err(|_| StorageFailure::Allocation(bytes).into())
    }

    #[implements("FR-137-AC-4")]
    pub(crate) fn boxed<T>(&self, value: T) -> Result<Box<T>, Stop> {
        let bytes = core::mem::size_of::<T>();
        if bytes != 0 {
            self.allocation(bytes)?;
        }
        trybox::or_drop(value).map_err(|_| StorageFailure::Allocation(bytes).into())
    }

    #[implements("FR-137-AC-4")]
    pub(crate) fn text(&self, text: &str) -> Result<String, Stop> {
        let mut copy = String::new();
        if !text.is_empty() {
            Layout::array::<u8>(text.len()).map_err(|_| StorageFailure::Capacity)?;
            self.allocation(text.len())?;
            copy.try_reserve_exact(text.len())
                .map_err(|_| StorageFailure::Allocation(text.len()))?;
            copy.push_str(text);
        }
        Ok(copy)
    }

    #[implements("FR-137-AC-4")]
    pub(crate) fn node(&self, key: &NodeKey) -> Result<NodeKey, Stop> {
        self.poll()?;
        Ok(key.clone())
    }

    #[implements("FR-137-AC-4")]
    pub(crate) fn variant(&self, key: &VariantId) -> Result<VariantId, Stop> {
        self.poll()?;
        Ok(key.clone())
    }

    #[implements("FR-137-AC-4")]
    pub(crate) fn effective(&self, key: &EffectiveId) -> Result<EffectiveId, Stop> {
        self.poll()?;
        Ok(key.clone())
    }

    #[implements("FR-137-AC-4")]
    pub(crate) fn unit_id(&self, value: &UnitId) -> Result<UnitId, Stop> {
        self.poll()?;
        Ok(value.clone())
    }

    #[implements("FR-137-AC-4")]
    pub(crate) fn integer(&self, value: &Integer) -> Result<Integer, Stop> {
        self.poll()?;
        match filament_exact::evaluate_integer_arithmetic(
            filament_exact::IntegerArithmetic::Add(value, &Integer::from(0_i128)),
            None,
            self.bounds,
            self.storage,
        ) {
            filament_exact::Outcome::Completed(copy) => Ok(copy),
            filament_exact::Outcome::Stopped(stop) => Err(stop),
        }
    }

    #[implements("FR-137-AC-4")]
    pub(crate) fn rational(&self, value: &Rational) -> Result<Rational, Stop> {
        value.checked_copy(self.bounds, self.storage)
    }

    #[implements("FR-137-AC-4")]
    pub(crate) fn constant_integer(&self, value: i128) -> Result<Integer, Stop> {
        self.poll()?;
        Ok(Integer::from(value))
    }

    #[implements("FR-137-AC-4")]
    pub(crate) fn constant_rational(&self, value: i64) -> Result<Rational, Stop> {
        self.integer_rational(self.constant_integer(i128::from(value))?)
    }

    #[implements("FR-137-AC-4")]
    pub(crate) fn integer_rational(&self, value: Integer) -> Result<Rational, Stop> {
        Rational::from_parts(&value, &Integer::from(1_i128), self.bounds, self.storage)
    }

    #[implements("FR-137-AC-2")]
    pub(crate) fn same_rational(&self, left: &Rational, right: &Rational) -> Result<bool, Stop> {
        self.poll()?;
        Ok(left == right)
    }

    #[implements("FR-137-AC-2")]
    pub(crate) fn same_type(
        &self,
        left: &filament_exact::ValueType,
        right: &filament_exact::ValueType,
    ) -> Result<bool, Stop> {
        self.poll()?;
        Ok(left == right)
    }

    #[implements("FR-137-AC-2")]
    pub(crate) fn compare_keys(
        &self,
        left: &Value,
        right: &Value,
    ) -> Result<Option<core::cmp::Ordering>, Stop> {
        filament_exact::compare_keys(left, right, self.bounds, self.storage)
    }

    #[implements("FR-137-AC-2")]
    pub(crate) fn compare<K: NativeKey + ?Sized>(
        &self,
        left: &K,
        right: &K,
    ) -> Result<core::cmp::Ordering, Stop> {
        self.poll()?;
        Ok(left.cmp(right))
    }

    #[implements("FR-137-AC-2")]
    pub(crate) fn get<'v, K: NativeKey, V>(
        &self,
        index: &'v OrderedIndex<K, V>,
        key: &K,
    ) -> Result<Option<&'v V>, Stop> {
        self.poll()?;
        index.get_with_comparison(key, &mut || self.poll(), &mut |left, right| {
            self.compare(left, right)
        })
    }

    #[implements("FR-137-AC-2")]
    pub(crate) fn same_index<K: NativeKey, V>(
        &self,
        left: &OrderedIndex<K, V>,
        right: &OrderedIndex<K, V>,
        same_value: &mut impl FnMut(&V, &V) -> Result<bool, Stop>,
    ) -> Result<bool, Stop> {
        left.same_with_comparison(
            right,
            &mut || self.poll(),
            &mut |a, b| self.compare(a, b).map(core::cmp::Ordering::is_eq),
            same_value,
        )
    }

    #[implements("FR-137-AC-3")]
    pub(crate) fn index<K: NativeKey, V>(
        &self,
        entries: Vec<(K, V)>,
        before_row: &mut impl FnMut(usize),
    ) -> Result<OrderedIndex<K, V>, Stop> {
        let count = entries.len();
        let mut source = entries.into_iter();
        let mut result = OrderedIndex::default();
        while !source.as_slice().is_empty() {
            before_row(count - source.len());
            self.poll()?;
            let (key, value) = source.next().expect("the original native row remains");
            self.insert(&mut result, key, value)?;
        }
        Ok(result)
    }

    #[implements("FR-137-AC-4")]
    pub(crate) fn insert<K: NativeKey, V>(
        &self,
        index: &mut OrderedIndex<K, V>,
        key: K,
        value: V,
    ) -> Result<Option<V>, Stop> {
        self.poll()?;
        index.insert_controlled(
            key,
            value,
            &mut |_| self.poll(),
            &mut |left, right| self.compare(left, right),
            |entries| self.reserve(entries, 1),
            ExistingEntry::Replace,
        )
    }

    /// Render an integer's decimal spelling within `bound` bytes.
    #[implements("FR-137-AC-4")]
    pub(crate) fn decimal_text(
        &self,
        value: &Integer,
    ) -> Result<filament_exact::DecimalText, Stop> {
        value.to_decimal_text(self.bounds, self.storage)
    }
}

/// Index-key comparison. Every key's order is its own `Ord`; an allocating
/// comparison never needs the caller's storage.
pub(crate) trait NativeKey: Ord {}
impl<K: Ord + ?Sized> NativeKey for K {}
