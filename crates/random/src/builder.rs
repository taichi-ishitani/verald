//! Building a problem from objects: the API the generated code calls.
//!
//! Everything here is `#[doc(hidden)]` through `random::__rt`: it is used
//! by the code that `#[randomize]`, `#[constraints]`, `#[constraint_fn]`
//! and `randomize_with!` generate, not by hand.

use crate::hash::HashMap;
use std::rc::Rc;

use num_bigint::BigInt;
use num_traits::{ToPrimitive, Zero};

use super::ir::{BinOp, DistRange, Expr, Item, Origin, Pass, UnOp, VarId};
use super::solve::{Problem, VarInfo};
use super::value::{RandValue, Ty};
use super::{ConstraintName, RandError};

/// A value in a constraint: a scalar expression or an aggregate.
#[derive(Clone, Debug)]
pub enum Operand {
    Scalar(Expr),
    /// An expression of literals without a type yet (an unsuffixed literal,
    /// and operations on them): it takes the type of the operand it meets,
    /// as Rust infers a literal's type (see `Builder::lit`). Kept unfolded,
    /// so that a width-dependent operation (`bit_not(0)`, `1 << n`) is
    /// computed at the type it takes.
    Untyped(Expr),
    /// A fixed-size array. The elements, a struct's fields and a `Vec`'s
    /// are shared (`Rc`), so that reading one (`data[i]`, `cfg.max`)
    /// copies no more than it.
    Array(Rc<Vec<Operand>>),
    /// A `Vec`: its length, and its elements once the length is known.
    List {
        len: Expr,
        elems: Rc<Vec<Operand>>,
        sized: bool,
    },
    /// A `#[randomize]` struct: its fields.
    Struct(Rc<Vec<(&'static str, Operand)>>),
    /// A field whose type cannot be used in constraints.
    Opaque(String),
}

impl Operand {
    fn skip() -> Operand {
        Operand::Scalar(Expr::Skip)
    }
}

/// The type of an unsuffixed literal that meets no typed operand: `u64`,
/// `i64` for a negative value, wider for a value that does not fit.
fn lit_ty(v: &BigInt) -> Ty {
    let t = Ty::of_value(v);
    Ty {
        width: t.width.max(64),
        signed: t.signed,
    }
}

/// Whether `op` takes both operands at one type in Rust and gives that
/// type (so that an untyped operand takes the other's type).
fn same_type_op(op: BinOp) -> bool {
    use BinOp::*;
    matches!(op, Add | Sub | Mul | Div | Rem | And | Or | Xor)
}

/// The untyped expression `e` built at type `ty`: its literals given `ty`
/// where `ty` is given and every literal fits it, else each its own
/// (`lit_ty`); a shift's amount is typed already.
fn build_untyped(e: &Expr, ty: Option<Ty>) -> Expr {
    let fits = |e: &Expr, ty: Ty| -> bool {
        fn all(e: &Expr, ty: Ty) -> bool {
            match e {
                Expr::Const(v, _) => ty.wrap(v) == *v,
                Expr::Un(_, a, _) => all(a, ty),
                Expr::Bin(BinOp::Shl | BinOp::Shr, a, _, _) => all(a, ty),
                Expr::Bin(_, a, b, _) => all(a, ty) && all(b, ty),
                _ => true,
            }
        }
        all(e, ty)
    };
    fn go(e: &Expr, ty: Option<Ty>) -> Expr {
        match e {
            Expr::Const(v, _) => Expr::Const(v.clone(), ty.unwrap_or_else(|| lit_ty(v))),
            Expr::Un(op, a, _) => Expr::un(*op, go(a, ty)),
            Expr::Bin(op @ (BinOp::Shl | BinOp::Shr), a, b, _) => {
                Expr::bin(*op, go(a, ty), (**b).clone())
            }
            Expr::Bin(op, a, b, _) => Expr::bin(*op, go(a, ty), go(b, ty)),
            other => other.clone(),
        }
    }
    go(e, ty.filter(|t| fits(e, *t)))
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Phase {
    /// Only the lengths of `Vec`s are solved.
    Size,
    /// Everything, with the lengths fixed.
    Elements,
}

struct Frame {
    items: Vec<Item>,
    cond: Option<Expr>,
    then: Vec<Item>,
}

struct ObjCtx {
    off: Vec<ConstraintName>,
    replaced: Vec<ConstraintName>,
}

/// Collects variables and constraint items.
pub struct Builder<'c> {
    phase: Phase,
    /// The randomization's context (`#[randomize(context = C)]`), if given.
    context: Option<&'c dyn std::any::Any>,
    pub(crate) vars: Vec<VarInfo>,
    pub(crate) by_path: HashMap<String, VarId>,
    /// Length variables of `Vec`s (size phase).
    pub(crate) lens: Vec<(String, VarId)>,
    sizes: HashMap<String, usize>,
    /// Random scalars fixed by the size phase (`solve_before`'s first
    /// side): constants here.
    fixed: HashMap<String, BigInt>,
    frames: Vec<Frame>,
    origins: Vec<Origin>,
    before: Vec<Vec<VarId>>,
    this: Vec<Operand>,
    block: Vec<String>,
    ctx: Vec<ObjCtx>,
    priority: usize,
    depth: usize,
    error: Option<String>,
    constraints: Vec<String>,
    constraints_off: Vec<String>,
    rand_off: Vec<String>,
    /// While a loop's body is built as a template: whether it took a form
    /// a template cannot hold (see `each`).
    template: Option<bool>,
}

/// The deepest nesting of `#[constraint_fn]` calls.
const MAX_FN_DEPTH: usize = 64;

impl<'c> Builder<'c> {
    pub(crate) fn new(
        phase: Phase,
        sizes: HashMap<String, usize>,
        context: Option<&'c dyn std::any::Any>,
    ) -> Builder<'c> {
        Builder {
            phase,
            context,
            vars: Vec::new(),
            by_path: HashMap::default(),
            lens: Vec::new(),
            sizes,
            fixed: HashMap::default(),
            frames: vec![Frame {
                items: Vec::new(),
                cond: None,
                then: Vec::new(),
            }],
            origins: Vec::new(),
            before: Vec::new(),
            this: Vec::new(),
            block: Vec::new(),
            ctx: Vec::new(),
            priority: 0,
            depth: 0,
            error: None,
            constraints: Vec::new(),
            constraints_off: Vec::new(),
            rand_off: Vec::new(),
            template: None,
        }
    }

    pub fn phase(&self) -> Phase {
        self.phase
    }

    /// The context the constraints read (`context.x`), of the type the
    /// randomized type declares; `None`, with the failure recorded, when
    /// none was given (a nested object whose parent has none).
    pub fn context<C: 'static>(&mut self) -> Option<&'c C> {
        let found = self.context.and_then(|c| c.downcast_ref::<C>());
        if found.is_none() {
            self.fail(format!(
                "the constraints read a context of `{}`, which this randomization is not given",
                std::any::type_name::<C>()
            ));
        }
        found
    }

    /// Records the first error; building goes on with dummy values.
    pub fn fail(&mut self, msg: impl Into<String>) {
        if self.error.is_none() {
            self.error = Some(msg.into());
        }
    }

    pub(crate) fn finish(mut self, owner: &str) -> Result<Problem, RandError> {
        if let Some(e) = self.error.take() {
            return Err(RandError::build(owner, e));
        }
        let frame = self.frames.pop().expect("root frame");
        debug_assert!(self.frames.is_empty(), "balanced if frames");
        Ok(Problem {
            owner: owner.to_string(),
            vars: self.vars,
            items: frame.items,
            origins: self.origins,
            before: self.before,
            rand_off: self.rand_off,
            constraints: self.constraints,
            constraints_off: self.constraints_off,
            bounded: Vec::new(),
        })
    }

    // ---- declaring ----

    pub fn new_var(&mut self, path: &str, ty: Ty, domain: Option<Vec<BigInt>>) -> Expr {
        let id = self.vars.len();
        self.vars.push(VarInfo {
            name: path.to_string(),
            ty,
            domain,
        });
        self.by_path.insert(path.to_string(), id);
        Expr::Var(id, ty)
    }

    /// A scalar field: a variable when `rand`, a constant otherwise.
    pub fn scalar<T: RandValue>(
        &mut self,
        v: &T,
        path: &str,
        rand: bool,
        width: Option<u32>,
    ) -> Operand {
        let ty = match (T::TY, width) {
            (Some(ty), None) => ty,
            // A width narrows the type's: a 200-bit value in a `U256`.
            (Some(ty), Some(w)) if (1..=ty.width).contains(&w) => Ty {
                width: w,
                signed: ty.signed,
            },
            (Some(ty), Some(w)) => {
                self.fail(format!(
                    "`{path}`: `#[rand(width = {w})]` is not within its type's {} bits",
                    ty.width
                ));
                return Operand::Scalar(Expr::bool(false));
            }
            (None, Some(w)) => Ty::unsigned(w),
            (None, None) => {
                self.fail(format!("`{path}` needs `#[rand(width = N)]`"));
                return Operand::Scalar(Expr::bool(false));
            }
        };
        if let (true, Some(v)) = (rand, self.fixed.get(path)) {
            Operand::Scalar(Expr::konst_ty(v.clone(), ty))
        } else if rand {
            Operand::Scalar(self.new_var(path, ty, T::domain()))
        } else {
            Operand::Scalar(Expr::konst_ty(v.to_bigint(), ty))
        }
    }

    /// Fixes random scalars to values, by path (see `fixed`).
    pub(crate) fn fix(&mut self, fixed: HashMap<String, BigInt>) {
        self.fixed = fixed;
    }

    pub fn note_rand_off(&mut self, path: &str) {
        self.rand_off.push(path.to_string());
    }

    /// The length of a `Vec` field: a variable in the size phase.
    pub fn list_len(&mut self, path: &str, current: usize, rand: bool) -> (Expr, Option<usize>) {
        if !rand {
            return (Expr::konst(BigInt::from(current)), Some(current));
        }
        match self.phase {
            Phase::Size => {
                let p = format!("{path}.len()");
                let e = self.new_var(&p, Ty::unsigned(32), None);
                if let Expr::Var(id, _) = e {
                    self.lens.push((path.to_string(), id));
                }
                (e, None)
            }
            Phase::Elements => {
                let n = self.sizes.get(path).copied().unwrap_or(current);
                (Expr::konst(BigInt::from(n)), Some(n))
            }
        }
    }

    // ---- objects and blocks ----

    pub fn with_this<R>(&mut self, this: Operand, f: impl FnOnce(&mut Builder) -> R) -> R {
        self.this.push(this);
        let r = f(self);
        self.this.pop();
        r
    }

    pub fn object<R>(
        &mut self,
        off: Vec<ConstraintName>,
        replaced: Vec<ConstraintName>,
        f: impl FnOnce(&mut Builder) -> R,
    ) -> R {
        self.ctx.push(ObjCtx { off, replaced });
        let r = f(self);
        self.ctx.pop();
        r
    }

    /// Runs a named constraint block unless it is off or replaced.
    pub fn block(&mut self, name: ConstraintName, f: impl FnOnce(&mut Builder)) {
        let label = name.to_string();
        if let Some(c) = self.ctx.last() {
            if c.off.contains(&name) {
                self.constraints_off.push(label);
                return;
            }
            if c.replaced.contains(&name) {
                return;
            }
        }
        self.constraints.push(label.clone());
        self.priority += 1;
        self.block.push(label);
        f(self);
        self.block.pop();
    }

    /// An anonymous block (`randomize_with!`).
    pub fn inline_block(&mut self, f: impl FnOnce(&mut Builder)) {
        self.priority += 1;
        self.block.push("with".to_string());
        f(self);
        self.block.pop();
    }

    // ---- names ----

    pub fn this(&self) -> Operand {
        self.this.last().cloned().expect("inside an object")
    }

    pub fn field(&mut self, name: &str) -> Operand {
        // `this` shares its fields: a copy of it is a count.
        let this = self.this();
        self.member(this, name)
    }

    pub fn member(&mut self, op: Operand, name: &str) -> Operand {
        match op {
            Operand::Struct(fields) => match fields.iter().find(|(n, _)| *n == name).cloned() {
                Some((_, Operand::Opaque(path))) => {
                    self.fail(format!(
                        "`{path}` cannot be used in constraints: its type is not a random value"
                    ));
                    Operand::Scalar(Expr::bool(false))
                }
                Some((_, o)) => o,
                None => {
                    self.fail(format!("no field `{name}`"));
                    Operand::Scalar(Expr::bool(false))
                }
            },
            _ => {
                self.fail(format!("`.{name}` on a value that is not a struct"));
                Operand::Scalar(Expr::bool(false))
            }
        }
    }

    pub fn konst<T: RandValue>(&mut self, v: &T) -> Operand {
        let b = v.to_bigint();
        Operand::Scalar(match T::TY {
            Some(ty) => Expr::konst_ty(b, ty),
            None => Expr::konst(b),
        })
    }

    /// An unsuffixed integer literal that fits `u128`, as the macro read it.
    pub fn lit_u128(&mut self, v: u128) -> Operand {
        let v = BigInt::from(v);
        Operand::Untyped(Expr::Const(v.clone(), lit_ty(&v)))
    }

    /// An unsuffixed integer literal, from its decimal digits.
    pub fn lit(&mut self, digits: &str) -> Operand {
        let clean: String = digits.chars().filter(|c| *c != '_').collect();
        let v = if let Some(h) = clean.strip_prefix("0x") {
            BigInt::parse_bytes(h.as_bytes(), 16)
        } else if let Some(b) = clean.strip_prefix("0b") {
            BigInt::parse_bytes(b.as_bytes(), 2)
        } else if let Some(o) = clean.strip_prefix("0o") {
            BigInt::parse_bytes(o.as_bytes(), 8)
        } else {
            BigInt::parse_bytes(clean.as_bytes(), 10)
        };
        match v {
            Some(v) => Operand::Untyped(Expr::Const(v.clone(), lit_ty(&v))),
            None => {
                self.fail(format!("bad integer literal `{digits}`"));
                Operand::Scalar(Expr::bool(false))
            }
        }
    }

    pub fn bool_lit(&mut self, b: bool) -> Operand {
        Operand::Scalar(Expr::bool(b))
    }

    // ---- loops over elements ----

    /// `a.iter()` (or `a` in `for x in a`); `text` is `a` as written, for
    /// the errors.
    pub fn iter(&mut self, a: Operand, text: &str) -> Iter {
        let passes = match a {
            Operand::Array(e) => Some(e.iter().cloned().map(PassVal::Elem).collect()),
            Operand::List {
                elems, sized: true, ..
            } => Some(elems.iter().cloned().map(PassVal::Elem).collect()),
            Operand::List { sized: false, .. } => None,
            _ => {
                self.fail(format!("`{text}` is not an array, to iterate over"));
                Some(Vec::new())
            }
        };
        Iter {
            passes,
            text: text.to_string(),
        }
    }

    /// `a.zip(b)`: the arrays must have one length.
    pub fn iter_zip(&mut self, a: Iter, b: Iter) -> Iter {
        let text = format!("{}.zip({})", a.text, b.text);
        let passes = match (a.passes, b.passes) {
            (Some(x), Some(y)) if x.len() != y.len() => {
                self.fail(format!(
                    "`{}` (length {}) and `{}` (length {}) are zipped: they must have one length",
                    a.text,
                    x.len(),
                    b.text,
                    y.len()
                ));
                Some(Vec::new())
            }
            (Some(x), Some(y)) => Some(
                x.into_iter()
                    .zip(y)
                    .map(|(x, y)| PassVal::Pair(Box::new(x), Box::new(y)))
                    .collect(),
            ),
            _ => None,
        };
        Iter { passes, text }
    }

    /// `a.enumerate()`.
    pub fn iter_enumerate(&mut self, a: Iter) -> Iter {
        let passes = a.passes.map(|ps| {
            ps.into_iter()
                .enumerate()
                .map(|(i, x)| PassVal::Pair(Box::new(PassVal::Index(Some(i))), Box::new(x)))
                .collect()
        });
        Iter {
            passes,
            text: format!("{}.enumerate()", a.text),
        }
    }

    /// `a.rev()`.
    pub fn iter_rev(&mut self, a: Iter) -> Iter {
        let passes = a.passes.map(|mut ps| {
            ps.reverse();
            ps
        });
        Iter {
            passes,
            text: format!("{}.rev()", a.text),
        }
    }

    /// `for pattern in it { body }`: the body built once as a template
    /// (an `Item::Each`) where it can be, else for each pass (see "Loops in
    /// the IR" in `random-design.md`). `template` is false where the body
    /// reads the index as a Rust value (in `{ }`). Nothing is added while
    /// an array's length is not known.
    pub fn each(&mut self, it: Iter, template: bool, body: &dyn Fn(&mut Builder<'_>, &PassVal)) {
        let Some(passes) = it.passes else {
            return;
        };
        if self.template.is_some() {
            // A loop in a loop's body: the outer loop is unrolled.
            self.no_template();
            return;
        }
        let shaped = (template
            && self.phase == Phase::Elements
            && !self.frames.iter().any(|f| f.cond.is_some()))
        .then(|| template_of(&passes))
        .flatten();
        if let Some((sym, ir_passes)) = shaped {
            let (error, origins) = (self.error.clone(), self.origins.len());
            self.frames.push(Frame {
                items: Vec::new(),
                cond: None,
                then: Vec::new(),
            });
            self.template = Some(false);
            body(self, &sym);
            let frame = self.frames.pop().expect("loop frame");
            let dropped = self.template.take().expect("in a template");
            crate::stats::mark("loop template", dropped);
            if !dropped {
                if !frame.items.is_empty() {
                    self.push(Item::Each(ir_passes, frame.items));
                }
                return;
            }
            self.error = error;
            self.origins.truncate(origins);
        }
        for pass in &passes {
            body(self, pass);
        }
    }

    /// Notes, while a loop's body is built as a template, a form it cannot
    /// hold: the loop is unrolled.
    fn no_template(&mut self) {
        if let Some(t) = &mut self.template {
            *t = true;
        }
    }

    pub fn index_var(&mut self, i: usize) -> Operand {
        Operand::Scalar(Expr::konst(BigInt::from(i)))
    }

    // ---- expressions ----

    pub fn scalar_of(&mut self, op: Operand) -> Expr {
        match op {
            Operand::Scalar(e) => e,
            Operand::Untyped(e) => build_untyped(&e, None),
            _ => {
                self.fail("an array or struct where a value is expected");
                Expr::bool(false)
            }
        }
    }

    pub fn un(&mut self, op: UnOp, a: Operand) -> Operand {
        if let (Operand::Untyped(e), UnOp::Neg | UnOp::BitNot) = (&a, op) {
            let ty = e.ty();
            return Operand::Untyped(Expr::Un(op, Box::new(e.clone()), ty));
        }
        let a = self.scalar_of(a);
        if a.has_skip() {
            return Operand::skip();
        }
        Operand::Scalar(Expr::un(op, a))
    }

    pub fn bin(&mut self, op: BinOp, a: Operand, b: Operand) -> Operand {
        let shift = matches!(op, BinOp::Shl | BinOp::Shr);
        match (a, b) {
            // A shift of an untyped value: typed by what it meets, its
            // amount by itself.
            (Operand::Untyped(a), b) if shift => {
                let b = self.scalar_of(b);
                if b.has_skip() {
                    return Operand::skip();
                }
                let ty = a.ty();
                Operand::Untyped(Expr::Bin(op, Box::new(a), Box::new(b), ty))
            }
            (Operand::Untyped(a), Operand::Untyped(b)) if same_type_op(op) => {
                let ty = super::ir::bin_ty(op, a.ty(), b.ty());
                Operand::Untyped(Expr::Bin(op, Box::new(a), Box::new(b), ty))
            }
            // An untyped operand takes the other's type (not a shift's
            // amount, nor the value shifted by an untyped amount).
            (a, b) => {
                let (a, b) = match (a, b) {
                    (Operand::Untyped(u), t) if !shift => {
                        let t = self.scalar_of(t);
                        (build_untyped(&u, (!t.has_skip()).then(|| t.ty())), t)
                    }
                    (t, Operand::Untyped(u)) if !shift => {
                        let t = self.scalar_of(t);
                        let u = build_untyped(&u, (!t.has_skip()).then(|| t.ty()));
                        (t, u)
                    }
                    (a, b) => (self.scalar_of(a), self.scalar_of(b)),
                };
                if a.has_skip() || b.has_skip() {
                    return Operand::skip();
                }
                Operand::Scalar(Expr::bin(op, a, b))
            }
        }
    }

    pub fn cast<T: RandValue>(&mut self, a: Operand) -> Operand {
        // An untyped value takes the type it is cast to (a `let` with a
        // type, a function's parameter or result).
        let a = match (a, T::TY) {
            (Operand::Untyped(e), Some(ty)) => build_untyped(&e, Some(ty)),
            (a, _) => self.scalar_of(a),
        };
        if a.has_skip() {
            return Operand::skip();
        }
        match T::TY {
            Some(ty) => Operand::Scalar(Expr::cast(a, ty)),
            None => {
                self.fail("cannot cast to a type without a fixed width");
                Operand::Scalar(a)
            }
        }
    }

    pub fn index(&mut self, op: Operand, idx: Operand) -> Operand {
        let idx = self.scalar_of(idx);
        if idx.has_skip() {
            return Operand::skip();
        }
        if reads_index(&idx) {
            // Another position than the pass's own ties the elements.
            self.no_template();
            return Operand::Scalar(Expr::bool(false));
        }
        let elems = match op {
            Operand::Array(e) => e,
            Operand::List {
                elems, sized: true, ..
            } => elems,
            Operand::List { sized: false, .. } => return Operand::skip(),
            _ => {
                self.fail("indexing a value that is not an array");
                return Operand::Scalar(Expr::bool(false));
            }
        };
        if let Some(k) = idx.as_const() {
            return match k.to_usize().filter(|k| *k < elems.len()) {
                Some(k) => elems[k].clone(),
                None => {
                    let msg = format!(
                        "index {k} is outside an array of length {} in {}",
                        elems.len(),
                        self.block
                            .last()
                            .map(String::as_str)
                            .unwrap_or("a constraint")
                    );
                    self.fail(msg);
                    Operand::Scalar(Expr::bool(false))
                }
            };
        }
        // A random index: one case per element, and the index in range.
        let mut scalars = Vec::new();
        for e in elems.iter() {
            match e {
                Operand::Scalar(x) => scalars.push(x.clone()),
                _ => {
                    self.fail("a random index into an array of arrays or structs");
                    return Operand::Scalar(Expr::bool(false));
                }
            }
        }
        if scalars.is_empty() {
            self.fail("a random index into an empty array");
            return Operand::Scalar(Expr::bool(false));
        }
        let n = Expr::konst(BigInt::from(scalars.len()));
        let in_range = Expr::bin(BinOp::Lt, idx.clone(), n);
        self.push_item_expr(in_range, "index in range".to_string());
        let mut acc = scalars.last().cloned().expect("non-empty");
        for (k, x) in scalars.iter().enumerate().rev().skip(1) {
            let c = Expr::bin(BinOp::Eq, idx.clone(), Expr::konst(BigInt::from(k)));
            acc = Expr::ite(c, x.clone(), acc);
        }
        Operand::Scalar(acc)
    }

    pub fn len(&mut self, op: Operand) -> Operand {
        match op {
            Operand::Array(e) => Operand::Scalar(Expr::konst(BigInt::from(e.len()))),
            Operand::List { len, .. } => Operand::Scalar(len),
            _ => {
                self.fail("`len()` of a value that is not an array");
                Operand::Scalar(Expr::bool(false))
            }
        }
    }

    fn elements(&mut self, op: Operand) -> Option<Vec<Expr>> {
        let elems = match op {
            Operand::Array(e) => e,
            Operand::List {
                elems, sized: true, ..
            } => elems,
            Operand::List { sized: false, .. } => return None,
            _ => {
                self.fail("an array is expected");
                return Some(Vec::new());
            }
        };
        Some(elems.iter().map(|e| self.scalar_of(e.clone())).collect())
    }

    /// `sum`, `product`, `and`, `or`, `xor` of an array.
    pub fn reduce(&mut self, op: Operand, kind: &str) -> Operand {
        let Some(elems) = self.elements(op) else {
            return Operand::skip();
        };
        let (bop, unit) = match kind {
            "sum" => (BinOp::Add, 0),
            "product" => (BinOp::Mul, 1),
            "and" => (BinOp::And, -1),
            "or" => (BinOp::Or, 0),
            "xor" => (BinOp::Xor, 0),
            _ => unreachable!("checked by the macro"),
        };
        let mut it = elems.into_iter();
        let Some(first) = it.next() else {
            return Operand::Scalar(Expr::konst(BigInt::from(unit)));
        };
        let acc = it.fold(first, |a, x| Expr::bin(bop, a, x));
        Operand::Scalar(acc)
    }

    /// `x.inside([..])`: values and ranges.
    pub fn inside(&mut self, x: Operand, items: Vec<InsideItem>) -> Operand {
        let x = self.scalar_of(x);
        let mut acc = Expr::bool(false);
        for it in items {
            let c = match it {
                InsideItem::Value(v) => {
                    let v = match v {
                        Operand::Untyped(u) => build_untyped(&u, Some(x.ty())),
                        v => self.scalar_of(v),
                    };
                    Expr::bin(BinOp::Eq, x.clone(), v)
                }
                InsideItem::Range(lo, hi, inclusive) => {
                    let (lo, hi) = (self.scalar_of(lo), self.scalar_of(hi));
                    let ge = Expr::bin(BinOp::Ge, x.clone(), lo);
                    let op = if inclusive { BinOp::Le } else { BinOp::Lt };
                    let le = Expr::bin(op, x.clone(), hi);
                    Expr::bin(BinOp::LAnd, ge, le)
                }
                InsideItem::Array(a) => match self.elements(a) {
                    None => return Operand::skip(),
                    Some(es) => es.into_iter().fold(Expr::bool(false), |acc, e| {
                        let eq = Expr::bin(BinOp::Eq, x.clone(), e);
                        Expr::bin(BinOp::LOr, acc, eq)
                    }),
                },
            };
            if c.has_skip() {
                return Operand::skip();
            }
            acc = Expr::bin(BinOp::LOr, acc, c);
        }
        Operand::Scalar(acc)
    }

    /// `x.inside({ collection })`.
    pub fn inside_set<C: InsideSource>(&mut self, x: Operand, c: &C) -> Operand {
        let items = c.items(self);
        self.inside(x, items)
    }

    // ---- statements ----

    fn origin(&mut self, loc: String, text: String) -> usize {
        let block = self
            .block
            .last()
            .cloned()
            .unwrap_or_else(|| "constraint".to_string());
        self.origins.push(Origin { block, loc, text });
        self.origins.len() - 1
    }

    fn push(&mut self, it: Item) {
        if it.has_skip() {
            return;
        }
        self.frames.last_mut().expect("frame").items.push(it);
    }

    fn push_item_expr(&mut self, e: Expr, text: String) {
        let o = self.origin(String::new(), text);
        self.push(Item::Hard(Expr::truth(e), o));
    }

    pub fn hard(&mut self, c: Operand, file: &str, line: u32, text: &str) {
        let e = self.scalar_of(c);
        let o = self.origin(format!("{file}:{line}"), text.to_string());
        if let Some(v) = e.as_const() {
            if v.is_zero() {
                // Kept: a constant false makes the problem unsatisfiable,
                // and the report names it.
                self.push(Item::Hard(Expr::bool(false), o));
            }
            return;
        }
        self.push(Item::Hard(Expr::truth(e), o));
    }

    pub fn soft(&mut self, c: Operand, file: &str, line: u32, text: &str) {
        let e = self.scalar_of(c);
        let _ = (file, line, text);
        let prio = self.priority;
        self.push(Item::Soft(Expr::truth(e), prio));
    }

    /// `unique([..])` or `unique(arr)`: every pair differs.
    pub fn unique(&mut self, ops: Vec<Operand>, file: &str, line: u32, text: &str) {
        let mut es = Vec::new();
        for op in ops {
            match op {
                Operand::Scalar(e) => es.push(e),
                Operand::Untyped(e) => es.push(build_untyped(&e, None)),
                other => match self.elements(other) {
                    Some(v) => es.extend(v),
                    None => return,
                },
            }
        }
        let o = self.origin(format!("{file}:{line}"), text.to_string());
        for i in 0..es.len() {
            for j in i + 1..es.len() {
                let ne = Expr::bin(BinOp::Ne, es[i].clone(), es[j].clone());
                self.push(Item::Hard(ne, o));
            }
        }
    }

    /// `dist!(x, ..)`: `each` gives the weight per value.
    pub fn dist(
        &mut self,
        x: Operand,
        ranges: Vec<(Operand, Operand, bool, Operand, bool)>,
        file: &str,
        line: u32,
        text: &str,
    ) {
        let x = self.scalar_of(x);
        let mut out = Vec::new();
        for (lo, hi, inclusive, w, each) in ranges {
            let (lo, hi, w) = (self.scalar_of(lo), self.scalar_of(hi), self.scalar_of(w));
            let (Some(lo), Some(hi), Some(w)) = (lo.as_const(), hi.as_const(), w.as_const()) else {
                self.fail("`dist` ranges and weights must be constants");
                return;
            };
            let hi = if inclusive { hi.clone() } else { hi - 1 };
            if hi < *lo || w.sign() == num_bigint::Sign::Minus {
                continue;
            }
            let weight = if each { w * (&hi - lo + 1) } else { w.clone() };
            out.push(DistRange {
                lo: lo.clone(),
                hi,
                weight,
            });
        }
        let o = self.origin(format!("{file}:{line}"), text.to_string());
        self.push(Item::Dist(x, out, o));
    }

    pub fn solve_before(&mut self, a: Vec<Operand>, _b: Vec<Operand>) {
        let mut ids = Vec::new();
        for op in a {
            let e = self.scalar_of(op);
            match e {
                Expr::Var(id, _) => ids.push(id),
                Expr::Skip | Expr::Const(..) => {}
                _ => self.fail("`solve_before` takes random variables"),
            }
        }
        self.before.push(ids);
    }

    /// Starts an `if`; `Some(b)` when the condition is a constant, in which
    /// case only that branch is built.
    pub fn if_begin(&mut self, c: Operand) -> Option<bool> {
        let e = self.scalar_of(c);
        if let Some(v) = e.as_const() {
            return Some(!v.is_zero());
        }
        self.frames.push(Frame {
            items: Vec::new(),
            cond: Some(e),
            then: Vec::new(),
        });
        None
    }

    pub fn if_else(&mut self, k: Option<bool>) {
        if k.is_none() {
            let f = self.frames.last_mut().expect("if frame");
            f.then = std::mem::take(&mut f.items);
        }
    }

    pub fn if_end(&mut self, k: Option<bool>) {
        if k.is_none() {
            let f = self.frames.pop().expect("if frame");
            let c = f.cond.expect("if condition");
            self.push(Item::If(Expr::truth(c), f.then, f.items));
        }
    }

    /// The bounds of `for i in lo..hi`; empty when they are not known yet.
    pub fn range(&mut self, lo: Operand, hi: Operand, inclusive: bool) -> std::ops::Range<usize> {
        if self.template.is_some() {
            // A loop in a loop's body: the outer loop is unrolled.
            self.no_template();
            return 0..0;
        }
        let (lo, hi) = (self.scalar_of(lo), self.scalar_of(hi));
        let (Some(lo), Some(hi)) = (lo.as_const(), hi.as_const()) else {
            if self.phase == Phase::Elements {
                self.fail("loop bounds must be constants or array lengths");
            }
            return 0..0;
        };
        let lo = lo.to_usize().unwrap_or(0);
        let hi = hi.to_usize().unwrap_or(0) + inclusive as usize;
        lo..hi.max(lo)
    }

    // ---- constraint functions ----

    pub fn fn_enter(&mut self, name: &str) -> bool {
        self.depth += 1;
        if self.depth > MAX_FN_DEPTH {
            self.fail(format!(
                "constraint functions nest deeper than {MAX_FN_DEPTH} (recursion through `{name}`?)"
            ));
            return false;
        }
        self.frames.push(Frame {
            items: Vec::new(),
            cond: None,
            then: Vec::new(),
        });
        true
    }

    /// Ends a constraint function returning `bool`: its expression as a
    /// condition (not 0).
    pub fn fn_exit_bool(&mut self, tail: Operand) -> Operand {
        self.depth -= 1;
        self.frames.pop().expect("fn frame");
        let t = self.scalar_of(tail);
        if t.has_skip() {
            Operand::skip()
        } else {
            Operand::Scalar(Expr::truth(t))
        }
    }

    /// Ends a constraint function returning nothing: its items join the
    /// caller's, as if written there.
    pub fn fn_exit_items(&mut self) -> ConstraintItems {
        self.depth -= 1;
        let f = self.frames.pop().expect("fn frame");
        for it in f.items {
            self.push(it);
        }
        ConstraintItems
    }

    pub fn fn_exit_value<T: RandValue>(&mut self, tail: Operand) -> Operand {
        self.depth -= 1;
        let f = self.frames.pop().expect("fn frame");
        if !f.items.is_empty() {
            self.fail("a constraint function returning a value has only an expression");
        }
        self.cast::<T>(tail)
    }
}

/// What a constraint function returning nothing gives its caller: its items
/// have joined the caller's, so there is no value. Being no [`Operand`], it
/// cannot be used in an expression (a compile error).
pub struct ConstraintItems;

/// An operand used as a value: a call of a constraint function in an
/// expression goes through it, so that one returning nothing fails to
/// compile at the call.
#[inline]
pub fn value(o: Operand) -> Operand {
    o
}

/// An argument of a constraint function given as a Rust value (`{ expr }`,
/// `context.x`, or a `#[constant]` parameter of the caller): a constant to a
/// parameter of the constraints, the value itself to a `#[constant]` one.
pub struct ConstArg<'a, V: ?Sized>(pub &'a V);

/// What a parameter of a constraint function takes: an expression of the
/// constraints, or a Rust value made a constant.
pub trait IntoOperand {
    fn into_operand(self, b: &mut Builder) -> Operand;
}

impl IntoOperand for Operand {
    #[inline]
    fn into_operand(self, _b: &mut Builder) -> Operand {
        self
    }
}

impl<V: RandValue> IntoOperand for ConstArg<'_, V> {
    #[inline]
    fn into_operand(self, b: &mut Builder) -> Operand {
        b.konst(self.0)
    }
}

