//! Differential tests: the bit-blasted circuit against the evaluator.

use num_bigint::BigInt;

use super::domain::{cond_dom, contains, norm, ordered_dom, own_doms, propagate};
use super::interval::range;
use super::ir::{BinOp, Expr, Item, Origin, UnOp, eval};
use super::optimize::{compute_defs, optimize};
use super::rng::SplitMix64;
use super::sat::SatSolver;
use super::sat::batsat_impl::Batsat;
use super::solve::{Problem, VarInfo, check, solve_unoptimized};
use super::value::Ty;

const OPS: [BinOp; 18] = [
    BinOp::Add,
    BinOp::Sub,
    BinOp::Mul,
    BinOp::Div,
    BinOp::Rem,
    BinOp::And,
    BinOp::Or,
    BinOp::Xor,
    BinOp::Shl,
    BinOp::Shr,
    BinOp::Eq,
    BinOp::Ne,
    BinOp::Lt,
    BinOp::Le,
    BinOp::Gt,
    BinOp::Ge,
    BinOp::LAnd,
    BinOp::LOr,
];

fn random_ty(r: &mut SplitMix64) -> Ty {
    let w = 1 + r.below(9) as u32;
    if r.below(2) == 0 {
        Ty::unsigned(w)
    } else {
        Ty::signed(w.max(2))
    }
}

fn random_expr(r: &mut SplitMix64, vars: &[Ty], depth: u32) -> Expr {
    if depth == 0 || r.below(4) == 0 {
        return if r.below(3) == 0 {
            let ty = random_ty(r);
            let v = ty.wrap(&BigInt::from(r.next_u64() as i64));
            Expr::Const(v, ty)
        } else {
            let id = r.below(vars.len() as u64) as usize;
            Expr::Var(id, vars[id])
        };
    }
    match r.below(8) {
        0 => {
            let op = [UnOp::Neg, UnOp::LNot, UnOp::BitNot][r.below(3) as usize];
            Expr::un(op, random_expr(r, vars, depth - 1))
        }
        1 => Expr::cast(random_expr(r, vars, depth - 1), random_ty(r)),
        2 => {
            let c = random_expr(r, vars, depth - 1);
            let a = random_expr(r, vars, depth - 1);
            let b = random_expr(r, vars, depth - 1);
            Expr::ite(c, a, b)
        }
        _ => {
            let op = OPS[r.below(OPS.len() as u64) as usize];
            let a = random_expr(r, vars, depth - 1);
            let b = random_expr(r, vars, depth - 1);
            Expr::bin(op, a, b)
        }
    }
}

fn problem(vars: &[Ty], items: Vec<Item>) -> Problem {
    Problem {
        owner: "diff".to_string(),
        vars: vars
            .iter()
            .map(|t| VarInfo {
                path: Default::default(),
                ty: *t,
                domain: None,
            })
            .collect(),
        origins: vec![Origin {
            block: "diff".into(),
            loc: None,
            text: "".into(),
        }],
        items,
        ..Problem::default()
    }
}

#[test]
fn circuit_matches_evaluator() {
    // Every variable is fixed by an item: declared whole, for free bits.
    circuit_matches_evaluator_with(false);
}

#[test]
fn circuit_matches_evaluator_on_constants() {
    // The variables narrowed to their fixed values: every operation works
    // on constants, of the fewest bits that hold them.
    circuit_matches_evaluator_with(true);
}

