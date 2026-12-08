//! The model's address map: its settings and its address table, made by
//! the root block and held by every node; building the tree (`Placement`,
//! `Mapped`); and prediction from observed accesses.

use std::any::Any;
use std::cell::{Cell, OnceCell, RefCell};
use std::rc::{Rc, Weak};

use verald_tb_core::Severity;
use verald_tb_runtime::TestError;

use crate::access::{Direction, RalObserved, Transfer};
use crate::error::{BuildError, RalError};
use crate::reg::Rights;

/// How the model's mirrors follow the hardware, fixed when it is made.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Prediction {
    /// A read or write predicts from its own result when it completes; no
    /// subscriber may be connected.
    Auto,
    /// Only subscribers predict; an access with none connected is an error.
    Explicit,
}

/// Whether reads are checked against the mirror where they are predicted.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ReadCheck {
    On,
    Off,
}

/// What an observed access matched.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Predicted {
    /// A register (or an external register's region).
    Matched,
    /// No register at the address.
    Unmatched,
}

/// What an entry of the address table reaches, its type erased: a
/// register, or several reached at one address.
pub(crate) trait Mapping {
    /// Predicts from an observed transfer, the part of it in the entry (an
    /// error response predicts nothing); `false` if the entry holds nothing
    /// it matches.
    fn observe(&self, access: &Transfer<'_>, reporter: Option<&str>) -> bool;
    /// Sets the mirrors to the reset values, and the fields' states to
    /// theirs.
    fn reset(&self);
    /// Whether it may share its address range with `other`: `Ok`, or why
    /// not, added to the overlap's message (empty for none).
    fn share(&self, _other: &dyn Mapping) -> Result<(), &'static str> {
        Err("")
    }
    /// Itself, for `share` to tell what `other` is.
    fn as_any(&self) -> &dyn Any;
}

/// What an entry of the address table is.
pub(crate) enum Target {
    Mapping(Weak<dyn Mapping>),
    /// An external register's region holding nothing: matched, not
    /// predicted.
    Null,
}

pub(crate) struct Entry {
    addr: u64,
    size: u64,
    name: Rc<str>,
    target: Rc<Target>,
}

impl Entry {
    fn end(&self) -> u64 {
        self.addr + self.size
    }
}

/// The address table, by the kind of access: entries of one kind do not
/// overlap.
#[derive(Default)]
struct AddressTable {
    read: Vec<Entry>,
    write: Vec<Entry>,
}

impl AddressTable {
    fn kind(&self, direction: Direction) -> &[Entry] {
        match direction {
            Direction::Read => &self.read,
            Direction::Write => &self.write,
        }
    }

    /// The entries overlapping `[addr, addr + n)`.
    fn overlapping(&self, direction: Direction, addr: u64, n: u64) -> &[Entry] {
        let entries = self.kind(direction);
        let start = entries.partition_point(|e| e.end() <= addr);
        let end = start + entries[start..].partition_point(|e| e.addr < addr + n);
        &entries[start..end]
    }
}

/// The table's entries as the build adds them.
#[doc(hidden)]
#[derive(Default)]
pub struct TableBuilder {
    entries: Vec<(Entry, Rights)>,
    mappings: Vec<Weak<dyn Mapping>>,
}

impl TableBuilder {
    pub(crate) fn add(
        &mut self,
        addr: u64,
        size: u64,
        rights: Rights,
        name: Rc<str>,
        mapping: Weak<dyn Mapping>,
    ) {
        self.mappings.push(mapping.clone());
        self.entries.push((
            Entry {
                addr,
                size,
                name,
                target: Rc::new(Target::Mapping(mapping)),
            },
            rights,
        ));
    }

    /// An external register's region holding nothing.
    pub(crate) fn add_null(&mut self, addr: u64, size: u64, name: Rc<str>) {
        self.entries.push((
            Entry {
                addr,
                size,
                name,
                target: Rc::new(Target::Null),
            },
            Rights::Rw,
        ));
    }

    fn finish(self) -> Result<(AddressTable, Vec<Weak<dyn Mapping>>), BuildError> {
        let mut table = AddressTable::default();
        for (entry, rights) in self.entries {
            let both = rights.readable() && rights.writable();
            if both {
                table.write.push(Entry {
                    addr: entry.addr,
                    size: entry.size,
                    name: entry.name.clone(),
                    target: entry.target.clone(),
                });
                table.read.push(entry);
            } else if rights.readable() {
                table.read.push(entry);
            } else {
                table.write.push(entry);
            }
        }
        for entries in [&mut table.read, &mut table.write] {
            entries.sort_by_key(|e| e.addr);
            for (i, a) in entries.iter().enumerate() {
                for b in entries[i + 1..].iter().take_while(|b| b.addr < a.end()) {
                    check_overlap(a, b)?;
                }
            }
        }
        Ok((table, self.mappings))
    }
}