/// What a `#[constant]` parameter of type `T` takes: a Rust value, as a `T`
/// or a reference to one.
#[diagnostic::on_unimplemented(
    message = "a `#[constant]` parameter takes a Rust value: `{{ expr }}`, `context.x` or a `#[constant]` parameter",
    label = "not a Rust value of type `{T}`"
)]
pub trait ConstParam<T: ?Sized> {
    fn get(&self) -> &T;
}

impl<T: ?Sized, V: std::borrow::Borrow<T> + ?Sized> ConstParam<T> for ConstArg<'_, V> {
    #[inline]
    fn get(&self) -> &T {
        self.0.borrow()
    }
}

/// A constraint statement's value: a condition, added as a hard
/// constraint, or the items of a constraint function returning nothing,
/// already added.
pub trait ConstraintStmt {
    fn add(self, b: &mut Builder, file: &str, line: u32, text: &str);
}

impl ConstraintStmt for Operand {
    fn add(self, b: &mut Builder, file: &str, line: u32, text: &str) {
        b.hard(self, file, line, text);
    }
}

impl ConstraintStmt for ConstraintItems {
    fn add(self, _b: &mut Builder, _file: &str, _line: u32, _text: &str) {}
}

/// An element of `inside([..])`.
pub enum InsideItem {
    Value(Operand),
    Range(Operand, Operand, bool),
    /// All the elements of an array.
    Array(Operand),
}

