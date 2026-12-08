//! What does not compile, checked by doctests (`cargo test --doc`): each
//! example below one mistake, on the model the first one builds.
//!
//! The model they start from compiles:
//!
//! ```
//! # use verald_tb_ral::field_types::*;
//! # use verald_tb_ral::{block, reg, regfile};
//! #[reg(width = 8)]
//! pub struct Ctrl {
//!     #[field(lsb = 0, width = 4)] pub index: Rw,
//!     #[field(lsb = 4, width = 1)] pub mode: Rw,
//! }
//! #[reg(width = 8, block = Top)]
//! pub struct Guarded {
//!     #[field(lsb = 0, width = 8, ref(ctrl.mode))] pub value: Rw,
//! }
//! #[regfile(block = Top)]
//! pub struct File {
//!     #[addrmap(0)] pub guarded: Guarded,
//! }
//! #[reg(width = 8, kind = indirect, array = [2], block = Top, ref(ctrl.index))]
//! pub struct Table {
//!     #[field(lsb = 0, width = 8)] pub value: Rw,
//! }
//! #[block]
//! pub struct Top {
//!     #[addrmap(0x0)] pub ctrl: Ctrl,
//!     #[addrmap(0x4, array = [2])] pub file: File,
//!     #[addrmap(0x8)] pub table: Table,
//! }
//! ```
//!
//! An indirect register arrayed by `#[addrmap]`: its array is its own.
//!
//! ```compile_fail,E0080
//! # use verald_tb_ral::field_types::*;
//! # use verald_tb_ral::{block, reg};
//! # #[reg(width = 8)]
//! # pub struct Ctrl { #[field(lsb = 0, width = 4)] pub index: Rw }
//! #[reg(width = 8, kind = indirect, block = Top, ref(ctrl.index))]
//! pub struct Table {
//!     #[field(lsb = 0, width = 8)] pub value: Rw,
//! }
//! #[block]
//! pub struct Top {
//!     #[addrmap(0x0)] pub ctrl: Ctrl,
//!     #[addrmap(0x8, array = [2])] pub table: Table,
//! }
//! ```
//!
//! Fields overlapping.
//!
//! ```compile_fail
//! # use verald_tb_ral::field_types::*;
//! # use verald_tb_ral::reg;
//! #[reg(width = 8)]
//! pub struct Ctrl {
//!     #[field(lsb = 0, width = 4)] pub index: Rw,
//!     #[field(lsb = 3, width = 1)] pub mode: Rw,
//! }
//! ```
//!
//! A field past the register's width.
//!
//! ```compile_fail
//! # use verald_tb_ral::field_types::*;
//! # use verald_tb_ral::reg;
//! #[reg(width = 8)]
//! pub struct Ctrl {
//!     #[field(lsb = 6, width = 4)] pub index: Rw,
//! }
//! ```
//!
//! A field wider than 128 bits.
//!
//! ```compile_fail
//! # use verald_tb_ral::field_types::*;
//! # use verald_tb_ral::reg;
//! #[reg(width = 256)]
//! pub struct Wide {
//!     #[field(lsb = 0, width = 129)] pub value: Rw,
//! }
//! ```
//!
//! A field's value type written: the macro gives it.
//!
//! ```compile_fail
//! # use verald_tb_ral::field_types::*;
//! # use verald_tb_ral::reg;
//! #[reg(width = 8)]
//! pub struct Ctrl {
//!     #[field(lsb = 0, width = 4)] pub index: Rw<u8>,
//! }
//! ```
//!
//! `kind` given twice.
//!
//! ```compile_fail
//! # use verald_tb_ral::field_types::*;
//! # use verald_tb_ral::{DefaultReg, reg};
//! #[reg(width = 8, kind = DefaultReg, kind = DefaultReg)]
//! pub struct Ctrl {
//!     #[field(lsb = 0, width = 4)] pub index: Rw,
//! }
//! ```
//!
//! `array` on a register not indirect.
//!
//! ```compile_fail
//! # use verald_tb_ral::field_types::*;
//! # use verald_tb_ral::reg;
//! #[reg(width = 8, array = [2])]
//! pub struct Ctrl {
//!     #[field(lsb = 0, width = 4)] pub index: Rw,
//! }
//! ```
//!
//! An indirect register without its index fields.
//!
//! ```compile_fail
//! # use verald_tb_ral::field_types::*;
//! # use verald_tb_ral::reg;
//! # #[verald_tb_ral::block]
//! # pub struct Top {}
//! #[reg(width = 8, kind = indirect, array = [2], block = Top)]
//! pub struct Table {
//!     #[field(lsb = 0, width = 8)] pub value: Rw,
//! }
//! ```
//!
//! References without the block their paths start from.
//!
//! ```compile_fail
//! # use verald_tb_ral::field_types::*;
//! # use verald_tb_ral::reg;
//! #[reg(width = 8)]
//! pub struct Guarded {
//!     #[field(lsb = 0, width = 8, ref(ctrl.mode))] pub value: Rw,
//! }
//! ```
//!
//! A path to no field.
//!
//! ```compile_fail,E0609
//! # use verald_tb_ral::field_types::*;
//! # use verald_tb_ral::{block, reg};
//! # #[reg(width = 8)]
//! # pub struct Ctrl { #[field(lsb = 4, width = 1)] pub mode: Rw }
//! #[reg(width = 8, block = Top)]
//! pub struct Guarded {
//!     #[field(lsb = 0, width = 8, ref(ctrl.nothing))] pub value: Rw,
//! }
//! #[block]
//! pub struct Top {
//!     #[addrmap(0x0)] pub ctrl: Ctrl,
//!     #[addrmap(0x4)] pub guarded: Guarded,
//! }
//! ```
//!
//! A register with references placed in another block.
//!
//! ```compile_fail,E0277
//! # use verald_tb_ral::field_types::*;
//! # use verald_tb_ral::{block, reg};
//! # #[reg(width = 8)]
//! # pub struct Ctrl { #[field(lsb = 4, width = 1)] pub mode: Rw }
//! #[reg(width = 8, block = Top)]
//! pub struct Guarded {
//!     #[field(lsb = 0, width = 8, ref(ctrl.mode))] pub value: Rw,
//! }
//! #[block]
//! pub struct Top {
//!     #[addrmap(0x0)] pub ctrl: Ctrl,
//!     #[addrmap(0x4)] pub guarded: Guarded,
//! }
//! #[block]
//! pub struct Other {
//!     #[addrmap(0x0)] pub ctrl: Ctrl,
//!     #[addrmap(0x4)] pub guarded: Guarded,
//! }
//! ```
//!
//! A register file without `block` holding a register with references.
//!
//! ```compile_fail,E0277
//! # use verald_tb_ral::field_types::*;
//! # use verald_tb_ral::{block, reg, regfile};
//! # #[reg(width = 8)]
//! # pub struct Ctrl { #[field(lsb = 4, width = 1)] pub mode: Rw }
//! #[reg(width = 8, block = Top)]
//! pub struct Guarded {
//!     #[field(lsb = 0, width = 8, ref(ctrl.mode))] pub value: Rw,
//! }
//! #[regfile]
//! pub struct File {
//!     #[addrmap(0)] pub guarded: Guarded,
//! }
//! #[block]
//! pub struct Top {
//!     #[addrmap(0x0)] pub ctrl: Ctrl,
//!     #[addrmap(0x4)] pub file: File,
//! }
//! ```
//!
//! A model integrated as an external register spanning more than its
//! region.
//!
//! ```compile_fail,E0080
//! # use verald_tb_ral::field_types::*;
//! # use verald_tb_ral::{Block, NullBlock, Prediction, ReadCheck, block, reg};
//! # #[reg(width = 32)]
//! # pub struct Ctrl { #[field(lsb = 0, width = 4)] pub index: Rw }
//! #[block]
//! pub struct Inner {
//!     #[addrmap(0x0)] pub ctrl: Ctrl,
//!     #[addrmap(0x10)] pub last: Ctrl,
//! }
//! #[block]
//! pub struct Outer<R: Block = NullBlock> {
//!     #[addrmap(0x80, size = 0x10)] pub ext: R,
//! }
//! let _ = Outer::<Inner>::new(0, Prediction::Auto, ReadCheck::On);
//! ```
//!
//! An external register arrayed.
//!
//! ```compile_fail
//! # use verald_tb_ral::{Block, NullBlock, block};
//! #[block]
//! pub struct Outer<R: Block = NullBlock> {
//!     #[addrmap(0x80, size = 0x10, array = [2])] pub ext: R,
//! }
//! ```
//!
//! A register placed as an external register: only a block is.
//!
//! ```compile_fail,E0277
//! # use verald_tb_ral::field_types::*;
//! # use verald_tb_ral::{block, reg};
//! # #[reg(width = 32)]
//! # pub struct Ctrl { #[field(lsb = 0, width = 4)] pub index: Rw }
//! #[block]
//! pub struct Outer {
//!     #[addrmap(0x80, size = 0x10)] pub ext: Ctrl,
//! }
//! ```
//!
//! A subscriber of a model whose struct is not `#[component(subscriber)]`:
//! without `#[component]`, then of another kind.
//!
//! ```compile_fail,E0277
//! # use verald_tb_ral::*;
//! # pub struct Item;
//! #[ral_subscriber]
//! pub struct Sub<M: RalModel> {
//!     #[ral_model] model: RalModelRef<M>,
//! }
//! # impl<M: RalModel> RalSubscriber for Sub<M> {
//! #     type Item = Item;
//! #     fn convert(&self, _: &Item) -> Vec<RalObserved> { Vec::new() }
//! # }
//! ```
//!
//! ```compile_fail,E0080
//! # use std::rc::Rc;
//! # use verald_tb_core::prelude::*;
//! # use verald_tb_ral::*;
//! # pub struct Item;
//! # pub struct Config;
//! #[component(monitor)]
//! #[ral_subscriber]
//! pub struct Sub<M: RalModel> {
//!     #[context] context: InstanceContext<Config>,
//!     #[ral_model] model: RalModelRef<M>,
//! }
//! # impl<M: RalModel> RalSubscriber for Sub<M> {
//! #     type Item = Item;
//! #     fn convert(&self, _: &Item) -> Vec<RalObserved> { Vec::new() }
//! # }
//! # #[block]
//! # pub struct Top {}
//! let connect: fn(&Sub<Top>, &Rc<Top>) -> Result<(), verald_tb_runtime::TestError> =
//!     Sub::<Top>::connect_model;
//! ```
//!
//! A field type declared with `#[field_type]` compiles: generic over its
//! value type alone, with members of its own or none.
//!
//! ```
//! # use verald_tb_ral::*;
//! #[field_type]
//! pub struct Plain<V>;
//! impl<V: RalValue> FieldType for Plain<V> {
//!     type Value = V;
//!     type State = ();
//! }
//! #[field_type]
//! pub struct Guarded<V> {
//!     mode: BoundRef<bool>,
//! }
//! impl<V: RalValue> FieldType for Guarded<V> {
//!     type Value = V;
//!     type State = ();
//!     fn writable(&self, context: &FieldContext<()>) -> bool {
//!         context.rights.writable() && self.mode.get().get()
//!     }
//! }
//! #[reg_type]
//! pub struct Kind;
//! impl RegType for Kind {}
//! ```
//!
//! Settings after the value type, a constant or a type, used by the hooks
//! alone.
//!
//! ```
//! # use verald_tb_ral::*;
//! pub trait Action { const CLEAR: bool; }
//! pub struct Clear;
//! impl Action for Clear { const CLEAR: bool = true; }
//! #[field_type]
//! pub struct Trigger<V, const BIT: bool, A: Action>;
//! impl<V: RalValue, const BIT: bool, A: Action + 'static> FieldType for Trigger<V, BIT, A> {
//!     type Value = V;
//!     type State = ();
//!     fn no_effect(&self, context: &FieldContext<()>, _current: V) -> Option<V> {
//!         Some(if BIT { V::zero() } else { context.ones() })
//!     }
//!     fn predict_write(&self, _: &mut FieldContext<()>, current: V, _: V) -> V {
//!         if A::CLEAR { V::zero() } else { current }
//!     }
//! }
//! pub type Trigger1<V> = Trigger<V, true, Clear>;
//! #[reg(width = 8)]
//! pub struct R {
//!     #[field(lsb = 0, width = 4)] pub f: Trigger1,
//!     #[field(lsb = 4, width = 4)] pub g: Trigger<false, Clear>,
//! }
//! ```
//!
//! A field type with no value type, or with a setting before it.
//!
//! ```compile_fail
//! # use verald_tb_ral::*;
//! #[field_type]
//! pub struct Plain;
//! ```
//!
//! ```compile_fail
//! # use verald_tb_ral::*;
//! #[field_type]
//! pub struct Plain<const BIT: bool, V>;
//! ```
//!
//! A member named as the one the attribute adds.
//!
//! ```compile_fail
//! # use verald_tb_ral::*;
//! #[field_type]
//! pub struct Plain<V> {
//!     _params: u8,
//! }
//! ```