fn circuit_matches_evaluator_with(narrow: bool) {
    super::solve::NARROW.with(|n| n.set(narrow));
    super::solve::SAT_ONLY.with(|n| n.set(true));
    let mut r = SplitMix64::new(0x5eed);
    let mut checked = 0;
    for _ in 0..600 {
        let vars: Vec<Ty> = (0..3).map(|_| random_ty(&mut r)).collect();
        let e = random_expr(&mut r, &vars, 3);
        let values: Vec<BigInt> = vars
            .iter()
            .map(|t| t.wrap(&BigInt::from(r.next_u64() as i64)))
            .collect();
        let Some(expected) = eval(&e, &|id| values[id].clone()) else {
            continue;
        };
        assert_eq!(e.ty().wrap(&expected), expected, "value in range: {e:?}");
        let fix: Vec<Item> = values
            .iter()
            .enumerate()
            .map(|(i, v)| {
                Item::Hard(
                    Expr::bin(
                        BinOp::Eq,
                        Expr::Var(i, vars[i]),
                        Expr::Const(v.clone(), vars[i]),
                    ),
                    0,
                )
            })
            .collect();
        let k = Expr::Const(expected.clone(), e.ty());

        let mut items = fix.clone();
        items.push(Item::Hard(Expr::bin(BinOp::Eq, e.clone(), k.clone()), 0));
        let p = problem(&vars, items);
        let mut sat = || Box::new(Batsat::new(1)) as Box<dyn SatSolver>;
        let got = solve_unoptimized(&p, &mut r, &mut sat, None);
        assert!(got.is_ok(), "{e:?} == {expected} with {values:?}");

        let mut items = fix;
        items.push(Item::Hard(Expr::bin(BinOp::Ne, e.clone(), k), 0));
        let p = problem(&vars, items);
        let mut sat = || Box::new(Batsat::new(1)) as Box<dyn SatSolver>;
        let got = solve_unoptimized(&p, &mut r, &mut sat, None);
        assert!(got.is_err(), "{e:?} != {expected} with {values:?}");
        checked += 1;
    }
    assert!(checked > 400, "{checked}");
}

/// A value of `ty` in `lo..=hi`.
fn value_in(r: &mut SplitMix64, lo: &BigInt, hi: &BigInt) -> BigInt {
    let span = hi - lo + 1;
    lo + r.below_big(&span)
}

#[test]
fn ranges_hold_the_values() {
    let mut r = SplitMix64::new(0x1a7e);
    let mut checked = 0;
    for _ in 0..2000 {
        let vars: Vec<Ty> = (0..3).map(|_| random_ty(&mut r)).collect();
        let e = random_expr(&mut r, &vars, 3);
        let bounds: Vec<(BigInt, BigInt)> = vars
            .iter()
            .map(|t| {
                let a = t.wrap(&BigInt::from(r.next_u64() as i64));
                let b = t.wrap(&BigInt::from(r.next_u64() as i64));
                if a <= b { (a, b) } else { (b, a) }
            })
            .collect();
        let Some((lo, hi)) = range(&e, &|id, _| bounds[id].clone()) else {
            continue;
        };
        for _ in 0..20 {
            let values: Vec<BigInt> = bounds
                .iter()
                .map(|(lo, hi)| value_in(&mut r, lo, hi))
                .collect();
            let v = eval(&e, &|id| values[id].clone());
            let v =
                v.unwrap_or_else(|| panic!("a value where the range says so: {e:?} {values:?}"));
            assert!(
                lo <= v && v <= hi,
                "{e:?} = {v} with {values:?}, outside {lo}..={hi}"
            );
        }
        checked += 1;
    }
    assert!(checked > 1000, "{checked}");
}

/// A condition on variable 0 under operations with constants, the forms
/// `cond_dom` reads.
fn monotonic_cond(r: &mut SplitMix64, ty: Ty) -> Expr {
    let mut e = Expr::Var(0, ty);
    for _ in 0..r.below(4) {
        let k: BigInt = BigInt::from(r.below(9) as i64) - 2;
        let c = Expr::konst(k.clone());
        e = match r.below(6) {
            0 => Expr::bin(BinOp::Add, e, c),
            1 => Expr::bin(BinOp::Sub, e, c),
            2 => Expr::bin(BinOp::Sub, c, e),
            3 => Expr::bin(BinOp::Mul, e, c),
            4 => Expr::bin(BinOp::Div, e, c),
            _ => Expr::bin(BinOp::Shr, e, Expr::konst(BigInt::from(r.below(10)))),
        };
        if r.below(4) == 0 {
            e = Expr::cast(e, random_ty(r));
        }
    }
    let ops = [
        BinOp::Eq,
        BinOp::Ne,
        BinOp::Lt,
        BinOp::Le,
        BinOp::Gt,
        BinOp::Ge,
    ];
    let op = ops[r.below(6) as usize];
    let c = Expr::konst(BigInt::from(r.below(600) as i64 - 300));
    if r.below(2) == 0 {
        Expr::bin(op, e, c)
    } else {
        Expr::bin(op, c, e)
    }
}