/// A Rust collection usable in `x.inside({ .. })`.
pub trait InsideSource {
    fn items(&self, b: &mut Builder) -> Vec<InsideItem>;
}

impl<T: RandValue> InsideSource for [T] {
    fn items(&self, b: &mut Builder) -> Vec<InsideItem> {
        self.iter().map(|v| InsideItem::Value(b.konst(v))).collect()
    }
}

impl<T: RandValue> InsideSource for Vec<T> {
    fn items(&self, b: &mut Builder) -> Vec<InsideItem> {
        self.as_slice().items(b)
    }
}

impl<T: RandValue, const N: usize> InsideSource for [T; N] {
    fn items(&self, b: &mut Builder) -> Vec<InsideItem> {
        self.as_slice().items(b)
    }
}

impl<T: RandValue> InsideSource for [std::ops::RangeInclusive<T>] {
    fn items(&self, b: &mut Builder) -> Vec<InsideItem> {
        self.iter()
            .map(|r| InsideItem::Range(b.konst(r.start()), b.konst(r.end()), true))
            .collect()
    }
}

impl<T: RandValue> InsideSource for Vec<std::ops::RangeInclusive<T>> {
    fn items(&self, b: &mut Builder) -> Vec<InsideItem> {
        self.as_slice().items(b)
    }
}

