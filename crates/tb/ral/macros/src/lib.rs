//! Procedural macros of Verald's register model: `#[reg]` (with
//! `#[field]` on its members), `#[regfile]` and `#[block]` (with
//! `#[addrmap]` on their members). See `verald_tb_ral`.
//!
//! The generated code names the crate through the one the user depends on:
//! `verald` (as `verald::tb::ral`) or `verald-tb-ral`.

mod common;
mod mapped;
mod refs;
mod reg;
mod subscriber;
mod types;

use proc_macro::TokenStream;
use proc_macro2::TokenStream as TokenStream2;
use quote::quote;
use verald_macros_codegen::paths;

/// The path of the register model's crate as the calling crate reaches it:
/// `verald::tb::ral`, or `verald_tb_ral` used on its own.
pub(crate) fn ral() -> TokenStream2 {
    paths::path(quote!(tb::ral), "verald-tb-ral", "verald_tb_ral")
}

fn expand(r: syn::Result<TokenStream2>) -> TokenStream {
    r.unwrap_or_else(syn::Error::into_compile_error).into()
}

/// Makes a struct a register: `#[reg(width = 32)]`, with `rights = rw | ro
/// | wo` (RW by default), `kind = T` (its register type, `DefaultReg` by
/// default) and `value = Name` (its value struct's name). Its members are
/// its fields, each `#[field(lsb = .., width = .., ..)]` with its field
/// type: `step`, `array = [n]`, `reset = v` or `reset = [..]`, `volatile`.
///
/// References, `ref(<path>, <value>, ..)` once each, a field's to its
/// field type and a register's to its register type, take `block = B`,
/// the block their paths start from (`ref(register_1[..].bit_field_0)`).
/// `kind = indirect` makes an indirect register: its own `array = [..]`,
/// its references its index fields (one alone an array index, one with a
/// value an enable).
///
/// `struct Register0` becomes `Register0`, the model's register
/// (`Register<Register0Fields>`, or `Indirect<..>` of them for an indirect
/// register, its element `Register0Element`); `Register0Fields`, its
/// fields, each of its field type given its value type (`Rw` becomes
/// `Rw<u8>`); and `Register0Value`, its value struct.
#[proc_macro_attribute]
pub fn reg(attr: TokenStream, item: TokenStream) -> TokenStream {
    expand(reg::reg(attr.into(), item.into()))
}

/// Makes a struct a register file: a group of registers and register
/// files, each member placed by `#[addrmap(offset, step = .., array =
/// [..])]`. Placed in a block or a register file by `#[addrmap]`. With
/// `block = B` if its registers have references.
#[proc_macro_attribute]
pub fn regfile(attr: TokenStream, item: TokenStream) -> TokenStream {
    expand(mapped::mapped(
        mapped::Kind::Regfile,
        attr.into(),
        item.into(),
    ))
}

/// Makes a struct a block: its members placed by `#[addrmap(offset, step
/// = .., array = [..])]`. A block is a model's root, made with `new(base,
/// prediction, read_check)`, or placed in another block. An external
/// register, a region of `size` bytes holding another model, is placed by
/// `#[addrmap(offset, size = ..)]`, its type a type parameter of the block
/// (`R: Block = NullBlock`).
#[proc_macro_attribute]
pub fn block(attr: TokenStream, item: TokenStream) -> TokenStream {
    expand(mapped::mapped(
        mapped::Kind::Block,
        attr.into(),
        item.into(),
    ))
}

/// Makes a struct a field type, a type of `FieldType`: `#[field_type]` on
/// `struct Name<V, ..> { .. }`, generic over its value type, its first
/// parameter, and over its settings after it, if any (`const BIT: bool`),
/// with the members of its own (references, `BoundRef`s), or none
/// (`struct Name<V>;`). It adds the field's base (`base: FieldBase`,
/// `self.base` in its hooks) and a marker of its type parameters
/// (`_params`), and implements `HasFieldBase`, its construction, its own
/// members made by `Default`; the type implements `FieldType`, its hooks.
#[proc_macro_attribute]
pub fn field_type(attr: TokenStream, item: TokenStream) -> TokenStream {
    expand(types::type_struct(
        types::Kind::Field,
        attr.into(),
        item.into(),
    ))
}

/// Makes a struct a register type, a type of `RegType`, as `#[field_type]`
/// makes a field type: it adds the register's base (`base: Rc<RegBase>`)
/// and a marker of its type parameters, if any, and implements
/// `HasRegBase`.
#[proc_macro_attribute]
pub fn reg_type(attr: TokenStream, item: TokenStream) -> TokenStream {
    expand(types::type_struct(
        types::Kind::Reg,
        attr.into(),
        item.into(),
    ))
}

/// Makes a VIP's subscriber predict a model from its monitor's items,
/// beside `#[component(subscriber)]`, on its struct and on its `impl
/// Component`. On the struct, whose `RalModelRef<M>` field is marked
/// `#[ral_model]`: its `Subscriber` impl, predicting from each access its
/// `RalSubscriber::convert` gives, `connect_model`, and the settings the
/// env sets (`report_unmatched`). On the
/// impl: the model reset at the subscriber's reset, before its own `reset`,
/// and the model checked connected before the run phase.
#[proc_macro_attribute]
pub fn ral_subscriber(attr: TokenStream, item: TokenStream) -> TokenStream {
    expand(subscriber::ral_subscriber(attr.into(), item.into()))
}