/// Two entries overlapping: an error, unless they span the same range and
/// may share it.
fn check_overlap(a: &Entry, b: &Entry) -> Result<(), BuildError> {
    let why = match (&*a.target, &*b.target) {
        _ if a.addr != b.addr || a.size != b.size => "",
        (Target::Mapping(x), Target::Mapping(y)) => match (x.upgrade(), y.upgrade()) {
            (Some(x), Some(y)) => match x.share(&*y) {
                Ok(()) => return Ok(()),
                Err(why) => why,
            },
            _ => "",
        },
        _ => "",
    };
    Err(BuildError::new(format!(
        "`{}` ({:#x}..{:#x}) overlaps `{}` ({:#x}..{:#x}){why}",
        b.name,
        b.addr,
        b.end(),
        a.name,
        a.addr,
        a.end()
    )))
}

/// The model's address map, one per model, which every node holds: the
/// base address, the settings and the address table, fixed once built,
/// what UVM's `uvm_reg_map` holds but the bus's concerns. Made by the root
/// block; each member `#[addrmap]` places is an entry of it.
#[doc(hidden)]
pub struct AddressMap {
    name: Rc<str>,
    base: u64,
    prediction: Prediction,
    read_check: ReadCheck,
    table: OnceCell<AddressTable>,
    mappings: OnceCell<Vec<Weak<dyn Mapping>>>,
    subscribers: Cell<usize>,
}

impl AddressMap {
    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn base(&self) -> u64 {
        self.base
    }

    pub fn prediction(&self) -> Prediction {
        self.prediction
    }

    pub fn read_check(&self) -> ReadCheck {
        self.read_check
    }

    /// Tells the model a subscriber predicts for it: an error for a model
    /// predicting automatically, which would predict twice.
    pub fn connect_subscriber(&self) -> Result<(), TestError> {
        if self.prediction == Prediction::Auto {
            return Err(TestError::new(format!(
                "a subscriber is connected to `{}`, whose prediction is `Prediction::Auto`: \
                 it would predict twice",
                self.name
            )));
        }
        self.subscribers.set(self.subscribers.get() + 1);
        Ok(())
    }

    /// Before a front-door access: a model predicted explicitly needs a
    /// subscriber, or its mirrors would never change.
    pub(crate) fn check_access(&self) -> Result<(), RalError> {
        if self.prediction == Prediction::Explicit && self.subscribers.get() == 0 {
            return Err(RalError::Fatal(TestError::new(format!(
                "`{}` is predicted explicitly (`Prediction::Explicit`) but no subscriber is \
                 connected to it",
                self.name
            ))));
        }
        Ok(())
    }

    /// Predicts from an observed access, read checks reported at
    /// `reporter` (the register's name if `None`).
    pub(crate) fn predict(&self, access: &Transfer<'_>, reporter: Option<&str>) -> Predicted {
        let Some(table) = self.table.get() else {
            return Predicted::Unmatched;
        };
        let entries = table.overlapping(access.direction, access.addr, access.n_bytes as u64);
        let mut matched = Predicted::Unmatched;
        for entry in entries {
            let hit = match &*entry.target {
                Target::Mapping(mapping) => mapping
                    .upgrade()
                    .is_some_and(|m| m.observe(access, reporter)),
                Target::Null => true,
            };
            if hit {
                matched = Predicted::Matched;
            }
        }
        matched
    }

    /// Resets every register's mirror and its fields' states.
    pub fn reset(&self) {
        for mapping in self.mappings.get().into_iter().flatten() {
            if let Some(mapping) = mapping.upgrade() {
                mapping.reset();
            }
        }
    }

    /// Reports an error of the model, at `path`.
    pub(crate) fn error(path: &str, message: std::fmt::Arguments<'_>) {
        verald_tb_core::__private::report(Severity::Error, path, message);
    }
}