impl<C: InsideSource + ?Sized> InsideSource for &C {
    fn items(&self, b: &mut Builder) -> Vec<InsideItem> {
        (**self).items(b)
    }
}

/// A solved problem: values by path.
pub struct Solution {
    pub(crate) values: Vec<BigInt>,
    pub(crate) by_path: HashMap<String, VarId>,
    pub(crate) sizes: HashMap<String, usize>,
    /// The scalars the size phase fixed.
    pub(crate) fixed: HashMap<String, BigInt>,
}

impl Solution {
    pub fn value<T: RandValue>(&self, path: &str) -> Option<T> {
        match self.by_path.get(path) {
            Some(id) => Some(T::from_bigint(&self.values[*id])),
            None => self.fixed.get(path).map(T::from_bigint),
        }
    }

    pub fn size(&self, path: &str) -> Option<usize> {
        self.sizes.get(path).copied()
    }
}

/// `a.b` paths of fields; `[i]` for elements.
pub fn join(path: &str, name: &str) -> String {
    if path.is_empty() {
        name.to_string()
    } else {
        format!("{path}.{name}")
    }
}

pub fn elem(path: &str, i: usize) -> String {
    format!("{path}[{i}]")
}

// ---- detecting field types (autoref specialization) ----

/// Wraps a state field to find out whether its type can be used in
/// constraints: `(&Probe(&x)).declare_state(..)` picks [`ViaField`] when
/// the type is a [`RandField`](super::RandField), and [`ViaOther`] when
/// not.
pub struct Probe<'a, T>(pub &'a T);

