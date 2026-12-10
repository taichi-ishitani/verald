//! Optimizing a problem's items before solving (see "Choosing values" in
//! `random-design.md`):
//!
//! - a variable defined by a top-level hard equation (`beats == (len + 3)
//!   / 4`) is replaced by its expression in the other items, and computed
//!   from it once the others are solved, instead of being drawn;
//! - a top-level hard item that interval arithmetic proves always true is
//!   dropped.
//!
//! The solutions are kept: the optimized items with the definitions
//! computed hold exactly when the original items do.

use crate::hash::{HashMap, HashSet};
use std::borrow::Cow;

use num_bigint::BigInt;
use num_traits::{One, Signed, Zero};

use super::domain::{self, item_vars};
use super::interval::{self, Range};
use super::ir::{BinOp, Expr, Item, UnOp, VarId};
use super::linear::{keeps_values, linear};
use super::solve::Problem;
use super::value::Ty;

/// Expressions larger than this (in nodes) are not substituted, so that
/// chains of definitions cannot grow the items without bound.
const MAX_DEF_SIZE: usize = 64;

pub struct Optimized<'p> {
    /// The items, those not rewritten borrowed from the problem.
    pub items: Vec<Cow<'p, Item>>,
    /// The defined variables and their expressions, which read only
    /// variables not defined.
    pub defs: Vec<(VarId, Expr)>,
}

/// The definitions found so far.
#[derive(Default)]
struct Defs {
    /// Each substituted into those before it, so that every expression
    /// reads only variables not defined.
    list: Vec<(VarId, Expr)>,
    at: HashMap<VarId, usize>,
    /// The items that are definitions: the variable each defines, and the
    /// conditions moving terms across adds (a divisor dividing).
    items: HashMap<usize, (VarId, Vec<Expr>)>,
}

impl Defs {
    /// Defines `id` by `e` (item `i`), unless that would read `id` itself
    /// or grow an expression past the limit.
    fn define(&mut self, i: usize, id: VarId, e: &Expr, conds: Vec<Expr>) -> bool {
        let e = substitute(e, &self.list, &self.at);
        if reads(&e, &|v| v == id) || size(&e) > MAX_DEF_SIZE {
            return false;
        }
        if !self.list.is_empty() {
            let one = [(id, e.clone())];
            let at: HashMap<VarId, usize> = [(id, 0)].into_iter().collect();
            let updated: Vec<(VarId, Expr)> = self
                .list
                .iter()
                .map(|(v, d)| (*v, substitute(d, &one, &at)))
                .collect();
            if updated.iter().any(|(_, d)| size(d) > MAX_DEF_SIZE) {
                return false;
            }
            self.list = updated;
        }
        self.at.insert(id, self.list.len());
        self.list.push((id, e));
        self.items.insert(i, (id, conds));
        true
    }
}

