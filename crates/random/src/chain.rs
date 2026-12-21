//! Chains: variables the hard items order in a line, each at least a
//! constant gap above the one before (`a < b`, `b + 4 <= c`, `d >= c - 3`:
//! gaps of 1, 4 and -3), drawn together for the draw all at once. Orders
//! that are not a line (`a < b`, `c < b`, `c < d`) are split into as few
//! chains as possible, the orders left out checked after the draw.
//!
//! The tuples a chain allows with its first variable at least the lowest
//! value of their domains and its last at most the highest are one to one
//! with the sets of `n` values of a range (`v[i] = lo + k[i] - i + the
//! gaps before i`, `k` increasing): a set drawn uniformly and sorted gives
//! such a tuple uniformly. The draw all at once checks the domains and the
//! items after, so that a draw kept is uniform over the solutions.

use crate::hash::{HashMap, HashSet};

use num_bigint::BigInt;
use num_traits::{One, Zero};

use super::domain::{self, Dom};
use super::ir::{BinOp, Expr, Item, VarId};
use super::linear::linear;
use super::rng::SplitMix64;

/// Variables in a line: `vars[i + 1]` at least `gaps[i]` above `vars[i]`.
#[derive(Clone, Debug)]
pub struct Chain {
    pub vars: Vec<VarId>,
    gaps: Vec<BigInt>,
}

/// The order an item gives: `(a, b, g)` for `b - a >= g`, of two
/// variables of one type, by the linear forms of its sides (`a + 4 <= b`,
/// `b - a > 3`).
fn order(it: &Item) -> Option<(VarId, VarId, BigInt)> {
    let Item::Hard(Expr::Bin(op, l, r, _), _) = it else {
        return None;
    };
    // `x - y + k` against zero.
    let d = linear(l).sub(linear(r));
    if !d.terms.is_empty() || d.vars.len() != 2 {
        return None;
    }
    let mut vs = d.vars.iter();
    let (a, (ca, ta)) = vs.next().expect("two variables");
    let (b, (cb, tb)) = vs.next().expect("two variables");
    if ta != tb || ca != &-cb || !(ca == &BigInt::one() || cb == &BigInt::one()) {
        return None;
    }
    let (x, y) = if ca == &BigInt::one() {
        (*a, *b)
    } else {
        (*b, *a)
    };
    let k = &d.konst;
    match op {
        // `x - y + k < 0`: `y - x >= k + 1`.
        BinOp::Lt => Some((x, y, k + 1)),
        BinOp::Le => Some((x, y, k.clone())),
        // `x - y + k > 0`: `x - y >= 1 - k`.
        BinOp::Gt => Some((y, x, 1 - k)),
        BinOp::Ge => Some((y, x, -k)),
        _ => None,
    }
}

/// The chains of two variables or more that the items `items` make of
/// the variables `ids`. Where the orders are not a line (a variable with
/// two before it or after it), they are split into as few chains as
/// possible: the orders kept are a maximum matching of each variable to
/// one after it, and those left out are checked after the draw. A cycle
/// the matching keeps is not chained.
pub fn chains(items: &[&Item], ids: &[VarId]) -> Vec<Chain> {
    let ids: HashSet<VarId> = ids.iter().copied().collect();
    // Each ordered pair once, by its greatest gap (the others are checked
    // after the draw).
    let mut edges: HashMap<(VarId, VarId), BigInt> = HashMap::default();
    for it in items {
        if let Some((a, b, g)) = order(it)
            && ids.contains(&a)
            && ids.contains(&b)
        {
            let e = edges.entry((a, b)).or_insert_with(|| g.clone());
            if *e < g {
                *e = g;
            }
        }
    }
    let mut after: HashMap<VarId, Vec<VarId>> = HashMap::default();
    for (a, b) in edges.keys() {
        after.entry(*a).or_default().push(*b);
    }
    let mut froms: Vec<VarId> = after.keys().copied().collect();
    froms.sort_unstable();
    for bs in after.values_mut() {
        bs.sort_unstable();
    }

    // Kuhn's augmenting paths: `before[b]` the variable matched before `b`.
    let mut before: HashMap<VarId, VarId> = HashMap::default();
    for &a in &froms {
        let mut seen: HashSet<VarId> = HashSet::default();
        augment(a, &after, &mut before, &mut seen);
    }
    let next: HashMap<VarId, VarId> = before.iter().map(|(b, a)| (*a, *b)).collect();

    let mut starts: Vec<VarId> = next
        .keys()
        .copied()
        .filter(|v| !before.contains_key(v))
        .collect();
    starts.sort_unstable();
    let mut out = Vec::new();
    for s in starts {
        let mut chain = Chain {
            vars: vec![s],
            gaps: Vec::new(),
        };
        let mut v = s;
        while let Some(&w) = next.get(&v) {
            chain.vars.push(w);
            chain.gaps.push(edges[&(v, w)].clone());
            v = w;
        }
        out.push(chain);
    }
    out
}