pub trait ViaField {
    fn declare_state(&self, b: &mut Builder, path: &str) -> Operand;
}

impl<T: super::RandField> ViaField for Probe<'_, T> {
    fn declare_state(&self, b: &mut Builder, path: &str) -> Operand {
        self.0.declare(b, path, false, None)
    }
}

pub trait ViaOther {
    fn declare_state(&self, _b: &mut Builder, path: &str) -> Operand {
        Operand::Opaque(path.to_string())
    }
}

impl<T> ViaOther for &Probe<'_, T> {}

/// Finds out whether a type has `#[constraints]`.
pub struct TcProbe<T>(std::marker::PhantomData<T>);

impl<T> TcProbe<T> {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        TcProbe(std::marker::PhantomData)
    }
}

pub trait TcReal<T> {
    fn type_blocks(&self, o: &T, b: &mut Builder);
    fn pre_randomize(&self, o: &mut T);
    fn post_randomize(&self, o: &mut T);
}

impl<T: super::TypeConstraints> TcReal<T> for TcProbe<T> {
    fn type_blocks(&self, o: &T, b: &mut Builder) {
        o.__type_blocks(b)
    }
    fn pre_randomize(&self, o: &mut T) {
        o.__pre_randomize()
    }
    fn post_randomize(&self, o: &mut T) {
        o.__post_randomize()
    }
}