pub fn optimize(p: &Problem) -> Optimized<'_> {
    // Variables whose value is drawn by a rule of its own, and so must not
    // be computed: the first side of a `solve_before`, enums (their values
    // are not a range), and the operands of a `dist`.
    let mut keep: HashSet<VarId> = p.before.iter().flatten().copied().collect();
    keep.extend((0..p.vars.len()).filter(|id| p.vars[*id].domain.is_some()));
    for it in &p.items {
        dist_vars(it, &mut keep);
    }
    // A length is defined only where its expression cannot pass the
    // limit, by the bounds the items on one variable give the variables
    // (found when first needed).
    let limits: HashMap<VarId, &BigInt> = p.bounded.iter().map(|b| (b.0, &b.1)).collect();
    let mut early: Option<HashMap<VarId, Range>> = None;
    let eligible = |defs: &Defs, early: &mut Option<HashMap<VarId, Range>>, id: VarId, e: &Expr| {
        if keep.contains(&id) || defs.at.contains_key(&id) {
            return false;
        }
        let Some(limit) = limits.get(&id) else {
            return true;
        };
        let early = early.get_or_insert_with(|| bounds(p, &p.items));
        let e = substitute(e, &defs.list, &defs.at);
        let var = |v: VarId, ty: Ty| early.get(&v).cloned().unwrap_or((ty.min(), ty.max()));
        interval::range(&e, &var).is_some_and(|(_, hi)| &hi <= *limit)
    };

    // A variable defined in both branches of an `if` is defined by a value
    // `if`.
    let mut src: Vec<Cow<'_, Item>> = Vec::with_capacity(p.items.len());
    for it in &p.items {
        match branch_defs(it) {
            Some(xs) => src.extend(xs.into_iter().map(Cow::Owned)),
            None => src.push(Cow::Borrowed(it)),
        }
    }

    let mut defs = Defs::default();
    for (i, it) in src.iter().enumerate() {
        let Item::Hard(Expr::Bin(BinOp::Eq, a, b, _), _) = it.as_ref() else {
            continue;
        };
        if a.has_skip() || b.has_skip() {
            continue;
        }
        // A side that is a variable alone first, without the linear form.
        let mut done = false;
        for (x, e) in [(&**a, &**b), (&**b, &**a)] {
            if let Expr::Var(id, _) = x
                && eligible(&defs, &mut early, *id, e)
                && defs.define(i, *id, e, Vec::new())
            {
                done = true;
                break;
            }
        }
        if done {
            continue;
        }
        if !linear_var(a) && !linear_var(b) {
            continue;
        }
        for (id, e, conds) in candidates(a, b) {
            if eligible(&defs, &mut early, id, &e) && defs.define(i, id, &e, conds) {
                break;
            }
        }
    }

    // The items with the definitions substituted. A definition's own
    // equation becomes the condition that its expression fits the
    // variable's type, with those of moving terms across.
    let is_defined = |v: VarId| defs.at.contains_key(&v);
    let mut items: Vec<Cow<'_, Item>> = Vec::with_capacity(src.len());
    for (i, it) in src.into_iter().enumerate() {
        if let Some((id, conds)) = defs.items.get(&i) {
            let Item::Hard(_, o) = it.as_ref() else {
                unreachable!("a definition is a hard item");
            };
            let ty = p.vars[*id].ty;
            let e = &defs.list[defs.at[id]].1;
            let ge = Expr::bin(BinOp::Ge, e.clone(), Expr::Const(ty.min(), ty));
            let le = Expr::bin(BinOp::Le, e.clone(), Expr::Const(ty.max(), ty));
            let mut cond = Expr::bin(BinOp::LAnd, ge, le);
            for c in conds {
                cond = Expr::bin(BinOp::LAnd, cond, substitute(c, &defs.list, &defs.at));
            }
            items.push(Cow::Owned(Item::Hard(cond, *o)));
        } else if item_reads(&it, &is_defined) {
            items.push(Cow::Owned(substitute_item(&it, &defs.list, &defs.at)));
        } else {
            items.push(it);
        }
    }

    // `if`s decided by intervals, then items always true, by the ranges
    // the items on one variable give it.
    let bounds = bounds(p, items.iter().map(|c| c.as_ref()));
    let var =
        |id: VarId, ty: Ty| -> Range { bounds.get(&id).cloned().unwrap_or((ty.min(), ty.max())) };
    let mut items = simplify_ifs(items, &var);
    items.retain(|it| match it.as_ref() {
        Item::Hard(e, _) => {
            let mut vs = Vec::new();
            e.vars(&mut vs);
            // An item on one variable is that variable's bound; it stays.
            vs.sort_unstable();
            vs.dedup();
            vs.len() < 2
                || interval::range(e, &var)
                    .and_then(|r| interval::truth(&r))
                    .is_none_or(|t| !t)
        }
        _ => true,
    });
    Optimized {
        items,
        defs: defs.list,
    }
}

/// Whether `e` reads a variable in its linear part (see `linear`), which
/// moving terms across could isolate.
fn linear_var(e: &Expr) -> bool {
    match e {
        Expr::Var(..) => true,
        Expr::Un(UnOp::Neg, a, _) => linear_var(a),
        Expr::Un(UnOp::Cast, a, ty) => keeps_values(a.ty(), *ty) && linear_var(a),
        Expr::Bin(BinOp::Add | BinOp::Sub, a, b, _) => linear_var(a) || linear_var(b),
        Expr::Bin(BinOp::Mul, a, b, _) => {
            (b.as_const().is_some() && linear_var(a)) || (a.as_const().is_some() && linear_var(b))
        }
        _ => false,
    }
}

/// Whether `e` reads a variable for which `f` holds.
fn reads(e: &Expr, f: &dyn Fn(VarId) -> bool) -> bool {
    match e {
        Expr::Var(v, _) => f(*v),
        Expr::Const(..) | Expr::Skip | Expr::Elem(..) | Expr::Index => false,
        Expr::Un(_, a, _) => reads(a, f),
        Expr::Bin(_, a, b, _) => reads(a, f) || reads(b, f),
        Expr::Ite(c, a, b, _) => reads(c, f) || reads(a, f) || reads(b, f),
    }
}