/// A linear term of variable 0, which may read it several times.
fn linear_term(r: &mut SplitMix64, ty: Ty, depth: u32) -> Expr {
    if depth == 0 || r.below(3) == 0 {
        return if r.below(3) == 0 {
            Expr::konst(BigInt::from(r.below(40) as i64 - 20))
        } else {
            Expr::Var(0, ty)
        };
    }
    let a = linear_term(r, ty, depth - 1);
    match r.below(5) {
        0 => Expr::un(UnOp::Neg, a),
        1 => Expr::bin(
            BinOp::Mul,
            a,
            Expr::konst(BigInt::from(r.below(7) as i64 - 3)),
        ),
        2 => Expr::bin(BinOp::Sub, a, linear_term(r, ty, depth - 1)),
        3 => Expr::cast(a, random_ty(r)),
        _ => Expr::bin(BinOp::Add, a, linear_term(r, ty, depth - 1)),
    }
}

#[test]
fn domains_match_the_evaluator() {
    let mut r = SplitMix64::new(0xd0e5);
    let mut checked = 0;
    let mut lattices = 0;
    for i in 0..9000 {
        let ty = random_ty(&mut r);
        let e = if i % 3 == 2 {
            let a = lattice_cond(&mut r, ty);
            match r.below(5) {
                0 => Expr::bin(BinOp::LAnd, a, lattice_cond(&mut r, ty)),
                1 => Expr::bin(BinOp::LOr, a, lattice_cond(&mut r, ty)),
                2 => Expr::un(UnOp::LNot, a),
                _ => a,
            }
        } else if i % 3 == 0 {
            monotonic_cond(&mut r, ty)
        } else {
            let ops = [
                BinOp::Eq,
                BinOp::Ne,
                BinOp::Lt,
                BinOp::Le,
                BinOp::Gt,
                BinOp::Ge,
            ];
            let op = ops[r.below(6) as usize];
            Expr::bin(op, linear_term(&mut r, ty, 3), linear_term(&mut r, ty, 3))
        };
        let full = norm(vec![(ty.min(), ty.max())]);
        let Some(d) = cond_dom(&e, 0, &full) else {
            continue;
        };
        let mut x = ty.min();
        while x <= ty.max() {
            let holds = eval(&e, &|_| x.clone()).is_some_and(|v| v != BigInt::from(0));
            assert_eq!(holds, contains(&d, &x), "{e:?} at {x}: domain {d:?}");
            x += 1;
        }
        checked += 1;
        lattices += (i % 3 == 2) as usize;
    }
    assert!(checked > 4500 && lattices > 1000, "{checked} {lattices}");
}

/// A condition on variable 0 that makes a lattice: a remainder by a
/// constant, or bits fixed by a mask (`&`, `|`), against a constant or the
/// variable itself.
fn lattice_cond(r: &mut SplitMix64, ty: Ty) -> Expr {
    let x = Expr::Var(0, ty);
    let k = |r: &mut SplitMix64| Expr::konst_ty(BigInt::from(r.next_u64() as i64), ty);
    match r.below(4) {
        0 => {
            let m = Expr::konst_ty(BigInt::from(1 + r.below(9) as i64), ty);
            let c = Expr::konst_ty(BigInt::from(r.below(9) as i64 - 4), ty);
            Expr::bin(BinOp::Eq, Expr::bin(BinOp::Rem, x, m), c)
        }
        n => {
            let op = if n == 1 { BinOp::Or } else { BinOp::And };
            let masked = if r.below(2) == 0 {
                Expr::bin(op, x.clone(), k(r))
            } else {
                Expr::bin(op, k(r), x.clone())
            };
            let other = if r.below(2) == 0 { x } else { k(r) };
            if r.below(2) == 0 {
                Expr::bin(BinOp::Eq, masked, other)
            } else {
                Expr::bin(BinOp::Eq, other, masked)
            }
        }
    }
}

