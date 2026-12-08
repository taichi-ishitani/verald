//! Registers: what the macros generate for one (`Reg`), its register type
//! (`RegType`), and the register as the model holds it (`Register`): its
//! mirror, its accesses and its prediction.

use std::cell::{OnceCell, Ref, RefCell};
use std::fmt;
use std::ops::Deref;
use std::rc::{Rc, Weak};

use verald_tb_core::SequencerHandle;
use verald_tb_ral_macros::reg_type;

use crate::access::{Direction, RalAccess, Status, Transfer};
use crate::error::{BuildError, RalError, RefError};
use crate::field::{FieldBase, FieldContext, FieldType, RefArg};
use crate::frontdoor::{AnyFrontdoor, Door, LocalFuture, RalFrontdoor};
use crate::model::{AddressMap, Mapped, Mapping, Placement, Prediction, ReadCheck, flatten};
use crate::value::{RalValue, WordBuf, hex, set_bit};
use crate::visit::{FieldView, HasRegs, RegFields, RegView};
use std::any::TypeId;

/// A register, its type erased: an entry of the address table, and what its
/// base updates it through (`RegBase::update_fields`).
pub(crate) trait ErasedReg: Mapping {
    /// The data of an update setting the fields `sets` (each `(lsb, width,
    /// value)`) and keeping the others, into `out`; `false` if no write is
    /// needed.
    fn update_data(&self, sets: &[(usize, usize, u128)], out: &mut [u64]) -> bool;
}

/// A register's rights (UVM's `rights`): what its fields' access is read
/// with, as tue does (an RW field in a WO register is WO).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Rights {
    Rw,
    Ro,
    Wo,
}

impl Rights {
    pub fn readable(self) -> bool {
        self != Rights::Wo
    }

    pub fn writable(self) -> bool {
        self != Rights::Ro
    }
}

/// A register's base, as a field's is its `FieldBase`: its place, its
/// mirror and its reset value (in words). Shared: its register type holds
/// it (`RegType::new`), and so do its fields' bases and the register.
pub struct RegBase {
    map: Rc<AddressMap>,
    name: Rc<str>,
    address: u64,
    offset: u64,
    width: usize,
    rights: Rights,
    regfile_indices: Box<[usize]>,
    /// The number of `regfile_indices` each enclosing register file has.
    regfile_levels: Box<[usize]>,
    indices: Box<[usize]>,
    mirror: RefCell<Box<[u64]>>,
    reset: RefCell<Box<[u64]>>,
    /// The register, its type erased: what `update_fields` goes through.
    erased: OnceCell<Weak<dyn ErasedReg>>,
}

impl RegBase {
    /// The register's path in the model.
    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn address(&self) -> u64 {
        self.address
    }

    /// Its offset in its parent.
    pub fn offset(&self) -> u64 {
        self.offset
    }

    pub fn width(&self) -> usize {
        self.width
    }

    pub fn rights(&self) -> Rights {
        self.rights
    }

    /// Its indices, if it is an element of an array.
    pub fn indices(&self) -> &[usize] {
        &self.indices
    }

    /// The enclosing register files' indices, outermost first.
    pub fn regfile_indices(&self) -> &[usize] {
        &self.regfile_indices
    }

    /// The enclosing register files' indices, a slice per register file
    /// (empty for one not arrayed), outermost first.
    pub fn regfile_levels(&self) -> Vec<&[usize]> {
        let mut rest = &self.regfile_indices[..];
        self.regfile_levels
            .iter()
            .map(|&n| {
                let (level, after) = rest.split_at(n);
                rest = after;
                level
            })
            .collect()
    }

    pub(crate) fn mirror(&self) -> Ref<'_, Box<[u64]>> {
        self.mirror.borrow()
    }

    fn n_bytes(&self) -> usize {
        self.width.div_ceil(8)
    }

    /// The register's update, its fields `sets` (each `(lsb, width, value)`)
    /// at those values and the others as `get` gives them: one write, if
    /// any field needs it.
    pub(crate) async fn update_fields<D: Door + ?Sized>(
        &self,
        sequencer: &D,
        sets: &[(usize, usize, u128)],
    ) -> Result<(), RalError> {
        let Some(erased) = self.erased.get().and_then(Weak::upgrade) else {
            return Ok(());
        };
        // Allocated: the register's width is known only at run time here.
        let mut data = vec![0; self.width.div_ceil(64)];
        if erased.update_data(sets, &mut data) {
            access(self, &*erased, sequencer, Direction::Write, &mut data).await?;
        }
        Ok(())
    }
}

impl fmt::Debug for RegBase {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "RegBase({})", self.name)
    }
}

