//! Constrained randomization: SystemVerilog's `rand`, `constraint` and
//! `randomize()` on Rust structs.
//!
//! See `docs/random.md` for the user guide and `docs/random-design.md`
//! for the implementation.
//!
//! ```ignore
//! use verald_random::{RandEnum, constraints, randomize, randomize_with};
//!
//! #[derive(Clone, Copy, PartialEq, Eq, Default, RandEnum)]
//! enum Op { #[default] Add, Sub, Mul }
//!
//! #[randomize]
//! #[derive(Clone, Default)]
//! struct AluCmd {
//!     #[rand] op: Op,
//!     #[rand] a: u8,
//!     limit: u8,
//! }
//!
//! #[constraints]
//! impl AluCmd {
//!     fn small_mul() {
//!         if op == Op::Mul { a < limit; }
//!     }
//! }
//!
//! let mut cmd = AluCmd { limit: 8, ..Default::default() };
//! cmd.randomize()?;
//! ```

mod blast;
mod builder;
mod chain;
mod domain;
mod hash;
mod interval;
mod ir;
mod linear;
mod optimize;
mod order;
#[cfg(feature = "veryl")]
mod rand_enum;
mod rng;
mod sat;
mod solve;
#[cfg_attr(not(feature = "stats"), doc(hidden))]
pub mod stats;
mod value;
mod xor;

use std::cell::{Cell, RefCell};
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

pub use sat::{Lit, SatSolver, SolveResult, Var};
pub use value::RandValue;
pub use verald_random_macros::{
    RandEnum, constraint_fn, constraints, rand_fn, randcase, randomize, randomize_with,
    std_randomize, with,
};

use builder::{Builder, Operand, PathId, Phase, Slot, Solution};
use rng::SplitMix64;

/// The name of a constraint block: `AluCmd::SMALL_MUL`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ConstraintName {
    owner: &'static str,
    name: &'static str,
}

impl ConstraintName {
    #[doc(hidden)]
    pub const fn new(owner: &'static str, name: &'static str) -> ConstraintName {
        ConstraintName { owner, name }
    }

    pub fn name(&self) -> &'static str {
        self.name
    }
}

impl fmt::Display for ConstraintName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}::{}", self.owner, self.name)
    }
}

/// The name of a random field: `AluCmd::A`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FieldName(&'static str);

impl FieldName {
    #[doc(hidden)]
    pub const fn new(name: &'static str) -> FieldName {
        FieldName(name)
    }

    pub fn name(&self) -> &'static str {
        self.0
    }
}

// ===========================================================================
// Errors
// ===========================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RandErrorKind {
    /// The constraints cannot be satisfied together.
    Unsatisfiable,
    /// The solver ran out of time.
    Timeout,
    /// The constraints could not be built (an index outside an array, a
    /// `Vec` without a bound on its length, a field that cannot be used).
    Invalid,
}

/// Why `randomize()` failed. Its `Display` is the report.
#[derive(Clone, Debug)]
pub struct RandError {
    kind: RandErrorKind,
    report: String,
}

impl RandError {
    pub fn kind(&self) -> RandErrorKind {
        self.kind
    }

    pub fn report(&self) -> &str {
        &self.report
    }

    fn header(p: &solve::Problem) -> String {
        let mut s = format!("randomize() failed: {}\n", p.owner);
        let vars: Vec<String> = (0..p.vars.len())
            .map(|id| p.var_name(id))
            .filter(|n| !n.is_empty())
            .collect();
        s += &format!("  rand variables: {}\n", vars.join(", "));
        if !p.rand_off.is_empty() {
            s += &format!("  rand off: {}\n", p.rand_off.join(", "));
        }
        s += &format!("  constraints: {}\n", p.constraints.join(", "));
        if !p.constraints_off.is_empty() {
            s += &format!("  constraint off: {}\n", p.constraints_off.join(", "));
        }
        s
    }

    pub(crate) fn unsat(p: &solve::Problem, core: &[usize]) -> RandError {
        let mut s = Self::header(p);
        s += "  unsatisfied:\n";
        let mut seen = Vec::new();
        for o in core {
            if seen.contains(o) {
                continue;
            }
            seen.push(*o);
            // A loop's element, solved apart, has no origins: its failure
            // is reported by the whole problem.
            let Some(o) = p.origins.get(*o) else {
                continue;
            };
            match o.loc {
                None => s += &format!("    {}: {}\n", o.block, o.text),
                Some((file, line)) => {
                    s += &format!("    {} ({file}:{line}): {}\n", o.block, o.text)
                }
            }
        }
        RandError {
            kind: RandErrorKind::Unsatisfiable,
            report: s.trim_end().to_string(),
        }
    }