#[test]
fn optimizing_keeps_the_solutions() {
    let mut r = SplitMix64::new(0x0b71);
    let mut defined = 0;
    for _ in 0..2000 {
        let vars: Vec<Ty> = (0..3)
            .map(|_| {
                let w = 1 + r.below(4) as u32;
                if r.below(2) == 0 {
                    Ty::unsigned(w)
                } else {
                    Ty::signed(w.max(2))
                }
            })
            .collect();
        // A definition or two, among other items.
        let mut items = Vec::new();
        for _ in 0..1 + r.below(2) {
            let id = r.below(3) as usize;
            let e = random_expr(&mut r, &vars, 2);
            items.push(Item::Hard(
                Expr::bin(BinOp::Eq, Expr::Var(id, vars[id]), e),
                0,
            ));
        }
        // Equations of two expressions, for moving terms across.
        for _ in 0..r.below(2) {
            let mut a = random_expr(&mut r, &vars, 2);
            if r.below(2) == 0 {
                // A variable times a constant, plus or minus a term.
                let id = r.below(3) as usize;
                let k = Expr::konst(BigInt::from(r.below(4) as i64 - 1));
                let x = Expr::bin(BinOp::Mul, Expr::Var(id, vars[id]), k);
                let op = [BinOp::Add, BinOp::Sub][r.below(2) as usize];
                a = Expr::bin(op, x, a);
            }
            let mut b = random_expr(&mut r, &vars, 2);
            if r.below(3) == 0 {
                // A variable read on both sides.
                let id = r.below(3) as usize;
                b = Expr::bin(BinOp::Add, b, Expr::Var(id, vars[id]));
            }
            items.push(Item::Hard(Expr::bin(BinOp::Eq, a, b), 0));
        }
        for _ in 0..r.below(3) {
            items.push(Item::Hard(random_expr(&mut r, &vars, 2), 0));
        }
        // An `if`, its branches maybe defining the same variable.
        if r.below(2) == 0 {
            let id = r.below(3) as usize;
            let branch = |r: &mut SplitMix64| {
                let mut xs = Vec::new();
                if r.below(4) != 0 {
                    let e = random_expr(r, &vars, 2);
                    xs.push(Item::Hard(
                        Expr::bin(BinOp::Eq, Expr::Var(id, vars[id]), e),
                        0,
                    ));
                }
                if r.below(2) == 0 {
                    xs.push(Item::Hard(random_expr(r, &vars, 2), 0));
                }
                xs
            };
            let (a, b) = (branch(&mut r), branch(&mut r));
            items.push(Item::If(random_expr(&mut r, &vars, 2), a, b));
        }
        let p = problem(&vars, items);
        defined += assert_keeps_solutions(&vars, &p);
    }
    assert!(defined > 1000, "{defined}");
}

