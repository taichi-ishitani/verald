//! Variables solved without the SAT solver: those whose constraints each
//! bound the variable alone by constants (`x < 4`, `x.inside([..])`,
//! `dist!(x, ..)`, `soft(x == 3)`). Such a variable's values form a set of
//! intervals; it is drawn from them directly, by its `dist` if it has one.
//! See `random-design.md`.

use crate::hash::{HashMap, HashSet};

use num_bigint::BigInt;
use num_traits::{Signed, Zero};

use super::RandError;
use super::interval;
use super::ir::{BinOp, DistRange, Expr, Item, OriginId, UnOp, VarId, shift_amount};
use super::linear::linear;
use super::rng::SplitMix64;
use super::solve::Problem;
use super::value::Ty;

/// Sorted, disjoint, inclusive intervals.
pub(crate) type Dom = Vec<(BigInt, BigInt)>;

fn norm(mut d: Dom) -> Dom {
    d.retain(|(lo, hi)| lo <= hi);
    d.sort();
    let mut out: Dom = Vec::with_capacity(d.len());
    for (lo, hi) in d {
        match out.last_mut() {
            Some((_, h)) if lo <= &*h + 1 => {
                if hi > *h {
                    *h = hi;
                }
            }
            _ => out.push((lo, hi)),
        }
    }
    out
}

fn meet(a: &Dom, b: &Dom) -> Dom {
    let mut out = Vec::new();
    for (al, ah) in a {
        for (bl, bh) in b {
            let lo = al.max(bl);
            let hi = ah.min(bh);
            if lo <= hi {
                out.push((lo.clone(), hi.clone()));
            }
        }
    }
    norm(out)
}

fn join(a: Dom, b: Dom) -> Dom {
    norm(a.into_iter().chain(b).collect())
}

/// The values of `full` not in `d`.
fn complement(d: &Dom, full: &Dom) -> Dom {
    let (min, max) = (&full[0].0, &full[full.len() - 1].1);
    let mut out = Vec::new();
    let mut next = min.clone();
    for (lo, hi) in d {
        if lo > &next {
            out.push((next.clone(), lo - 1));
        }
        next = hi + 1;
    }
    if &next <= max {
        out.push((next, max.clone()));
    }
    meet(&out, full)
}

fn size(d: &Dom) -> BigInt {
    d.iter().map(|(lo, hi)| hi - lo + 1).sum()
}

/// A value of `d` (not empty), uniformly.
pub(crate) fn pick(d: &Dom, rng: &mut SplitMix64) -> BigInt {
    let mut k = rng.below_big(&size(d));
    for (lo, hi) in d {
        let n = hi - lo + 1;
        if k < n {
            return lo + k;
        }
        k -= n;
    }
    unreachable!("the draw is below the size")
}

fn full(ty: Ty) -> Dom {
    vec![(ty.min(), ty.max())]
}

/// Whether `e` is variable `id` itself, or a cast of it keeping every value.
fn is_var(e: &Expr, id: VarId) -> bool {
    match e {
        Expr::Var(v, _) => *v == id,
        Expr::Un(UnOp::Cast, a, ty) => {
            let t = a.ty();
            is_var(a, id) && ty.min() <= t.min() && t.max() <= ty.max()
        }
        _ => false,
    }
}

