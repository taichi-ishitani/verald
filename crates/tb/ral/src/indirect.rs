//! Indirect registers: several registers sharing one address, told apart
//! by index fields. The container (`Indirect`) holds the elements, each an
//! ordinary register, and its index fields; an element's access sets them
//! first, and a prediction at the address picks the element they select.

use std::cell::{OnceCell, RefCell};
use std::ops::{Deref, Index};
use std::rc::{Rc, Weak};

use std::fmt;

use verald_tb_core::SequencerHandle;

use crate::access::Transfer;
use crate::bind::{Bind, RegBind};
use crate::error::{BuildError, RalError, RefError};
use crate::field::{FieldBase, RefArg};
use crate::frontdoor::{AnyFrontdoor, Door, LocalFuture, RalFrontdoor};
use crate::model::{Mapped, Mapping, Placement, flatten};
use crate::reg::{BeforeAccess, Reg, RegBase, Register, Rights};
use crate::visit::{FieldView, HasRegs, RegFields, RegView};
use std::any::TypeId;

/// An index field of an indirect register.
enum IndexField {
    /// A reference alone: the element's index of dimension `dim`.
    Array { field: FieldBase, dim: usize },
    /// A reference with a value: an enable, holding `value`.
    Enable { field: FieldBase, value: u128 },
}

impl IndexField {
    fn field(&self) -> &FieldBase {
        match self {
            IndexField::Array { field, .. } | IndexField::Enable { field, .. } => field,
        }
    }
}

/// What an indirect register's elements and the address table share: its
/// array, its elements and its index fields.
#[doc(hidden)]
pub struct IndirectCore {
    name: Rc<str>,
    dims: Box<[usize]>,
    /// The elements, flattened in row-major order.
    elements: RefCell<Vec<Weak<dyn Mapping>>>,
    index: OnceCell<Box<[IndexField]>>,
}

impl IndirectCore {
    fn add_element(&self, element: Weak<dyn Mapping>) {
        self.elements.borrow_mut().push(element);
    }

    fn index(&self) -> &[IndexField] {
        self.index.get().map_or(&[], |index| index)
    }

    /// Keeps the index fields: one alone an array index (the n-th the n-th
    /// dimension's), one with a value an enable.
    fn set_refs(&self, refs: &[RefArg]) -> Result<(), RefError> {
        let mut index = Vec::with_capacity(refs.len());
        let mut dim = 0;
        for r in refs {
            let Some(field) = r.field.base() else {
                return Err(RefError::new(format!(
                    "`{}` is an array: an index field is in none",
                    r.field.describe()
                )));
            };
            if field.index().is_some()
                || !field.register_indices().is_empty()
                || !field.regfile_indices().is_empty()
            {
                return Err(RefError::new(format!(
                    "`{}` is in an array: an index field is in none",
                    field.path()
                )));
            }
            match r.values {
                [] => {
                    if dim == self.dims.len() {
                        return Err(RefError::new(format!(
                            "`{}`: an array index beyond the register's {} dimension{}",
                            field.path(),
                            self.dims.len(),
                            if self.dims.len() == 1 { "" } else { "s" }
                        )));
                    }
                    index.push(IndexField::Array {
                        field: field.clone(),
                        dim,
                    });
                    dim += 1;
                }
                [value] => {
                    if field.width() < 128 && *value >> field.width() != 0 {
                        return Err(RefError::new(format!(
                            "`{}`: {value:#x} is wider than its {} bits",
                            field.path(),
                            field.width()
                        )));
                    }
                    index.push(IndexField::Enable {
                        field: field.clone(),
                        value: *value,
                    });
                }
                _ => RefError::expect_values(r.values, 1)?,
            }
        }
        if dim != self.dims.len() {
            return Err(RefError::new(format!(
                "{dim} array index{} for {} dimension{}",
                if dim == 1 { "" } else { "es" },
                self.dims.len(),
                if self.dims.len() == 1 { "" } else { "s" }
            )));
        }
        self.index
            .set(index.into())
            .map_err(|_| RefError::new("bound twice"))
    }