#[test]
fn ordered_domains_hold_the_solutions() {
    // Every value of a variable `solve_order` orders left a solution by
    // the values fixed so far is in the domain it is drawn from.
    let mut r = SplitMix64::new(0xbef0);
    let (mut narrowed, mut points, mut with_if) = (0, 0, 0);
    for _ in 0..3000 {
        let vars: Vec<Ty> = (0..3)
            .map(|_| {
                let w = 1 + r.below(4) as u32;
                if r.below(2) == 0 {
                    Ty::unsigned(w)
                } else {
                    Ty::signed(w.max(2))
                }
            })
            .collect();
        let mut items = Vec::new();
        for _ in 0..1 + r.below(3) {
            // A variable compared with an expression, or any condition.
            let e = if r.below(3) != 0 {
                let id = r.below(3) as usize;
                let ops = [BinOp::Eq, BinOp::Lt, BinOp::Le, BinOp::Gt, BinOp::Ge];
                let op = ops[r.below(5) as usize];
                let (a, b) = (Expr::Var(id, vars[id]), random_expr(&mut r, &vars, 2));
                if r.below(2) == 0 {
                    Expr::bin(op, a, b)
                } else {
                    Expr::bin(op, b, a)
                }
            } else {
                random_expr(&mut r, &vars, 2)
            };
            items.push(Item::Hard(e, 0));
        }
        // An `if` on a variable, which the values fixed may decide: its
        // branches' items narrow by the branch taken.
        let mut ifs = 0;
        if r.below(2) == 0 {
            // A variable against one of its values, each branch bounding a
            // variable by a value.
            let value = |r: &mut SplitMix64, t: Ty| {
                let span =
                    num_traits::ToPrimitive::to_u64(&(t.max() - t.min() + 1u32)).unwrap_or(1);
                Expr::konst_ty(t.min() + r.below(span), t)
            };
            let cv = r.below(3) as usize;
            let c = Expr::bin(BinOp::Eq, Expr::Var(cv, vars[cv]), value(&mut r, vars[cv]));
            let branch = |r: &mut SplitMix64| -> Vec<Item> {
                let id = r.below(3) as usize;
                let ops = [BinOp::Eq, BinOp::Le, BinOp::Ge];
                let op = ops[r.below(3) as usize];
                let e = Expr::bin(op, Expr::Var(id, vars[id]), value(r, vars[id]));
                vec![Item::Hard(e, 0)]
            };
            let (a, b) = (branch(&mut r), branch(&mut r));
            items.push(Item::If(c, a, b));
            ifs += 1;
        }
        let p = problem(&vars, items);
        let all = |t: Ty| -> Vec<BigInt> {
            let mut out = Vec::new();
            let mut x = t.min();
            while x <= t.max() {
                out.push(x.clone());
                x += 1;
            }
            out
        };
        let mut sols = Vec::new();
        for a in all(vars[0]) {
            for b in all(vars[1]) {
                for c in all(vars[2]) {
                    let v = vec![a.clone(), b.clone(), c.clone()];
                    if check(&p, &v) {
                        sols.push(v);
                    }
                }
            }
        }
        if sols.is_empty() {
            continue;
        }
        // The values fixed are a solution's, so that one is left.
        let sol = &sols[r.below(sols.len() as u64) as usize];
        let id = r.below(3) as usize;
        let fixed: crate::hash::HashMap<usize, BigInt> = (0..3)
            .filter(|v| *v != id && r.below(2) == 0)
            .map(|v| (v, sol[v].clone()))
            .collect();
        let items: Vec<&Item> = p.items.iter().collect();
        let own = own_doms(&p, &items, &[0, 1, 2]);
        let dom = ordered_dom(&p, items.iter().copied(), id, &own[&id], &own, &fixed);
        let mut left: Vec<&BigInt> = sols
            .iter()
            .filter(|v| fixed.iter().all(|(f, x)| &v[*f] == x))
            .map(|v| &v[id])
            .collect();
        left.sort();
        left.dedup();
        for x in &left {
            assert!(
                dom.iter().any(|(lo, hi)| lo <= *x && *x <= hi),
                "{x} of v{id} left out of {dom:?}, fixed {fixed:?}: {:?}",
                p.items
            );
        }
        let size: BigInt = dom.iter().map(|(lo, hi)| hi - lo + 1).sum();
        let own_size: BigInt = own[&id].iter().map(|(lo, hi)| hi - lo + 1).sum();
        narrowed += (size < own_size) as usize;
        points += (size == BigInt::from(1)) as usize;
        // Narrower than by the items but the `if`.
        if ifs > 0 {
            let plain: Vec<&Item> = items
                .iter()
                .copied()
                .filter(|i| !matches!(i, Item::If(..)))
                .collect();
            let d = ordered_dom(&p, plain, id, &own[&id], &own, &fixed);
            let plain_size: BigInt = d.iter().map(|(lo, hi)| hi - lo + 1).sum();
            with_if += (size < plain_size) as usize;
        }
    }
    assert!(
        narrowed > 250 && points > 100 && with_if > 50,
        "{narrowed} {points} {with_if}"
    );
}

#[test]
fn if_domains_hold_the_solutions() {
    // Every solution's values are in the domains an `if` gives, each
    // branch joined, nested ones included, and they are narrowed.
    let mut r = SplitMix64::new(0x1f0e);
    let mut narrowed = 0;
    for _ in 0..3000 {
        let vars: Vec<Ty> = (0..3)
            .map(|_| {
                let w = 2 + r.below(3) as u32;
                if r.below(2) == 0 {
                    Ty::unsigned(w)
                } else {
                    Ty::signed(w)
                }
            })
            .collect();
        // A comparison of one variable with a constant, or any condition.
        let cond = |r: &mut SplitMix64| {
            if r.below(3) != 0 {
                let id = r.below(3) as usize;
                let ops = [
                    BinOp::Eq,
                    BinOp::Ne,
                    BinOp::Lt,
                    BinOp::Le,
                    BinOp::Gt,
                    BinOp::Ge,
                ];
                let op = ops[r.below(6) as usize];
                let k = Expr::konst(BigInt::from(r.below(11) as i64 - 4));
                Expr::bin(op, Expr::Var(id, vars[id]), k)
            } else {
                random_expr(r, &vars, 2)
            }
        };
        fn branch(
            r: &mut SplitMix64,
            cond: &dyn Fn(&mut SplitMix64) -> Expr,
            depth: u32,
        ) -> Vec<Item> {
            (0..r.below(3))
                .map(|_| {
                    if depth > 0 && r.below(3) == 0 {
                        Item::If(
                            cond(r),
                            branch(r, cond, depth - 1),
                            branch(r, cond, depth - 1),
                        )
                    } else {
                        Item::Hard(cond(r), 0)
                    }
                })
                .collect()
        }
        let items: Vec<Item> = (0..1 + r.below(3))
            .map(|_| {
                Item::If(
                    cond(&mut r),
                    branch(&mut r, &cond, 1),
                    branch(&mut r, &cond, 1),
                )
            })
            .collect();
        let p = problem(&vars, items);
        let all = |t: Ty| -> Vec<BigInt> {
            let mut out = Vec::new();
            let mut x = t.min();
            while x <= t.max() {
                out.push(x.clone());
                x += 1;
            }
            out
        };
        let items: Vec<&Item> = p.items.iter().collect();
        let doms = own_doms(&p, &items, &[0, 1, 2]);
        for a in all(vars[0]) {
            for b in all(vars[1]) {
                for c in all(vars[2]) {
                    let v = vec![a.clone(), b.clone(), c.clone()];
                    if !check(&p, &v) {
                        continue;
                    }
                    for (id, x) in v.iter().enumerate() {
                        assert!(
                            contains(&doms[&id], x),
                            "{x} of v{id} left out of {:?}: {:?}",
                            doms[&id],
                            p.items
                        );
                    }
                }
            }
        }
        narrowed += (0..3).any(|id| {
            doms[&id].first().map(|f| f.0.clone()) != Some(vars[id].min())
                || doms[&id].last().map(|l| l.1.clone()) != Some(vars[id].max())
        }) as usize;
    }
    assert!(narrowed > 500, "{narrowed}");
}

