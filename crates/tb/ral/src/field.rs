//! Fields: what a field type is (`FieldType`, its hooks and its base), and
//! references to fields (`AnyFieldRef`, `FieldRef`, `BoundRef`, `RefArg`).

use std::cell::OnceCell;
use std::fmt;
use std::marker::PhantomData;
use std::rc::Rc;

use crate::error::RefError;
use crate::reg::{RegBase, Rights};
use crate::value::RalValue;

/// What the framework gives a field type: its position, its register and
/// its indices, every level's.
#[derive(Clone)]
pub struct FieldBase {
    reg: Rc<RegBase>,
    name: &'static str,
    lsb: usize,
    width: usize,
    index: Option<usize>,
}

impl FieldBase {
    pub(crate) fn new(
        reg: Rc<RegBase>,
        name: &'static str,
        lsb: usize,
        width: usize,
        index: Option<usize>,
    ) -> Self {
        FieldBase {
            reg,
            name,
            lsb,
            width,
            index,
        }
    }

    /// The field's name, as declared.
    pub fn name(&self) -> &'static str {
        self.name
    }

    pub fn lsb(&self) -> usize {
        self.lsb
    }

    pub fn width(&self) -> usize {
        self.width
    }

    /// Its index in its array; `None` for a field not arrayed.
    pub fn index(&self) -> Option<usize> {
        self.index
    }

    /// Its register's base.
    pub fn register(&self) -> &Rc<RegBase> {
        &self.reg
    }

    /// Whether `other` is the same field.
    pub(crate) fn same_field(&self, other: &FieldBase) -> bool {
        Rc::ptr_eq(&self.reg, &other.reg) && self.lsb == other.lsb
    }

    /// Its register's indices, if the register is an element of an array.
    pub fn register_indices(&self) -> &[usize] {
        self.reg.indices()
    }

    /// The enclosing register files' indices, every level's, outermost
    /// first.
    pub fn regfile_indices(&self) -> &[usize] {
        self.reg.regfile_indices()
    }

    /// Its indices at each level of its path from its block, outermost
    /// first: a slice per enclosing register file, its register's, its own
    /// (each empty where that level is not arrayed). A field and the field
    /// it refers to, both from the same block, compare their places by it
    /// (`register_file_2[1].register_0[0][2].bit_field_1[3]` is `[[1],
    /// [0, 2], [3]]`).
    pub fn path_indices(&self) -> Vec<&[usize]> {
        let mut levels = self.reg.regfile_levels();
        levels.push(self.reg.indices());
        levels.push(self.index.as_slice());
        levels
    }

    /// Its register's path in the model.
    pub fn register_name(&self) -> &str {
        self.reg.name()
    }

    /// Its path in the model (`register_1.bit_field_0[2]`).
    pub fn path(&self) -> String {
        match self.index {
            Some(i) => format!("{}.{}[{i}]", self.reg.name(), self.name),
            None => format!("{}.{}", self.reg.name(), self.name),
        }
    }

    /// The field's mirrored value.
    pub fn get<V: RalValue>(&self) -> V {
        V::from_bits(&self.reg.mirror(), self.lsb, self.width)
    }
}

impl fmt::Debug for FieldBase {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "FieldBase({})", self.path())
    }
}

/// What a field type's hooks are given: its register's rights, whether the
/// field is volatile, and the type's own state.
pub struct FieldContext<'a, S> {
    /// The register's rights.
    pub rights: Rights,
    /// The model's `#[field(.., volatile)]`.
    pub volatile: bool,
    /// The field type's own state.
    pub state: &'a mut S,
    width: usize,
}

impl<'a, S> FieldContext<'a, S> {
    pub(crate) fn new(rights: Rights, volatile: bool, state: &'a mut S, width: usize) -> Self {
        FieldContext {
            rights,
            volatile,
            state,
            width,
        }
    }

    /// The field's width.
    pub fn width(&self) -> usize {
        self.width
    }

    /// All ones over the field's width.
    pub fn ones<V: RalValue>(&self) -> V {
        V::ones(self.width)
    }
}