/// What a register type's hooks are given.
pub struct RegContext {
    width: usize,
    rights: Rights,
}

impl RegContext {
    pub fn width(&self) -> usize {
        self.width
    }

    pub fn rights(&self) -> Rights {
        self.rights
    }

    /// The bits of the bytes `byte_enable` covers (bit `b` of element `i`
    /// for byte `b` of word `i`), into `out`.
    pub fn bits_of(&self, byte_enable: &[u8], out: &mut [u64]) {
        out.fill(0);
        for byte in 0..self.width.div_ceil(8) {
            if enabled(byte_enable, byte) {
                for b in byte * 8..((byte + 1) * 8).min(self.width) {
                    set_bit(out, b);
                }
            }
        }
    }
}

/// A register type's base and its construction, which `#[reg_type]`
/// implements.
pub trait HasRegBase: Sized {
    /// Called by the register's construction; the type keeps `base`.
    fn new(base: Rc<RegBase>) -> Self;

    fn base(&self) -> &RegBase;
}

/// A register type: an ordinary register (`DefaultReg`), or a user's (the
/// maskable register), chosen in `#[reg(.., kind = ..)]`. Its hooks have
/// defaults, an ordinary register's. Declared with `#[reg_type]`, which
/// gives it its base (`HasRegBase`), as a field type is.
pub trait RegType: HasRegBase + 'static {
    /// The data written; `enable` the bits of the fields to write (all for
    /// `write`, those needing it for `update`).
    fn write_data(&self, _context: &RegContext, data: &[u64], _enable: &[u64], out: &mut [u64]) {
        out.copy_from_slice(data)
    }

    /// The bits an observed write writes (by default those its byte enables
    /// cover).
    fn written_bits(
        &self,
        context: &RegContext,
        _data: &[u64],
        byte_enable: &[u8],
        out: &mut [u64],
    ) {
        context.bits_of(byte_enable, out)
    }

    /// Overridden by a type taking references, as `FieldType::set_refs`.
    fn set_refs(&self, refs: &[RefArg]) -> Result<(), RefError> {
        RefError::expect_count(refs, 0)
    }
}

/// An ordinary register, after rggen's `default` register type.
#[reg_type]
pub struct DefaultReg;

impl RegType for DefaultReg {}

/// Each field of a register, visited statically: the register's code calls
/// `field` once per field (per element of an arrayed field). The
/// framework's own; a user lists the fields with `RegView::fields`.
#[doc(hidden)]
pub trait RawFieldVisitor {
    fn field<F: FieldType>(&mut self, field: &F, state: &RefCell<F::State>, volatile: bool);
}

/// A field's reset value, as `#[field(reset = ..)]` gives it.
#[doc(hidden)]
#[derive(Clone, Copy, Debug)]
pub enum ResetValue {
    /// One value, every element's.
    One(u128),
    /// A value per element, flattened over every level's indices
    /// (enclosing register files', the register's, the field's), the last
    /// fastest.
    Each(&'static [u128]),
}

/// What a register's construction makes its fields with.
#[doc(hidden)]
pub struct RegBuilder {
    base: Rc<RegBase>,
    regfile_dims: Vec<(usize, usize)>,
    dims: Vec<(usize, usize)>,
    reset: Box<[u64]>,
}

impl RegBuilder {
    /// Makes the field `name` (the element `index` of an array of `dim`, if
    /// arrayed), and puts its reset value in the register's.
    pub fn field<F: FieldType>(
        &mut self,
        name: &'static str,
        lsb: usize,
        width: usize,
        index: Option<(usize, usize)>,
        reset: ResetValue,
    ) -> Result<F, BuildError> {
        if width == 0 || width > 128 {
            // A field's value type is a primitive, `bool` .. `u128`.
            return Err(BuildError::new(format!(
                "`{}.{name}`: a field of {width} bits: 1 to 128 bits are taken",
                self.base.name()
            )));
        }
        let value = match reset {
            ResetValue::One(v) => v,
            ResetValue::Each(values) => {
                let levels: Vec<(usize, usize)> = self
                    .regfile_dims
                    .iter()
                    .chain(&self.dims)
                    .copied()
                    .chain(index)
                    .collect();
                let (indices, dims): (Vec<usize>, Vec<usize>) = levels.into_iter().unzip();
                let total: usize = dims.iter().product();
                if values.len() != total {
                    return Err(BuildError::new(format!(
                        "`{}.{name}`: {} reset values for {total} elements",
                        self.base.name(),
                        values.len()
                    )));
                }
                values[flatten(&indices, &dims)]
            }
        };
        value.insert_bits(&mut self.reset, lsb, width);
        Ok(F::new(FieldBase::new(
            self.base.clone(),
            name,
            lsb,
            width,
            index.map(|(i, _)| i),
        )))
    }
}

/// What the macros generate for a register: its value struct and `Raw`,
/// the conversions between them, its construction, and the visit of its
/// fields, on which `Register` builds everything else.
pub trait Reg: Sized + 'static {
    /// The register's raw value: the smallest type holding its width.
    type Raw: RalValue;
    /// The register's value struct, a member per field.
    type Value: Copy + Eq + fmt::Debug;
    /// Its register type.
    type Kind: RegType;
    const WIDTH: usize;
    const RIGHTS: Rights;

