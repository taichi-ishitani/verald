//! Hooks many field types share, as macros written in a type's `impl
//! FieldType`: each implements one hook, or two that go together, so that
//! a type writes only what is its own. Verald's types use them as a user's
//! type does.
//!
//! ```
//! # use verald_tb_ral::*;
//! /// RC: read only; a read clears it.
//! #[field_type]
//! pub struct Rc<V>;
//!
//! impl<V: RalValue> FieldType for Rc<V> {
//!     type Value = V;
//!     type State = ();
//!     read_only!();
//!     clear_on_read!();
//! }
//! ```

/// The state of a field written once (`write_once!`): whether it has been
/// written since the reset.
#[derive(Default, Clone, Copy, Debug)]
pub struct WriteOnce {
    pub written: bool,
}

/// `writable`: never; writes have no effect.
#[macro_export]
macro_rules! read_only {
    () => {
        fn writable(&self, _context: &$crate::FieldContext<Self::State>) -> bool {
            false
        }
    };
}

/// `readable`: never; reads return no value of it.
#[macro_export]
macro_rules! write_only {
    () => {
        fn readable(&self, _context: &$crate::FieldContext<Self::State>) -> bool {
            false
        }
    };
}

/// `predict_read`: a read clears the field.
#[macro_export]
macro_rules! clear_on_read {
    () => {
        fn predict_read(
            &self,
            _context: &mut $crate::FieldContext<Self::State>,
            _current: Self::Value,
            _read: Self::Value,
        ) -> Self::Value {
            <Self::Value as $crate::RalValue>::zero()
        }
    };
}

/// `predict_read`: a read sets the field.
#[macro_export]
macro_rules! set_on_read {
    () => {
        fn predict_read(
            &self,
            context: &mut $crate::FieldContext<Self::State>,
            _current: Self::Value,
            _read: Self::Value,
        ) -> Self::Value {
            context.ones()
        }
    };
}

/// `no_effect`: the value of no effect, `zero` (writing 0s does nothing),
/// `ones` (writing 1s does nothing) or `none` (any write acts).
#[macro_export]
macro_rules! no_effect {
    (zero) => {
        fn no_effect(
            &self,
            _context: &$crate::FieldContext<Self::State>,
            _current: Self::Value,
        ) -> ::core::option::Option<Self::Value> {
            ::core::option::Option::Some(<Self::Value as $crate::RalValue>::zero())
        }
    };
    (ones) => {
        fn no_effect(
            &self,
            context: &$crate::FieldContext<Self::State>,
            _current: Self::Value,
        ) -> ::core::option::Option<Self::Value> {
            ::core::option::Option::Some(context.ones())
        }
    };
    (none) => {
        fn no_effect(
            &self,
            _context: &$crate::FieldContext<Self::State>,
            _current: Self::Value,
        ) -> ::core::option::Option<Self::Value> {
            ::core::option::Option::None
        }
    };
}

/// `predict_write` and `no_effect` of a field a write acts on, by the
/// bits written: `1` (the bits written 1; writing 0s has no effect), `0`
/// (the bits written 0; writing 1s has no effect) or `any` (the whole
/// field, by any write; none has no effect). Used by `set_on_write!`,
/// `clear_on_write!` and `toggle_on_write!`.
#[doc(hidden)]
#[macro_export]
macro_rules! __on_write {
    (1, |$c:ident, $b:ident| $e:expr) => {
        fn predict_write(
            &self,
            _context: &mut $crate::FieldContext<Self::State>,
            $c: Self::Value,
            written: Self::Value,
        ) -> Self::Value {
            let $b = written;
            $e
        }
        $crate::no_effect!(zero);
    };
    (0, |$c:ident, $b:ident| $e:expr) => {
        fn predict_write(
            &self,
            context: &mut $crate::FieldContext<Self::State>,
            $c: Self::Value,
            written: Self::Value,
        ) -> Self::Value {
            let ones: Self::Value = context.ones();
            let $b = !written & ones;
            $e
        }
        $crate::no_effect!(ones);
    };
    (any, |$c:ident, $b:ident| $e:expr) => {
        fn predict_write(
            &self,
            context: &mut $crate::FieldContext<Self::State>,
            $c: Self::Value,
            _written: Self::Value,
        ) -> Self::Value {
            let $b: Self::Value = context.ones();
            $e
        }
        $crate::no_effect!(none);
    };
}

/// `predict_write` and `no_effect`: a write sets the bits it acts on,
/// `1` (W1S), `0` (W0S) or `any` (WS, the whole field).
#[macro_export]
macro_rules! set_on_write {
    ($kind:tt) => {
        $crate::__on_write!($kind, |current, bits| current | bits);
    };
}

/// `predict_write` and `no_effect`: a write clears the bits it acts on,
/// `1` (W1C), `0` (W0C) or `any` (WC, the whole field).
#[macro_export]
macro_rules! clear_on_write {
    ($kind:tt) => {
        $crate::__on_write!($kind, |current, bits| current & !bits);
    };
}

/// `predict_write` and `no_effect`: a write toggles the bits it acts on,
/// `1` (W1T) or `0` (W0T).
#[macro_export]
macro_rules! toggle_on_write {
    (1) => {
        $crate::__on_write!(1, |current, bits| current ^ bits);
    };
    (0) => {
        $crate::__on_write!(0, |current, bits| current ^ bits);
    };
}

/// `writable` and `predict_write` of a field written once: the first write
/// after a reset sets it, later writes have no effect. Its state is
/// `WriteOnce` (`type State = WriteOnce;`).
#[macro_export]
macro_rules! write_once {
    () => {
        fn writable(&self, context: &$crate::FieldContext<Self::State>) -> bool {
            context.rights.writable() && !context.state.written
        }

        fn predict_write(
            &self,
            context: &mut $crate::FieldContext<Self::State>,
            _current: Self::Value,
            written: Self::Value,
        ) -> Self::Value {
            context.state.written = true;
            written
        }
    };
}