/// The values of variable `id` (of the values `full`) for which `e` is
/// true, when `e` is a condition on it alone in a form held here.
pub(crate) fn cond_dom(e: &Expr, id: VarId, full: &Dom) -> Option<Dom> {
    match e {
        Expr::Const(c, _) => Some(if c.is_zero() {
            Vec::new()
        } else {
            full.clone()
        }),
        _ if is_var(e, id) => Some(complement(&vec![(BigInt::zero(), BigInt::zero())], full)),
        Expr::Un(UnOp::LNot, a, _) => Some(complement(&cond_dom(a, id, full)?, full)),
        Expr::Bin(BinOp::LAnd, a, b, _) => {
            Some(meet(&cond_dom(a, id, full)?, &cond_dom(b, id, full)?))
        }
        Expr::Bin(BinOp::LOr, a, b, _) => {
            Some(join(cond_dom(a, id, full)?, cond_dom(b, id, full)?))
        }
        Expr::Bin(op, a, b, _) if op.is_compare() => {
            // A linear comparison, terms gathered: `k * x + m op 0`.
            let lin = linear(a).sub(linear(b));
            if lin.terms.is_empty() && lin.vars.keys().all(|v| *v == id) {
                let (k, m) = (lin.coef(id), lin.konst);
                let (min, max) = (&full[0].0, &full[full.len() - 1].1);
                let (y0, y1) = (&k * min + &m, &k * max + &m);
                let ys = if y0 <= y1 { (y0, y1) } else { (y1, y0) };
                let d = compare_dom(*op, &BigInt::zero(), &vec![ys])?;
                if k.is_zero() {
                    return Some(if d.is_empty() {
                        Vec::new()
                    } else {
                        full.clone()
                    });
                }
                let xs = d
                    .into_iter()
                    .map(|(lo, hi)| {
                        // `k * x + m` in lo..=hi.
                        let (a, b) = (lo - &m, hi - &m);
                        let (a, b) = if k.is_positive() { (a, b) } else { (b, a) };
                        (-floor_div(-a, &k), floor_div(b, &k))
                    })
                    .collect();
                return Some(meet(&norm(xs), full));
            }
            // `g op c`, or `c op g` turned around, where `g` is the
            // variable under monotonic operations with constants: the
            // values of `g`, those for which `g op c` holds, then the
            // variable's values giving them.
            let (g, op, c) = match (&**a, &**b) {
                (g, Expr::Const(c, _)) => (g, *op, c),
                (Expr::Const(c, _), g) => (g, flip(*op), c),
                _ => return None,
            };
            let (min, max) = (&full[0].0, &full[full.len() - 1].1);
            let gs = interval::range(g, &|_, _| (min.clone(), max.clone()))?;
            let d = compare_dom(op, c, &vec![gs])?;
            preimage(g, id, d, full)
        }
        _ => None,
    }
}

/// The least and greatest values of variable `id`, of those in `cur`, for
/// which condition `e` holds, when `e` is on it alone in a form held here
/// and leaves it a value.
pub fn hull(e: &Expr, id: VarId, cur: &(BigInt, BigInt)) -> Option<(BigInt, BigInt)> {
    let d = cond_dom(e, id, &vec![cur.clone()])?;
    match (d.first(), d.last()) {
        (Some(f), Some(l)) => Some((f.0.clone(), l.1.clone())),
        _ => None,
    }
}

