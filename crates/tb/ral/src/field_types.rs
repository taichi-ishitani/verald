//! UVM's standard access types, each a field type of its own, named by
//! Rust's rules from UVM's access names (`RW` is `Rw`, `W1C` is `W1c`).
//! They implement `FieldType` as a user's type does.
//!
//! A module of their own, not re-exported at the crate's root: `Rc` (RC)
//! would meet `std::rc::Rc` in a glob import. A model names them through
//! the module (`field_types::Rw`) or imports those it uses.

use std::marker::PhantomData;

use crate::field::{FieldBase, FieldContext, FieldType};
use crate::value::RalValue;

/// Declares field types: the struct, generic over its value type, and its
/// `FieldType` with the hooks given.
macro_rules! field_types {
    ($(
        $(#[$doc:meta])*
        $name:ident $(<state = $state:ty>)? { $($hooks:tt)* }
    )*) => {$(
        $(#[$doc])*
        pub struct $name<V> {
            base: FieldBase,
            _value: PhantomData<V>,
        }

        impl<V: RalValue> FieldType for $name<V> {
            type Value = V;
            type State = field_types!(@state $($state)?);

            fn new(base: FieldBase) -> Self {
                $name { base, _value: PhantomData }
            }

            fn base(&self) -> &FieldBase {
                &self.base
            }

            $($hooks)*
        }
    )*};
    (@state) => { () };
    (@state $state:ty) => { $state };
}

/// The hooks of a field not writable: `writable` false.
macro_rules! read_only {
    () => {
        fn writable(&self, _context: &FieldContext<Self::State>) -> bool {
            false
        }
    };
}

/// `readable` false.
macro_rules! write_only {
    () => {
        fn readable(&self, _context: &FieldContext<Self::State>) -> bool {
            false
        }
    };
}

/// A read clearing (`0`) or setting (`ones`) the field.
macro_rules! on_read {
    (clear) => {
        fn predict_read(
            &self,
            _context: &mut FieldContext<Self::State>,
            _current: V,
            _read: V,
        ) -> V {
            V::zero()
        }
    };
    (set) => {
        fn predict_read(
            &self,
            context: &mut FieldContext<Self::State>,
            _current: V,
            _read: V,
        ) -> V {
            context.ones()
        }
    };
}

/// A write acting by its value: `|current, written, ones| expr`, with its
/// value of no effect (`zero` or `ones`), or `any` (none: any write acts).
macro_rules! on_write {
    (|$c:ident, $w:ident, $o:ident| $e:expr, $no_effect:ident) => {
        fn predict_write(&self, context: &mut FieldContext<Self::State>, $c: V, $w: V) -> V {
            let $o: V = context.ones();
            let _ = (&$c, &$w, &$o);
            $e
        }
        on_write!(@no_effect $no_effect);
    };
    (@no_effect zero) => {
        fn no_effect(&self, _context: &FieldContext<Self::State>, _current: V) -> Option<V> {
            Some(V::zero())
        }
    };
    (@no_effect ones) => {
        fn no_effect(&self, context: &FieldContext<Self::State>, _current: V) -> Option<V> {
            Some(context.ones())
        }
    };
    (@no_effect any) => {
        fn no_effect(&self, _context: &FieldContext<Self::State>, _current: V) -> Option<V> {
            None
        }
    };
}

/// The state of a field written once (`W1`, `WO1`): whether it has been
/// written since the reset.
#[derive(Default, Clone, Copy, Debug)]
pub struct WriteOnce {
    pub written: bool,
}

/// The hooks of a field written once: the first write after a reset sets
/// it, later writes have no effect.
macro_rules! write_once {
    () => {
        fn writable(&self, context: &FieldContext<Self::State>) -> bool {
            context.rights.writable() && !context.state.written
        }

        fn predict_write(
            &self,
            context: &mut FieldContext<Self::State>,
            _current: V,
            written: V,
        ) -> V {
            context.state.written = true;
            written
        }
    };
}

field_types! {
    /// RW: read and written.
    Rw {}

    /// RO: read only; writes have no effect.
    Ro { read_only!(); }

    /// WO: written only; reads return no value of it.
    Wo { write_only!(); }

    /// RC: read only; a read clears it.
    Rc { read_only!(); on_read!(clear); }

    /// RS: read only; a read sets it.
    Rs { read_only!(); on_read!(set); }

    /// WRC: written as is; a read clears it.
    Wrc { on_read!(clear); }

    /// WRS: written as is; a read sets it.
    Wrs { on_read!(set); }

    /// WC: a write clears it.
    Wc { on_write!(|current, written, ones| V::zero(), any); }

    /// WS: a write sets it.
    Ws { on_write!(|current, written, ones| ones, any); }

    /// WSRC: a write sets it, a read clears it.
    Wsrc { on_write!(|current, written, ones| ones, any); on_read!(clear); }

    /// WCRS: a write clears it, a read sets it.
    Wcrs { on_write!(|current, written, ones| V::zero(), any); on_read!(set); }

    /// W1C: a 1 written clears the bit.
    W1c { on_write!(|current, written, ones| current & !written, zero); }

    /// W1S: a 1 written sets the bit.
    W1s { on_write!(|current, written, ones| current | written, zero); }

    /// W1T: a 1 written toggles the bit.
    W1t { on_write!(|current, written, ones| current ^ written, zero); }

    /// W0C: a 0 written clears the bit.
    W0c { on_write!(|current, written, ones| current & written, ones); }

    /// W0S: a 0 written sets the bit.
    W0s { on_write!(|current, written, ones| current | (!written & ones), ones); }

    /// W0T: a 0 written toggles the bit.
    W0t { on_write!(|current, written, ones| current ^ (!written & ones), ones); }

    /// W1SRC: a 1 written sets the bit; a read clears it.
    W1src { on_write!(|current, written, ones| current | written, zero); on_read!(clear); }

    /// W1CRS: a 1 written clears the bit; a read sets it.
    W1crs { on_write!(|current, written, ones| current & !written, zero); on_read!(set); }

    /// W0SRC: a 0 written sets the bit; a read clears it.
    W0src {
        on_write!(|current, written, ones| current | (!written & ones), ones);
        on_read!(clear);
    }

    /// W0CRS: a 0 written clears the bit; a read sets it.
    W0crs { on_write!(|current, written, ones| current & written, ones); on_read!(set); }

    /// WOC: written only; a write clears it.
    Woc { write_only!(); on_write!(|current, written, ones| V::zero(), any); }

    /// WOS: written only; a write sets it.
    Wos { write_only!(); on_write!(|current, written, ones| ones, any); }

    /// W1: the first write after a reset sets it; read.
    W1<state = WriteOnce> { write_once!(); }

    /// WO1: the first write after a reset sets it; written only.
    Wo1<state = WriteOnce> { write_once!(); write_only!(); }
}
