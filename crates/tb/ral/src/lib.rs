//! The register model (RAL) of Verald's testbench: a model of a design's
//! registers, reached typed (`model.register_0.bit_field_0`), accessed
//! through a VIP's sequencer (`RalFrontdoor`), and predicted from the
//! accesses themselves or from a monitor's. See `docs/ral-design.md` in the
//! repository for the design.

#![allow(async_fn_in_trait)]

// The macros' code names the crate by its path, in its own tests too.
extern crate self as verald_tb_ral;

mod access;
mod bind;
#[cfg(doctest)]
mod compile_fail;
mod error;
mod field;
pub mod field_types;
mod frontdoor;
mod hooks;
mod indirect;
mod model;
mod reg;
mod sequences;
mod subscriber;
mod value;
mod visit;

pub use access::{Beat, Beats, Direction, RalAccess, RalObserved, Status, from_words, to_words};
pub use error::{BuildError, RalError, RefError};
pub use field::{
    AnyFieldRef, BoundRef, FieldBase, FieldContext, FieldRef, FieldType, HasFieldBase, RefArg,
};
pub use frontdoor::{AnyFrontdoor, LocalFuture, RalFrontdoor};
pub use hooks::WriteOnce;
pub use indirect::{Indirect, IndirectElement};
pub use model::{Block, Mapped, NullBlock, Predicted, Prediction, RalModel, ReadCheck};
pub use reg::{DefaultReg, HasRegBase, Reg, RegBase, RegContext, RegType, Register, Rights};
pub use sequences::{BitBashSequence, HwResetSequence};
pub use subscriber::{RalModelRef, RalSubscriber};
pub use value::{RalValue, WordBuf};
pub use verald_tb_ral_macros::{block, field_type, ral_subscriber, reg, reg_type, regfile};
pub use visit::{BlockView, FieldView, HasRegs, RegFields, RegView};

/// The names a testbench usually needs.
pub mod prelude {
    pub use crate::{
        Direction, FieldType, HasFieldBase, Prediction, RalAccess, RalError, RalFrontdoor,
        RalModel, RalModelRef, RalObserved, RalSubscriber, ReadCheck, Status,
    };
}

#[doc(hidden)]
pub mod __private {
    pub use crate::bind::{Bind, RefFree, RegBind, bind_error, ref_free, stack};
    pub use crate::indirect::IndirectElements;
    pub use crate::model::{AddressMap, Placement, build_root, integrated, max_end, try_array};
    pub use crate::reg::{RawFieldVisitor, RegBuilder, ResetValue};
    pub use crate::subscriber::{HasRalModel, ModelOf};
    pub use bnum;
    pub use verald_tb_core::__private::DeclaredKind;
    pub use verald_tb_core::{Component, HasContext, Kind, ResetContext, RunContext, Subscriber};
    pub use verald_tb_runtime::TestError;
}