/// The values of variable `id` (of the values `full`) for which `e` takes
/// a value in `d`, when `e` is the variable under monotonic operations
/// with constants: a cast keeping every value, adding or subtracting a
/// constant, multiplying by a positive constant, dividing an unsigned
/// value by a positive constant, a right shift by a constant.
fn preimage(e: &Expr, id: VarId, d: Dom, full: &Dom) -> Option<Dom> {
    let map = |d: Dom, f: &dyn Fn(BigInt, BigInt) -> (BigInt, BigInt)| -> Dom {
        norm(d.into_iter().map(|(lo, hi)| f(lo, hi)).collect())
    };
    let konst = |e: &Expr| e.as_const().cloned();
    match e {
        _ if is_var(e, id) => Some(meet(&d, full)),
        Expr::Un(UnOp::Cast, a, ty) => {
            let t = a.ty();
            if ty.min() <= t.min() && t.max() <= ty.max() {
                preimage(a, id, d, full)
            } else {
                None
            }
        }
        Expr::Bin(BinOp::Add, a, b, _) => {
            let (x, k) = match (konst(a), konst(b)) {
                (None, Some(k)) => (a, k),
                (Some(k), None) => (b, k),
                _ => return None,
            };
            preimage(x, id, map(d, &|lo, hi| (lo - &k, hi - &k)), full)
        }
        Expr::Bin(BinOp::Sub, a, b, _) => match (konst(a), konst(b)) {
            (None, Some(k)) => preimage(a, id, map(d, &|lo, hi| (lo + &k, hi + &k)), full),
            (Some(k), None) => preimage(b, id, map(d, &|lo, hi| (&k - hi, &k - lo)), full),
            _ => None,
        },
        Expr::Bin(BinOp::Mul, a, b, _) => {
            let (x, k) = match (konst(a), konst(b)) {
                (None, Some(k)) => (a, k),
                (Some(k), None) => (b, k),
                _ => return None,
            };
            if !k.is_positive() {
                return None;
            }
            let d = map(d, &|lo, hi| (-floor_div(-lo, &k), floor_div(hi, &k)));
            preimage(x, id, d, full)
        }
        Expr::Bin(BinOp::Div, a, b, _) if !a.ty().signed => {
            let k = konst(b).filter(|k| k.is_positive())?;
            let d = map(d, &|lo, hi| {
                let lo = lo.max(BigInt::zero());
                (lo * &k, hi * &k + &k - 1)
            });
            preimage(a, id, d, full)
        }
        Expr::Bin(BinOp::Shr, a, n, _) => {
            // `a >> n` is `a` divided by 2^n, rounded down, for signed and
            // unsigned values alike; a shift past the width leaves the
            // same as one by the width.
            let Expr::Const(c, t) = &**n else {
                return None;
            };
            let n = shift_amount(c, *t).min(u64::from(a.ty().width));
            let d = map(d, &|lo, hi| (lo << n, ((hi + 1) << n) - 1));
            preimage(a, id, d, full)
        }
        _ => None,
    }
}

/// `a / k` rounded down, for a non-zero `k`.
fn floor_div(a: BigInt, k: &BigInt) -> BigInt {
    let q = &a / k;
    if &q * k != a && (a.is_negative() != k.is_negative()) {
        q - 1
    } else {
        q
    }
}

/// The values of `full` (a value's range) for which `value op c` holds.
fn compare_dom(op: BinOp, c: &BigInt, full: &Dom) -> Option<Dom> {
    let (min, max) = (&full[0].0, &full[full.len() - 1].1);
    let d = match op {
        BinOp::Eq => vec![(c.clone(), c.clone())],
        BinOp::Ne => return Some(complement(&vec![(c.clone(), c.clone())], full)),
        BinOp::Lt => vec![(min.clone(), c - 1)],
        BinOp::Le => vec![(min.clone(), c.clone())],
        BinOp::Gt => vec![(c + 1, max.clone())],
        BinOp::Ge => vec![(c.clone(), max.clone())],
        _ => return None,
    };
    Some(meet(&norm(d), full))
}

fn flip(op: BinOp) -> BinOp {
    match op {
        BinOp::Lt => BinOp::Gt,
        BinOp::Le => BinOp::Ge,
        BinOp::Gt => BinOp::Lt,
        BinOp::Ge => BinOp::Le,
        other => other,
    }
}

/// The domains of the variables `vars` by the top-level hard items on
/// each alone (as far as `cond_dom` reads them) and an enum's variants:
/// the values to draw from when they are tied to others.
pub fn own_doms(p: &Problem, items: &[&Item], vars: &[VarId]) -> HashMap<VarId, Dom> {
    let mut out: HashMap<VarId, Dom> = HashMap::default();
    for &id in vars {
        let v = &p.vars[id];
        let mut dom = full(v.ty);
        if let Some(points) = &v.domain {
            dom = meet(
                &dom,
                &norm(points.iter().map(|x| (x.clone(), x.clone())).collect()),
            );
        }
        out.insert(id, dom);
    }
    for it in items {
        let Item::Hard(e, _) = it else {
            continue;
        };
        let mut vs = Vec::new();
        e.vars(&mut vs);
        vs.sort_unstable();
        vs.dedup();
        let [id] = vs[..] else {
            continue;
        };
        let Some(cur) = out.get_mut(&id) else {
            continue;
        };
        if let Some(d) = cond_dom(e, id, &full(p.vars[id].ty)) {
            *cur = meet(cur, &d);
        }
    }
    out
}