/// Where a node of the model is built: the address map, its absolute
/// address and its offset in its parent, its path in the model, and its
/// array indices.
#[doc(hidden)]
pub struct Placement<'a> {
    map: &'a Rc<AddressMap>,
    table: &'a RefCell<TableBuilder>,
    address: u64,
    offset: u64,
    path: Rc<str>,
    /// The enclosing register files' indices, each `(index, dimension)`,
    /// every level's, outermost first.
    regfile_indices: Vec<(usize, usize)>,
    /// The number of `regfile_indices` each enclosing register file has,
    /// outermost first: 0 for one not arrayed.
    regfile_levels: Vec<usize>,
    /// The node's own indices, if it is an element of an array.
    indices: Vec<(usize, usize)>,
    /// The bytes of an external register's region, if the node is placed
    /// as one.
    region: Option<u64>,
}

impl<'a> Placement<'a> {
    pub fn map(&self) -> &Rc<AddressMap> {
        self.map
    }

    pub(crate) fn table(&self) -> &RefCell<TableBuilder> {
        self.table
    }

    pub fn address(&self) -> u64 {
        self.address
    }

    pub fn offset(&self) -> u64 {
        self.offset
    }

    pub fn path(&self) -> &Rc<str> {
        &self.path
    }

    pub fn regfile_indices(&self) -> &[(usize, usize)] {
        &self.regfile_indices
    }

    pub fn regfile_levels(&self) -> &[usize] {
        &self.regfile_levels
    }

    pub fn indices(&self) -> &[(usize, usize)] {
        &self.indices
    }

    pub fn region(&self) -> Option<u64> {
        self.region
    }

    fn child_path(&self, name: &str) -> String {
        if self.path.is_empty() {
            name.to_string()
        } else {
            format!("{}.{name}", self.path)
        }
    }

    /// A member `name` at `offset` in this node.
    pub fn member(&self, name: &str, offset: u64) -> Placement<'a> {
        Placement {
            map: self.map,
            table: self.table,
            address: self.address + offset,
            offset,
            path: Rc::from(self.child_path(name)),
            regfile_indices: self.regfile_indices.clone(),
            regfile_levels: self.regfile_levels.clone(),
            indices: Vec::new(),
            region: None,
        }
    }

    /// An external register `name` at `offset` in this node, its region
    /// `size` bytes.
    pub fn external(&self, name: &str, offset: u64, size: u64) -> Placement<'a> {
        Placement {
            region: Some(size),
            ..self.member(name, offset)
        }
    }

    /// The element `indices` of an arrayed member `name` of dimensions
    /// `dims`, at `offset + i * step`, `i` the indices flattened in
    /// row-major order.
    pub fn element(
        &self,
        name: &str,
        offset: u64,
        step: u64,
        indices: &[usize],
        dims: &[usize],
    ) -> Placement<'a> {
        let flat = flatten(indices, dims);
        let offset = offset + flat as u64 * step;
        let mut path = self.child_path(name);
        for i in indices {
            path.push_str(&format!("[{i}]"));
        }
        Placement {
            map: self.map,
            table: self.table,
            address: self.address + offset,
            offset,
            path: Rc::from(path),
            regfile_indices: self.regfile_indices.clone(),
            regfile_levels: self.regfile_levels.clone(),
            indices: indices.iter().copied().zip(dims.iter().copied()).collect(),
            region: None,
        }
    }

    /// The placement a register file's members are made under: its own
    /// indices become the enclosing register files'.
    pub fn enter_regfile(&self) -> Placement<'a> {
        let mut regfile_indices = self.regfile_indices.clone();
        regfile_indices.extend_from_slice(&self.indices);
        let mut regfile_levels = self.regfile_levels.clone();
        regfile_levels.push(self.indices.len());
        Placement {
            map: self.map,
            table: self.table,
            address: self.address,
            offset: self.offset,
            path: self.path.clone(),
            regfile_indices,
            regfile_levels,
            indices: Vec::new(),
            region: None,
        }
    }

    /// The placement an integrated block's members are made under: a block
    /// of its own, which no indices of its parent's reach.
    pub fn enter_block(&self) -> Placement<'a> {
        Placement {
            map: self.map,
            table: self.table,
            address: self.address,
            offset: self.offset,
            path: self.path.clone(),
            regfile_indices: Vec::new(),
            regfile_levels: Vec::new(),
            indices: Vec::new(),
            region: None,
        }
    }
}