    pub(crate) fn timeout(p: &solve::Problem) -> RandError {
        let s = Self::header(p) + "  the solver ran out of time";
        RandError {
            kind: RandErrorKind::Timeout,
            report: s,
        }
    }

    pub(crate) fn build(owner: &str, msg: String) -> RandError {
        RandError {
            kind: RandErrorKind::Invalid,
            report: format!("randomize() failed: {owner}\n  {msg}"),
        }
    }
}

impl fmt::Display for RandError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.report)
    }
}

impl std::error::Error for RandError {}

// ===========================================================================
// Seeds, solver, timeout
// ===========================================================================

thread_local! {
    static SEED_SOURCE: RefCell<Option<SplitMix64>> = const { RefCell::new(None) };
    /// The source entered by a framework for the part of the testbench
    /// running now; it takes the place of `SEED_SOURCE` while entered.
    static ENTERED: RefCell<Option<SeedSource>> = const { RefCell::new(None) };
    static TIMEOUT: Cell<Option<Duration>> = const { Cell::new(Some(solve::DEFAULT_TIMEOUT)) };
    static FACTORY: Cell<Option<SolverFactory>> = const { Cell::new(None) };
    static XOR_LIMIT: Cell<usize> = const { Cell::new(xor::DEFAULT_LIMIT) };
}

/// Makes a SAT solver from a seed.
pub type SolverFactory = fn(u64) -> Box<dyn SatSolver>;

/// Seeds this thread's seed source, from which objects take their seeds
/// on their first `randomize()`. Call it at the start of a test with the
/// test's seed (`ctx.seed()`) to make the test reproducible on its own;
/// otherwise the source starts from `VERALD_RANDOM_SEED` (or 1).
pub fn set_seed(seed: u64) {
    SEED_SOURCE.with(|s| *s.borrow_mut() = Some(SplitMix64::new(seed)));
}

fn take_seed() -> u64 {
    if let Some(source) = ENTERED.with(|e| e.borrow().clone()) {
        return source.next_u64();
    }
    SEED_SOURCE.with(|s| {
        let mut s = s.borrow_mut();
        let src = s.get_or_insert_with(|| {
            let seed = std::env::var("VERALD_RANDOM_SEED")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(1);
            SplitMix64::new(seed)
        });
        src.next_u64()
    })
}

/// A random generator shared by its clones: what a framework gives each
/// part of a testbench (a component, a sequence), so that the seeds its
/// objects take, and the numbers it draws, do not depend on the others
/// (random stability). Entered (`enter`, `seeded`), it is the seed source
/// of `randomize()`, `urandom()` and the other facilities.
#[derive(Clone, Debug)]
pub struct SeedSource {
    rng: Rc<RefCell<SplitMix64>>,
}

impl SeedSource {
    pub fn new(seed: u64) -> Self {
        SeedSource {
            rng: Rc::new(RefCell::new(SplitMix64::new(seed))),
        }
    }

    /// The source entered now, if any.
    pub fn current() -> Option<SeedSource> {
        ENTERED.with(|e| e.borrow().clone())
    }

    pub fn next_u64(&self) -> u64 {
        self.rng.borrow_mut().next_u64()
    }

    /// A value in `0..n`; `n` must be positive.
    pub fn below(&self, n: u64) -> u64 {
        self.rng.borrow_mut().below(n)
    }

    /// Makes this the seed source until the guard is dropped, when the one
    /// entered before comes back.
    pub fn enter(&self) -> Entered {
        let previous = ENTERED.with(|e| e.borrow_mut().replace(self.clone()));
        Entered { previous }
    }
}

/// Restores the seed source entered before, when dropped.
pub struct Entered {
    previous: Option<SeedSource>,
}

impl Drop for Entered {
    fn drop(&mut self) {
        let previous = self.previous.take();
        ENTERED.with(|e| *e.borrow_mut() = previous);
    }
}

/// A future that runs with `source` entered while it is polled, so that the
/// seeds taken in it come from `source` however tasks interleave.
pub fn seeded<F: Future>(source: SeedSource, future: F) -> Seeded<F> {
    Seeded {
        source,
        future: Box::pin(future),
    }
}

/// See `seeded`.
pub struct Seeded<F> {
    source: SeedSource,
    future: Pin<Box<F>>,
}

impl<F: Future> Future for Seeded<F> {
    type Output = F::Output;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<F::Output> {
        let _entered = self.source.enter();
        self.future.as_mut().poll(cx)
    }
}