fn item_reads(it: &Item, f: &dyn Fn(VarId) -> bool) -> bool {
    match it {
        Item::Hard(e, _) | Item::Soft(e, _) | Item::Dist(e, _, _) => reads(e, f),
        Item::If(c, a, b) => {
            reads(c, f) || a.iter().any(|i| item_reads(i, f)) || b.iter().any(|i| item_reads(i, f))
        }
        Item::Each(..) => unreachable!("loops are unrolled before solving"),
    }
}

/// `it` with a variable defined in both branches of an `if` (`if c { v ==
/// e1; .. } else { v == e2; .. }`) pulled out as `v == if c { e1 } else
/// { e2 }`, in the branches first. Both say the same: a branch's side
/// conditions (a divisor) hold only when it is taken, in a value `if` as
/// in an item `if`.
fn branch_defs(it: &Item) -> Option<Vec<Item>> {
    let Item::If(c, a, b) = it else {
        return None;
    };
    // The branches, and whether anything changed in them.
    let mut changed = false;
    let mut branch = |xs: &[Item]| -> Vec<Item> {
        let mut out = Vec::with_capacity(xs.len());
        for x in xs {
            match branch_defs(x) {
                Some(ys) => {
                    changed = true;
                    out.extend(ys);
                }
                None => out.push(x.clone()),
            }
        }
        out
    };
    let mut a = branch(a);
    let mut b = branch(b);
    let mut out = Vec::new();
    // A condition with no value (a divisor zero) takes the `else` branch
    // of an item `if`, but leaves a value `if` no value.
    while !c.may_fail() {
        let found = a.iter().enumerate().find_map(|(i, x)| {
            let (v, e1, o) = equation(x)?;
            let j = b
                .iter()
                .position(|y| equation(y).is_some_and(|(w, _, _)| w == v))?;
            Some((i, j, v, e1, o))
        });
        let Some((i, j, v, e1, o)) = found else {
            break;
        };
        let (_, e2, _) = equation(&b[j]).expect("found above");
        let ty = match &a[i] {
            Item::Hard(Expr::Bin(_, x, y, _), _) => match (&**x, &**y) {
                (Expr::Var(w, t), _) | (_, Expr::Var(w, t)) if *w == v => *t,
                _ => unreachable!("an equation on the variable"),
            },
            _ => unreachable!("an equation"),
        };
        let value = Expr::ite(c.clone(), e1, e2);
        out.push(Item::Hard(Expr::bin(BinOp::Eq, Expr::Var(v, ty), value), o));
        a.remove(i);
        b.remove(j);
        changed = true;
    }
    if !changed {
        return None;
    }
    if !a.is_empty() || !b.is_empty() {
        out.push(Item::If(c.clone(), a, b));
    }
    Some(out)
}

/// `(v, e, origin)` when `it` is a hard `v == e` or `e == v`, `e` not
/// reading `v`.
fn equation(it: &Item) -> Option<(VarId, Expr, usize)> {
    let Item::Hard(Expr::Bin(BinOp::Eq, a, b, _), o) = it else {
        return None;
    };
    for (x, e) in [(&**a, &**b), (&**b, &**a)] {
        if let Expr::Var(v, _) = x {
            let mut vs = Vec::new();
            e.vars(&mut vs);
            if !vs.contains(v) && !e.has_skip() {
                return Some((*v, e.clone(), *o));
            }
        }
    }
    None
}

/// The items with each `if` decided by intervals where it can be: a
/// condition always true or always false leaves its branch; a branch
/// with a hard item that cannot hold makes the condition, or its
/// negation, a hard item (named by that item), and leaves the other
/// branch, unless the condition may have no value (a condition with no
/// value takes the `else` branch, but fails as an item).
fn simplify_ifs<'p>(
    items: Vec<Cow<'p, Item>>,
    var: &dyn Fn(VarId, Ty) -> Range,
) -> Vec<Cow<'p, Item>> {
    let mut out = Vec::with_capacity(items.len());
    for it in items {
        if !matches!(it.as_ref(), Item::If(..)) {
            out.push(it);
            continue;
        }
        out.extend(
            simplify_if(it.into_owned(), var)
                .into_iter()
                .map(Cow::Owned),
        );
    }
    out
}