/// The rounds of `propagate`: a pair of items narrowing each other by one
/// at a time (`a < b; b < a`) would go on for as many rounds as the
/// values; stopping early narrows less, never wrongly.
const PROPAGATE_ROUNDS: usize = 16;

/// A linear comparison `sum(coef * var) + sum(coef * term) + konst <= 0`.
struct LinLe {
    vars: Vec<(VarId, BigInt)>,
    terms: Vec<(BigInt, Expr)>,
    konst: BigInt,
}

/// The linear comparisons of a condition that must hold: its comparisons
/// (`==`, `<`, `<=`, `>`, `>=`) and those of its `&&`s, each as `<= 0`
/// (`a < b` as `a - b + 1 <= 0`, `a == b` as two).
fn lin_les(e: &Expr, out: &mut Vec<LinLe>) {
    match e {
        Expr::Bin(BinOp::LAnd, a, b, _) => {
            lin_les(a, out);
            lin_les(b, out);
        }
        Expr::Bin(op @ (BinOp::Eq | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge), a, b, _) => {
            let d = linear(a).sub(linear(b));
            let one = BigInt::from(1);
            let forms = match op {
                BinOp::Le => vec![d],
                BinOp::Lt => {
                    let mut d = d;
                    d.konst += &one;
                    vec![d]
                }
                BinOp::Ge => vec![d.negated()],
                BinOp::Gt => {
                    let mut d = d.negated();
                    d.konst += &one;
                    vec![d]
                }
                _ => vec![d.clone(), d.negated()],
            };
            for d in forms {
                out.push(LinLe {
                    vars: d.vars.into_iter().map(|(id, (c, _))| (id, c)).collect(),
                    terms: d.terms,
                    konst: d.konst,
                });
            }
        }
        _ => {}
    }
}

/// Narrows the domains `doms` (the variables' own, as `own_doms` gives
/// them) by the top-level hard items reading several variables: each
/// linear comparison bounds each of its variables by the ranges of the
/// rest (`a + b <= 10` bounds `a` by `10` less `b`'s least value), the
/// terms that are not linear by their ranges, until the domains stay the
/// same (or `PROPAGATE_ROUNDS`). Only values without a solution are
/// dropped, so a draw from the domains is as uniform as before. A
/// variable without a domain here (not drawn with the rest) bounds the
/// others by its type's range and is not narrowed. See "Ranges
/// propagated" in `random-design.md`.
pub fn propagate(p: &Problem, items: &[&Item], doms: &mut HashMap<VarId, Dom>) {
    let mut les = Vec::new();
    for it in items {
        if let Item::Hard(e, _) = it {
            lin_les(e, &mut les);
        }
    }
    // Those the domains on one variable alone do not hold already.
    les.retain(|c| c.vars.len() + c.terms.len() >= 2 && !c.vars.is_empty());
    if les.is_empty() {
        return;
    }
    let hull = |doms: &HashMap<VarId, Dom>, id: VarId, ty: Ty| -> Option<(BigInt, BigInt)> {
        match doms.get(&id) {
            Some(d) => Some((d.first()?.0.clone(), d.last()?.1.clone())),
            None => Some((ty.min(), ty.max())),
        }
    };
    for _ in 0..PROPAGATE_ROUNDS {
        let mut changed = false;
        for c in &les {
            // The least value of each part (`coef * x` over x's range).
            let least = |lo: &BigInt, hi: &BigInt, k: &BigInt| {
                if k.is_negative() { k * hi } else { k * lo }
            };
            let mut parts = Vec::with_capacity(c.vars.len());
            for (id, k) in &c.vars {
                let Some((lo, hi)) = hull(doms, *id, p.vars[*id].ty) else {
                    return; // An empty domain: no solution to keep.
                };
                parts.push(least(&lo, &hi, k));
            }
            let mut rest = c.konst.clone();
            let mut known = true;
            for (k, t) in &c.terms {
                let r = interval::range(t, &|id, ty| {
                    hull(doms, id, ty).unwrap_or((ty.min(), ty.max()))
                });
                match r {
                    Some((lo, hi)) => rest += least(&lo, &hi, k),
                    None => {
                        known = false;
                        break;
                    }
                }
            }
            if !known {
                continue;
            }
            let total: BigInt = parts.iter().sum::<BigInt>() + &rest;
            for ((id, k), part) in c.vars.iter().zip(&parts) {
                let Some(d) = doms.get_mut(id) else {
                    continue;
                };
                // `k * x <= -(total - part)`.
                let bound = -(&total - part);
                let narrowed = if k.is_positive() {
                    (d[0].0.clone(), floor_div(bound, k))
                } else {
                    (-floor_div(-bound, k), d[d.len() - 1].1.clone())
                };
                let next = meet(d, &vec![narrowed]);
                if next != *d {
                    *d = next;
                    changed = true;
                    if d.is_empty() {
                        return;
                    }
                }
            }
        }
        if !changed {
            break;
        }
    }
}