    /// The values the index fields hold for the element `indices`, each
    /// with its field.
    fn index_values<'a>(
        &'a self,
        indices: &'a [usize],
    ) -> impl Iterator<Item = (&'a FieldBase, u128)> {
        self.index().iter().map(|f| match f {
            IndexField::Array { field, dim } => (field, indices[*dim] as u128),
            IndexField::Enable { field, value } => (field, *value),
        })
    }

    /// The element the index fields' mirrored values select, if any: its
    /// enables hold and its indices are in its array.
    fn select(&self) -> Option<Weak<dyn Mapping>> {
        let mut indices = vec![0; self.dims.len()];
        for f in self.index() {
            let value: u128 = f.field().get();
            match f {
                IndexField::Enable { value: v, .. } if value != *v => return None,
                IndexField::Enable { .. } => {}
                IndexField::Array { dim, .. } => {
                    if value >= self.dims[*dim] as u128 {
                        return None;
                    }
                    indices[*dim] = value as usize;
                }
            }
        }
        self.elements
            .borrow()
            .get(flatten(&indices, &self.dims))
            .cloned()
    }
}

/// Whether an index field both refer to tells `a` and `b` apart (each its
/// index fields and the dimensions they index): enables of different
/// values, or an enable outside the other's array index.
fn told_apart(a: &[IndexField], dims_a: &[usize], b: &[IndexField], dims_b: &[usize]) -> bool {
    let apart = |x: &IndexField, y: &IndexField, dims_y: &[usize]| match (x, y) {
        (IndexField::Enable { value: v, .. }, IndexField::Enable { value: w, .. }) => v != w,
        (IndexField::Enable { value, .. }, IndexField::Array { dim, .. }) => {
            *value >= dims_y[*dim] as u128
        }
        _ => false,
    };
    a.iter().any(|x| {
        b.iter().any(|y| {
            x.field().same_field(y.field()) && (apart(x, y, dims_b) || apart(y, x, dims_a))
        })
    })
}

/// The address table reaches the elements through it, as one register.
impl Mapping for IndirectCore {
    /// Predicts at the element the index fields' mirrored values select.
    fn observe(&self, access: &Transfer<'_>, reporter: Option<&str>) -> bool {
        self.select()
            .and_then(|element| element.upgrade())
            .is_some_and(|element| element.observe(access, reporter))
    }

    fn reset(&self) {
        for element in self.elements.borrow().iter() {
            if let Some(element) = element.upgrade() {
                element.reset();
            }
        }
    }

    /// Indirect registers share their address if their index fields tell
    /// them apart.
    fn share(&self, other: &dyn Mapping) -> Result<(), &'static str> {
        match other.as_any().downcast_ref::<IndirectCore>() {
            Some(other) if told_apart(self.index(), &self.dims, other.index(), &other.dims) => {
                Ok(())
            }
            Some(_) => Err(": their index fields do not tell them apart"),
            None => Err(""),
        }
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

/// An indirect register, `#[reg(kind = indirect, ..)]`: its elements, each
/// an ordinary register, `A` an array of them (`model.register_12[1][2]`)
/// or one register reached through it (`model.register_13.bit_field_0`).
/// An element's access sets the index fields first.
pub struct Indirect<A> {
    elements: A,
    core: Rc<IndirectCore>,
}

impl<A> Indirect<A> {
    /// The register's path in the model.
    pub fn name(&self) -> &str {
        &self.core.name
    }

    /// Binds its index fields, from the `ref(..)`s of its declaration.
    #[doc(hidden)]
    pub fn __set_refs(&self, refs: &[RefArg]) -> Result<(), RefError> {
        self.core.set_refs(refs)
    }

    /// Binds its elements' fields' references.
    #[doc(hidden)]
    pub fn __bind_elements<B: ?Sized>(&self, top: &B) -> Result<(), BuildError>
    where
        A: Bind<B>,
    {
        self.elements.__bind(top)
    }
}

impl<T, const N: usize> Index<usize> for Indirect<[T; N]> {
    type Output = T;

    fn index(&self, i: usize) -> &T {
        &self.elements[i]
    }
}

impl<'a, T, const N: usize> IntoIterator for &'a Indirect<[T; N]> {
    type Item = &'a T;
    type IntoIter = std::slice::Iter<'a, T>;

    fn into_iter(self) -> Self::IntoIter {
        self.elements.iter()
    }
}

impl<R: Reg> Deref for Indirect<IndirectElement<R>> {
    type Target = IndirectElement<R>;

    fn deref(&self) -> &IndirectElement<R> {
        &self.elements
    }
}

/// An element of an indirect register: an ordinary register, whose accesses
/// set the index fields first. Its fields are reached through it
/// (`model.register_12[1][2].bit_field_0`); the register itself is not, so
/// no access skips the index fields.
pub struct IndirectElement<R: Reg> {
    register: Register<R>,
    core: Rc<IndirectCore>,
}

impl<R: Reg> Deref for IndirectElement<R> {
    type Target = R;