/// Matches `a` to a variable after it, moving the matches of those met on
/// the way where that frees one; whether it was matched.
fn augment(
    a: VarId,
    after: &HashMap<VarId, Vec<VarId>>,
    before: &mut HashMap<VarId, VarId>,
    seen: &mut HashSet<VarId>,
) -> bool {
    for &b in after.get(&a).into_iter().flatten() {
        if !seen.insert(b) {
            continue;
        }
        let free = match before.get(&b) {
            None => true,
            Some(&c) => augment(c, after, before, seen),
        };
        if free {
            before.insert(b, a);
            return true;
        }
    }
    false
}

impl Chain {
    /// Draws the chain's variables into `values`, uniformly over the
    /// tuples it allows with the first at least the lowest value of their
    /// domains in `dom` and the last at most the highest; whether there was
    /// one, and every value is in its domain.
    pub fn draw<'a>(
        &self,
        dom: &dyn Fn(&VarId) -> &'a Dom,
        values: &mut [BigInt],
        rng: &mut SplitMix64,
    ) -> bool {
        let mut lo: Option<BigInt> = None;
        let mut hi: Option<BigInt> = None;
        for v in &self.vars {
            let d = dom(v);
            let (Some(f), Some(l)) = (d.first(), d.last()) else {
                return false;
            };
            lo = Some(lo.map_or(f.0.clone(), |x| x.min(f.0.clone())));
            hi = Some(hi.map_or(l.1.clone(), |x| x.max(l.1.clone())));
        }
        let (lo, hi) = (lo.expect("a variable"), hi.expect("a variable"));
        let n = self.vars.len();
        let gaps: BigInt = self.gaps.iter().sum();
        // The values of `k`: `0..m`.
        let m = &hi - &lo - gaps + BigInt::from(n);
        if m < BigInt::from(n) {
            return false;
        }
        // `n` of them, by Floyd's algorithm, sorted.
        let mut set: HashSet<BigInt> = HashSet::default();
        let mut j = &m - BigInt::from(n);
        while j < m {
            let t = rng.below_big(&(&j + BigInt::one()));
            if set.contains(&t) {
                set.insert(j.clone());
            } else {
                set.insert(t);
            }
            j += 1;
        }
        let mut ks: Vec<BigInt> = set.into_iter().collect();
        ks.sort_unstable();
        let mut before = BigInt::zero();
        for (i, (v, k)) in self.vars.iter().zip(ks).enumerate() {
            if i > 0 {
                before += &self.gaps[i - 1];
            }
            values[*v] = &lo + k - BigInt::from(i) + &before;
        }
        self.vars
            .iter()
            .all(|v| domain::contains(dom(v), &values[*v]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::value::Ty;

    const T: Ty = Ty::unsigned(8);

    fn lt(a: VarId, b: VarId) -> Item {
        Item::Hard(Expr::bin(BinOp::Lt, Expr::Var(a, T), Expr::Var(b, T)), 0)
    }

    fn le_plus(a: VarId, k: u32, b: VarId) -> Item {
        let rhs = Expr::bin(BinOp::Add, Expr::Var(b, T), Expr::konst(BigInt::from(k)));
        Item::Hard(Expr::bin(BinOp::Le, Expr::Var(a, T), rhs), 0)
    }

    fn of(items: &[Item], n: usize) -> Vec<Vec<VarId>> {
        let refs: Vec<&Item> = items.iter().collect();
        let ids: Vec<VarId> = (0..n).collect();
        chains(&refs, &ids).into_iter().map(|c| c.vars).collect()
    }

    #[test]
    fn a_line_is_one_chain() {
        assert_eq!(
            of(&[lt(0, 1), lt(1, 2), lt(2, 3)], 4),
            vec![vec![0, 1, 2, 3]]
        );
    }

    #[test]
    fn a_partial_order_is_split_into_fewest_chains() {
        // a < b, c < b, c < d: two chains hold the four variables.
        let cs = of(&[lt(0, 1), lt(2, 1), lt(2, 3)], 4);
        assert_eq!(cs, vec![vec![0, 1], vec![2, 3]]);
        // One above three: one chain of two, the others left alone.
        let cs = of(&[lt(0, 3), lt(1, 3), lt(2, 3)], 4);
        assert_eq!(cs.len(), 1);
        assert_eq!(cs[0].len(), 2);
    }

    #[test]
    fn a_cycle_is_not_chained() {
        // x <= y + 2, y <= x + 2: each before the other.
        assert!(of(&[le_plus(0, 2, 1), le_plus(1, 2, 0)], 2).is_empty());
    }
}
