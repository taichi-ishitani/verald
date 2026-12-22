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
pub(crate) type Ivs = Vec<(BigInt, BigInt)>;

/// A set of values: the values of intervals that a lattice (if any)
/// allows. The intervals' ends are always values of the lattice
/// (`tighten`), so that their first and last values, and whether there is
/// any, read as for intervals alone. See "Lattices" in `random-design.md`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Dom {
    ivs: Ivs,
    lat: Option<Lattice>,
}

impl std::ops::Deref for Dom {
    type Target = Ivs;

    fn deref(&self) -> &Ivs {
        &self.ivs
    }
}

/// Values spaced regularly: each the value of an index `j`, increasing
/// with it, so that the values in a range are those of a range of
/// indices.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Lattice {
    /// `x % m == r` (Euclid's): `r + m * j`, `0 <= r < m`.
    Stride { m: BigInt, r: BigInt },
    /// `x & mask == value` of a value not negative: `value` with the bits
    /// of `j` laid in the bits not in `mask`, from the lowest.
    Bits { mask: BigInt, value: BigInt },
}

impl Lattice {
    /// The greatest index whose value is at most `x` (`-1` below a
    /// lattice of values not negative).
    fn index(&self, x: &BigInt) -> BigInt {
        match self {
            Lattice::Stride { m, r } => floor_div(x - r, m),
            Lattice::Bits { mask, value } => bits_count_le(mask, value, x) - 1,
        }
    }

    /// The value of index `j`.
    fn val(&self, j: &BigInt) -> BigInt {
        match self {
            Lattice::Stride { m, r } => r + m * j,
            Lattice::Bits { mask, value } => {
                let mut out = value.clone();
                let (mut k, mut pos) = (0u64, 0u64);
                while j.bits() > k {
                    if !mask.bit(pos) {
                        if j.bit(k) {
                            out.set_bit(pos, true);
                        }
                        k += 1;
                    }
                    pos += 1;
                }
                out
            }
        }
    }

    /// The lattice of the values both allow: `None` where it is not a
    /// lattice held here, `Some(None)` where there is none.
    fn merge(&self, other: &Lattice) -> Option<Option<Lattice>> {
        match (self, other) {
            _ if self == other => Some(Some(self.clone())),
            (
                Lattice::Bits {
                    mask: m1,
                    value: v1,
                },
                Lattice::Bits {
                    mask: m2,
                    value: v2,
                },
            ) => {
                let both = m1 & m2;
                if (v1 & &both) != (v2 & &both) {
                    return Some(None);
                }
                Some(Some(Lattice::Bits {
                    mask: m1 | m2,
                    value: v1 | v2,
                }))
            }
            _ => None,
        }
    }
}

/// The values `y` in `0..=x` with `y & mask == value`, by the bits from
/// the highest: where `y` takes a bit below `x`'s, every choice of the
/// free bits below follows.
fn bits_count_le(mask: &BigInt, value: &BigInt, x: &BigInt) -> BigInt {
    if x.is_negative() {
        return BigInt::zero();
    }
    let width = x.bits().max(mask.bits());
    // The free bits (not in `mask`) below each position.
    let mut free_below = vec![0u64; width as usize + 1];
    for i in 0..width {
        free_below[i as usize + 1] = free_below[i as usize] + u64::from(!mask.bit(i));
    }
    let mut count = BigInt::zero();
    for i in (0..width).rev() {
        let xb = x.bit(i);
        if mask.bit(i) {
            let vb = value.bit(i);
            if vb != xb {
                if xb {
                    count += BigInt::from(1) << free_below[i as usize];
                }
                return count;
            }
        } else if xb {
            count += BigInt::from(1) << free_below[i as usize];
        }
    }
    count + 1
}

/// The intervals with their ends moved in to the lattice's values, those
/// holding none dropped.
fn tighten(ivs: Ivs, lat: &Option<Lattice>) -> Ivs {
    let Some(l) = lat else {
        return ivs;
    };
    ivs.into_iter()
        .filter_map(|(lo, hi)| {
            let a = l.index(&(lo - 1)) + 1;
            let b = l.index(&hi);
            (a <= b).then(|| (l.val(&a), l.val(&b)))
        })
        .collect()
}

/// The set of intervals alone.
pub(crate) fn norm(mut d: Ivs) -> Dom {
    d.retain(|(lo, hi)| lo <= hi);
    d.sort();
    let mut out: Ivs = Vec::with_capacity(d.len());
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
    Dom {
        ivs: out,
        lat: None,
    }
}