    fn deref(&self) -> &R {
        &self.register
    }
}

impl<R: Reg> fmt::Debug for IndirectElement<R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "IndirectElement({})", self.name())
    }
}

impl<R: Reg> IndirectElement<R> {
    /// The element's path in the model (`register_12[1][2]`).
    pub fn name(&self) -> &str {
        self.register.name()
    }

    /// The indirect register's address, every element's.
    pub fn address(&self) -> u64 {
        self.register.address()
    }

    pub fn offset(&self) -> u64 {
        self.register.offset()
    }

    pub fn width(&self) -> usize {
        self.register.width()
    }

    pub fn rights(&self) -> Rights {
        self.register.rights()
    }

    /// Its indices in the indirect register's array.
    pub fn indices(&self) -> &[usize] {
        self.register.indices()
    }

    pub fn base(&self) -> &RegBase {
        self.register.base()
    }

    pub fn kind(&self) -> &R::Kind {
        self.register.kind()
    }

    /// As `Register::get`.
    pub fn get(&self) -> R::Value {
        self.register.get()
    }

    pub fn get_raw(&self) -> R::Raw {
        self.register.get_raw()
    }

    pub fn reset_value(&self) -> R::Raw {
        self.register.reset_value()
    }

    /// As `Register::update`, the index fields set first if it writes.
    pub async fn update<S: RalFrontdoor>(
        &self,
        sequencer: &SequencerHandle<S>,
        value: R::Value,
    ) -> Result<(), RalError> {
        self.register
            .update_with(sequencer, value, &self.select())
            .await
    }

    /// As `Register::write`, the index fields set first.
    pub async fn write<S: RalFrontdoor>(
        &self,
        sequencer: &SequencerHandle<S>,
        value: R::Value,
    ) -> Result<(), RalError> {
        self.register
            .write_with(sequencer, value, &self.select())
            .await
    }

    pub async fn write_raw<S: RalFrontdoor>(
        &self,
        sequencer: &SequencerHandle<S>,
        value: R::Raw,
    ) -> Result<(), RalError> {
        self.register
            .write_raw_with(sequencer, value, &self.select())
            .await
    }

    /// As `Register::read`, the index fields set first.
    pub async fn read<S: RalFrontdoor>(
        &self,
        sequencer: &SequencerHandle<S>,
    ) -> Result<R::Value, RalError> {
        self.register.read_with(sequencer, &self.select()).await
    }

    pub async fn read_raw<S: RalFrontdoor>(
        &self,
        sequencer: &SequencerHandle<S>,
    ) -> Result<R::Raw, RalError> {
        self.register.read_raw_with(sequencer, &self.select()).await
    }

    fn select(&self) -> Select<'_> {
        Select {
            core: &self.core,
            indices: self.register.indices(),
        }
    }
}

impl<B: ?Sized, R: RegBind<B>> Bind<B> for IndirectElement<R> {
    fn __bind(&self, top: &B) -> Result<(), BuildError> {
        self.register.__bind(top)
    }
}

impl<R: Reg> RegFields for IndirectElement<R> {
    type Fields = R;
}

/// An element is listed as an ordinary register, its accesses setting the
/// index fields first.
impl<R: Reg> RegView for IndirectElement<R> {
    fn name(&self) -> &str {
        IndirectElement::name(self)
    }

    fn address(&self) -> u64 {
        IndirectElement::address(self)
    }

    fn width(&self) -> usize {
        R::WIDTH
    }

    fn rights(&self) -> Rights {
        R::RIGHTS
    }

    fn get_raw(&self) -> Vec<u64> {
        RegView::get_raw(&self.register)
    }

    fn reset_value(&self) -> Vec<u64> {
        RegView::reset_value(&self.register)
    }

    fn fields(&self) -> Vec<FieldView> {
        self.register.field_views()
    }

    fn write<'a>(
        &'a self,
        frontdoor: &'a dyn AnyFrontdoor,
        value: &'a [u64],
    ) -> LocalFuture<'a, Result<(), RalError>> {
        self.register.write_erased(frontdoor, value, self.select())
    }

    fn read<'a>(
        &'a self,
        frontdoor: &'a dyn AnyFrontdoor,
    ) -> LocalFuture<'a, Result<Vec<u64>, RalError>> {
        self.register.read_erased(frontdoor, self.select())
    }

    fn __fields_type(&self) -> TypeId {
        TypeId::of::<R>()
    }

    fn __reset(&self) {
        self.register.__reset();
    }
}