/// A field type's base and its construction, which `#[field_type]`
/// implements.
pub trait HasFieldBase: Sized {
    /// Called by the register's construction; the type keeps `base`.
    fn new(base: FieldBase) -> Self;

    fn base(&self) -> &FieldBase;
}

/// A field type: an access type (`Rw`, `W1c`, ..), Verald's or a user's.
/// Generic over its value type, the field's, which the macro gives
/// (`pub struct Rw<V>`, `impl<V: RalValue> FieldType for Rw<V>`): the
/// declaration names `Rw`, the member is `Rw<u8>`.
///
/// Its hooks have defaults, an ordinary read-write field's; the framework
/// calls them, field by field, statically. It handles byte enables,
/// readability and writability (a field that cannot be written is not
/// given a write to predict), error responses (no hook is called) and
/// borrowing: a hook reading another field (a `FieldRef`) sees its mirror
/// as it was before the access.
///
/// A field type is declared with `#[field_type]`, which gives it its base
/// (`HasFieldBase`), and implements this trait, its hooks.
pub trait FieldType: HasFieldBase {
    /// The field's value type, the type parameter.
    type Value: RalValue;
    /// The type's own state, kept per field by its register.
    type State: Default;

    /// The mirrored value.
    fn get(&self) -> Self::Value {
        self.base().get()
    }

    /// The field, its type erased, for a reference.
    fn as_ref(&self) -> AnyFieldRef {
        AnyFieldRef::field(self.base().clone())
    }

    fn readable(&self, context: &FieldContext<Self::State>) -> bool {
        context.rights.readable()
    }

    fn writable(&self, context: &FieldContext<Self::State>) -> bool {
        context.rights.writable()
    }

    /// The value after a write of `written` over `current`.
    fn predict_write(
        &self,
        _context: &mut FieldContext<Self::State>,
        _current: Self::Value,
        written: Self::Value,
    ) -> Self::Value {
        written
    }

    /// The value after a read of `read` over `current`.
    fn predict_read(
        &self,
        _context: &mut FieldContext<Self::State>,
        _current: Self::Value,
        read: Self::Value,
    ) -> Self::Value {
        read
    }

    /// The value a read is checked against (`ReadCheck::On`); `None`: not
    /// checked.
    fn expected_read(
        &self,
        context: &FieldContext<Self::State>,
        current: Self::Value,
    ) -> Option<Self::Value> {
        (self.readable(context) && !context.volatile).then_some(current)
    }

    /// The value of no effect: `get` puts it in a value, `update` compares
    /// with it. `None`: there is none (any write acts).
    fn no_effect(
        &self,
        _context: &FieldContext<Self::State>,
        current: Self::Value,
    ) -> Option<Self::Value> {
        Some(current)
    }

    /// Overridden by a type taking references: keeps what it needs of
    /// `refs` in its own `BoundRef`s, picking an element of a referred array
    /// from its own indices (`base()`). References it cannot take are a
    /// `RefError`.
    fn set_refs(&self, refs: &[RefArg]) -> Result<(), RefError> {
        RefError::expect_count(refs, 0)
    }
}

/// A field, its type erased, or an array of fields: what a reference gives
/// (`RefArg::field`). A handle to the field's register, owning.
#[derive(Clone, Debug)]
pub struct AnyFieldRef {
    inner: AnyInner,
}

#[derive(Clone, Debug)]
enum AnyInner {
    Field(FieldBase),
    /// The elements, flattened in row-major order.
    Array {
        dims: Vec<usize>,
        elements: Vec<AnyFieldRef>,
    },
}

impl AnyFieldRef {
    pub(crate) fn field(base: FieldBase) -> Self {
        AnyFieldRef {
            inner: AnyInner::Field(base),
        }
    }

    /// An array of fields (a path's `[..]`), its elements flattened in
    /// row-major order.
    #[doc(hidden)]
    pub fn array(dims: Vec<usize>, elements: Vec<AnyFieldRef>) -> Self {
        assert_eq!(dims.iter().product::<usize>(), elements.len());
        AnyFieldRef {
            inner: AnyInner::Array { dims, elements },
        }
    }

    /// The fields, flattened: one for a field.
    pub(crate) fn into_elements(self) -> Vec<AnyFieldRef> {
        match self.inner {
            AnyInner::Field(_) => vec![self],
            AnyInner::Array { elements, .. } => elements,
        }
    }