/// A seed made from `seed` and names, as UVM's `uvm_create_random_seed`
/// makes one from a type name and an instance path: the same names give the
/// same seed, whatever else changes. FNV-1a over the names, mixed with the
/// seed by SplitMix64.
pub fn derive_seed(seed: u64, names: &[&str]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for name in names {
        for byte in name.bytes().chain([0xff]) {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    SplitMix64::new(seed ^ hash).next_u64()
}

fn with_thread_rng<R>(f: impl FnOnce(&mut SplitMix64) -> R) -> R {
    let mut rng = SplitMix64::new(take_seed());
    f(&mut rng)
}

/// The time limit of one `randomize()` on this thread (`None`: no limit).
pub fn set_timeout(t: Option<Duration>) {
    TIMEOUT.with(|c| c.set(t));
}

/// The most random XORs a `randomize()` on this thread that reaches the
/// SAT solver adds to spread its solutions (16 by default; 0: none, the
/// solver's model as it is). The solutions are split into at most `2^n`
/// cells, one of which is drawn uniformly; more XORs make the draw more
/// uniform where there are many solutions, and the call slower.
pub fn set_xor_limit(n: usize) {
    XOR_LIMIT.with(|c| c.set(n));
}

fn xor_limit() -> usize {
    XOR_LIMIT.with(Cell::get)
}

/// Replaces the SAT solver on this thread; the function gets a seed.
pub fn set_solver_factory(f: SolverFactory) {
    FACTORY.with(|c| c.set(Some(f)));
}

fn new_solver(seed: u64) -> Box<dyn SatSolver> {
    if let Some(f) = FACTORY.with(Cell::get) {
        return f(seed);
    }
    #[cfg(feature = "batsat")]
    {
        Box::new(sat::batsat_impl::Batsat::new(seed))
    }
    #[cfg(not(feature = "batsat"))]
    {
        panic!("no SAT solver: enable the `batsat` feature or call set_solver_factory")
    }
}

/// SV `$urandom`.
pub fn urandom() -> u32 {
    with_thread_rng(|r| r.next_u64() as u32)
}

/// SV `$urandom_range`: a value in `lo..=hi` (the bounds may be in
/// either order).
pub fn urandom_range(lo: u32, hi: u32) -> u32 {
    let (lo, hi) = if lo <= hi { (lo, hi) } else { (hi, lo) };
    with_thread_rng(|r| lo + r.below(hi as u64 - lo as u64 + 1) as u32)
}

/// The bitwise complement at the width of the value (`~a` of SV), also
/// usable in constraints.
pub fn bit_not<T: std::ops::Not<Output = T>>(a: T) -> T {
    !a
}

// ===========================================================================
// Objects
// ===========================================================================

/// The hidden per-object state that `#[randomize]` adds.
pub struct RandState<T: ?Sized> {
    rng: Option<SplitMix64>,
    rand_off: Vec<&'static str>,
    all_off: bool,
    off: Vec<ConstraintName>,
    sets: Vec<ConstraintSet<T>>,
    /// The fields the constraints of the current call turn off
    /// (`#[rand_off]` of a set given to `randomize_with`), during `run`.
    call_off: Vec<&'static str>,
}

impl<T: ?Sized> Default for RandState<T> {
    fn default() -> Self {
        RandState {
            rng: None,
            rand_off: Vec::new(),
            all_off: false,
            off: Vec::new(),
            sets: Vec::new(),
            call_off: Vec::new(),
        }
    }
}

impl<T: ?Sized + 'static> RandState<T> {
    /// Whether an attached set's constraints hold a `solve_order`.
    #[doc(hidden)]
    pub fn __has_order(&self) -> bool {
        self.sets.iter().any(Constraints::__has_order)
    }
}

impl<T: ?Sized> Clone for RandState<T> {
    fn clone(&self) -> Self {
        RandState {
            rng: self.rng.clone(),
            rand_off: self.rand_off.clone(),
            all_off: self.all_off,
            off: self.off.clone(),
            sets: self.sets.clone(),
            call_off: self.call_off.clone(),
        }
    }
}

impl<T: ?Sized> fmt::Debug for RandState<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("RandState")
    }
}

/// Random state does not take part in comparisons.
impl<T: ?Sized> PartialEq for RandState<T> {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl<T: ?Sized> Eq for RandState<T> {}

impl<T: ?Sized> std::hash::Hash for RandState<T> {
    fn hash<H: std::hash::Hasher>(&self, _: &mut H) {}
}

impl<T: ?Sized> RandState<T> {
    #[doc(hidden)]
    pub fn is_rand_on(&self, name: &str) -> bool {
        !self.all_off && !self.rand_off.contains(&name)
    }
}

impl<T: ?Sized + 'static> RandState<T> {
    /// Whether the field is randomized: on in the object, and not turned
    /// off by an attached set or by the constraints of the current call.
    #[doc(hidden)]
    pub fn is_rand(&self, name: &str) -> bool {
        self.is_rand_on(name)
            && !self.call_off.contains(&name)
            && !self.sets.iter().any(|s| s.0.__rand_off(name))
    }
}