    /// Makes the fields.
    fn new(builder: &mut RegBuilder) -> Result<Self, BuildError>;

    /// Calls `visitor` with each field, in order.
    #[doc(hidden)]
    fn __visit_fields<V: RawFieldVisitor>(&self, visitor: &mut V);

    fn value_to_words(value: &Self::Value, out: &mut [u64]);

    fn value_from_words(words: &[u64]) -> Self::Value;
}

type Words<R> = <<R as Reg>::Raw as RalValue>::Words;

struct RegInner<R: Reg> {
    base: Rc<RegBase>,
    kind: R::Kind,
    fields: R,
}

/// A register of the model: its fields (reached through it,
/// `model.register_0.bit_field_0`), its mirror and its accesses. A handle:
/// the address table reaches the same register.
pub struct Register<R: Reg> {
    inner: Rc<RegInner<R>>,
}

impl<R: Reg> Deref for Register<R> {
    type Target = R;

    fn deref(&self) -> &R {
        &self.inner.fields
    }
}

impl<R: Reg> fmt::Debug for Register<R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Register({})", self.inner.base.name)
    }
}

impl<R: Reg> Mapped for Register<R> {
    const SIZE: u64 = R::WIDTH.div_ceil(8) as u64;

    fn __build(at: &Placement<'_>) -> Result<Self, BuildError> {
        let inner = RegInner::<R>::make(at, at.path().clone(), at.indices())?;
        let mapping: Rc<dyn Mapping> = inner.clone();
        at.table().borrow_mut().add(
            at.address(),
            inner.base.n_bytes() as u64,
            R::RIGHTS,
            inner.base.name.clone(),
            Rc::downgrade(&mapping),
        );
        Ok(Register { inner })
    }
}

impl<R: Reg> Register<R> {
    /// The register `indices` (of dimensions `dims`) of the node at `at`,
    /// at its address, reached by no entry of its own: what reaches it adds
    /// its entry (`mapping`).
    pub(crate) fn build_unmapped(
        at: &Placement<'_>,
        indices: &[usize],
        dims: &[usize],
    ) -> Result<Self, BuildError> {
        let mut path = at.path().to_string();
        for i in indices {
            path.push_str(&format!("[{i}]"));
        }
        let indices: Vec<(usize, usize)> =
            indices.iter().copied().zip(dims.iter().copied()).collect();
        let inner = RegInner::<R>::make(at, Rc::from(path), &indices)?;
        Ok(Register { inner })
    }

    /// The register as the address table reaches it.
    pub(crate) fn mapping(&self) -> Weak<dyn Mapping> {
        let mapping: Rc<dyn Mapping> = self.inner.clone();
        Rc::downgrade(&mapping)
    }
}

impl<R: Reg> RegInner<R> {
    /// The register at `at`, named `name`, its indices `indices` (each
    /// `(index, dimension)`).
    fn make(
        at: &Placement<'_>,
        name: Rc<str>,
        indices: &[(usize, usize)],
    ) -> Result<Rc<Self>, BuildError> {
        let words = R::WIDTH.div_ceil(64);
        let base = Rc::new(RegBase {
            map: at.map().clone(),
            name,
            address: at.address(),
            offset: at.offset(),
            width: R::WIDTH,
            rights: R::RIGHTS,
            regfile_indices: at.regfile_indices().iter().map(|(i, _)| *i).collect(),
            regfile_levels: at.regfile_levels().into(),
            indices: indices.iter().map(|(i, _)| *i).collect(),
            mirror: RefCell::new(vec![0; words].into()),
            reset: RefCell::new(vec![0; words].into()),
            erased: OnceCell::new(),
        });
        let mut builder = RegBuilder {
            base: base.clone(),
            regfile_dims: at.regfile_indices().to_vec(),
            dims: indices.to_vec(),
            reset: vec![0; words].into(),
        };
        let fields = R::new(&mut builder)?;
        base.mirror.borrow_mut().copy_from_slice(&builder.reset);
        *base.reset.borrow_mut() = builder.reset;
        let kind = R::Kind::new(base.clone());
        let inner = Rc::new(RegInner { base, kind, fields });
        let erased: Rc<dyn ErasedReg> = inner.clone();
        let _ = inner.base.erased.set(Rc::downgrade(&erased));
        Ok(inner)
    }
}