/// An `if` simplified (see `simplify_ifs`), as the items it leaves.
fn simplify_if(it: Item, var: &dyn Fn(VarId, Ty) -> Range) -> Vec<Item> {
    let Item::If(c, a, b) = it else {
        return vec![it];
    };
    let truth = |e: &Expr| interval::range(e, var).and_then(|r| interval::truth(&r));
    // A hard item of a branch that cannot hold.
    let fails = |xs: &[Item]| {
        xs.iter().find_map(|x| match x {
            Item::Hard(e, o) if truth(e) == Some(false) => Some(*o),
            _ => None,
        })
    };
    let branch =
        |xs: Vec<Item>| -> Vec<Item> { xs.into_iter().flat_map(|x| simplify_if(x, var)).collect() };
    let a = branch(a);
    let b = branch(b);
    let mut out = Vec::new();
    match (truth(&c), fails(&a), fails(&b)) {
        (Some(true), _, _) => out.extend(a),
        (Some(false), _, _) => out.extend(b),
        (None, Some(_), Some(_)) => out.push(Item::If(c, a, b)),
        (None, _, _) if c.may_fail() => out.push(Item::If(c, a, b)),
        (None, Some(o), None) => {
            out.push(Item::Hard(Expr::un(UnOp::LNot, c), o));
            out.extend(b);
        }
        (None, None, Some(o)) => {
            out.push(Item::Hard(Expr::truth(c), o));
            out.extend(a);
        }
        (None, None, None) => out.push(Item::If(c, a, b)),
    }
    out
}

/// The ways equation `a == b` defines a variable: (variable, expression,
/// conditions). The terms are gathered (`a - b` as a linear form), and a
/// variable read only linearly, with coefficient `k`, is isolated:
/// `k * v + r == 0` gives `v := -r / k`, with the condition that `k`
/// divides `r` unless `k` is 1 or -1. A side that is a variable alone is
/// tried first, then the variables in the order they are read.
fn candidates(a: &Expr, b: &Expr) -> Vec<(VarId, Expr, Vec<Expr>)> {
    let lin = linear(a).sub(linear(b));
    let mut order: Vec<VarId> = Vec::new();
    for x in [a, b] {
        if let Expr::Var(id, _) = x {
            order.push(*id);
        }
    }
    a.vars(&mut order);
    b.vars(&mut order);
    let mut seen = HashSet::default();
    let mut out = Vec::new();
    for id in order {
        if !seen.insert(id) {
            continue;
        }
        let k = lin.coef(id);
        if k.is_zero() || lin.in_terms(id) {
            continue;
        }
        // `v == num / den` with a positive `den`.
        let rest = lin.clone().without(id);
        let (num, den) = if k.is_negative() {
            (rest, -k)
        } else {
            (rest.negated(), k)
        };
        let num = num.to_expr();
        if den.is_one() {
            out.push((id, num, Vec::new()));
        } else {
            let d = Expr::konst(den);
            let rem = Expr::bin(BinOp::Rem, num.clone(), d.clone());
            let cond = Expr::bin(BinOp::Eq, rem, Expr::konst(BigInt::zero()));
            out.push((id, Expr::bin(BinOp::Div, num, d), vec![cond]));
        }
    }
    out
}

/// The ranges of the variables bounded by top-level hard items on them
/// alone, as far as `domain` reads them.
pub fn bounds<'a>(p: &Problem, items: impl IntoIterator<Item = &'a Item>) -> HashMap<VarId, Range> {
    let mut out: HashMap<VarId, Range> = HashMap::default();
    for it in items {
        let Item::Hard(e, _) = it else {
            continue;
        };
        let mut vs = Vec::new();
        item_vars(it, &mut vs);
        vs.sort_unstable();
        vs.dedup();
        let [id] = vs[..] else {
            continue;
        };
        let ty = p.vars[id].ty;
        let cur = out.remove(&id).unwrap_or((ty.min(), ty.max()));
        let r = match domain::hull(e, id, &cur) {
            Some(r) => r,
            None => cur,
        };
        out.insert(id, r);
    }
    for (id, v) in p.vars.iter().enumerate() {
        if let Some(d) = &v.domain
            && let (Some(lo), Some(hi)) = (d.iter().min(), d.iter().max())
        {
            let r = out.remove(&id).unwrap_or((lo.clone(), hi.clone()));
            out.insert(id, (r.0.max(lo.clone()), r.1.min(hi.clone())));
        }
    }
    out
}