/// A group of constraints for `T`, defined with `#[constraints(for T)]`.
pub trait Constraints<T: ?Sized>: Send + Sync + 'static {
    #[doc(hidden)]
    fn __blocks(&self, b: &mut Builder);
    #[doc(hidden)]
    fn __replaces(&self, _out: &mut Vec<ConstraintName>) {}
    /// Whether the set turns the field off (`#[rand_off]`).
    #[doc(hidden)]
    fn __rand_off(&self, _field: &str) -> bool {
        false
    }
    /// Whether the set's constraints hold a `solve_order`.
    #[doc(hidden)]
    fn __has_order(&self) -> bool {
        false
    }
}

/// A shared constraint set, as kept by an object.
pub struct ConstraintSet<T: ?Sized>(Arc<dyn Constraints<T>>);

impl<T: ?Sized> ConstraintSet<T> {
    pub fn new(c: impl Constraints<T>) -> Self {
        ConstraintSet(Arc::new(c))
    }
}

impl<T: ?Sized> Clone for ConstraintSet<T> {
    fn clone(&self) -> Self {
        ConstraintSet(self.0.clone())
    }
}

impl<T: ?Sized + 'static> Constraints<T> for ConstraintSet<T> {
    fn __blocks(&self, b: &mut Builder) {
        self.0.__blocks(b)
    }
    fn __replaces(&self, out: &mut Vec<ConstraintName>) {
        self.0.__replaces(out)
    }
    fn __rand_off(&self, field: &str) -> bool {
        self.0.__rand_off(field)
    }
    fn __has_order(&self) -> bool {
        self.0.__has_order()
    }
}

impl<T: ?Sized> Constraints<T> for () {
    fn __blocks(&self, _b: &mut Builder) {}
}

macro_rules! tuple_constraints {
    ($($n:ident),*) => {
        impl<T: ?Sized, $($n: Constraints<T>),*> Constraints<T> for ($($n,)*) {
            #[allow(non_snake_case)]
            fn __blocks(&self, b: &mut Builder) {
                let ($($n,)*) = self;
                $($n.__blocks(b);)*
            }
            #[allow(non_snake_case)]
            fn __replaces(&self, out: &mut Vec<ConstraintName>) {
                let ($($n,)*) = self;
                $($n.__replaces(out);)*
            }
            #[allow(non_snake_case)]
            fn __rand_off(&self, field: &str) -> bool {
                let ($($n,)*) = self;
                false $(|| $n.__rand_off(field))*
            }
            #[allow(non_snake_case)]
            fn __has_order(&self) -> bool {
                let ($($n,)*) = self;
                false $(|| $n.__has_order())*
            }
        }
    };
}

/// The constraints a `#[rand_fn]` function is called with: `()`, a
/// constraint set for its arguments, `with!`'s, or a tuple of them. Unlike
/// [`Constraints`], they are not kept, so they may borrow (`with!` reads
/// the caller's variables).
pub trait FnConstraints<T: ?Sized> {
    #[doc(hidden)]
    fn __fn_blocks(&self, b: &mut Builder);
    #[doc(hidden)]
    fn __fn_replaces(&self, _out: &mut Vec<ConstraintName>) {}
    #[doc(hidden)]
    fn __fn_rand_off(&self, _field: &str) -> bool {
        false
    }
    /// Whether the constraints hold a `solve_order`.
    #[doc(hidden)]
    fn __fn_has_order(&self) -> bool {
        false
    }
}

impl<T: ?Sized> FnConstraints<T> for () {
    fn __fn_blocks(&self, _b: &mut Builder) {}
}

impl<T: ?Sized + 'static> FnConstraints<T> for ConstraintSet<T> {
    fn __fn_blocks(&self, b: &mut Builder) {
        self.0.__blocks(b)
    }
    fn __fn_replaces(&self, out: &mut Vec<ConstraintName>) {
        self.0.__replaces(out)
    }
    fn __fn_rand_off(&self, field: &str) -> bool {
        self.0.__rand_off(field)
    }
    fn __fn_has_order(&self) -> bool {
        self.0.__has_order()
    }
}

/// Blocks built by a closure: `with!`'s, and a `#[rand_fn]` function's
/// own; and whether they hold a `solve_order`.
#[doc(hidden)]
pub struct FnBlocks<F>(pub F, pub bool);

impl<T: ?Sized, F: Fn(&mut Builder)> FnConstraints<T> for FnBlocks<F> {
    fn __fn_blocks(&self, b: &mut Builder) {
        (self.0)(b)
    }
    fn __fn_has_order(&self) -> bool {
        self.1
    }
}