pub trait TcNone<T> {
    fn type_blocks(&self, _o: &T, _b: &mut Builder) {}
    fn pre_randomize(&self, _o: &mut T) {}
    fn post_randomize(&self, _o: &mut T) {}
}

impl<T> TcNone<T> for &TcProbe<T> {}

/// `const` check that a field exists, for compile errors on typos.
pub const fn has_field(fields: &[&str], name: &str) -> bool {
    let mut i = 0;
    while i < fields.len() {
        if str_eq(fields[i], name) {
            return true;
        }
        i += 1;
    }
    false
}

const fn str_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut i = 0;
    while i < a.len() {
        if a[i] != b[i] {
            return false;
        }
        i += 1;
    }
    true
}

/// The value a loop's pass binds: its element, index or a pair of them
/// (`zip`, `enumerate`), as the loop's pattern takes it apart.
#[derive(Clone, Debug)]
pub enum PassVal {
    Elem(Operand),
    /// The pass's index; `None` in a template (`Expr::Index`).
    Index(Option<usize>),
    Pair(Box<PassVal>, Box<PassVal>),
}

impl PassVal {
    pub fn fst(&self) -> &PassVal {
        match self {
            PassVal::Pair(a, _) => a,
            _ => unreachable!("the pattern follows the iterator"),
        }
    }