/// The values of `lo..=hi`.
fn range(lo: BigInt, hi: BigInt) -> Dom {
    let ivs = if lo <= hi { vec![(lo, hi)] } else { Vec::new() };
    Dom { ivs, lat: None }
}

/// The values of `full` a lattice allows.
fn with_lattice(full: &Dom, l: Lattice) -> Option<Dom> {
    meet_exact(
        full,
        &Dom {
            ivs: tighten(full.ivs.clone(), &Some(l.clone())),
            lat: Some(l),
        },
    )
}

/// The values of both, or `None` where their lattices make a set not held
/// here (two strides, a stride and bits).
fn meet_exact(a: &Dom, b: &Dom) -> Option<Dom> {
    let lat = match (&a.lat, &b.lat) {
        (None, l) | (l, None) => l.clone(),
        (Some(x), Some(y)) => match x.merge(y)? {
            Some(l) => Some(l),
            None => return Some(Dom::default()),
        },
    };
    // Both sorted and disjoint: their overlaps are, in order.
    let mut ivs = Vec::new();
    let (mut i, mut j) = (0, 0);
    while i < a.ivs.len() && j < b.ivs.len() {
        let ((al, ah), (bl, bh)) = (&a.ivs[i], &b.ivs[j]);
        let lo = al.max(bl);
        let hi = ah.min(bh);
        if lo <= hi {
            ivs.push((lo.clone(), hi.clone()));
        }
        if ah < bh {
            i += 1;
        } else {
            j += 1;
        }
    }
    Some(Dom {
        ivs: tighten(ivs, &lat),
        lat,
    })
}

/// The values of both, or more: where their lattices make a set not held
/// here, `a`'s is kept (and the values `b`'s does not allow stay).
fn meet(a: &Dom, b: &Dom) -> Dom {
    meet_exact(a, b).unwrap_or_else(|| {
        let b = Dom {
            ivs: b.ivs.clone(),
            lat: None,
        };
        meet_exact(a, &b).expect("one lattice")
    })
}

/// The values of either, where they are of one lattice.
fn join(a: Dom, b: Dom) -> Option<Dom> {
    if a.lat != b.lat {
        return None;
    }
    let lat = a.lat.clone();
    let ivs = norm(a.ivs.into_iter().chain(b.ivs).collect()).ivs;
    Some(Dom { ivs, lat })
}

/// The values of `full` not in `d`, where neither has a lattice.
fn complement(d: &Dom, full: &Dom) -> Option<Dom> {
    if d.lat.is_some() || full.lat.is_some() {
        return None;
    }
    let (min, max) = (&full[0].0, &full[full.len() - 1].1);
    let mut out = Vec::new();
    let mut next = min.clone();
    for (lo, hi) in d.iter() {
        if lo > &next {
            out.push((next.clone(), lo - 1));
        }
        next = hi + 1;
    }
    if &next <= max {
        out.push((next, max.clone()));
    }
    Some(meet(&norm(out), full))
}

/// The number of values in `lo..=hi` (ends of `d`'s) that `d` allows.
fn count(d: &Dom, lo: &BigInt, hi: &BigInt) -> BigInt {
    match &d.lat {
        None => hi - lo + 1,
        Some(l) => l.index(hi) - l.index(&(lo - 1)),
    }
}

fn size(d: &Dom) -> BigInt {
    d.iter().map(|(lo, hi)| count(d, lo, hi)).sum()
}

/// A value of `d` (not empty), uniformly.
pub(crate) fn pick(d: &Dom, rng: &mut SplitMix64) -> BigInt {
    let Some(l) = &d.lat else {
        let mut k = rng.below_big(&size(d));
        for (lo, hi) in &d.ivs {
            let n = hi - lo + 1;
            if k < n {
                return lo + k;
            }
            k -= n;
        }
        unreachable!("the draw is below the size")
    };
    let mut k = rng.below_big(&size(d));
    for (lo, hi) in &d.ivs {
        let n = count(d, lo, hi);
        if k < n {
            return l.val(&(l.index(&(lo - 1)) + 1 + k));
        }
        k -= n;
    }
    unreachable!("the draw is below the size")
}

/// Whether `d` holds `x`.
pub(crate) fn contains(d: &Dom, x: &BigInt) -> bool {
    d.iter().any(|(lo, hi)| lo <= x && x <= hi)
        && d.lat.as_ref().is_none_or(|l| &l.val(&l.index(x)) == x)
}