/// A constraint set seen as the constraints of one call.
struct SetRef<'a, T: ?Sized>(&'a dyn Constraints<T>);

impl<T: ?Sized + 'static> FnConstraints<T> for SetRef<'_, T> {
    fn __fn_blocks(&self, b: &mut Builder) {
        self.0.__blocks(b)
    }
    fn __fn_replaces(&self, out: &mut Vec<ConstraintName>) {
        self.0.__replaces(out)
    }
    fn __fn_rand_off(&self, field: &str) -> bool {
        self.0.__rand_off(field)
    }
    fn __fn_has_order(&self) -> bool {
        self.0.__has_order()
    }
}

macro_rules! tuple_fn_constraints {
    ($($n:ident),*) => {
        impl<T: ?Sized, $($n: FnConstraints<T>),*> FnConstraints<T> for ($($n,)*) {
            #[allow(non_snake_case)]
            fn __fn_blocks(&self, b: &mut Builder) {
                let ($($n,)*) = self;
                $($n.__fn_blocks(b);)*
            }
            #[allow(non_snake_case)]
            fn __fn_replaces(&self, out: &mut Vec<ConstraintName>) {
                let ($($n,)*) = self;
                $($n.__fn_replaces(out);)*
            }
            #[allow(non_snake_case)]
            fn __fn_rand_off(&self, field: &str) -> bool {
                let ($($n,)*) = self;
                false $(|| $n.__fn_rand_off(field))*
            }
            #[allow(non_snake_case)]
            fn __fn_has_order(&self) -> bool {
                let ($($n,)*) = self;
                false $(|| $n.__fn_has_order())*
            }
        }
    };
}

tuple_fn_constraints!(A);
tuple_fn_constraints!(A, B);
tuple_fn_constraints!(A, B, C);
tuple_fn_constraints!(A, B, C, D);

tuple_constraints!(A);
tuple_constraints!(A, B);
tuple_constraints!(A, B, C);
tuple_constraints!(A, B, C, D);
tuple_constraints!(A, B, C, D, E);
tuple_constraints!(A, B, C, D, E, F);

/// A value usable as a field of a `#[randomize]` struct: random values,
/// arrays and `Vec`s of them, and `#[randomize]` structs.
pub trait RandField {
    /// Whether a random value of the type may hold elements (a `Vec`'s or
    /// a fixed-size array's), solved after the size phase (true unless
    /// known otherwise).
    #[doc(hidden)]
    const HAS_ELEMS: bool = true;
    /// Whether a random value of the type may hold a `Vec`, whose length
    /// the size phase solves first (true unless known otherwise).
    #[doc(hidden)]
    const HAS_LIST: bool = true;
    /// Whether the constraints of the random objects it holds hold a
    /// `solve_order`.
    #[doc(hidden)]
    fn has_order(&self) -> bool {
        false
    }
    #[doc(hidden)]
    fn declare(&self, b: &mut Builder, path: PathId, rand: bool, width: Option<u32>) -> Operand;
    /// Writes the solution back, visiting the random scalars and `Vec`
    /// lengths in the order `declare` did.
    #[doc(hidden)]
    fn write_back(&mut self, sol: &Solution, rand: bool);
    #[doc(hidden)]
    fn pre(&mut self) {}
    #[doc(hidden)]
    fn post(&mut self) {}
}

impl<T: RandValue> RandField for T {
    const HAS_ELEMS: bool = false;
    const HAS_LIST: bool = false;

    fn declare(&self, b: &mut Builder, path: PathId, rand: bool, width: Option<u32>) -> Operand {
        b.scalar(self, path, rand, width)
    }

    fn write_back(&mut self, sol: &Solution, rand: bool) {
        if rand && let Some(v) = sol.value::<T>() {
            *self = v;
        }
    }
}

impl<T: RandField, const N: usize> RandField for [T; N] {
    const HAS_LIST: bool = T::HAS_LIST;

    fn has_order(&self) -> bool {
        self.iter().any(RandField::has_order)
    }

    fn declare(&self, b: &mut Builder, path: PathId, rand: bool, width: Option<u32>) -> Operand {
        b.elems_begin(rand);
        let elems = self
            .iter()
            .enumerate()
            .map(|(i, e)| {
                let p = b.elem(path, i);
                e.declare(b, p, rand, width)
            })
            .collect();
        b.elems_end(rand);
        Operand::Array(std::rc::Rc::new(elems))
    }

    fn write_back(&mut self, sol: &Solution, rand: bool) {
        for e in self.iter_mut() {
            e.write_back(sol, rand);
        }
    }

    fn pre(&mut self) {
        self.iter_mut().for_each(RandField::pre)
    }

    fn post(&mut self) {
        self.iter_mut().for_each(RandField::post)
    }
}

