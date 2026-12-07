//! The front door: the trait a VIP implements on its sequencer to make the
//! model's accesses with its own BFM.

use std::future::Future;
use std::pin::Pin;

use verald_tb_core::{Sequencer, SequencerHandle};
use verald_tb_runtime::TestError;

use crate::access::RalAccess;
use crate::value::RalValue;

/// A sequencer the model's accesses go through. The VIP makes the access
/// with its own BFM, splitting the register into its transfers
/// (`access.beats(n)`) and gathering a read's data; an error response is
/// `access.status = Status::Error`, not an `Err`.
pub trait RalFrontdoor: Sequencer {
    async fn ral_access(
        sequencer: &SequencerHandle<Self>,
        access: &mut RalAccess<'_>,
    ) -> Result<(), TestError>;

    /// The value of `V` from words, least significant first.
    fn from_words<V: RalValue>(words: &[u64]) -> V {
        V::from_words(words)
    }

    /// `value` in words, least significant first.
    fn to_words<V: RalValue>(value: &V) -> V::Words {
        value.to_words()
    }
}

/// A future the type-erased API returns.
pub type LocalFuture<'a, T> = Pin<Box<dyn Future<Output = T> + 'a>>;

/// A sequencer the model's accesses go through, its type erased: what a
/// register listed by `HasRegs` is accessed through. `&seqr` coerces to it.
pub trait AnyFrontdoor {
    #[doc(hidden)]
    fn __ral_access<'a>(
        &'a self,
        access: &'a mut RalAccess<'_>,
    ) -> LocalFuture<'a, Result<(), TestError>>;
}

impl<S: RalFrontdoor> AnyFrontdoor for SequencerHandle<S> {
    fn __ral_access<'a>(
        &'a self,
        access: &'a mut RalAccess<'_>,
    ) -> LocalFuture<'a, Result<(), TestError>> {
        Box::pin(S::ral_access(self, access))
    }
}

/// What an access goes through: a sequencer, typed or its type erased.
pub(crate) trait Door {
    async fn ral_access(&self, access: &mut RalAccess<'_>) -> Result<(), TestError>;
}

impl<S: RalFrontdoor> Door for SequencerHandle<S> {
    async fn ral_access(&self, access: &mut RalAccess<'_>) -> Result<(), TestError> {
        S::ral_access(self, access).await
    }
}

impl Door for dyn AnyFrontdoor + '_ {
    async fn ral_access(&self, access: &mut RalAccess<'_>) -> Result<(), TestError> {
        self.__ral_access(access).await
    }
}
