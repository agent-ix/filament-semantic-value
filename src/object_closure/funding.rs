// SPDX-License-Identifier: AGPL-3.0-or-later
//! Typed object-closure refusal staging through the shared native admission owner.

use super::{ObjectClosureCause, ObjectClosureRefusal};
use crate::declaration::{StorageFailure, StorageRequest};
use crate::native_funding::{FundingFailure, NativeFunding};
use filament_exact::ObjectReference;
use ix_trace_rs::implements;

/// The shared mechanical-work/native-block request from the value-operation owner.
pub use filament_exact::ValueFundingRequest as ObjectClosureRequest;

/// Construction stopped at the caller, an existing semantic refusal, or native storage.
#[derive(Debug, Eq, PartialEq, thiserror::Error)]
pub enum ObjectClosureFundingRefusal<E: core::error::Error> {
    /// The caller's original budget, cancellation or storage-admission error.
    #[error(transparent)]
    Caller(E),
    /// The existing closure refusal, including attribute storage causes.
    #[error(transparent)]
    Invalid(ObjectClosureRefusal<ObjectReference>),
    /// The allocator denied a representable native request.
    #[error("object closure allocation denied: {request:?}")]
    Allocation {
        /// The original amount and native unit requested at that site.
        request: StorageRequest,
    },
    /// Native size arithmetic or its allocation layout is not representable.
    #[error("object closure capacity exceeded: {request:?}")]
    Capacity {
        /// The original native request, using `usize::MAX` on byte arithmetic overflow.
        request: StorageRequest,
    },
}

impl<E: core::error::Error> From<FundingFailure<E>> for ObjectClosureFundingRefusal<E> {
    #[implements("FR-106-AC-17")]
    fn from(failure: FundingFailure<E>) -> Self {
        match failure {
            FundingFailure::Caller(error) => Self::Caller(error),
            FundingFailure::Storage(StorageFailure::Allocation(request)) => {
                Self::Allocation { request }
            }
            FundingFailure::Storage(StorageFailure::Capacity(request)) => {
                Self::Capacity { request }
            }
        }
    }
}

impl<E> NativeFunding<'_, E> {
    #[implements("FR-106-AC-17")]
    fn reference(&self, reference: &ObjectReference) -> Result<ObjectReference, FundingFailure<E>> {
        reference
            .try_clone_with_funding(&mut |request| self.request(request))
            .map_err(Self::native_failure)
    }

    #[implements("FR-106-AC-17")]
    pub(crate) fn refusal(
        &self,
        owner: &ObjectReference,
        cause: ObjectClosureCause<ObjectReference>,
    ) -> Result<ObjectClosureRefusal<ObjectReference>, FundingFailure<E>> {
        self.work(1)?;
        Ok(ObjectClosureRefusal {
            object: self.reference(owner)?,
            cause,
        })
    }

    #[implements("FR-106-AC-17")]
    pub(crate) fn dangling(
        &self,
        owner: &ObjectReference,
        target: &ObjectReference,
    ) -> Result<ObjectClosureRefusal<ObjectReference>, FundingFailure<E>> {
        self.work(1)?;
        let object = self.reference(owner)?;
        let target = self.reference(target)?;
        Ok(ObjectClosureRefusal {
            object,
            cause: ObjectClosureCause::DanglingReference(target),
        })
    }
}