#[test]
fn propagated_domains_hold_the_solutions() {
    // Every solution's values are in the domains narrowed by propagating
    // the ranges through the linear comparisons, and they are narrowed.
    let mut r = SplitMix64::new(0x9a0b);
    let (mut narrowed, mut empty) = (0, 0);
    for _ in 0..3000 {
        let vars: Vec<Ty> = (0..3)
            .map(|_| {
                let w = 1 + r.below(4) as u32;
                if r.below(2) == 0 {
                    Ty::unsigned(w)
                } else {
                    Ty::signed(w.max(2))
                }
            })
            .collect();
        let mut items = Vec::new();
        for _ in 0..1 + r.below(4) {
            // A linear comparison of several variables, maybe with a term
            // that is not linear or under `&&`; or any condition.
            let e = if r.below(4) != 0 {
                let lin = |r: &mut SplitMix64| {
                    let mut a = Expr::konst(BigInt::from(r.below(9) as i64 - 4));
                    for _ in 0..1 + r.below(2) {
                        let id = r.below(3) as usize;
                        let k = Expr::konst(BigInt::from(r.below(5) as i64 - 2));
                        let x = Expr::bin(BinOp::Mul, Expr::Var(id, vars[id]), k);
                        a = Expr::bin(BinOp::Add, a, x);
                    }
                    if r.below(4) == 0 {
                        a = Expr::bin(BinOp::Add, a, random_expr(r, &vars, 1));
                    }
                    a
                };
                let ops = [BinOp::Eq, BinOp::Lt, BinOp::Le, BinOp::Gt, BinOp::Ge];
                let op = ops[r.below(5) as usize];
                let c = Expr::bin(op, lin(&mut r), lin(&mut r));
                if r.below(4) == 0 {
                    Expr::bin(BinOp::LAnd, c, random_expr(&mut r, &vars, 1))
                } else {
                    c
                }
            } else {
                random_expr(&mut r, &vars, 2)
            };
            items.push(Item::Hard(e, 0));
        }
        let p = problem(&vars, items);
        let all = |t: Ty| -> Vec<BigInt> {
            let mut out = Vec::new();
            let mut x = t.min();
            while x <= t.max() {
                out.push(x.clone());
                x += 1;
            }
            out
        };
        let items: Vec<&Item> = p.items.iter().collect();
        let own = own_doms(&p, &items, &[0, 1, 2]);
        let mut doms = own.clone();
        propagate(&p, &items, &mut doms);
        let mut any = false;
        for a in all(vars[0]) {
            for b in all(vars[1]) {
                for c in all(vars[2]) {
                    let v = vec![a.clone(), b.clone(), c.clone()];
                    if !check(&p, &v) {
                        continue;
                    }
                    any = true;
                    for (id, x) in v.iter().enumerate() {
                        assert!(
                            doms[&id].iter().any(|(lo, hi)| lo <= x && x <= hi),
                            "{x} of v{id} left out of {:?}: {:?}",
                            doms[&id],
                            p.items
                        );
                    }
                }
            }
        }
        narrowed += (doms != own) as usize;
        empty += (!any && doms.values().any(|d| d.is_empty())) as usize;
    }
    assert!(narrowed > 500 && empty > 50, "{narrowed} {empty}");
}