impl<T: RandField + Default> RandField for Vec<T> {
    fn has_order(&self) -> bool {
        self.iter().any(RandField::has_order)
    }

    fn declare(&self, b: &mut Builder, path: PathId, rand: bool, width: Option<u32>) -> Operand {
        let (len, n) = b.list_len(path, self.len(), rand);
        let Some(n) = n else {
            return Operand::List {
                len,
                elems: Default::default(),
                sized: false,
            };
        };
        let mut elems = Vec::with_capacity(n);
        b.elems_begin(rand);
        for i in 0..n {
            let p = b.elem(path, i);
            let op = match self.get(i) {
                Some(e) => e.declare(b, p, rand, width),
                None => T::default().declare(b, p, rand, width),
            };
            elems.push(op);
        }
        b.elems_end(rand);
        Operand::List {
            len,
            elems: std::rc::Rc::new(elems),
            sized: true,
        }
    }

    fn write_back(&mut self, sol: &Solution, rand: bool) {
        if !rand {
            return;
        }
        if let Some(n) = sol.size() {
            self.resize_with(n, T::default);
        }
        for e in self.iter_mut() {
            e.write_back(sol, rand);
        }
    }

    fn pre(&mut self) {
        self.iter_mut().for_each(RandField::pre)
    }

    fn post(&mut self) {
        self.iter_mut().for_each(RandField::post)
    }
}

/// Implemented by `#[randomize]`.
#[doc(hidden)]
pub trait RandStruct: Sized + 'static {
    /// What the constraints read besides the object
    /// (`#[randomize(context = C)]`); `()` when nothing.
    type Context: 'static;
    const FIELDS: &'static [&'static str];
    const NAME: &'static str;
    /// Whether a random field may hold elements (`RandField::HAS_ELEMS`).
    const HAS_ELEMS: bool;
    /// Whether a random field may hold a `Vec` (`RandField::HAS_LIST`).
    const HAS_LIST: bool;
    fn __state(&self) -> &RandState<Self>;
    fn __state_mut(&mut self) -> &mut RandState<Self>;
    /// The fields as an operand: variables for random fields.
    fn __fields(&self, b: &mut Builder, path: PathId, rand: bool) -> Operand;
    /// The type's constraints (by `#[constraints]`), if any.
    fn __type_blocks(&self, b: &mut Builder);
    /// Whether the object's constraints (its type's and its attached
    /// sets') or its random nested objects' hold a `solve_order`.
    fn __has_order(&self) -> bool;
    fn __write_back(&mut self, sol: &Solution);
    /// `pre_randomize` of this object and of its random nested objects.
    fn __pre(&mut self);
    fn __post(&mut self);
}

/// Implemented by `#[constraints]` for the type's own constraints.
#[doc(hidden)]
pub trait TypeConstraints {
    /// Whether the constraints hold a `solve_order`.
    const HAS_ORDER: bool = false;
    fn __type_blocks(&self, b: &mut Builder);
    fn __pre_randomize(&mut self) {}
    fn __post_randomize(&mut self) {}
}

/// Runs an object's constraints: its type's, its attached sets' and
/// `extra`, minus those turned off or replaced.
#[doc(hidden)]
pub fn __constraints<T: RandStruct>(o: &T, b: &mut Builder, extra: Option<&dyn FnConstraints<T>>) {
    let st = o.__state();
    let mut replaced = Vec::new();
    for s in &st.sets {
        Constraints::__replaces(s, &mut replaced);
    }
    if let Some(e) = extra {
        e.__fn_replaces(&mut replaced);
    }
    b.object(st.off.clone(), replaced, |b| {
        o.__type_blocks(b);
        for s in &st.sets {
            Constraints::__blocks(s, b);
        }
        if let Some(e) = extra {
            e.__fn_blocks(b);
        }
    });
}

/// The operand of a nested `#[randomize]` field, with its constraints.
#[doc(hidden)]
pub fn __declare_struct<T: RandStruct>(
    o: &T,
    b: &mut Builder,
    path: PathId,
    rand: bool,
) -> Operand {
    let op = o.__fields(b, path, rand);
    if rand {
        b.with_this(op.clone(), |b| __constraints(o, b, None));
    }
    op
}

/// The constraints `randomize_with!` gives one call, and whether they
/// hold a `solve_order`.
#[derive(Clone, Copy)]
struct Inline<'a> {
    blocks: &'a dyn Fn(&mut Builder),
    has_order: bool,
}

fn short_name(full: &str) -> &str {
    full.rsplit("::").next().unwrap_or(full)
}