impl<R: Reg> HasRegs for IndirectElement<R> {
    fn __collect<'a>(&'a self, out: &mut Vec<&'a dyn RegView>) {
        out.push(self);
    }
}

impl<A: IndirectElements + RegFields> RegFields for Indirect<A> {
    type Fields = <A as RegFields>::Fields;
}

/// Its elements, in order.
impl<A: HasRegs> HasRegs for Indirect<A> {
    fn __collect<'a>(&'a self, out: &mut Vec<&'a dyn RegView>) {
        self.elements.__collect(out);
    }
}

/// Before an element's access: its index fields set to its values, each
/// register holding them updated once, all its index fields together.
struct Select<'a> {
    core: &'a IndirectCore,
    indices: &'a [usize],
}

impl BeforeAccess for Select<'_> {
    async fn before<D: Door + ?Sized>(&self, sequencer: &D) -> Result<(), RalError> {
        for (parent, sets) in index_writes(self.core, self.indices) {
            parent.update_fields(sequencer, &sets).await?;
        }
        Ok(())
    }
}

/// An indirect register's elements: a register, or an array of them.
#[doc(hidden)]
pub trait IndirectElements: Sized {
    type Leaf: Reg;

    /// The array's dimensions, outermost first, into `out`.
    fn dims(out: &mut Vec<usize>);

    fn build(
        at: &Placement<'_>,
        core: &Rc<IndirectCore>,
        prefix: &mut Vec<usize>,
        dims: &[usize],
    ) -> Result<Self, BuildError>;
}

impl<R: Reg> IndirectElements for IndirectElement<R> {
    type Leaf = R;

    fn dims(_: &mut Vec<usize>) {}

    fn build(
        at: &Placement<'_>,
        core: &Rc<IndirectCore>,
        prefix: &mut Vec<usize>,
        dims: &[usize],
    ) -> Result<Self, BuildError> {
        // reached through the indirect register's entry
        let register = Register::<R>::build_unmapped(at, prefix, dims)?;
        core.add_element(register.mapping());
        Ok(IndirectElement {
            register,
            core: core.clone(),
        })
    }
}

impl<T: IndirectElements, const N: usize> IndirectElements for [T; N] {
    type Leaf = T::Leaf;

    fn dims(out: &mut Vec<usize>) {
        out.push(N);
        T::dims(out);
    }

    fn build(
        at: &Placement<'_>,
        core: &Rc<IndirectCore>,
        prefix: &mut Vec<usize>,
        dims: &[usize],
    ) -> Result<Self, BuildError> {
        crate::model::try_array(|i| {
            prefix.push(i);
            let element = T::build(at, core, prefix, dims);
            prefix.pop();
            element
        })
    }
}

impl<A: IndirectElements> Mapped for Indirect<A> {
    const SIZE: u64 = <A::Leaf as Reg>::WIDTH.div_ceil(8) as u64;

    const CHECK_ARRAY: () = panic!(
        "an indirect register is not arrayed by `#[addrmap(.., array = [..])]`: its array is \
         its own (`#[reg(.., array = [..])]`)"
    );

    fn __build(at: &Placement<'_>) -> Result<Self, BuildError> {
        let mut dims = Vec::new();
        A::dims(&mut dims);
        let core = Rc::new(IndirectCore {
            name: at.path().clone(),
            dims: dims.clone().into(),
            elements: RefCell::new(Vec::new()),
            index: OnceCell::new(),
        });
        let elements = A::build(at, &core, &mut Vec::new(), &dims)?;
        let mapping: Rc<dyn Mapping> = core.clone();
        at.table().borrow_mut().add(
            at.address(),
            Self::SIZE,
            <A::Leaf as Reg>::RIGHTS,
            core.name.clone(),
            Rc::downgrade(&mapping),
        );
        Ok(Indirect { elements, core })
    }
}

/// A register's index fields an element's access sets, each `(lsb, width,
/// value)`.
type IndexWrite = (Rc<RegBase>, Vec<(usize, usize, u128)>);

/// The index fields an element's access sets, grouped by the register
/// holding them.
fn index_writes(core: &IndirectCore, indices: &[usize]) -> Vec<IndexWrite> {
    let mut writes: Vec<IndexWrite> = Vec::new();
    for (field, value) in core.index_values(indices) {
        let set = (field.lsb(), field.width(), value);
        match writes
            .iter_mut()
            .find(|(reg, _)| Rc::ptr_eq(reg, field.register()))
        {
            Some((_, sets)) => sets.push(set),
            None => writes.push((field.register().clone(), vec![set])),
        }
    }
    writes
}