fn dist_vars(it: &Item, out: &mut HashSet<VarId>) {
    match it {
        Item::Dist(e, _, _) => {
            let mut vs = Vec::new();
            e.vars(&mut vs);
            out.extend(vs);
        }
        Item::If(_, a, b) => {
            for i in a.iter().chain(b) {
                dist_vars(i, out);
            }
        }
        Item::Hard(..) | Item::Soft(..) => {}
        Item::Each(..) => unreachable!("loops are unrolled before solving"),
    }
}

fn size(e: &Expr) -> usize {
    match e {
        Expr::Const(..) | Expr::Var(..) | Expr::Skip | Expr::Elem(..) | Expr::Index => 1,
        Expr::Un(_, a, _) => 1 + size(a),
        Expr::Bin(_, a, b, _) => 1 + size(a) + size(b),
        Expr::Ite(c, a, b, _) => 1 + size(c) + size(a) + size(b),
    }
}

/// `e` with the defined variables replaced by their expressions. A
/// definition's value fits its variable's type (its equation's
/// condition), so the expression goes in as it is where only values
/// count; but its type may differ from the variable's, and so may the
/// types of the operations above it that take their type from their
/// operands (`+`, `-`, `*`, `/`, `%`, a negation, `>>`'s left side, a
/// value `if`'s branches). Where an operand's width or signedness counts
/// (`!`, `&`, `|`, `^`, `<<`, a shift amount), its type is kept: that
/// demand goes down through the operations taking their type from their
/// operands, and the variable is cast to its type there. Comparisons,
/// logical operators and casts have a type of their own, and read only
/// values.
fn substitute(e: &Expr, defs: &[(VarId, Expr)], at: &HashMap<VarId, usize>) -> Expr {
    subst(e, defs, at, false)
}

fn subst(e: &Expr, defs: &[(VarId, Expr)], at: &HashMap<VarId, usize>, keep_ty: bool) -> Expr {
    let go = |x: &Expr, k: bool| subst(x, defs, at, k);
    match e {
        Expr::Var(id, ty) => match at.get(id) {
            Some(&i) if keep_ty => Expr::cast(defs[i].1.clone(), *ty),
            Some(&i) => defs[i].1.clone(),
            None => e.clone(),
        },
        Expr::Const(..) | Expr::Skip | Expr::Elem(..) | Expr::Index => e.clone(),
        Expr::Un(UnOp::Cast, a, ty) => Expr::cast(go(a, false), *ty),
        Expr::Un(UnOp::LNot, a, _) => Expr::un(UnOp::LNot, go(a, false)),
        Expr::Un(UnOp::BitNot, a, _) => Expr::un(UnOp::BitNot, go(a, true)),
        Expr::Un(UnOp::Neg, a, _) => Expr::un(UnOp::Neg, go(a, keep_ty)),
        Expr::Bin(op, a, b, _) => {
            let (ka, kb) = match op {
                BinOp::And | BinOp::Or | BinOp::Xor | BinOp::Shl => (true, true),
                BinOp::Shr => (keep_ty, true),
                BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Rem => {
                    (keep_ty, keep_ty)
                }
                _ => (false, false),
            };
            Expr::bin(*op, go(a, ka), go(b, kb))
        }
        Expr::Ite(c, a, b, _) => Expr::ite(go(c, false), go(a, keep_ty), go(b, keep_ty)),
    }
}

fn substitute_item(it: &Item, defs: &[(VarId, Expr)], at: &HashMap<VarId, usize>) -> Item {
    let s = |e: &Expr| substitute(e, defs, at);
    match it {
        Item::Hard(e, o) => Item::Hard(s(e), *o),
        Item::Soft(e, prio) => Item::Soft(s(e), *prio),
        Item::Dist(e, r, o) => Item::Dist(s(e), r.clone(), *o),
        Item::If(c, a, b) => Item::If(
            s(c),
            a.iter().map(|i| substitute_item(i, defs, at)).collect(),
            b.iter().map(|i| substitute_item(i, defs, at)).collect(),
        ),
        Item::Each(..) => unreachable!("loops are unrolled before solving"),
    }
}

/// Computes the defined variables from the others' values.
pub fn compute_defs(defs: &[(VarId, Expr)], values: &mut [BigInt]) {
    for (id, e) in defs {
        let v = super::ir::eval(e, &|v| values[v].clone())
            .expect("the definition's range condition holds, divisors included");
        values[*id] = v;
    }
}