fn run<T: RandStruct>(
    obj: &mut T,
    extra: Option<&dyn FnConstraints<T>>,
    inline: Option<Inline>,
    context: Option<&T::Context>,
) -> Result<(), RandError> {
    // The fields this call's constraints turn off, for this call only.
    if let Some(e) = extra {
        let off = T::FIELDS.iter().copied().filter(|f| e.__fn_rand_off(f));
        obj.__state_mut().call_off.extend(off);
    }
    let r = stats::time("randomize", || solve_and_write(obj, extra, inline, context));
    obj.__state_mut().call_off.clear();
    r
}

fn solve_and_write<T: RandStruct>(
    obj: &mut T,
    extra: Option<&dyn FnConstraints<T>>,
    inline: Option<Inline>,
    context: Option<&T::Context>,
) -> Result<(), RandError> {
    let context = context.map(|c| c as &dyn std::any::Any);
    obj.__pre();
    let mut rng = obj
        .__state()
        .rng
        .clone()
        .unwrap_or_else(|| SplitMix64::new(take_seed()));
    let owner = short_name(T::NAME);
    let timeout = TIMEOUT.with(Cell::get);

    let build = |obj: &T, phase: Phase, given: Option<Vec<Slot>>| {
        let mut b = Builder::new(phase, given, context);
        let root = b.root();
        let root = obj.__fields(&mut b, root, true);
        b.with_this(root, |b| {
            __constraints(obj, b, extra);
            if let Some(f) = inline {
                b.inline_block(|b| (f.blocks)(b));
            }
        });
        let lens = std::mem::take(&mut b.lens);
        let slots = std::mem::take(&mut b.slots);
        let from_size = std::mem::take(&mut b.from_size);
        b.finish(owner).map(|problem| solve::Built {
            problem,
            lens,
            slots,
            from_size,
        })
    };

    // Without the elements first where a `Vec`'s lengths are solved first,
    // or where a `solve_order` may choose scalars before the elements.
    let first = T::HAS_LIST
        || (T::HAS_ELEMS
            && (obj.__has_order()
                || extra.is_some_and(|e| e.__fn_has_order())
                || inline.is_some_and(|f| f.has_order)));
    let mut build = |phase: Phase, given: Option<Vec<Slot>>| build(obj, phase, given);
    let (values, slots) = solve::solve_object(&mut build, first, &mut rng, &new_solver, timeout)?;
    let sol = Solution {
        values,
        slots,
        next: Cell::new(0),
    };
    obj.__write_back(&sol);
    obj.__state_mut().rng = Some(rng);
    obj.__post();
    Ok(())
}

/// Randomization methods. `#[randomize]` also adds them as inherent
/// methods, so calling them needs no import.
pub trait Randomize: RandStruct {
    /// Solves the constraints and writes the solution, or returns the
    /// error and leaves the object unchanged.
    fn randomize(&mut self) -> Result<(), RandError> {
        run(self, None, None, None)
    }

    /// Like `randomize`, with a constraint set for this call only.
    fn randomize_with<C: Constraints<Self>>(&mut self, set: C) -> Result<(), RandError> {
        run(self, Some(&SetRef(&set)), None, None)
    }

    /// `randomize` under a context, for a type that declares one
    /// (`#[randomize(context = C)]`, whose inherent `randomize` takes it).
    fn randomize_in(&mut self, context: &Self::Context) -> Result<(), RandError> {
        run(self, None, None, Some(context))
    }

    /// `randomize_with` under a context.
    fn randomize_with_in<C: Constraints<Self>>(
        &mut self,
        set: C,
        context: &Self::Context,
    ) -> Result<(), RandError> {
        run(self, Some(&SetRef(&set)), None, Some(context))
    }

    #[doc(hidden)]
    fn __randomize_inline(
        &mut self,
        f: &dyn Fn(&mut Builder),
        has_order: bool,
    ) -> Result<(), RandError> {
        run(
            self,
            None,
            Some(Inline {
                blocks: f,
                has_order,
            }),
            None,
        )
    }

    #[doc(hidden)]
    fn __randomize_inline_in(
        &mut self,
        f: &dyn Fn(&mut Builder),
        has_order: bool,
        context: &Self::Context,
    ) -> Result<(), RandError> {
        run(
            self,
            None,
            Some(Inline {
                blocks: f,
                has_order,
            }),
            Some(context),
        )
    }

    /// Attaches a constraint set, kept by the object.
    fn with_constraints<C: Constraints<Self>>(mut self, set: C) -> Self {
        self.__state_mut().sets.push(ConstraintSet::new(set));
        self
    }

    /// Replaces all attached constraint sets.
    fn set_constraints<C: Constraints<Self>>(&mut self, set: C) {
        let st = self.__state_mut();
        st.sets.clear();
        st.sets.push(ConstraintSet::new(set));
    }