#[test]
fn narrowed_variables_keep_the_solutions() {
    // Variables declared with the bits of their ranges (bounded by items on
    // each alone, some negative) are satisfiable exactly when some
    // assignment is, and the solution found holds.
    super::solve::SAT_ONLY.with(|n| n.set(true));
    let mut r = SplitMix64::new(0x0a77);
    let (mut sat, mut unsat) = (0, 0);
    for _ in 0..1500 {
        let vars: Vec<Ty> = (0..3)
            .map(|_| {
                let w = 2 + r.below(4) as u32;
                if r.below(2) == 0 {
                    Ty::unsigned(w)
                } else {
                    Ty::signed(w)
                }
            })
            .collect();
        let mut items = Vec::new();
        for (id, t) in vars.iter().enumerate() {
            if r.below(4) == 0 {
                continue;
            }
            let lo = value_in(&mut r, &t.min(), &t.max());
            let hi = value_in(&mut r, &lo, &t.max());
            let v = Expr::Var(id, *t);
            items.push(Item::Hard(
                Expr::bin(BinOp::Ge, v.clone(), Expr::Const(lo, *t)),
                0,
            ));
            items.push(Item::Hard(Expr::bin(BinOp::Le, v, Expr::Const(hi, *t)), 0));
        }
        for _ in 0..1 + r.below(2) {
            items.push(Item::Hard(random_expr(&mut r, &vars, 3), 0));
        }
        let p = problem(&vars, items);
        let all = |t: Ty| -> Vec<BigInt> {
            let mut out = Vec::new();
            let mut x = t.min();
            while x <= t.max() {
                out.push(x.clone());
                x += 1;
            }
            out
        };
        let mut any = false;
        'search: for a in all(vars[0]) {
            for b in all(vars[1]) {
                for c in all(vars[2]) {
                    if check(&p, &[a.clone(), b.clone(), c.clone()]) {
                        any = true;
                        break 'search;
                    }
                }
            }
        }
        let mut s = || Box::new(Batsat::new(1)) as Box<dyn SatSolver>;
        match solve_unoptimized(&p, &mut r, &mut s, None) {
            Ok(v) => {
                assert!(any && check(&p, &v), "{v:?} for {:?}", p.items);
                sat += 1;
            }
            Err(e) => {
                assert!(!any, "{e:?} for {:?}", p.items);
                unsat += 1;
            }
        }
    }
    assert!(sat > 300 && unsat > 100, "{sat} {unsat}");
}

/// Checks that optimizing `p` keeps its solutions, over every assignment
/// of its (three, small) variables; returns the number of definitions.
fn assert_keeps_solutions(vars: &[Ty], p: &Problem) -> usize {
    let opt = optimize(p);
    let q = Problem {
        items: opt.items.iter().map(|c| c.clone().into_owned()).collect(),
        ..problem(vars, Vec::new())
    };
    let all = |id: usize| -> Vec<BigInt> {
        let t = vars[id];
        let mut out = Vec::new();
        let mut x = t.min();
        while x <= t.max() {
            out.push(x.clone());
            x += 1;
        }
        out
    };
    for a in all(0) {
        for b in all(1) {
            for c in all(2) {
                let v = vec![a.clone(), b.clone(), c.clone()];
                if check(p, &v) {
                    let mut w = v.clone();
                    compute_defs(&opt.defs, &mut w);
                    assert_eq!(
                        v, w,
                        "the definitions give the solution's values: {:?}",
                        p.items
                    );
                    assert!(
                        check(&q, &v),
                        "kept: {v:?} of {:?} as {:?}",
                        p.items,
                        q.items
                    );
                }
                if check(&q, &v) {
                    let mut w = v.clone();
                    compute_defs(&opt.defs, &mut w);
                    assert!(
                        check(p, &w),
                        "{w:?} from {v:?}: {:?} as {:?}",
                        p.items,
                        q.items
                    );
                }
            }
        }
    }
    opt.defs.len()
}