    pub fn snd(&self) -> &PassVal {
        match self {
            PassVal::Pair(_, b) => b,
            _ => unreachable!("the pattern follows the iterator"),
        }
    }

    /// The element, or the index as a value of the constraints.
    pub fn operand(&self) -> Operand {
        match self {
            PassVal::Elem(op) => op.clone(),
            PassVal::Index(Some(i)) => {
                Operand::Scalar(Expr::konst_ty(BigInt::from(*i), super::ir::INDEX_TY))
            }
            PassVal::Index(None) => Operand::Scalar(Expr::Index),
            PassVal::Pair(..) => unreachable!("the pattern follows the iterator"),
        }
    }

    /// The index as a Rust value (read in `{ }`; never in a template).
    pub fn index(&self) -> usize {
        match self {
            PassVal::Index(Some(i)) => *i,
            _ => unreachable!("an index read in `{{ }}` unrolls the loop"),
        }
    }
}

/// An iterator over arrays' elements, of a loop (`for x in a.iter()..`):
/// its passes, `None` while a length is not known.
pub struct Iter {
    passes: Option<Vec<PassVal>>,
    text: String,
}

fn reads_index(e: &Expr) -> bool {
    match e {
        Expr::Index => true,
        Expr::Const(..) | Expr::Var(..) | Expr::Skip | Expr::Elem(..) => false,
        Expr::Un(_, a, _) => reads_index(a),
        Expr::Bin(_, a, b, _) => reads_index(a) || reads_index(b),
        Expr::Ite(c, a, b, _) => reads_index(c) || reads_index(a) || reads_index(b),
    }
}