/// Builds an array of `N` elements, `make` given each index.
#[doc(hidden)]
pub fn try_array<T, const N: usize>(
    make: impl FnMut(usize) -> Result<T, BuildError>,
) -> Result<[T; N], BuildError> {
    let elements = (0..N).map(make).collect::<Result<Vec<T>, BuildError>>()?;
    Ok(elements
        .try_into()
        .unwrap_or_else(|_| unreachable!("N elements made")))
}

/// `indices` flattened in row-major order over `dims` (the last fastest).
pub(crate) fn flatten(indices: &[usize], dims: &[usize]) -> usize {
    indices
        .iter()
        .zip(dims)
        .fold(0, |flat, (i, d)| flat * d + i)
}

/// What `#[addrmap]` places in a block or a register file: a register, a
/// register file, a block, a model integrated as an external register. Its parent builds it at its placement.
pub trait Mapped: Sized {
    /// The bytes it spans from its offset: an array's default step.
    const SIZE: u64;

    /// Evaluated where `#[addrmap(.., array = [..])]` arrays it: a type that
    /// is not arrayed so panics, its message the compile error.
    const CHECK_ARRAY: () = ();

    #[doc(hidden)]
    fn __build(at: &Placement<'_>) -> Result<Self, BuildError>;
}

/// A block, generated by `#[block]` or written by hand: what is integrated
/// as an external register, the bound of a block's type parameter
/// (`R: Block = NullBlock`).
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not a block: only a block is integrated as an external register"
)]
pub trait Block: Mapped + crate::visit::HasRegs {}

/// Checks that `T` is a block.
#[doc(hidden)]
pub const fn integrated<T: Block>() {}

/// What an external register's region holds when no model is integrated
/// in it: nothing. Its region is one entry of the address table predicting
/// nothing, so an access observed in it is matched, not reported.
#[derive(Debug)]
pub struct NullBlock;

impl Mapped for NullBlock {
    const SIZE: u64 = 0;

    fn __build(at: &Placement<'_>) -> Result<Self, BuildError> {
        if let Some(size) = at.region() {
            at.table()
                .borrow_mut()
                .add_null(at.address(), size, at.path().clone());
        }
        Ok(NullBlock)
    }
}

impl Block for NullBlock {}

/// The end of the furthest member, the size of a block or a register file:
/// `ends` are each member's offset plus its span.
#[doc(hidden)]
pub const fn max_end(ends: &[u64]) -> u64 {
    let mut max = 0;
    let mut i = 0;
    while i < ends.len() {
        if ends[i] > max {
            max = ends[i];
        }
        i += 1;
    }
    max
}

/// The root of a model: a block made with its settings. Its predictor and
/// its reset reach every register.
pub trait RalModel: 'static {
    #[doc(hidden)]
    fn __map(&self) -> &Rc<AddressMap>;

    /// Predicts from an access a user's own monitor observed; read checks
    /// (`ReadCheck::On`) are reported at the register. Reports nothing of
    /// an access matching no register: whether that is worth a report is
    /// the caller's.
    fn predict(&self, access: &RalObserved) -> Predicted {
        self.__map().predict(&access.transfer(), None)
    }

    /// Sets the mirrored values to the reset values.
    fn reset(&self) {
        self.__map().reset()
    }

    fn prediction(&self) -> Prediction {
        self.__map().prediction()
    }

    fn read_check(&self) -> ReadCheck {
        self.__map().read_check()
    }
}

/// Builds a root block: makes the address map, builds the tree with `build`
/// at the base address, and fixes the address table. `name` names the model
/// in messages.
#[doc(hidden)]
pub fn build_root<T>(
    name: &str,
    base: u64,
    prediction: Prediction,
    read_check: ReadCheck,
    build: impl FnOnce(&Placement<'_>) -> Result<T, BuildError>,
) -> Result<T, BuildError> {
    let map = Rc::new(AddressMap {
        name: Rc::from(name),
        base,
        prediction,
        read_check,
        table: OnceCell::new(),
        mappings: OnceCell::new(),
        subscribers: Cell::new(0),
    });
    let table = RefCell::new(TableBuilder::default());
    let at = Placement {
        map: &map,
        table: &table,
        address: base,
        offset: 0,
        path: Rc::from(""),
        regfile_indices: Vec::new(),
        regfile_levels: Vec::new(),
        indices: Vec::new(),
        region: None,
    };
    let built = build(&at)?;
    let (table, mappings) = table.into_inner().finish()?;
    let _ = map.table.set(table);
    let _ = map.mappings.set(mappings);
    Ok(built)
}