#[test]
fn substituting_keeps_widths() {
    // `a: u4` defined by a signed expression, read where the operand's
    // width or signedness counts.
    let (u, i) = (Ty::unsigned(4), Ty::signed(4));
    let vars = [u, i, u];
    let (a, b, c) = (Expr::Var(0, u), Expr::Var(1, i), Expr::Var(2, u));
    let def = Expr::bin(
        BinOp::Eq,
        a.clone(),
        Expr::bin(BinOp::Sub, Expr::konst(BigInt::from(12)), c),
    );
    let reads = [
        Expr::bin(BinOp::And, a.clone(), b.clone()),
        Expr::bin(BinOp::Or, a.clone(), b.clone()),
        Expr::bin(BinOp::Xor, a.clone(), b.clone()),
        Expr::bin(BinOp::Shl, a.clone(), b.clone()),
        Expr::bin(BinOp::Shl, b.clone(), a.clone()),
        Expr::bin(BinOp::Shr, b.clone(), a.clone()),
        Expr::un(UnOp::BitNot, a.clone()),
    ];
    for read in reads {
        for k in [-8, -3, 0, 3, 9] {
            let cond = Expr::bin(BinOp::Lt, read.clone(), Expr::konst(BigInt::from(k)));
            let items = vec![Item::Hard(def.clone(), 0), Item::Hard(cond, 0)];
            let p = problem(&vars, items);
            assert_eq!(assert_keeps_solutions(&vars, &p), 1, "{:?}", p.items);
        }
    }
    // `a: i4` defined by a wider signed expression, as a shift amount of
    // a wide operand: a negative amount's bit pattern depends on its width.
    let vars = [i, i, u];
    let (a, c) = (Expr::Var(0, i), Expr::Var(2, u));
    let def = Expr::bin(
        BinOp::Eq,
        a.clone(),
        Expr::bin(BinOp::Sub, c, Expr::konst(BigInt::from(8))),
    );
    let wide = Expr::Const(BigInt::from(u32::MAX), Ty::unsigned(32));
    let reads = [
        Expr::bin(BinOp::Shr, wide.clone(), a.clone()),
        Expr::bin(BinOp::Shl, wide, a),
    ];
    for read in reads {
        for k in [1i64, 1 << 16, (1 << 31) + 1] {
            let cond = Expr::bin(BinOp::Lt, read.clone(), Expr::konst(BigInt::from(k)));
            let items = vec![Item::Hard(def.clone(), 0), Item::Hard(cond, 0)];
            let p = problem(&vars, items);
            assert_eq!(assert_keeps_solutions(&vars, &p), 1, "{:?}", p.items);
        }
    }
}

#[test]
fn folding_keeps_divisors() {
    // A side with a divisor that may be zero is not dropped by a constant
    // other side, nor by a product by zero: its condition belongs to the
    // item.
    let u = Ty::unsigned(4);
    let (x, y) = (Expr::Var(0, u), Expr::Var(1, u));
    let div = Expr::bin(BinOp::Div, x.clone(), y.clone());
    let truth = Expr::truth(div.clone());
    for (op, k) in [(BinOp::LAnd, false), (BinOp::LOr, true)] {
        for e in [
            Expr::bin(op, Expr::bool(k), truth.clone()),
            Expr::bin(op, truth.clone(), Expr::bool(k)),
        ] {
            assert!(e.as_const().is_none(), "{e:?}");
            assert_eq!(eval(&e, &|_| BigInt::from(0)), None, "{e:?}");
        }
    }
    let zero = Expr::bin(BinOp::Mul, div, Expr::konst(BigInt::from(0)));
    let lin = super::linear::linear(&zero);
    assert_eq!(lin.terms.len(), 1, "{lin:?}");
}

#[test]
fn types_hold_their_range() {
    for width in [1u32, 2, 7, 8, 63, 64, 65, 128, 200] {
        for signed in [false, true] {
            let ty = Ty { width, signed };
            let (min, max) = (ty.min(), ty.max());
            for d in [-2i64, -1, 0, 1, 2] {
                for v in [&min + d, &max + d, BigInt::from(d)] {
                    let inside = min <= v && v <= max;
                    assert_eq!(ty.holds(&v), inside, "{ty:?} {v}");
                    if !inside {
                        assert!(ty.holds(&ty.wrap(&v)), "{ty:?} {v}");
                    }
                }
            }
        }
    }
}