/// The template of a loop's passes: the value the body is built on once
/// (each leaf an `Expr::Elem`, the index `Index(None)`), and the IR's
/// passes; `None` where the passes differ in shape, a leaf is no variable
/// (a constant element), or a pass has more than one index.
fn template_of(passes: &[PassVal]) -> Option<(PassVal, Vec<Pass>)> {
    let first = passes.first()?;
    let mut sig0 = Vec::new();
    let mut ir = Vec::with_capacity(passes.len());
    for (n, pass) in passes.iter().enumerate() {
        let (mut sig, mut leaves, mut index) = (Vec::new(), Vec::new(), Vec::new());
        pass_shape(pass, &mut sig, &mut leaves, &mut index)?;
        if index.len() > 1 {
            return None;
        }
        if n == 0 {
            sig0 = sig;
        } else if sig != sig0 {
            return None;
        }
        ir.push(Pass {
            index: index.first().copied().unwrap_or(0) as u64,
            leaves,
        });
    }
    let mut k = 0;
    Some((symbolic_pass(first, &mut k), ir))
}

fn pass_shape(
    v: &PassVal,
    sig: &mut Vec<u64>,
    leaves: &mut Vec<VarId>,
    index: &mut Vec<usize>,
) -> Option<()> {
    match v {
        PassVal::Elem(op) => op_shape(op, sig, leaves),
        PassVal::Index(i) => {
            sig.push(1);
            index.push((*i)?);
            Some(())
        }
        PassVal::Pair(a, b) => {
            sig.push(2);
            pass_shape(a, sig, leaves, index)?;
            pass_shape(b, sig, leaves, index)
        }
    }
}

fn op_shape(op: &Operand, sig: &mut Vec<u64>, leaves: &mut Vec<VarId>) -> Option<()> {
    match op {
        Operand::Scalar(Expr::Var(id, ty)) => {
            sig.extend([3, ty.width as u64, ty.signed as u64]);
            leaves.push(*id);
        }
        Operand::Array(e) => {
            sig.extend([4, e.len() as u64]);
            for x in e.iter() {
                op_shape(x, sig, leaves)?;
            }
        }
        Operand::List {
            len: Expr::Const(..),
            elems,
            sized: true,
        } => {
            sig.extend([5, elems.len() as u64]);
            for x in elems.iter() {
                op_shape(x, sig, leaves)?;
            }
        }
        Operand::Struct(fs) => {
            sig.extend([6, fs.len() as u64]);
            for (_, x) in fs.iter() {
                op_shape(x, sig, leaves)?;
            }
        }
        Operand::Opaque(_) => sig.push(7),
        _ => return None,
    }
    Some(())
}

fn symbolic_pass(v: &PassVal, k: &mut usize) -> PassVal {
    match v {
        PassVal::Elem(op) => PassVal::Elem(symbolic_op(op, k)),
        PassVal::Index(_) => PassVal::Index(None),
        PassVal::Pair(a, b) => {
            PassVal::Pair(Box::new(symbolic_pass(a, k)), Box::new(symbolic_pass(b, k)))
        }
    }
}

fn symbolic_op(op: &Operand, k: &mut usize) -> Operand {
    match op {
        Operand::Scalar(Expr::Var(_, ty)) => {
            *k += 1;
            Operand::Scalar(Expr::Elem(*k - 1, *ty))
        }
        Operand::Array(e) => Operand::Array(Rc::new(e.iter().map(|x| symbolic_op(x, k)).collect())),
        Operand::List { len, elems, sized } => Operand::List {
            len: len.clone(),
            elems: Rc::new(elems.iter().map(|x| symbolic_op(x, k)).collect()),
            sized: *sized,
        },
        Operand::Struct(fs) => Operand::Struct(Rc::new(
            fs.iter().map(|(n, x)| (*n, symbolic_op(x, k))).collect(),
        )),
        other => other.clone(),
    }
}
