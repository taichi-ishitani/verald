//! UVM's standard access types, each a field type of its own, named by
//! Rust's rules from UVM's access names (`RW` is `Rw`, `W1C` is `W1c`).
//! They are declared as a user's type is: `#[field_type]`, and the hooks,
//! each by the macros of the hooks it shares (`read_only!`,
//! `clear_on_write!`, ..).
//!
//! A module of their own, not re-exported at the crate's root: `Rc` (RC)
//! would meet `std::rc::Rc` in a glob import. A model names them through
//! the module (`field_types::Rw`) or imports those it uses.

use verald_tb_ral_macros::field_type;

use crate::field::FieldType;
use crate::hooks::WriteOnce;
use crate::value::RalValue;
use crate::{
    clear_on_read, clear_on_write, read_only, set_on_read, set_on_write, toggle_on_write,
    write_once, write_only,
};

/// RW: read and written.
#[field_type]
pub struct Rw<V>;

impl<V: RalValue> FieldType for Rw<V> {
    type Value = V;
    type State = ();
}

/// RO: read only; writes have no effect.
#[field_type]
pub struct Ro<V>;

impl<V: RalValue> FieldType for Ro<V> {
    type Value = V;
    type State = ();
    read_only!();
}

/// WO: written only; reads return no value of it.
#[field_type]
pub struct Wo<V>;

impl<V: RalValue> FieldType for Wo<V> {
    type Value = V;
    type State = ();
    write_only!();
}

/// RC: read only; a read clears it.
#[field_type]
pub struct Rc<V>;

impl<V: RalValue> FieldType for Rc<V> {
    type Value = V;
    type State = ();
    read_only!();
    clear_on_read!();
}

/// RS: read only; a read sets it.
#[field_type]
pub struct Rs<V>;

impl<V: RalValue> FieldType for Rs<V> {
    type Value = V;
    type State = ();
    read_only!();
    set_on_read!();
}

/// WRC: written as is; a read clears it.
#[field_type]
pub struct Wrc<V>;

impl<V: RalValue> FieldType for Wrc<V> {
    type Value = V;
    type State = ();
    clear_on_read!();
}

/// WRS: written as is; a read sets it.
#[field_type]
pub struct Wrs<V>;

impl<V: RalValue> FieldType for Wrs<V> {
    type Value = V;
    type State = ();
    set_on_read!();
}

/// WC: a write clears it.
#[field_type]
pub struct Wc<V>;

impl<V: RalValue> FieldType for Wc<V> {
    type Value = V;
    type State = ();
    clear_on_write!(any);
}

/// WS: a write sets it.
#[field_type]
pub struct Ws<V>;

impl<V: RalValue> FieldType for Ws<V> {
    type Value = V;
    type State = ();
    set_on_write!(any);
}

/// WSRC: a write sets it, a read clears it.
#[field_type]
pub struct Wsrc<V>;

impl<V: RalValue> FieldType for Wsrc<V> {
    type Value = V;
    type State = ();
    set_on_write!(any);
    clear_on_read!();
}

/// WCRS: a write clears it, a read sets it.
#[field_type]
pub struct Wcrs<V>;

impl<V: RalValue> FieldType for Wcrs<V> {
    type Value = V;
    type State = ();
    clear_on_write!(any);
    set_on_read!();
}

/// W1C: a 1 written clears the bit.
#[field_type]
pub struct W1c<V>;

impl<V: RalValue> FieldType for W1c<V> {
    type Value = V;
    type State = ();
    clear_on_write!(1);
}

/// W1S: a 1 written sets the bit.
#[field_type]
pub struct W1s<V>;

impl<V: RalValue> FieldType for W1s<V> {
    type Value = V;
    type State = ();
    set_on_write!(1);
}

/// W1T: a 1 written toggles the bit.
#[field_type]
pub struct W1t<V>;

impl<V: RalValue> FieldType for W1t<V> {
    type Value = V;
    type State = ();
    toggle_on_write!(1);
}

/// W0C: a 0 written clears the bit.
#[field_type]
pub struct W0c<V>;

impl<V: RalValue> FieldType for W0c<V> {
    type Value = V;
    type State = ();
    clear_on_write!(0);
}

/// W0S: a 0 written sets the bit.
#[field_type]
pub struct W0s<V>;

impl<V: RalValue> FieldType for W0s<V> {
    type Value = V;
    type State = ();
    set_on_write!(0);
}

/// W0T: a 0 written toggles the bit.
#[field_type]
pub struct W0t<V>;

impl<V: RalValue> FieldType for W0t<V> {
    type Value = V;
    type State = ();
    toggle_on_write!(0);
}

/// W1SRC: a 1 written sets the bit; a read clears it.
#[field_type]
pub struct W1src<V>;

impl<V: RalValue> FieldType for W1src<V> {
    type Value = V;
    type State = ();
    set_on_write!(1);
    clear_on_read!();
}

/// W1CRS: a 1 written clears the bit; a read sets it.
#[field_type]
pub struct W1crs<V>;

impl<V: RalValue> FieldType for W1crs<V> {
    type Value = V;
    type State = ();
    clear_on_write!(1);
    set_on_read!();
}

/// W0SRC: a 0 written sets the bit; a read clears it.
#[field_type]
pub struct W0src<V>;

impl<V: RalValue> FieldType for W0src<V> {
    type Value = V;
    type State = ();
    set_on_write!(0);
    clear_on_read!();
}

/// W0CRS: a 0 written clears the bit; a read sets it.
#[field_type]
pub struct W0crs<V>;

impl<V: RalValue> FieldType for W0crs<V> {
    type Value = V;
    type State = ();
    clear_on_write!(0);
    set_on_read!();
}

/// WOC: written only; a write clears it.
#[field_type]
pub struct Woc<V>;

impl<V: RalValue> FieldType for Woc<V> {
    type Value = V;
    type State = ();
    clear_on_write!(any);
    write_only!();
}

/// WOS: written only; a write sets it.
#[field_type]
pub struct Wos<V>;

impl<V: RalValue> FieldType for Wos<V> {
    type Value = V;
    type State = ();
    set_on_write!(any);
    write_only!();
}

/// W1: the first write after a reset sets it; read.
#[field_type]
pub struct W1<V>;

impl<V: RalValue> FieldType for W1<V> {
    type Value = V;
    type State = WriteOnce;
    write_once!();
}

/// WO1: the first write after a reset sets it; written only.
#[field_type]
pub struct Wo1<V>;

impl<V: RalValue> FieldType for Wo1<V> {
    type Value = V;
    type State = WriteOnce;
    write_once!();
    write_only!();
}