/// The domain of variable `id` to draw a `solve_before` choice from,
/// with the values `fixed` so far: its own domain (`own`, as `own_doms`
/// gives it), narrowed by each top-level hard item read with the values
/// fixed as constants, where it is then on `id` alone (as `cond_dom` reads
/// it), or compares `id` with an expression not reading it (`id == e`,
/// `id < e`, ...), whose range bounds `id`, the other variables in the
/// hulls of their own domains (`others`).
pub fn before_dom(
    p: &Problem,
    items: &[&Item],
    id: VarId,
    own: &Dom,
    others: &HashMap<VarId, Dom>,
    fixed: &HashMap<VarId, BigInt>,
) -> Dom {
    let ty = p.vars[id].ty;
    let whole = full(ty);
    let mut dom = own.clone();
    for it in items {
        let Item::Hard(e, _) = it else {
            continue;
        };
        if !reads_var(e, id) {
            continue;
        }
        let e = fix(e, fixed);
        let mut vs = Vec::new();
        e.vars(&mut vs);
        let d = if vs.iter().all(|v| *v == id) {
            cond_dom(&e, id, &whole)
        } else {
            compare_range(&e, id, others, ty, &whole)
        };
        if let Some(d) = d {
            dom = meet(&dom, &d);
        }
    }
    dom
}

/// The values of `id` (of `whole`) that `id op e` allows, `e` not reading
/// `id` and in its range by the hulls of the domains `others`.
fn compare_range(
    e: &Expr,
    id: VarId,
    others: &HashMap<VarId, Dom>,
    ty: Ty,
    whole: &Dom,
) -> Option<Dom> {
    let Expr::Bin(op, a, b, _) = e else {
        return None;
    };
    let (op, rest) = if is_var(a, id) {
        (*op, b)
    } else if is_var(b, id) {
        (flip(*op), a)
    } else {
        return None;
    };
    if reads_var(rest, id) {
        return None;
    }
    let var = |v: VarId, t: Ty| match others.get(&v) {
        Some(d) if !d.is_empty() => (d[0].0.clone(), d[d.len() - 1].1.clone()),
        _ => (t.min(), t.max()),
    };
    let (lo, hi) = interval::range(rest, &var)?;
    let d = match op {
        BinOp::Eq => vec![(lo, hi)],
        BinOp::Lt => vec![(ty.min(), hi - 1)],
        BinOp::Le => vec![(ty.min(), hi)],
        BinOp::Gt => vec![(lo + 1, ty.max())],
        BinOp::Ge => vec![(lo, ty.max())],
        _ => return None,
    };
    Some(meet(&norm(d), whole))
}

fn reads_var(e: &Expr, id: VarId) -> bool {
    let mut vs = Vec::new();
    e.vars(&mut vs);
    vs.contains(&id)
}