    fn clear_constraints(&mut self) {
        self.__state_mut().sets.clear();
    }

    fn rand_on(&mut self, f: FieldName) {
        let st = self.__state_mut();
        st.rand_off.retain(|n| *n != f.0);
    }

    fn rand_off(&mut self, f: FieldName) {
        let st = self.__state_mut();
        if !st.rand_off.contains(&f.0) {
            st.rand_off.push(f.0);
        }
    }

    /// Turns every field off (SV `obj.rand_mode(0)`); `rand_on_all`
    /// turns them back on.
    fn rand_off_all(&mut self) {
        self.__state_mut().all_off = true;
    }

    fn rand_on_all(&mut self) {
        let st = self.__state_mut();
        st.all_off = false;
        st.rand_off.clear();
    }

    fn is_rand_on(&self, f: FieldName) -> bool {
        self.__state().is_rand_on(f.0)
    }

    fn constraint_on(&mut self, c: ConstraintName) {
        self.__state_mut().off.retain(|n| *n != c);
    }

    fn constraint_off(&mut self, c: ConstraintName) {
        let st = self.__state_mut();
        if !st.off.contains(&c) {
            st.off.push(c);
        }
    }

    fn is_constraint_on(&self, c: ConstraintName) -> bool {
        !self.__state().off.contains(&c)
    }

    /// Sets the object's seed (SV `srandom`).
    fn srandom(&mut self, seed: u64) {
        self.__state_mut().rng = Some(SplitMix64::new(seed));
    }

    /// The state of the object's generator (SV `get_randstate`).
    fn get_randstate(&self) -> Option<u64> {
        self.__state().rng.as_ref().map(SplitMix64::state)
    }

    fn set_randstate(&mut self, state: u64) {
        self.__state_mut().rng = Some(SplitMix64::new(state));
    }
}

impl<T: RandStruct> Randomize for T {}

/// `#[rand_fn]`: solves a function's random arguments, under its own
/// constraints and the caller's.
#[doc(hidden)]
pub fn __randomize_fn<T: RandStruct>(
    args: &mut T,
    constraints: &dyn FnConstraints<T>,
) -> Result<(), RandError> {
    run(args, Some(constraints), None, None)
}

/// `std_randomize!`: randomizes local variables.
#[doc(hidden)]
pub fn __std_randomize(
    declare: &dyn Fn(&mut Builder) -> Operand,
    constraints: &dyn Fn(&mut Builder),
) -> Result<Solution, RandError> {
    let mut rng = SplitMix64::new(take_seed());
    let mut b = Builder::new(Phase::Elements, None, None);
    let root = declare(&mut b);
    b.with_this(root, |b| b.inline_block(|b| constraints(b)));
    let slots = std::mem::take(&mut b.slots);
    let mut p = b.finish("std_randomize")?;
    let seed = rng.next_u64();
    let values = solve::solve(
        &mut p,
        &mut rng,
        &mut || new_solver(seed),
        TIMEOUT.with(Cell::get),
    )?;
    Ok(Solution {
        values,
        slots,
        next: Cell::new(0),
    })
}

/// `randcase!`: the index of the branch picked by the weights; `None`
/// when all weights are zero.
#[doc(hidden)]
pub fn __randcase_pick(weights: &[u64]) -> Option<usize> {
    let total: u128 = weights.iter().map(|w| *w as u128).sum();
    if total == 0 {
        return None;
    }
    let mut pick = with_thread_rng(|r| {
        let hi = r.next_u64() as u128;
        let lo = r.next_u64() as u128;
        ((hi << 64) | lo) % total
    });
    for (i, w) in weights.iter().enumerate() {
        let w = *w as u128;
        if pick < w {
            return Some(i);
        }
        pick -= w;
    }
    unreachable!("pick below the total")
}

/// Items used by the generated code.
#[cfg(feature = "veryl")]
#[doc(hidden)]
pub use rand_enum::__rand;

#[doc(hidden)]
pub mod __rt {
    pub use super::builder::{
        Builder, ConstArg, ConstParam, ConstraintItems, ConstraintStmt, InsideItem, InsideSource,
        IntoOperand, Iter, Operand, PassVal, PathId, Probe, Solution, TcNone, TcProbe, TcReal,
        ViaField, ViaOther, has_field, value,
    };
    pub use super::ir::{BinOp, UnOp};
    pub use super::value::{RandValue, Ty};
    pub use super::{
        __constraints, __declare_struct, __randcase_pick, __randomize_fn, __std_randomize,
        ConstraintName, Constraints, FieldName, FnBlocks, FnConstraints, RandError, RandField,
        RandState, RandStruct, Randomize, TypeConstraints,
    };
    pub use num_bigint::BigInt;
}

#[cfg(test)]
mod tests;