impl<R: Reg> Register<R> {
    /// The register's path in the model.
    pub fn name(&self) -> &str {
        &self.inner.base.name
    }

    pub fn address(&self) -> u64 {
        self.inner.base.address
    }

    /// Its offset in its parent.
    pub fn offset(&self) -> u64 {
        self.inner.base.offset
    }

    pub fn width(&self) -> usize {
        R::WIDTH
    }

    pub fn rights(&self) -> Rights {
        R::RIGHTS
    }

    /// Its indices, if it is an element of an array.
    pub fn indices(&self) -> &[usize] {
        &self.inner.base.indices
    }

    /// Its base: its place.
    pub fn base(&self) -> &RegBase {
        &self.inner.base
    }

    /// Its register type.
    pub fn kind(&self) -> &R::Kind {
        &self.inner.kind
    }

    /// The value from the mirrored values, each field that has an effect
    /// when written at its value of no effect.
    pub fn get(&self) -> R::Value {
        let mirror = self.inner.mirror_words();
        let mut out = Words::<R>::zeroed();
        let mut visitor = GetVisitor {
            rights: R::RIGHTS,
            mirror: mirror.as_ref(),
            out: out.as_mut(),
        };
        self.inner.fields.__visit_fields(&mut visitor);
        R::value_from_words(out.as_ref())
    }

    /// The mirrored value, whole.
    pub fn get_raw(&self) -> R::Raw {
        R::Raw::from_bits(self.inner.mirror_words().as_ref(), 0, R::WIDTH)
    }

    /// The reset value, whole.
    pub fn reset_value(&self) -> R::Raw {
        R::Raw::from_bits(&self.inner.base.reset.borrow(), 0, R::WIDTH)
    }

    /// Writes the register once if any field needs it: a field whose value
    /// differs from the mirrored (or, for one whose write has an effect,
    /// from the value of no effect).
    pub async fn update<S: RalFrontdoor>(
        &self,
        sequencer: &SequencerHandle<S>,
        value: R::Value,
    ) -> Result<(), RalError> {
        self.update_with(sequencer, value, &Nothing).await
    }

    /// Writes the register.
    pub async fn write<S: RalFrontdoor>(
        &self,
        sequencer: &SequencerHandle<S>,
        value: R::Value,
    ) -> Result<(), RalError> {
        self.write_with(sequencer, value, &Nothing).await
    }

    /// Writes the register's raw value.
    pub async fn write_raw<S: RalFrontdoor>(
        &self,
        sequencer: &SequencerHandle<S>,
        value: R::Raw,
    ) -> Result<(), RalError> {
        self.write_raw_with(sequencer, value, &Nothing).await
    }

    /// Reads the register.
    pub async fn read<S: RalFrontdoor>(
        &self,
        sequencer: &SequencerHandle<S>,
    ) -> Result<R::Value, RalError> {
        self.read_with(sequencer, &Nothing).await
    }

    /// Reads the register's raw value.
    pub async fn read_raw<S: RalFrontdoor>(
        &self,
        sequencer: &SequencerHandle<S>,
    ) -> Result<R::Raw, RalError> {
        self.read_raw_with(sequencer, &Nothing).await
    }

    /// `update`, `before` run before its access if it makes one.
    pub(crate) async fn update_with<D: Door + ?Sized>(
        &self,
        sequencer: &D,
        value: R::Value,
        before: &impl BeforeAccess,
    ) -> Result<(), RalError> {
        let mirror = self.inner.mirror_words();
        let mut written = Words::<R>::zeroed();
        R::value_to_words(&value, written.as_mut());
        let mut data = Words::<R>::zeroed();
        let mut enable = Words::<R>::zeroed();
        let mut visitor = UpdateVisitor {
            rights: R::RIGHTS,
            mirror: mirror.as_ref(),
            written: written.as_ref(),
            data: data.as_mut(),
            enable: enable.as_mut(),
            needed: false,
        };
        self.inner.fields.__visit_fields(&mut visitor);
        if !visitor.needed {
            return Ok(());
        }
        self.write_words(sequencer, data.as_ref(), enable.as_ref(), before)
            .await
    }

    pub(crate) async fn write_with<D: Door + ?Sized>(
        &self,
        sequencer: &D,
        value: R::Value,
        before: &impl BeforeAccess,
    ) -> Result<(), RalError> {
        let mut data = Words::<R>::zeroed();
        R::value_to_words(&value, data.as_mut());
        self.write_words(sequencer, data.as_ref(), all_bits::<R>().as_ref(), before)
            .await
    }