    pub fn is_array(&self) -> bool {
        matches!(self.inner, AnyInner::Array { .. })
    }

    /// The array's dimensions; none for a field.
    pub fn dims(&self) -> &[usize] {
        match &self.inner {
            AnyInner::Field(_) => &[],
            AnyInner::Array { dims, .. } => dims,
        }
    }

    /// The element `indices` of an array, a `RefError` out of its range or
    /// of a field.
    pub fn at(&self, indices: &[usize]) -> Result<AnyFieldRef, RefError> {
        let AnyInner::Array { dims, elements } = &self.inner else {
            return Err(RefError::new(format!(
                "`{}` is not an array",
                self.describe()
            )));
        };
        if indices.len() != dims.len() || indices.iter().zip(dims).any(|(i, d)| i >= d) {
            return Err(RefError::new(format!(
                "index {indices:?} out of the array {dims:?} of `{}`",
                self.describe()
            )));
        }
        let flat = crate::model::flatten(indices, dims);
        Ok(elements[flat].clone())
    }

    /// The field, if it is one, not an array.
    pub fn base(&self) -> Option<&FieldBase> {
        match &self.inner {
            AnyInner::Field(base) => Some(base),
            AnyInner::Array { .. } => None,
        }
    }

    /// The field's path, or the array's first element's with its
    /// dimensions, for messages.
    pub fn describe(&self) -> String {
        match &self.inner {
            AnyInner::Field(base) => base.path(),
            AnyInner::Array { dims, elements } => match elements.first() {
                Some(first) => format!("{} ({dims:?})", first.describe()),
                None => format!("an empty array {dims:?}"),
            },
        }
    }
}

/// A field reference typed by the value it is read as: made by a
/// `BoundRef`, which checks the field's width.
pub struct FieldRef<V> {
    base: FieldBase,
    _value: PhantomData<V>,
}

impl<V> Clone for FieldRef<V> {
    fn clone(&self) -> Self {
        FieldRef {
            base: self.base.clone(),
            _value: PhantomData,
        }
    }
}

impl<V: RalValue> FieldRef<V> {
    /// The field's mirrored value.
    pub fn get(&self) -> V {
        self.base.get()
    }

    pub fn base(&self) -> &FieldBase {
        &self.base
    }
}

/// Where a field or register type keeps a reference, set by its
/// `set_refs`: `set` types it, a `RefError` if the field is wider than `V`
/// or is an array; `get` panics if it is read before it is set, a fault of
/// the type, not of the test.
pub struct BoundRef<V>(OnceCell<FieldRef<V>>);

impl<V> Default for BoundRef<V> {
    fn default() -> Self {
        BoundRef(OnceCell::new())
    }
}

impl<V: RalValue> BoundRef<V> {
    pub fn new() -> Self {
        Self::default()
    }

    /// Keeps `field`, typed as `V`.
    pub fn set(&self, field: AnyFieldRef) -> Result<(), RefError> {
        let Some(base) = field.base() else {
            return Err(RefError::new(format!(
                "`{}` is an array; a field is needed",
                field.describe()
            )));
        };
        if base.width() > V::BITS {
            return Err(RefError::new(format!(
                "`{}` is {} bits wide, read as {} bits",
                base.path(),
                base.width(),
                V::BITS
            )));
        }
        let typed = FieldRef {
            base: base.clone(),
            _value: PhantomData,
        };
        self.0
            .set(typed)
            .map_err(|_| RefError::new(format!("`{}`: bound twice", base.path())))
    }

    pub fn is_set(&self) -> bool {
        self.0.get().is_some()
    }

    /// The reference; panics if it is not set.
    pub fn get(&self) -> &FieldRef<V> {
        self.0
            .get()
            .expect("a reference is read before it is bound (a fault of the field type)")
    }
}

/// A reference given by `ref(..)`, an argument of `set_refs`: the field,
/// and the values after it (their meaning the type's).
#[derive(Clone, Debug)]
pub struct RefArg {
    pub field: AnyFieldRef,
    pub values: &'static [u128],
}