/// `it` with the variables `fixed` replaced by their values.
pub(crate) fn fix_item(it: &Item, fixed: &HashMap<VarId, BigInt>) -> Item {
    match it {
        Item::Hard(e, o) => Item::Hard(fix(e, fixed), *o),
        Item::Soft(e, prio) => Item::Soft(fix(e, fixed), *prio),
        Item::Dist(e, ranges, o) => Item::Dist(fix(e, fixed), ranges.clone(), *o),
        Item::If(c, a, b) => Item::If(
            fix(c, fixed),
            a.iter().map(|i| fix_item(i, fixed)).collect(),
            b.iter().map(|i| fix_item(i, fixed)).collect(),
        ),
        Item::Each(passes, body) => Item::Each(
            passes.clone(),
            body.iter().map(|i| fix_item(i, fixed)).collect(),
        ),
    }
}

/// `e` with the variables `fixed` replaced by their values.
fn fix(e: &Expr, fixed: &HashMap<VarId, BigInt>) -> Expr {
    match e {
        Expr::Var(v, ty) => match fixed.get(v) {
            Some(x) => Expr::konst_ty(x.clone(), *ty),
            None => e.clone(),
        },
        Expr::Const(..) | Expr::Skip | Expr::Elem(..) | Expr::Index => e.clone(),
        Expr::Un(UnOp::Cast, a, ty) => Expr::cast(fix(a, fixed), *ty),
        Expr::Un(op, a, _) => Expr::un(*op, fix(a, fixed)),
        Expr::Bin(op, a, b, _) => Expr::bin(*op, fix(a, fixed), fix(b, fixed)),
        Expr::Ite(c, a, b, _) => Expr::ite(fix(c, fixed), fix(a, fixed), fix(b, fixed)),
    }
}

/// What bounds one variable.
#[derive(Default)]
struct Bounds<'p> {
    hard: Vec<(Dom, OriginId)>,
    soft: Vec<(Dom, usize)>,
    dists: Vec<(&'p [DistRange], OriginId)>,
}

/// A variable solved alone: the domain it is drawn from (its soft
/// constraints applied), and the `dist` it is drawn by, if any.
pub struct AloneVar {
    pub id: VarId,
    dom: Dom,
    dist: Option<Vec<DistRange>>,
}

/// Why the variables alone have no values.
pub enum AloneError {
    /// The constraints that leave a variable no value.
    Unsat(Vec<OriginId>),
    /// A `Vec` length whose domain passes its limit: its index in
    /// `Problem::bounded`.
    Unbounded(usize),
}

impl AloneError {
    pub fn to_error(&self, p: &Problem) -> RandError {
        match self {
            AloneError::Unsat(core) => RandError::unsat(p, core),
            AloneError::Unbounded(i) => {
                let (_, limit, path) = &p.bounded[*i];
                super::solve::unbounded(p, path, limit)
            }
        }
    }
}