    pub(crate) async fn write_raw_with<D: Door + ?Sized>(
        &self,
        sequencer: &D,
        value: R::Raw,
        before: &impl BeforeAccess,
    ) -> Result<(), RalError> {
        let mut data = Words::<R>::zeroed();
        value.insert_bits(data.as_mut(), 0, R::WIDTH);
        self.write_words(sequencer, data.as_ref(), all_bits::<R>().as_ref(), before)
            .await
    }

    pub(crate) async fn read_with<D: Door + ?Sized>(
        &self,
        sequencer: &D,
        before: &impl BeforeAccess,
    ) -> Result<R::Value, RalError> {
        let words = self.read_words(sequencer, before).await?;
        Ok(R::value_from_words(words.as_ref()))
    }

    pub(crate) async fn read_raw_with<D: Door + ?Sized>(
        &self,
        sequencer: &D,
        before: &impl BeforeAccess,
    ) -> Result<R::Raw, RalError> {
        let words = self.read_words(sequencer, before).await?;
        Ok(R::Raw::from_bits(words.as_ref(), 0, R::WIDTH))
    }

    async fn write_words<D: Door + ?Sized>(
        &self,
        sequencer: &D,
        data: &[u64],
        enable: &[u64],
        before: &impl BeforeAccess,
    ) -> Result<(), RalError> {
        let mut out = Words::<R>::zeroed();
        let n = R::WIDTH.div_ceil(64);
        self.inner.kind.write_data(
            &self.inner.context(),
            &data[..n],
            &enable[..n],
            &mut out.as_mut()[..n],
        );
        self.frontdoor(sequencer, Direction::Write, out.as_mut(), before)
            .await
    }

    async fn read_words<D: Door + ?Sized>(
        &self,
        sequencer: &D,
        before: &impl BeforeAccess,
    ) -> Result<Words<R>, RalError> {
        let mut data = Words::<R>::zeroed();
        self.frontdoor(sequencer, Direction::Read, data.as_mut(), before)
            .await?;
        Ok(data)
    }

    /// One access through the front door, `before` run first.
    async fn frontdoor<D: Door + ?Sized>(
        &self,
        sequencer: &D,
        direction: Direction,
        data: &mut [u64],
        before: &impl BeforeAccess,
    ) -> Result<(), RalError> {
        let base = &self.inner.base;
        base.map.check_access()?;
        before.before(sequencer).await?;
        let data = &mut data[..R::WIDTH.div_ceil(64)];
        access(base, &*self.inner, sequencer, direction, data).await
    }
}

/// What runs before a register's front-door access, once it is known to be
/// made: given to the access methods' `_with` forms.
pub(crate) trait BeforeAccess {
    async fn before<D: Door + ?Sized>(&self, sequencer: &D) -> Result<(), RalError>;
}

/// Nothing before the access.
struct Nothing;

impl BeforeAccess for Nothing {
    async fn before<D: Door + ?Sized>(&self, _: &D) -> Result<(), RalError> {
        Ok(())
    }
}

/// One access of `reg` through the front door, predicted on completing
/// with `Prediction::Auto`.
async fn access<D: Door + ?Sized>(
    base: &RegBase,
    reg: &dyn ErasedReg,
    sequencer: &D,
    direction: Direction,
    data: &mut [u64],
) -> Result<(), RalError> {
    let mut access = RalAccess {
        addr: base.address,
        direction,
        n_bytes: base.n_bytes(),
        data,
        status: Status::Ok,
    };
    sequencer.ral_access(&mut access).await?;
    if access.status == Status::Error {
        return Err(RalError::Bus {
            addr: base.address,
            direction,
        });
    }
    if base.map.prediction() == Prediction::Auto {
        reg.observe(&access.transfer(), None);
    }
    Ok(())
}

/// Whether byte `byte` is enabled: bit `byte % 8` of element `byte / 8`.
fn enabled(byte_enable: &[u8], byte: usize) -> bool {
    byte_enable
        .get(byte / 8)
        .is_some_and(|e| e >> (byte % 8) & 1 == 1)
}

/// All the register's bits.
fn all_bits<R: Reg>() -> Words<R> {
    let mut words = Words::<R>::zeroed();
    R::Raw::ones(R::WIDTH).insert_bits(words.as_mut(), 0, R::WIDTH);
    words
}

impl<R: Reg> RegInner<R> {
    fn context(&self) -> RegContext {
        RegContext {
            width: R::WIDTH,
            rights: R::RIGHTS,
        }
    }