fn full(ty: Ty) -> Dom {
    range(ty.min(), ty.max())
}

/// Whether `e` is variable `id` itself, or a cast of it keeping every value.
/// The variables `ordered_dom` may narrow by the hard condition `e`, the
/// variables of `fixed` read as constants: the one left where one is, or
/// a variable alone on a side of a comparison whose other side does not
/// read it (`x < e`).
pub(crate) fn narrowed_by(e: &Expr, fixed: &HashSet<VarId>, out: &mut Vec<VarId>) {
    let mut vs = Vec::new();
    e.vars(&mut vs);
    vs.retain(|v| !fixed.contains(v));
    vs.sort_unstable();
    vs.dedup();
    if let [v] = vs[..] {
        out.push(v);
        return;
    }
    if let Expr::Bin(op, a, b, _) = e
        && op.is_compare()
    {
        for (x, rest) in [(a, b), (b, a)] {
            if let Some(&v) = vs.iter().find(|v| is_var(x, **v))
                && !reads_var(rest, v)
            {
                out.push(v);
            }
        }
    }
}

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
            Dom::default()
        } else {
            full.clone()
        }),
        _ if is_var(e, id) => complement(&range(BigInt::zero(), BigInt::zero()), full),
        Expr::Un(UnOp::LNot, a, _) => complement(&cond_dom(a, id, full)?, full),
        Expr::Bin(BinOp::LAnd, a, b, _) => {
            meet_exact(&cond_dom(a, id, full)?, &cond_dom(b, id, full)?)
        }
        Expr::Bin(BinOp::LOr, a, b, _) => join(cond_dom(a, id, full)?, cond_dom(b, id, full)?),
        Expr::Bin(op, a, b, _) if op.is_compare() => {
            if *op == BinOp::Eq
                && let Some((l, ivs)) = lattice(a, b, id, full)
            {
                return match l {
                    Some(l) => with_lattice(&meet(full, &norm(ivs)), l),
                    None => Some(Dom::default()),
                };
            }
            // A linear comparison, terms gathered: `k * x + m op 0`.
            let lin = linear(a).sub(linear(b));
            if lin.terms.is_empty() && lin.vars.keys().all(|v| *v == id) {
                let (k, m) = (lin.coef(id), lin.konst);
                let (min, max) = (&full[0].0, &full[full.len() - 1].1);
                let (y0, y1) = (&k * min + &m, &k * max + &m);
                let ys = if y0 <= y1 { (y0, y1) } else { (y1, y0) };
                let d = compare_dom(*op, &BigInt::zero(), &range(ys.0, ys.1))?;
                if k.is_zero() {
                    return Some(if d.is_empty() {
                        Dom::default()
                    } else {
                        full.clone()
                    });
                }
                let xs = d
                    .ivs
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
            let d = compare_dom(op, c, &range(gs.0, gs.1))?;
            preimage(g, id, d, full)
        }
        _ => None,
    }
}

