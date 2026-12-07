//! A model's registers and their fields, their types erased: what the
//! built-in sequences are written with, and a user's sequences over every
//! register, as UVM's `get_registers` and `get_fields`.

use std::any::TypeId;

use crate::error::RalError;
use crate::frontdoor::{AnyFrontdoor, LocalFuture};
use crate::model::{NullBlock, RalModel};
use crate::reg::{Reg, Rights};

/// A node listing its registers, in declaration order: a block (an external
/// register's model included), a register file, a register, an indirect
/// register (its elements), an array of them. The macros implement it.
pub trait HasRegs {
    /// Its registers.
    fn regs(&self) -> Vec<&dyn RegView> {
        let mut out = Vec::new();
        self.__collect(&mut out);
        out
    }

    #[doc(hidden)]
    fn __collect<'a>(&'a self, out: &mut Vec<&'a dyn RegView>);
}

/// A block, its type erased: the model or a block in it, what the built-in
/// sequences run on (`&model` coerces to it). Its registers, and the
/// model's settings.
pub trait BlockView: RalModel + HasRegs {}

impl<T: RalModel + HasRegs> BlockView for T {}

/// A register type naming its fields' struct (`Register0Fields`): a
/// register, an indirect register or one of its elements, for what is told
/// apart by the register declared (the built-in sequences' `skip`).
pub trait RegFields {
    type Fields: Reg;
}

/// A register, its type erased: what `Register<R>` and an indirect
/// register's element (`IndirectElement<R>`) are listed as. Values are in
/// words, least significant first.
pub trait RegView {
    /// Its path in the model.
    fn name(&self) -> &str;

    fn address(&self) -> u64;

    fn width(&self) -> usize;

    fn rights(&self) -> Rights;

    /// The mirrored value.
    fn get_raw(&self) -> Vec<u64>;

    /// The reset value.
    fn reset_value(&self) -> Vec<u64>;

    /// Each field as it is now (each element of an arrayed field), in
    /// order.
    fn fields(&self) -> Vec<FieldView>;

    /// Writes `value` (an element's access setting its index fields
    /// first).
    fn write<'a>(
        &'a self,
        frontdoor: &'a dyn AnyFrontdoor,
        value: &'a [u64],
    ) -> LocalFuture<'a, Result<(), RalError>>;

    /// Reads it (an element's access setting its index fields first).
    fn read<'a>(
        &'a self,
        frontdoor: &'a dyn AnyFrontdoor,
    ) -> LocalFuture<'a, Result<Vec<u64>, RalError>>;

    /// Its fields' struct, which `skip` tells registers apart by.
    #[doc(hidden)]
    fn __fields_type(&self) -> TypeId;

    /// Resets the mirror and its fields' states to the reset values.
    #[doc(hidden)]
    fn __reset(&self);
}

/// A field as it was when asked: its place, its values, and its type's
/// hooks called with its context. A field is at most 128 bits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FieldView {
    /// Its name, with its index if it is an element (`bit_field_0[1]`).
    pub name: String,
    pub lsb: usize,
    pub width: usize,
    pub reset: u128,
    /// The mirrored value.
    pub value: u128,
    /// The model's `#[field(.., volatile)]`.
    pub volatile: bool,
    pub readable: bool,
    pub writable: bool,
    /// The value a read is expected to give; `None`: a read of it is not
    /// checked.
    pub expected_read: Option<u128>,
}

impl<T: HasRegs, const N: usize> HasRegs for [T; N] {
    fn __collect<'a>(&'a self, out: &mut Vec<&'a dyn RegView>) {
        for element in self {
            element.__collect(out);
        }
    }
}

impl<T: RegFields, const N: usize> RegFields for [T; N] {
    type Fields = T::Fields;
}

impl HasRegs for NullBlock {
    fn __collect<'a>(&'a self, _out: &mut Vec<&'a dyn RegView>) {}
}