    /// A copy of the mirror, so that no borrow is held while hooks run.
    fn mirror_words(&self) -> Words<R> {
        let mut words = Words::<R>::zeroed();
        let mirror = self.base.mirror.borrow();
        words.as_mut()[..mirror.len()].copy_from_slice(&mirror);
        words
    }

    fn store_mirror(&self, words: &[u64]) {
        let mut mirror = self.base.mirror.borrow_mut();
        let n = mirror.len();
        mirror.copy_from_slice(&words[..n]);
    }

    /// Predicts a write of `data` on the bits `active`.
    fn predict_write(&self, data: &[u64], active: &[u64]) {
        let current = self.mirror_words();
        let mut next = current;
        let mut visitor = PredictVisitor {
            rights: R::RIGHTS,
            current: current.as_ref(),
            data,
            active,
            next: next.as_mut(),
            direction: Direction::Write,
            check: false,
            mismatches: Vec::new(),
        };
        self.fields.__visit_fields(&mut visitor);
        self.store_mirror(next.as_ref());
    }

    /// Checks a read of `data` on the bits `active` if asked, then predicts
    /// it.
    fn predict_read(&self, data: &[u64], active: &[u64], reporter: Option<&str>) {
        let current = self.mirror_words();
        let mut next = current;
        let check = self.base.map.read_check() == ReadCheck::On;
        let mut visitor = PredictVisitor {
            rights: R::RIGHTS,
            current: current.as_ref(),
            data,
            active,
            next: next.as_mut(),
            direction: Direction::Read,
            check,
            mismatches: Vec::new(),
        };
        self.fields.__visit_fields(&mut visitor);
        let mismatches = std::mem::take(&mut visitor.mismatches);
        self.store_mirror(next.as_ref());
        for mismatch in mismatches {
            match reporter {
                Some(path) => {
                    AddressMap::error(path, format_args!("`{}`: {mismatch}", self.base.name))
                }
                None => AddressMap::error(&self.base.name, format_args!("{mismatch}")),
            }
        }
    }
}

impl<R: Reg> RegInner<R> {
    /// Each field as it is now.
    fn field_views(&self) -> Vec<FieldView> {
        let reset = self.base.reset.borrow().clone();
        let mirror = self.mirror_words();
        let mut visitor = ViewVisitor {
            rights: R::RIGHTS,
            reset: &reset,
            mirror: mirror.as_ref(),
            out: Vec::new(),
        };
        self.fields.__visit_fields(&mut visitor);
        visitor.out
    }
}

/// Each field made a `FieldView`.
struct ViewVisitor<'a> {
    rights: Rights,
    reset: &'a [u64],
    mirror: &'a [u64],
    out: Vec<FieldView>,
}

impl RawFieldVisitor for ViewVisitor<'_> {
    fn field<F: FieldType>(&mut self, field: &F, state: &RefCell<F::State>, volatile: bool) {
        let base = field.base();
        let width = base.width();
        let wide = |value: F::Value| u128::from_bits(value.to_words().as_ref(), 0, width);
        let current = field_value(field, self.mirror);
        let mut state = state.borrow_mut();
        let context = FieldContext::new(self.rights, volatile, &mut *state, width);
        self.out.push(FieldView {
            name: field_label(base),
            lsb: base.lsb(),
            width,
            reset: wide(field_value(field, self.reset)),
            value: wide(current),
            volatile,
            readable: field.readable(&context),
            writable: field.writable(&context),
            expected_read: field.expected_read(&context, current).map(wide),
        });
    }
}

/// A raw value's words, as many as the register's width needs.
fn raw_words<R: Reg>(value: R::Raw) -> Vec<u64> {
    value.to_words().as_ref()[..R::WIDTH.div_ceil(64)].to_vec()
}

impl<R: Reg> Register<R> {
    /// `RegView::write`, `before` run before the access.
    pub(crate) fn write_erased<'a, B: BeforeAccess + 'a>(
        &'a self,
        frontdoor: &'a dyn AnyFrontdoor,
        value: &[u64],
        before: B,
    ) -> LocalFuture<'a, Result<(), RalError>> {
        let value = R::Raw::from_bits(value, 0, R::WIDTH);
        Box::pin(async move { self.write_raw_with(frontdoor, value, &before).await })
    }

    /// `RegView::read`, `before` run before the access.
    pub(crate) fn read_erased<'a, B: BeforeAccess + 'a>(
        &'a self,
        frontdoor: &'a dyn AnyFrontdoor,
        before: B,
    ) -> LocalFuture<'a, Result<Vec<u64>, RalError>> {
        Box::pin(async move {
            let value = self.read_raw_with(frontdoor, &before).await?;
            Ok(raw_words::<R>(value))
        })
    }

    /// `RegView::fields`.
    pub(crate) fn field_views(&self) -> Vec<FieldView> {
        self.inner.field_views()
    }
}