/// The variables of `used` (sorted) that are solved here, with what they
/// are drawn from: what does not change while the problem does not.
pub fn prepare_alone(
    p: &Problem,
    items: &[&Item],
    used: &[VarId],
) -> Result<Vec<AloneVar>, AloneError> {
    let mut out: HashSet<VarId> = HashSet::default();
    let mut bounds: HashMap<VarId, Bounds> = HashMap::default();
    for it in items {
        let mut vs = Vec::new();
        item_vars(it, &mut vs);
        vs.sort_unstable();
        vs.dedup();
        let [id] = vs[..] else {
            out.extend(vs);
            continue;
        };
        let f = full(p.vars[id].ty);
        let b = bounds.entry(id).or_default();
        match it {
            Item::Hard(e, o) => match cond_dom(e, id, &f) {
                Some(d) => b.hard.push((d, *o)),
                None => {
                    out.insert(id);
                }
            },
            Item::Soft(e, prio) => match cond_dom(e, id, &f) {
                Some(d) => b.soft.push((d, *prio)),
                None => {
                    out.insert(id);
                }
            },
            Item::Dist(e, ranges, o) if is_var(e, id) => b.dists.push((ranges, *o)),
            _ => {
                out.insert(id);
            }
        }
    }

    let mut vars = Vec::new();
    for &id in used.iter().filter(|v| !out.contains(v)) {
        let v = &p.vars[id];
        let b = bounds.remove(&id).unwrap_or_default();
        let mut dom = full(v.ty);
        if let Some(points) = &v.domain {
            dom = meet(
                &dom,
                &norm(points.iter().map(|x| (x.clone(), x.clone())).collect()),
            );
        }
        for (d, _) in &b.hard {
            dom = meet(&dom, d);
        }
        for (ranges, _) in &b.dists {
            let any = norm(
                ranges
                    .iter()
                    .filter(|r| !r.weight.is_zero())
                    .map(|r| (r.lo.clone(), r.hi.clone()))
                    .collect(),
            );
            dom = meet(&dom, &any);
        }
        if dom.is_empty() {
            let core: Vec<OriginId> = b
                .hard
                .iter()
                .map(|(_, o)| *o)
                .chain(b.dists.iter().map(|(_, o)| *o))
                .collect();
            return Err(AloneError::Unsat(core));
        }
        // A `Vec` length whose domain passes its limit.
        if let Some(i) = p.bounded.iter().position(|b| b.0 == id)
            && dom.last().is_some_and(|(_, hi)| hi > &p.bounded[i].1)
        {
            return Err(AloneError::Unbounded(i));
        }
        // Soft constraints, highest priority first, each kept if it fits.
        let mut soft = b.soft;
        soft.sort_by_key(|(_, prio)| std::cmp::Reverse(*prio));
        for (d, _) in &soft {
            let m = meet(&dom, d);
            if !m.is_empty() {
                dom = m;
            }
        }
        let dist = b.dists.first().map(|(ranges, _)| ranges.to_vec());
        vars.push(AloneVar { id, dom, dist });
    }
    Ok(vars)
}

/// Draws the variables alone, in their order.
pub fn draw_alone(vars: &[AloneVar], rng: &mut SplitMix64) -> HashMap<VarId, BigInt> {
    let mut values = HashMap::default();
    for v in vars {
        let value = match &v.dist {
            Some(ranges) => pick_dist(ranges, &v.dom, rng),
            None => pick(&v.dom, rng),
        };
        values.insert(v.id, value);
    }
    values
}

/// A value of `dom` by a `dist`'s weights: each value weighs its range's
/// weight over the range's size (summed where ranges overlap), the
/// distribution of the `dist` given the other constraints.
fn pick_dist(ranges: &[DistRange], dom: &Dom, rng: &mut SplitMix64) -> BigInt {
    let parts: Vec<(&DistRange, Dom, BigInt)> = ranges
        .iter()
        .filter(|r| !r.weight.is_zero())
        .map(|r| {
            let span = &r.hi - &r.lo + 1;
            (r, meet(dom, &vec![(r.lo.clone(), r.hi.clone())]), span)
        })
        .collect();
    // weight * |range ∩ dom| / |range|, over a common denominator.
    let denom: BigInt = parts.iter().map(|(_, _, s)| s.clone()).product();
    let weights: Vec<BigInt> = parts
        .iter()
        .map(|(r, ov, s)| &r.weight * size(ov) * (&denom / s))
        .collect();
    let total: BigInt = weights.iter().sum();
    debug_assert!(total > BigInt::zero(), "the domain meets the ranges");
    let mut k = rng.below_big(&total);
    for ((_, ov, _), w) in parts.iter().zip(&weights) {
        if &k < w {
            return pick(ov, rng);
        }
        k -= w;
    }
    unreachable!("the draw is below the total")
}

pub fn item_vars(it: &Item, out: &mut Vec<VarId>) {
    match it {
        Item::Hard(e, _) | Item::Soft(e, _) | Item::Dist(e, _, _) => e.vars(out),
        Item::If(c, a, b) => {
            c.vars(out);
            for i in a.iter().chain(b) {
                item_vars(i, out);
            }
        }
        Item::Each(passes, body) => {
            for pass in passes {
                out.extend(&pass.leaves);
            }
            for i in body {
                item_vars(i, out);
            }
        }
    }
}