/// The lattice that `a == b` gives variable `id` (with the intervals its
/// values are in), where one side is `id % m` (`m` a positive constant)
/// or `id & M`, `id | M` (`id` unsigned, `M` a constant) and the other a
/// constant or `id` itself: `Some(None)` where no value holds it.
#[allow(clippy::type_complexity)]
fn lattice(a: &Expr, b: &Expr, id: VarId, full: &Dom) -> Option<(Option<Lattice>, Ivs)> {
    let (min, max) = (&full[0].0, &full[full.len() - 1].1);
    let any = || vec![(min.clone(), max.clone())];
    let one_side = |x: &Expr, other: &Expr| -> Option<(Option<Lattice>, Ivs)> {
        let Expr::Bin(op @ (BinOp::Rem | BinOp::And | BinOp::Or), v, k, _) = x else {
            return None;
        };
        // The variable's side and the constant, whichever their order.
        let (v, k) = match (v.as_const(), k.as_const()) {
            (None, Some(c)) => (&**v, c.clone()),
            (Some(c), None) if *op != BinOp::Rem => (&**k, c.clone()),
            _ => return None,
        };
        if !is_var(v, id) {
            return None;
        }
        match op {
            BinOp::Rem => {
                if !k.is_positive() {
                    return None;
                }
                let r = other.as_const()?;
                // Rust's remainder takes the dividend's sign.
                let ivs = if r.is_positive() {
                    vec![(BigInt::zero(), max.clone())]
                } else if r.is_negative() {
                    vec![(min.clone(), BigInt::zero())]
                } else {
                    any()
                };
                if r.abs() >= k {
                    return Some((None, ivs));
                }
                let r = ((r % &k) + &k) % &k;
                Some((Some(Lattice::Stride { m: k, r }), ivs))
            }
            BinOp::And | BinOp::Or => {
                let width = unsigned_width(v)?;
                if k.is_negative() {
                    return None;
                }
                let all = (BigInt::from(1) << width) - 1;
                let k = &k & &all;
                // `id & M == id` and `id | M == id`, or with a constant.
                let c = if is_var(other, id) {
                    None
                } else {
                    Some(other.as_const()?.clone())
                };
                let l = match (op, c) {
                    (BinOp::And, None) => Lattice::Bits {
                        mask: &all ^ &k,
                        value: BigInt::zero(),
                    },
                    (_, None) => Lattice::Bits {
                        mask: k.clone(),
                        value: k,
                    },
                    (BinOp::And, Some(c)) => {
                        if c.is_negative() || (&c & !&k) != BigInt::zero() {
                            return Some((None, any()));
                        }
                        Lattice::Bits { mask: k, value: c }
                    }
                    (_, Some(c)) => {
                        if c.is_negative() || (&k & !&c) != BigInt::zero() || c > all {
                            return Some((None, any()));
                        }
                        let mask = &all ^ &k;
                        Lattice::Bits {
                            value: &c & &mask,
                            mask,
                        }
                    }
                };
                Some((Some(l), any()))
            }
            _ => None,
        }
    };
    one_side(a, b).or_else(|| one_side(b, a))
}

/// The width of variable expression `e` (a variable, or a cast of one
/// keeping every value) where its values are unsigned.
fn unsigned_width(e: &Expr) -> Option<u32> {
    match e {
        Expr::Var(_, t) if !t.signed => Some(t.width),
        Expr::Un(UnOp::Cast, a, ty) if !ty.signed => unsigned_width(a),
        _ => None,
    }
}

/// The least and greatest values of variable `id`, of those in `cur`, for
/// which condition `e` holds, when `e` is on it alone in a form held here
/// and leaves it a value.
pub fn hull(e: &Expr, id: VarId, cur: &(BigInt, BigInt)) -> Option<(BigInt, BigInt)> {
    let d = cond_dom(e, id, &range(cur.0.clone(), cur.1.clone()))?;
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
        norm(d.ivs.into_iter().map(|(lo, hi)| f(lo, hi)).collect())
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
        BinOp::Ne => return complement(&range(c.clone(), c.clone()), full),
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
    // An `if`: the values each branch leaves, joined.
    for it in items {
        if !matches!(it, Item::If(..)) {
            continue;
        }
        let mut vs = Vec::new();
        item_vars(it, &mut vs);
        vs.sort_unstable();
        vs.dedup();
        for id in vs {
            let Some(cur) = out.get_mut(&id) else {
                continue;
            };
            if let Some(d) = implied(it, id, &full(p.vars[id].ty)) {
                *cur = meet(cur, &d);
            }
        }
    }
    out
}

