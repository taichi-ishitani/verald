//! Variables solved without the SAT solver: those whose constraints each
//! bound the variable alone by constants (`x < 4`, `x.inside([..])`,
//! `dist!(x, ..)`, `soft(x == 3)`). Such a variable's values form a set of
//! intervals; it is drawn from them directly, by its `dist` if it has one.
//! See `random-design.md`.

use std::collections::{HashMap, HashSet};

use num_bigint::BigInt;
use num_traits::Zero;

use super::RandError;
use super::ir::{BinOp, DistRange, Expr, Item, OriginId, UnOp, VarId, shift_amount};
use super::rng::SplitMix64;
use super::solve::Problem;
use super::value::Ty;

/// Sorted, disjoint, inclusive intervals.
type Dom = Vec<(BigInt, BigInt)>;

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
fn pick(d: &Dom, rng: &mut SplitMix64) -> BigInt {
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
fn cond_dom(e: &Expr, id: VarId, full: &Dom) -> Option<Dom> {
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
            // `x op c`, or `c op x` turned around; `x` may be shifted right
            // by a constant (`x >> n op c`).
            let (n, op, c) = match (&**a, &**b) {
                (x, Expr::Const(c, _)) => (shifted(x, id)?, *op, c),
                (Expr::Const(c, _), x) => (shifted(x, id)?, flip(*op), c),
                _ => return None,
            };
            // The values of `x >> n`, then those of `x` giving them: `x >> n`
            // is `x` divided by 2^n, rounded down.
            let ys = vec![(&full[0].0 >> n, &full[full.len() - 1].1 >> n)];
            let d = compare_dom(op, c, &ys)?;
            let xs = d
                .into_iter()
                .map(|(lo, hi)| (lo << n, ((hi + 1) << n) - 1))
                .collect();
            Some(meet(&norm(xs), full))
        }
        _ => None,
    }
}

/// The shift `n` when `e` is variable `id` (0) or `x >> n` of it with a
/// constant `n`, either maybe cast to a type keeping every value.
fn shifted(e: &Expr, id: VarId) -> Option<usize> {
    match e {
        _ if is_var(e, id) => Some(0),
        Expr::Un(UnOp::Cast, a, ty) => {
            let t = a.ty();
            if ty.min() <= t.min() && t.max() <= ty.max() {
                shifted(a, id)
            } else {
                None
            }
        }
        Expr::Bin(BinOp::Shr, x, n, _) if is_var(x, id) => {
            let Expr::Const(c, t) = &**n else {
                return None;
            };
            Some(shift_amount(c, *t).min(u64::from(x.ty().width)) as usize)
        }
        _ => None,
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

/// What bounds one variable.
#[derive(Default)]
struct Bounds<'p> {
    hard: Vec<(Dom, OriginId)>,
    soft: Vec<(Dom, usize)>,
    dists: Vec<(&'p [DistRange], OriginId)>,
}

/// The variables of `used` that are solved here, and their values; the
/// error names the constraints that leave one no value.
pub fn solve_alone(
    p: &Problem,
    used: &HashSet<VarId>,
    rng: &mut SplitMix64,
) -> Result<HashMap<VarId, BigInt>, RandError> {
    let mut out: HashSet<VarId> = p.before.iter().flatten().copied().collect();
    out.extend(p.bounded.iter().map(|b| b.0));
    let mut bounds: HashMap<VarId, Bounds> = HashMap::new();
    for it in &p.items {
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

    let mut ids: Vec<VarId> = used.iter().copied().filter(|v| !out.contains(v)).collect();
    ids.sort_unstable();
    let mut values = HashMap::new();
    for id in ids {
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
            return Err(RandError::unsat(p, &core));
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
        let value = match b.dists.first() {
            Some((ranges, _)) => pick_dist(ranges, &dom, rng),
            None => pick(&dom, rng),
        };
        values.insert(id, value);
    }
    Ok(values)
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
    }
}