impl<R: Reg> RegFields for Register<R> {
    type Fields = R;
}

impl<R: Reg> RegView for Register<R> {
    fn name(&self) -> &str {
        Register::name(self)
    }

    fn address(&self) -> u64 {
        Register::address(self)
    }

    fn width(&self) -> usize {
        R::WIDTH
    }

    fn rights(&self) -> Rights {
        R::RIGHTS
    }

    fn get_raw(&self) -> Vec<u64> {
        raw_words::<R>(Register::get_raw(self))
    }

    fn reset_value(&self) -> Vec<u64> {
        raw_words::<R>(Register::reset_value(self))
    }

    fn fields(&self) -> Vec<FieldView> {
        self.field_views()
    }

    fn write<'a>(
        &'a self,
        frontdoor: &'a dyn AnyFrontdoor,
        value: &'a [u64],
    ) -> LocalFuture<'a, Result<(), RalError>> {
        self.write_erased(frontdoor, value, Nothing)
    }

    fn read<'a>(
        &'a self,
        frontdoor: &'a dyn AnyFrontdoor,
    ) -> LocalFuture<'a, Result<Vec<u64>, RalError>> {
        self.read_erased(frontdoor, Nothing)
    }

    fn __fields_type(&self) -> TypeId {
        TypeId::of::<R>()
    }

    fn __reset(&self) {
        Mapping::reset(&*self.inner);
    }
}

impl<R: Reg> HasRegs for Register<R> {
    fn __collect<'a>(&'a self, out: &mut Vec<&'a dyn RegView>) {
        out.push(self);
    }
}

impl<R: Reg> Mapping for RegInner<R> {
    fn observe(&self, access: &Transfer<'_>, reporter: Option<&str>) -> bool {
        if access.status == Status::Error {
            return true;
        }
        // The transfer's bytes in the register, little-endian, and those it
        // covers (with its byte enables, for a write).
        let mut data = Words::<R>::zeroed();
        let mut byte_enable = Words::<R>::zeroed_enables();
        let start = access.addr;
        let end = access.addr + access.n_bytes as u64;
        for byte in 0..self.base.n_bytes() {
            let addr = self.base.address + byte as u64;
            if addr < start || addr >= end {
                continue;
            }
            let at = (addr - start) as usize;
            if access.direction == Direction::Write
                && !access.byte_enable.is_empty()
                && !enabled(access.byte_enable, at)
            {
                continue;
            }
            let value = access.data.get(at / 8).copied().unwrap_or(0) >> (at % 8 * 8) & 0xff;
            data.as_mut()[byte / 8] |= value << (byte % 8 * 8);
            byte_enable.as_mut()[byte / 8] |= 1 << (byte % 8);
        }
        let context = self.context();
        let mut active = Words::<R>::zeroed();
        let n = R::WIDTH.div_ceil(64);
        match access.direction {
            Direction::Write => {
                self.kind.written_bits(
                    &context,
                    &data.as_ref()[..n],
                    &byte_enable.as_ref()[..n],
                    &mut active.as_mut()[..n],
                );
                self.predict_write(data.as_ref(), active.as_ref());
            }
            Direction::Read => {
                context.bits_of(byte_enable.as_ref(), active.as_mut());
                self.predict_read(data.as_ref(), active.as_ref(), reporter);
            }
        }
        true
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn reset(&self) {
        {
            let reset = self.base.reset.borrow();
            self.base.mirror.borrow_mut().copy_from_slice(&reset);
        }
        self.fields.__visit_fields(&mut ResetVisitor);
    }
}

impl<R: Reg> ErasedReg for RegInner<R> {
    fn update_data(&self, sets: &[(usize, usize, u128)], out: &mut [u64]) -> bool {
        let mirror = self.mirror_words();
        let mut written = Words::<R>::zeroed();
        let mut visitor = GetVisitor {
            rights: R::RIGHTS,
            mirror: mirror.as_ref(),
            out: written.as_mut(),
        };
        self.fields.__visit_fields(&mut visitor);
        for (lsb, width, value) in sets {
            value.insert_bits(written.as_mut(), *lsb, *width);
        }
        let mut data = Words::<R>::zeroed();
        let mut enable = Words::<R>::zeroed();
        let mut visitor = UpdateVisitor {
            rights: R::RIGHTS,
            mirror: mirror.as_ref(),
            written: written.as_ref(),
            data: data.as_mut(),
            enable: enable.as_mut(),
            needed: false,
        };
        self.fields.__visit_fields(&mut visitor);
        if !visitor.needed {
            return false;
        }
        let n = R::WIDTH.div_ceil(64);
        self.kind.write_data(
            &self.context(),
            &data.as_ref()[..n],
            &enable.as_ref()[..n],
            &mut out[..n],
        );
        true
    }
}

fn field_value<F: FieldType>(field: &F, words: &[u64]) -> F::Value {
    let base = field.base();
    F::Value::from_bits(words, base.lsb(), base.width())
}

fn put_field<F: FieldType>(field: &F, words: &mut [u64], value: F::Value) {
    let base = field.base();
    value.insert_bits(words, base.lsb(), base.width());
}

struct GetVisitor<'a> {
    rights: Rights,
    mirror: &'a [u64],
    out: &'a mut [u64],
}