/// The values of variable `id` (of the values `full`) where item `it`
/// holds, as far as its items on `id` alone tell; `None` where they tell
/// nothing. An `if` gives those of either branch, each narrowed by its
/// condition where that is on `id` alone, and nothing where a branch
/// tells nothing.
fn implied(it: &Item, id: VarId, full: &Dom) -> Option<Dom> {
    let alone = |e: &Expr| {
        let mut vs = Vec::new();
        e.vars(&mut vs);
        !vs.is_empty() && vs.iter().all(|v| *v == id)
    };
    match it {
        Item::Hard(e, _) if alone(e) => cond_dom(e, id, full),
        Item::If(c, a, b) => {
            let (yes, no) = if alone(c) {
                let yes = cond_dom(c, id, full);
                let no = yes.as_ref().and_then(|d| complement(d, full));
                (yes, no)
            } else {
                (None, None)
            };
            let branch = |items: &[Item], cond: Option<Dom>| {
                items
                    .iter()
                    .fold(cond, |d, it| match (d, implied(it, id, full)) {
                        (Some(d), Some(x)) => Some(meet(&d, &x)),
                        (d, x) => d.or(x),
                    })
            };
            let (a, b) = (branch(a, yes)?, branch(b, no)?);
            if a.is_empty() {
                return Some(b);
            }
            if b.is_empty() {
                return Some(a);
            }
            let hull = range(
                a[0].0.clone().min(b[0].0.clone()),
                a[a.len() - 1].1.clone().max(b[b.len() - 1].1.clone()),
            );
            Some(join(a, b).unwrap_or(hull))
        }
        _ => None,
    }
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
                let next = meet(d, &range(narrowed.0, narrowed.1));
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

/// The domain of variable `id` to draw its choice in a `solve_order`
/// from, with the values of the stages before `fixed`: its own domain
/// (`own`, as `own_doms` gives it), narrowed by each top-level hard item
/// read with the values fixed as constants, where it is then on `id` alone (as `cond_dom` reads
/// it), or compares `id` with an expression not reading it (`id == e`,
/// `id < e`, ...), whose range bounds `id`, the other variables in the
/// hulls of their own domains (`others`).
pub fn ordered_dom<'a>(
    p: &Problem,
    items: impl IntoIterator<Item = &'a Item>,
    id: VarId,
    own: &Dom,
    others: &HashMap<VarId, Dom>,
    fixed: &HashMap<VarId, BigInt>,
) -> Dom {
    let ty = p.vars[id].ty;
    let whole = full(ty);
    let mut dom = own.clone();
    ordered_dom_items(items, id, ty, &whole, others, fixed, &mut dom);
    dom
}

/// Narrows `dom` by the hard items of `items` on `id`, given the values
/// `fixed`: an `if` whose condition they decide narrows it by the branch
/// taken (a value chosen first, as a command, picks the branch).
fn ordered_dom_items<'a>(
    items: impl IntoIterator<Item = &'a Item>,
    id: VarId,
    ty: Ty,
    whole: &Dom,
    others: &HashMap<VarId, Dom>,
    fixed: &HashMap<VarId, BigInt>,
    dom: &mut Dom,
) {
    for it in items {
        match it {
            Item::Hard(e, _) => {
                if !reads_var(e, id) {
                    continue;
                }
                let e = fix(e, fixed);
                let mut vs = Vec::new();
                e.vars(&mut vs);
                let d = if vs.iter().all(|v| *v == id) {
                    cond_dom(&e, id, whole)
                } else {
                    compare_range(&e, id, others, ty, whole)
                };
                if let Some(d) = d {
                    *dom = meet(dom, &d);
                }
            }
            Item::If(c, a, b) => {
                if !a.iter().chain(b).any(|i| hard_reads(i, id)) {
                    continue;
                }
                // Folded to a constant only where it has a value (one
                // without takes `else`, left undecided here).
                if let Some(v) = fix(c, fixed).as_const() {
                    let branch = if v.is_zero() { b } else { a };
                    ordered_dom_items(branch, id, ty, whole, others, fixed, dom);
                }
            }
            _ => {}
        }
    }
}

/// The variables the hard items of `it` read (in an `if`'s branches too,
/// not its condition), into `out`: those `ordered_dom` may narrow by it.
pub(crate) fn hard_vars(it: &Item, out: &mut Vec<VarId>) {
    match it {
        Item::Hard(e, _) => e.vars(out),
        Item::If(_, a, b) => {
            for i in a.iter().chain(b) {
                hard_vars(i, out);
            }
        }
        _ => {}
    }
}

/// Whether a hard item of `it` (in an `if`'s branches too) reads `id`.
fn hard_reads(it: &Item, id: VarId) -> bool {
    match it {
        Item::Hard(e, _) => reads_var(e, id),
        Item::If(_, a, b) => a.iter().chain(b).any(|i| hard_reads(i, id)),
        _ => false,
    }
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
    'vars: for &id in used.iter().filter(|v| !out.contains(v)) {
        let v = &p.vars[id];
        let b = bounds.remove(&id).unwrap_or_default();
        let mut dom = full(v.ty);
        if let Some(points) = &v.domain {
            dom = meet(
                &dom,
                &norm(points.iter().map(|x| (x.clone(), x.clone())).collect()),
            );
        }
        // A set of values not held here (two lattices) leaves the
        // variable to the stages tied to others, which check its items.
        for (d, _) in &b.hard {
            match meet_exact(&dom, d) {
                Some(m) => dom = m,
                None => continue 'vars,
            }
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
            let Some(m) = meet_exact(&dom, d) else {
                continue 'vars;
            };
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
            (r, meet(dom, &range(r.lo.clone(), r.hi.clone())), span)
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