impl RawFieldVisitor for GetVisitor<'_> {
    fn field<F: FieldType>(&mut self, field: &F, state: &RefCell<F::State>, volatile: bool) {
        let current = field_value(field, self.mirror);
        let mut state = state.borrow_mut();
        let context = FieldContext::new(self.rights, volatile, &mut *state, field.base().width());
        let value = field.no_effect(&context, current).unwrap_or(current);
        put_field(field, self.out, value);
    }
}

struct UpdateVisitor<'a> {
    rights: Rights,
    mirror: &'a [u64],
    written: &'a [u64],
    data: &'a mut [u64],
    enable: &'a mut [u64],
    needed: bool,
}

impl RawFieldVisitor for UpdateVisitor<'_> {
    fn field<F: FieldType>(&mut self, field: &F, state: &RefCell<F::State>, volatile: bool) {
        let current = field_value(field, self.mirror);
        let written = field_value(field, self.written);
        let mut state = state.borrow_mut();
        let width = field.base().width();
        let context = FieldContext::new(self.rights, volatile, &mut *state, width);
        let no_effect = field.no_effect(&context, current);
        let value = if !field.writable(&context) {
            no_effect.unwrap_or(current)
        } else {
            match no_effect {
                Some(no_effect) if written != no_effect => {
                    put_field(field, self.enable, F::Value::ones(width));
                    self.needed = true;
                    written
                }
                Some(no_effect) => no_effect,
                // Any write acts: never needs one, written as given.
                None => written,
            }
        };
        put_field(field, self.data, value);
    }
}

struct PredictVisitor<'a> {
    rights: Rights,
    current: &'a [u64],
    data: &'a [u64],
    active: &'a [u64],
    next: &'a mut [u64],
    direction: Direction,
    check: bool,
    mismatches: Vec<String>,
}

impl RawFieldVisitor for PredictVisitor<'_> {
    fn field<F: FieldType>(&mut self, field: &F, state: &RefCell<F::State>, volatile: bool) {
        let active = field_value(field, self.active);
        if active == F::Value::zero() {
            return;
        }
        let current = field_value(field, self.current);
        let given = field_value(field, self.data);
        let mut state = state.borrow_mut();
        let width = field.base().width();
        let mut context = FieldContext::new(self.rights, volatile, &mut *state, width);
        let predicted = match self.direction {
            Direction::Write => {
                if !field.writable(&context) {
                    return;
                }
                field.predict_write(&mut context, current, given)
            }
            Direction::Read => {
                if !field.readable(&context) {
                    return;
                }
                if self.check
                    && let Some(expected) = field.expected_read(&context, current)
                    && expected & active != given & active
                {
                    // Allocated only for the message of a mismatch.
                    let mut words_e = vec![0u64; width.div_ceil(64)];
                    let mut words_g = vec![0u64; width.div_ceil(64)];
                    (expected & active).insert_bits(&mut words_e, 0, width);
                    (given & active).insert_bits(&mut words_g, 0, width);
                    self.mismatches.push(format!(
                        "`{}` read {}, expected {}",
                        field_label(field.base()),
                        hex(&words_g, width),
                        hex(&words_e, width)
                    ));
                }
                field.predict_read(&mut context, current, given)
            }
        };
        let value = (predicted & active) | (current & !active);
        put_field(field, self.next, value);
    }
}

fn field_label(base: &FieldBase) -> String {
    match base.index() {
        Some(i) => format!("{}[{i}]", base.name()),
        None => base.name().to_string(),
    }
}

struct ResetVisitor;

impl RawFieldVisitor for ResetVisitor {
    fn field<F: FieldType>(&mut self, _field: &F, state: &RefCell<F::State>, _volatile: bool) {
        *state.borrow_mut() = F::State::default();
    }
}
