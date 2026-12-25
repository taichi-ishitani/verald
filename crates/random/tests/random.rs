//! Tests of `verald_random`.

use std::collections::HashSet;

use bnum::n;
use bnum::types::{I256, U256};
use verald_random::{
    ConstraintSet, RandEnum, RandErrorKind, constraint_fn, constraints, randcase, randomize,
    randomize_with, set_seed, std_randomize, urandom_range,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Hash, RandEnum)]
enum Op {
    #[default]
    Add,
    Sub,
    Mul = 5,
}

#[randomize]
#[derive(Clone, Debug, Default)]
struct AluCmd {
    #[rand]
    op: Op,
    #[rand]
    a: u8,
    #[rand]
    b: u8,
    limit: u8,
}

#[constraints]
impl AluCmd {
    fn small_mul() {
        if op == Op::Mul {
            a < 16;
            b < limit;
        }
    }
    fn no_zero() {
        a != 0;
        b.inside([1..=15, 240..=255]);
    }
}

#[test]
fn constraints_hold() {
    set_seed(1);
    let mut cmd = AluCmd {
        limit: 8,
        ..Default::default()
    };
    let mut ops = HashSet::new();
    for _ in 0..200 {
        cmd.randomize().unwrap();
        ops.insert(cmd.op);
        assert_ne!(cmd.a, 0);
        assert!((1..=15).contains(&cmd.b) || cmd.b >= 240);
        if cmd.op == Op::Mul {
            assert!(cmd.a < 16 && cmd.b < 8);
        }
        assert_eq!(cmd.limit, 8);
    }
    assert_eq!(ops.len(), 3, "every variant appears: {ops:?}");
}

#[test]
fn values_vary_and_reproduce() {
    let run = |seed| {
        let mut cmd = AluCmd {
            limit: 100,
            ..Default::default()
        };
        cmd.srandom(seed);
        (0..20)
            .map(|_| {
                cmd.randomize().unwrap();
                (cmd.op, cmd.a, cmd.b)
            })
            .collect::<Vec<_>>()
    };
    let x = run(7);
    assert_eq!(x, run(7));
    assert_ne!(x, run(8));
    let distinct: HashSet<_> = x.iter().map(|v| v.1).collect();
    assert!(distinct.len() > 10, "a varies: {distinct:?}");
}

#[test]
fn unsat_reports_and_keeps_the_object() {
    set_seed(2);
    let mut cmd = AluCmd {
        limit: 0,
        a: 42,
        ..Default::default()
    };
    let e = randomize_with!(cmd, {
        op == Op::Mul;
    })
    .unwrap_err();
    assert_eq!(e.kind(), RandErrorKind::Unsatisfiable);
    let r = e.report();
    assert!(r.contains("randomize() failed: AluCmd"), "{r}");
    assert!(r.contains("AluCmd::small_mul"), "{r}");
    assert!(r.contains("b < limit"), "{r}");
    assert_eq!(cmd.a, 42, "unchanged on failure");
}

#[test]
fn a_kept_plan_follows_the_problem() {
    // The same problem again reuses what was prepared for it, errors
    // included; a changed constant makes another problem.
    set_seed(20);
    let mut cmd = AluCmd::default();
    for limit in [0, 0, 200, 0, 200, 200] {
        cmd.limit = limit;
        let r = randomize_with!(cmd, {
            op == Op::Mul;
        });
        if limit == 0 {
            let e = r.unwrap_err();
            assert_eq!(e.kind(), RandErrorKind::Unsatisfiable);
            assert!(e.report().contains("b < limit"), "{e}");
        } else {
            r.unwrap();
            assert!(cmd.a < 16 && cmd.a != 0);
        }
    }
    let mut x = Arrays::default();
    x.constraint_off(Arrays::SIZES);
    for _ in 0..2 {
        let e = x.randomize().unwrap_err();
        assert!(e.report().contains("not bounded"), "{e}");
    }
}

#[test]
fn inline_constraints_and_locals() {
    set_seed(3);
    let mut cmd = AluCmd {
        limit: 200,
        ..Default::default()
    };
    let max_a = 5u8;
    for _ in 0..50 {
        randomize_with!(cmd, {
            a < local::max_a;
            b == { 2 * 7 };
        })
        .unwrap();
        assert!(cmd.a < 5);
        assert_eq!(cmd.b, 14);
    }
}

#[test]
fn rand_off_and_constraint_off() {
    set_seed(4);
    let mut cmd = AluCmd {
        limit: 0,
        a: 3,
        ..Default::default()
    };
    cmd.rand_off(AluCmd::A);
    for _ in 0..20 {
        cmd.randomize().unwrap();
        assert_eq!(cmd.a, 3);
    }
    cmd.rand_on(AluCmd::A);
    cmd.constraint_off(AluCmd::NO_ZERO);
    let mut zero = false;
    for _ in 0..300 {
        randomize_with!(cmd, {
            a < 4;
            op != Op::Mul;
        })
        .unwrap();
        zero |= cmd.a == 0;
    }
    assert!(zero, "a == 0 is allowed with no_zero off");
    assert!(!cmd.is_constraint_on(AluCmd::NO_ZERO));
}

// ---- constraint sets ----

#[derive(Clone)]
#[constraints(for AluCmd)]
struct Corners;

#[constraints(for AluCmd)]
impl Corners {
    fn corners() {
        a.inside([1, 255]);
    }
    #[replaces(small_mul)]
    fn small_mul() {
        if op == Op::Mul {
            a < 2;
        }
    }
}

#[constraints(for AluCmd)]
struct MaxB {
    max: u8,
}

#[constraints(for AluCmd)]
impl MaxB {
    fn max_b() {
        b <= self.max;
    }
}

#[test]
fn attached_sets_and_replaces() {
    set_seed(5);
    let mut cmd = AluCmd {
        limit: 0,
        ..Default::default()
    }
    .with_constraints(Corners);
    for _ in 0..100 {
        // small_mul of AluCmd (b < limit = 0) would make Mul impossible;
        // the set replaces it.
        randomize_with!(cmd, {
            op == Op::Mul;
        })
        .unwrap();
        assert_eq!(cmd.a, 1);
    }
    let mut cmd = cmd.with_constraints(MaxB { max: 3 });
    for _ in 0..50 {
        cmd.randomize().unwrap();
        assert!(cmd.a == 1 || cmd.a == 255);
        assert!((1..=3).contains(&cmd.b));
    }
    cmd.clear_constraints();
    cmd.randomize_with((MaxB { max: 1 }, Corners)).unwrap();
    assert_eq!(cmd.b, 1);
    let set = ConstraintSet::new(MaxB { max: 2 });
    let mut cmd = AluCmd::default().with_constraints(set.clone());
    cmd.randomize().unwrap();
    assert!(cmd.b <= 2);
}

// A set that turns fields off while applied, with or without constraints.
#[constraints(for AluCmd)]
struct KeepOperands;

#[constraints(for AluCmd)]
#[rand_off(a, b)]
impl KeepOperands {
    fn not_mul() {
        op != Op::Mul;
    }
}

#[constraints(for AluCmd)]
struct KeepOp;

#[constraints(for AluCmd)]
#[rand_off(op)]
impl KeepOp {}

#[test]
fn sets_turn_fields_off() {
    set_seed(6);
    let mut cmd = AluCmd {
        a: 3,
        b: 4,
        ..Default::default()
    }
    .with_constraints(KeepOperands);
    for _ in 0..20 {
        cmd.randomize().unwrap();
        assert_eq!((cmd.a, cmd.b), (3, 4));
        assert_ne!(cmd.op, Op::Mul);
    }
    // The object's flags are not changed.
    assert!(cmd.is_rand_on(AluCmd::A));
    cmd.clear_constraints();
    let mut changed = false;
    for _ in 0..20 {
        cmd.randomize().unwrap();
        changed |= cmd.a != 3;
    }
    assert!(changed, "a is random again once the set is detached");

    // For one call only, and in a tuple.
    let (a, b) = (cmd.a, cmd.b);
    cmd.op = Op::Mul;
    cmd.randomize_with((KeepOp, KeepOperands)).unwrap_err();
    cmd.op = Op::Sub;
    cmd.randomize_with((KeepOp, KeepOperands)).unwrap();
    assert_eq!((cmd.op, cmd.a, cmd.b), (Op::Sub, a, b));
    let mut changed = false;
    for _ in 0..20 {
        cmd.randomize().unwrap();
        changed |= cmd.op != Op::Sub;
    }
    assert!(changed, "op is random again after the call");
}

// ---- semantics ----

#[randomize]
#[derive(Default)]
struct Arith {
    #[rand]
    a: u8,
    #[rand]
    b: u8,
    #[rand]
    s: i8,
    #[rand]
    flag: bool,
}

#[test]
fn arithmetic_does_not_wrap() {
    set_seed(6);
    let mut x = Arith::default();
    for _ in 0..100 {
        randomize_with!(x, {
            a + b == 10;
        })
        .unwrap();
        assert_eq!(x.a as u32 + x.b as u32, 10);
        randomize_with!(x, {
            a * b == 300;
        })
        .unwrap();
        assert_eq!(x.a as u32 * x.b as u32, 300);
        randomize_with!(x, {
            a - b == -3;
        })
        .unwrap();
        assert_eq!(x.a as i32 - x.b as i32, -3);
        randomize_with!(x, {
            s < 0;
            s / 3 == -2;
        })
        .unwrap();
        assert_eq!(x.s / 3, -2);
        randomize_with!(x, {
            s % 5 == -4;
        })
        .unwrap();
        assert_eq!(x.s % 5, -4);
        randomize_with!(x, {
            100 / b == 7;
        })
        .unwrap();
        assert_eq!(100 / x.b, 7);
    }
}

#[test]
fn bitwise_logical_and_casts() {
    set_seed(7);
    let mut x = Arith::default();
    for _ in 0..50 {
        randomize_with!(x, {
            bit_not(a) == 0xf0;
        })
        .unwrap();
        assert_eq!(x.a, 0x0f);
        randomize_with!(x, {
            !a;
        })
        .unwrap();
        assert_eq!(x.a, 0);
        randomize_with!(x, {
            (a & 0x0f) == 3;
            (a >> 4) == 0xa;
        })
        .unwrap();
        assert_eq!(x.a, 0xa3);
        randomize_with!(x, {
            (a << 1) == 0;
            a != 0;
        })
        .unwrap();
        assert_eq!(x.a, 0x80);
        randomize_with!(x, {
            s >> 1 == -3;
        })
        .unwrap();
        assert_eq!(x.s >> 1, -3);
        randomize_with!(x, {
            (a as i8) == -1;
        })
        .unwrap();
        assert_eq!(x.a, 255);
        randomize_with!(x, {
            -1 < (a as u8);
            s < -100;
        })
        .unwrap();
        assert!(x.s < -100);
        randomize_with!(x, {
            flag == (a > 128);
            a > 200;
        })
        .unwrap();
        assert!(x.flag);
    }
}

// ---- arrays ----

#[randomize]
#[derive(Default, Debug)]
struct Arrays {
    #[rand]
    fixed: [u8; 4],
    #[rand]
    list: Vec<u16>,
    #[rand]
    idx: u8,
}

#[constraints]
impl Arrays {
    fn sizes() {
        list.len() >= 2;
        list.len() <= 6;
    }
    fn increasing() {
        for i in 0..list.len() {
            if i + 1 < list.len() {
                list[i] < list[i + 1];
            }
        }
    }
    fn distinct() {
        unique(fixed);
        for i in 0..4 {
            fixed[i] < 8;
        }
    }
}

#[test]
fn fixed_and_dynamic_arrays() {
    set_seed(8);
    let mut x = Arrays::default();
    let mut lens = HashSet::new();
    for _ in 0..100 {
        x.randomize().unwrap();
        lens.insert(x.list.len());
        assert!((2..=6).contains(&x.list.len()));
        assert!(x.list.windows(2).all(|w| w[0] < w[1]), "{:?}", x.list);
        let set: HashSet<_> = x.fixed.iter().collect();
        assert_eq!(set.len(), 4);
        assert!(x.fixed.iter().all(|v| *v < 8));
    }
    assert!(lens.len() > 2, "lengths vary: {lens:?}");
    for _ in 0..20 {
        randomize_with!(x, {
            list.len() == 3;
            list.sum() == 6;
        })
        .unwrap();
        assert_eq!(x.list.iter().sum::<u16>(), 6);
        assert!(x.list.windows(2).all(|w| w[0] < w[1]), "{:?}", x.list);
    }
    randomize_with!(x, {
        idx < 4;
        fixed[idx] == 7;
    })
    .unwrap();
    assert_eq!(x.fixed[x.idx as usize], 7);
    randomize_with!(x, {
        list.len() == 4;
        for i in 0..list.len() {
            list[i] == i * 10;
        }
    })
    .unwrap();
    assert_eq!(x.list, vec![0, 10, 20, 30]);
}

#[randomize]
#[derive(Default, Debug, Clone)]
struct Lanes {
    #[rand]
    data: Vec<u8>,
    #[rand]
    strobe: Vec<u8>,
    #[rand]
    beats: Vec<Delay>,
    #[rand]
    limit: u8,
}

#[constraints]
impl Lanes {
    fn sizes() {
        data.len() <= 8;
        strobe.len() == data.len();
        beats.len() <= 4;
    }
}

#[test]
fn loops_over_elements() {
    set_seed(31);
    let mut x = Lanes::default();
    for _ in 0..20 {
        randomize_with!(x, {
            data.len() == 5;
            for d in data {
                d < 10;
            }
            for (d, s) in data.iter().zip(strobe.iter()) {
                s == d + 1;
            }
            for (i, d) in data.iter().rev().enumerate() {
                if i == 0 {
                    d == 3;
                }
            }
            for b in beats.iter() {
                b.max == limit;
            }
            limit > 2;
            beats.len() == 3;
        })
        .unwrap();
        assert_eq!(x.data.len(), 5);
        assert!(x.data.iter().all(|d| *d < 10), "{:?}", x.data);
        assert!(x.data.iter().zip(&x.strobe).all(|(d, s)| *s == d + 1));
        assert_eq!(x.data[4], 3, "the last, first reversed");
        assert!(x.beats.iter().all(|b| b.max == x.limit && b.min <= b.max));
    }
    // The index as a value, in constraints and in `{ }`; a pattern of
    // zip and enumerate.
    randomize_with!(x, {
        data.len() == 4;
        for (i, d) in data.iter().enumerate() {
            d == i * 2;
        }
        for (i, (s, d)) in strobe.iter().zip(data).enumerate() {
            s == d + { i as u8 };
        }
    })
    .unwrap();
    assert_eq!(x.data, vec![0, 2, 4, 6]);
    assert_eq!(x.strobe, vec![0, 3, 6, 9]);
    // Another position, and a loop in the body: unrolled.
    randomize_with!(x, {
        data.len() == 4;
        for (i, d) in data.iter().enumerate() {
            if i + 1 < data.len() {
                d < data[i + 1];
            }
            for s in strobe {
                s == 1;
            }
        }
    })
    .unwrap();
    assert!(x.data.windows(2).all(|w| w[0] < w[1]), "{:?}", x.data);
    assert_eq!(x.strobe, vec![1; 4]);
    // A loop under a random condition, and over an array the size phase
    // does not know.
    for _ in 0..20 {
        randomize_with!(x, {
            if limit > 5 {
                for d in data {
                    d == limit;
                }
            }
        })
        .unwrap();
        if x.limit > 5 {
            assert!(x.data.iter().all(|d| *d == x.limit), "{x:?}");
        }
    }
}

/// Which loops are built once, as templates (the `loop template` stage:
/// its calls, and the loops unrolled after all as its `unsat`).
#[cfg(feature = "stats")]
#[test]
fn loops_built_as_templates() {
    use verald_random::stats;
    set_seed(33);
    let mut x = Lanes::default();
    let mut templates = |f: &dyn Fn(&mut Lanes)| {
        stats::reset();
        f(&mut x);
        let e = stats::take().get("loop template");
        (e.calls, e.unsat)
    };
    let built = templates(&|x| {
        randomize_with!(*x, {
            data.len() == 3;
            for (i, (d, s)) in data.iter().zip(strobe.iter()).enumerate() {
                d < 10 + i;
                s == d;
            }
            for b in beats {
                b.max == limit;
            }
        })
        .unwrap();
    });
    assert_eq!(built, (2, 0), "both loops are templates");
    let unrolled = templates(&|x| {
        randomize_with!(*x, {
            data.len() == 3;
            for (i, d) in data.iter().enumerate() {
                if i + 1 < data.len() {
                    d < data[i + 1];
                }
            }
        })
        .unwrap();
    });
    assert_eq!(unrolled, (1, 1), "another position unrolls the loop");
    let rust_index = templates(&|x| {
        randomize_with!(*x, {
            data.len() == 3;
            for (i, d) in data.iter().enumerate() {
                d == { i as u8 };
            }
        })
        .unwrap();
    });
    assert_eq!(rust_index, (0, 0), "an index in `{{ }}` unrolls it at once");
}

/// Which loops the solver solves element by element, by their template
/// (the `loop elements` stage), and which it unrolls.
#[cfg(feature = "stats")]
#[test]
fn independent_loops_are_solved_by_element() {
    use verald_random::stats;
    set_seed(34);
    let mut x = Lanes::default();
    let mut by_element = |f: &dyn Fn(&mut Lanes)| {
        stats::reset();
        f(&mut x);
        stats::take().get("loop elements").calls
    };
    let n = by_element(&|x| {
        randomize_with!(*x, {
            data.len() == 3;
            for (d, s) in data.iter().zip(strobe.iter()) {
                d < s;
            }
            for b in beats {
                b.max == 4;
            }
        })
        .unwrap();
    });
    // `Delay`'s own constraints read `beats`' elements, outside the loop.
    assert_eq!(n, 1, "the zipped loop by element");
    let n = by_element(&|x| {
        randomize_with!(*x, {
            data.len() == 3;
            for d in data {
                d < limit;
            }
            for s in strobe {
                s < 4;
            }
            strobe.sum() == 5;
        })
        .unwrap();
    });
    assert_eq!(
        n, 0,
        "a variable outside, an element read outside: unrolled"
    );
    assert!(x.data.iter().all(|d| *d < x.limit));
    assert_eq!(x.strobe.iter().map(|s| *s as u32).sum::<u32>(), 5);
}

/// The problems for which the plan cache missed are kept, as text.
#[cfg(feature = "stats")]
#[test]
fn plan_misses_are_kept() {
    use verald_random::stats;
    set_seed(36);
    let mut x = Lanes::default();
    stats::reset();
    for k in [3u8, 3, 5] {
        randomize_with!(x, {
            data.len() == 0;
            beats.len() == 0;
            limit < { k };
        })
        .unwrap();
    }
    let st = stats::take();
    let misses: Vec<_> = st
        .plan_misses()
        .into_iter()
        // The size phase's: `limit`, which no element reaches, is chosen
        // there (the elements phase keeps its value).
        .filter(|(m, _)| m.items.iter().any(|i| i.starts_with("(limit <")))
        .collect();
    assert_eq!(misses.len(), 2, "one shape for each bound: {misses:?}");
    assert!(misses.iter().all(|(m, n)| m.owner == "Lanes" && *n == 1));
    assert!(
        misses
            .iter()
            .any(|(m, _)| m.items.iter().any(|i| i == "(limit < 5u8);")),
        "{misses:?}"
    );
}

#[test]
fn a_loop_without_a_solution_is_reported() {
    set_seed(35);
    let mut x = Lanes::default();
    let e = randomize_with!(x, {
        data.len() == 2;
        for d in data {
            d > 3;
            d < 2;
        }
    })
    .unwrap_err();
    assert_eq!(e.kind(), RandErrorKind::Unsatisfiable);
    assert!(e.report().contains("d < 2"), "{e}");
}

#[test]
fn zipped_arrays_must_have_one_length() {
    set_seed(32);
    let mut x = Lanes::default();
    x.constraint_off(Lanes::SIZES);
    let e = randomize_with!(x, {
        data.len() == 2;
        strobe.len() == 3;
        beats.len() == 0;
        for (d, s) in data.iter().zip(strobe.iter()) {
            d == s;
        }
    })
    .unwrap_err();
    assert_eq!(e.kind(), RandErrorKind::Invalid);
    assert!(
        e.report()
            .contains("`data` (length 2) and `strobe` (length 3) are zipped"),
        "{e}"
    );
}

#[test]
fn array_errors() {
    set_seed(9);
    let mut x = Arrays::default();
    x.constraint_off(Arrays::SIZES);
    let e = x.randomize().unwrap_err();
    assert_eq!(e.kind(), RandErrorKind::Invalid);
    assert!(e.report().contains("not bounded"), "{e}");
    // A length alone, bounded below only; a length tied to another
    // variable that may pass the limit; one that may not.
    let e = randomize_with!(x, {
        list.len() >= 2;
    })
    .unwrap_err();
    assert!(e.report().contains("not bounded"), "{e}");
    let e = randomize_with!(x, {
        list.len() <= idx * 1000;
    })
    .unwrap_err();
    assert!(e.report().contains("not bounded"), "{e}");
    randomize_with!(x, {
        idx <= 2;
        list.len() <= idx * 3;
    })
    .unwrap();
    assert!(x.list.len() <= x.idx as usize * 3);
    // A length defined in both branches of an `if`: by its values' range,
    // within the limit or not.
    let e = randomize_with!(x, {
        if idx < 100 {
            list.len() == 2;
        } else {
            list.len() == idx * 1000;
        }
    })
    .unwrap_err();
    assert!(e.report().contains("not bounded"), "{e}");
    randomize_with!(x, {
        if idx < 2 {
            list.len() == idx + 2;
        } else {
            list.len() == 1;
        }
    })
    .unwrap();
    assert_eq!(x.list.len(), if x.idx < 2 { x.idx as usize + 2 } else { 1 });
    x.constraint_on(Arrays::SIZES);
    let e = randomize_with!(x, {
        fixed[4] == 0;
    })
    .unwrap_err();
    assert!(e.report().contains("index 4 is outside"), "{e}");
}

// ---- nested objects ----

#[randomize]
#[derive(Default, Debug, Clone)]
struct Delay {
    #[rand]
    min: u8,
    #[rand]
    max: u8,
}

#[constraints]
impl Delay {
    fn order() {
        min <= max;
        max < 20;
    }
}

#[randomize]
#[derive(Default, Debug)]
struct Packet {
    #[rand]
    delay: Delay,
    #[rand]
    beats: Vec<Delay>,
    cfg: Delay,
    #[rand]
    len: u8,
}

#[constraints]
impl Packet {
    fn shape() {
        delay.min > 5;
        beats.len() == len;
        len.inside([1..=3]);
        for i in 0..beats.len() {
            beats[i].max == delay.max;
        }
        len <= cfg.max;
    }
}

#[test]
fn nested_objects_are_solved_together() {
    set_seed(10);
    let mut p = Packet {
        cfg: Delay {
            min: 0,
            max: 2,
            ..Default::default()
        },
        ..Default::default()
    };
    for _ in 0..50 {
        p.randomize().unwrap();
        assert!(p.delay.min > 5 && p.delay.min <= p.delay.max && p.delay.max < 20);
        assert_eq!(p.beats.len(), p.len as usize);
        assert!(p.len >= 1 && p.len <= 2);
        for d in &p.beats {
            assert_eq!(d.max, p.delay.max);
            assert!(d.min <= d.max);
        }
        assert_eq!((p.cfg.min, p.cfg.max), (0, 2), "state is not randomized");
    }
    p.delay.constraint_off(Delay::ORDER);
    let mut seen = false;
    for _ in 0..100 {
        p.randomize().unwrap();
        seen |= p.delay.min > p.delay.max;
    }
    assert!(seen, "the nested object's own constraint is off");
}

// ---- hooks, soft, dist, solve_order ----

#[randomize]
#[derive(Default)]
struct Hooked {
    #[rand]
    x: u8,
    pre_calls: u32,
    post_x: u8,
}

#[constraints]
impl Hooked {
    fn soft_small() {
        soft(x < 10);
    }
    #[pre_randomize]
    fn pre(&mut self) {
        self.pre_calls += 1;
    }
    #[post_randomize]
    fn post(&mut self) {
        self.post_x = self.x;
    }
}

#[test]
fn hooks_and_soft() {
    set_seed(11);
    let mut h = Hooked::default();
    h.randomize().unwrap();
    assert!(h.x < 10);
    assert_eq!(h.pre_calls, 1);
    assert_eq!(h.post_x, h.x);
    randomize_with!(h, {
        x > 100;
    })
    .unwrap();
    assert!(h.x > 100, "the hard constraint wins");
    randomize_with!(h, {
        soft(x == 50);
    })
    .unwrap();
    assert_eq!(h.x, 50, "a later soft wins over an earlier one");
}

#[randomize]
#[derive(Default)]
struct Dist {
    #[rand]
    x: u8,
    #[rand]
    y: u8,
}

#[test]
fn dist_weights() {
    set_seed(12);
    let mut d = Dist::default();
    let mut zero = 0;
    let mut low = 0;
    let n = 2000;
    for _ in 0..n {
        randomize_with!(d, {
            dist!(x, 0 => each 1, 1..=3 => total 3);
        })
        .unwrap();
        assert!(d.x <= 3);
        if d.x == 0 {
            zero += 1;
        } else {
            low += 1;
        }
    }
    // 1 : 3
    assert!((350..650).contains(&zero), "zero {zero} of {n}");
    assert!(low > zero);
}

// A variable bound alone by constants is drawn from its domain, without
// the SAT solver; the results are those of the solver's path.
#[test]
fn variables_alone() {
    set_seed(14);
    let mut d = Dist::default();
    let (mut low, n) = (0, 2000);
    for _ in 0..n {
        randomize_with!(d, {
            dist!(x, 0 => each 6, 1..=3 => total 3, 6..=10 => total 1);
            x != 0;
            y.inside([1, 5..=7]);
            y != 6;
        })
        .unwrap();
        assert!((1..=3).contains(&d.x) || (6..=10).contains(&d.x), "{}", d.x);
        assert!([1, 5, 7].contains(&d.y), "{}", d.y);
        low += (d.x <= 3) as u32;
    }
    // The `dist` among the values left: 3 : 1.
    assert!((1350..1650).contains(&low), "low {low} of {n}");
    // Soft constraints, kept where they fit.
    randomize_with!(d, {
        x < 10;
        soft(x == 50);
        soft(x == 4);
        y > 200;
        soft(!y.inside([201..=255]));
    })
    .unwrap();
    assert_eq!(d.x, 4);
    assert!(d.y > 200);
    // No value: the report names the constraints.
    let e = randomize_with!(d, {
        x < 3;
        x > 5;
    })
    .unwrap_err();
    assert_eq!(e.kind(), RandErrorKind::Unsatisfiable);
    let r = e.report();
    assert!(r.contains("x < 3") && r.contains("x > 5"), "{r}");
}

#[test]
fn solve_order_spreads_the_first_variable() {
    set_seed(13);
    let mut d = Dist::default();
    let mut zeros = 0;
    for _ in 0..400 {
        randomize_with!(d, {
            x.inside([0, 1]);
            if x == 0 {
                y == 0;
            }
            solve_order([x], [y]);
        })
        .unwrap();
        zeros += (d.x == 0) as u32;
    }
    assert!(
        (120..280).contains(&zeros),
        "x == 0 about half the time: {zeros}"
    );
}

#[test]
fn solve_order_on_a_variable_alone() {
    set_seed(15);
    let mut d = Dist::default();
    let mut xs = HashSet::new();
    for _ in 0..100 {
        randomize_with!(d, {
            x < 4;
            y > 10;
            solve_order([x], [y]);
        })
        .unwrap();
        assert!(d.x < 4 && d.y > 10);
        xs.insert(d.x);
    }
    assert_eq!(xs.len(), 4, "every value of x: {xs:?}");
}

#[test]
fn solve_order_fixes_the_first_group_for_arrays() {
    set_seed(17);
    let mut x = Arrays::default();
    let mut fours = 0;
    for _ in 0..100 {
        randomize_with!(x, {
            idx.inside([2..=5]);
            list.len() == idx;
            if idx == 4 {
                for i in 0..list.len() {
                    list[i] == i * 3;
                }
            }
            solve_order([idx], [list]);
        })
        .unwrap();
        assert_eq!(x.list.len(), x.idx as usize);
        if x.idx == 4 {
            assert_eq!(x.list, vec![0, 3, 6, 9]);
            fours += 1;
        }
    }
    assert!(fours > 10, "idx == 4 drawn: {fours}");
}

/// A `Vec` and a scalar, constrained only where used.
#[randomize]
#[derive(Default, Debug)]
struct ListIdx {
    #[rand]
    list: Vec<u8>,
    #[rand]
    idx: u8,
}

#[test]
fn solve_order_takes_a_vec_before_a_scalar() {
    set_seed(22);
    let mut x = ListIdx::default();
    // Unordered, `list[0] < 128` holds about 1 time in 9 (`idx` has one
    // value there, eight otherwise); its elements first, about half.
    let mut lows = 0;
    for _ in 0..200 {
        randomize_with!(x, {
            list.len() == 2;
            idx < 8;
            if list[0] < 128 {
                idx == 0;
            }
            solve_order([list], [idx]);
        })
        .unwrap();
        assert!(x.list[0] >= 128 || x.idx == 0, "{x:?}");
        lows += (x.list[0] < 128) as u32;
    }
    assert!(
        (60..140).contains(&lows),
        "list[0] < 128 about half the time: {lows}"
    );
}

/// A fixed-size array and a scalar, constrained only where used.
#[randomize]
#[derive(Default, Debug)]
struct FixedIdx {
    #[rand]
    fixed: [u8; 4],
    #[rand]
    idx: u8,
}

#[test]
fn solve_order_takes_a_fixed_size_array_as_its_elements() {
    set_seed(18);
    let mut x = FixedIdx::default();
    // Unordered, `idx == 0` is one solution against 2^32: about never.
    let (mut zeros, mut lows) = (0, 0);
    for _ in 0..200 {
        randomize_with!(x, {
            idx.inside([0, 1]);
            if idx == 0 {
                for v in fixed {
                    v == 0;
                }
            }
            solve_order([idx], [fixed]);
        })
        .unwrap();
        if x.idx == 0 {
            assert_eq!(x.fixed, [0; 4]);
            zeros += 1;
        }
        // The array first: its elements chosen together, then `idx`.
        randomize_with!(x, {
            idx < 8;
            if fixed[0] < 128 {
                idx == 0;
            }
            solve_order([fixed], [idx]);
        })
        .unwrap();
        lows += (x.fixed[0] < 128) as u32;
    }
    assert!(
        (60..140).contains(&zeros),
        "idx == 0 about half the time: {zeros}"
    );
    assert!(
        (60..140).contains(&lows),
        "fixed[0] < 128 about half the time: {lows}"
    );
}

/// `solve_order` as a constraint function, imported from a module (with
/// what tells its callers it has one).
#[cfg(feature = "stats")]
mod order_fns {
    use verald_random::constraint_fn;

    #[constraint_fn]
    pub fn chosen_before(first: u8, then: u8) {
        solve_order([first], [then]);
    }
}

#[cfg(feature = "stats")]
use order_fns::chosen_before;

#[constraints(for FixedIdx)]
struct IdxFirst;

#[constraints(for FixedIdx)]
impl IdxFirst {
    fn idx_first() {
        solve_order([idx], [fixed]);
    }
}

/// `FixedIdx` with its own `solve_order`.
#[randomize]
#[derive(Default, Debug)]
struct OrderedFixed {
    #[rand]
    fixed: [u8; 4],
    #[rand]
    idx: u8,
}

#[constraints]
impl OrderedFixed {
    fn idx_first() {
        solve_order([idx], [fixed]);
    }
}

/// Hold a random object with a `solve_order`, and one without.
#[randomize]
#[derive(Default, Debug)]
struct HoldsOrdered {
    #[rand]
    inner: OrderedFixed,
}

#[randomize]
#[derive(Default, Debug)]
struct HoldsUnordered {
    #[rand]
    inner: FixedIdx,
}

/// A type with arrays but no `Vec` is built without its elements first
/// only where a `solve_order` may choose scalars before them: one in its
/// type's constraints, a set, the call's or a nested object's.
#[cfg(feature = "stats")]
#[test]
fn arrays_solved_first_without_elements_only_with_a_solve_order() {
    use verald_random::stats;
    set_seed(35);
    let size_builds = |f: &mut dyn FnMut()| {
        stats::reset();
        f();
        stats::take().get("ir size").calls
    };
    let mut x = FixedIdx::default();
    assert_eq!(size_builds(&mut || x.randomize().unwrap()), 0, "none");
    assert_eq!(
        size_builds(&mut || randomize_with!(x, {
            solve_order([idx], [fixed]);
        })
        .unwrap()),
        1,
        "inline"
    );
    assert_eq!(
        size_builds(&mut || randomize_with!(x, {
            chosen_before(idx, fixed[0]);
        })
        .unwrap()),
        1,
        "a constraint function"
    );
    assert_eq!(
        size_builds(&mut || x.randomize_with(IdxFirst).unwrap()),
        1,
        "a set for the call"
    );
    let mut x = FixedIdx::default().with_constraints(IdxFirst);
    assert_eq!(
        size_builds(&mut || x.randomize().unwrap()),
        1,
        "an attached set"
    );
    let mut x = OrderedFixed::default();
    assert_eq!(size_builds(&mut || x.randomize().unwrap()), 1, "the type's");
    let mut x = HoldsOrdered::default();
    assert_eq!(
        size_builds(&mut || x.randomize().unwrap()),
        1,
        "a nested object's"
    );
    let mut x = HoldsUnordered::default();
    assert_eq!(
        size_builds(&mut || x.randomize().unwrap()),
        0,
        "a nested object without"
    );
}

#[test]
fn a_choice_leaving_the_elements_no_solution_is_drawn_again() {
    set_seed(21);
    let mut x = FixedIdx::default();
    let mut counts = [0u32; 4];
    for _ in 0..300 {
        // `idx == 0` leaves the elements no solution: chosen without them
        // (the size phase), it is drawn again, so that the others stay as
        // likely.
        randomize_with!(x, {
            idx < 4;
            for v in fixed {
                v < idx;
            }
            solve_order([idx], [fixed]);
        })
        .unwrap();
        assert!(x.idx != 0 && x.fixed.iter().all(|v| *v < x.idx), "{x:?}");
        counts[x.idx as usize] += 1;
    }
    assert!(
        counts[1..].iter().all(|c| (70..130).contains(c)),
        "idx uniform over 1..4: {counts:?}"
    );
}

/// Variables for the errors of `solve_order`.
#[randomize]
#[derive(Clone, Debug, Default)]
struct Five {
    #[rand]
    a: u8,
    #[rand]
    b: u8,
    #[rand]
    c: u8,
    #[rand]
    d: u8,
    #[rand]
    e: u8,
}

fn order_error(r: Result<(), verald_random::RandError>, text: &str) {
    let e = r.unwrap_err();
    assert_eq!(e.kind(), RandErrorKind::Invalid);
    assert!(e.report().contains(text), "{e}");
}

#[test]
fn solve_order_errors() {
    set_seed(19);
    let mut f = Five::default();
    order_error(
        randomize_with!(f, {
            solve_order([a], [a]);
        }),
        "`solve_order` puts `a` in two groups",
    );
    order_error(
        randomize_with!(f, {
            solve_order([a], [b]);
            solve_order([a, b], [c]);
        }),
        "`a` and `b` are chosen in order by one `solve_order` and together by another",
    );
    order_error(
        randomize_with!(f, {
            solve_order([a], [b], [c]);
            solve_order([c], [a]);
        }),
        "order in a cycle: [`a`] before [`b`] before [`c`] before [`a`]",
    );
    // `b` and `d` unordered, tied through `e`, which no group names.
    let e = randomize_with!(f, {
        solve_order([a], [b]);
        solve_order([c], [d]);
        b < e;
        e < d;
    })
    .unwrap_err();
    assert_eq!(e.kind(), RandErrorKind::Invalid);
    let r = e.report();
    assert!(
        r.contains("`solve_order` leaves [`b`] and [`d`] unordered, but the constraints tie them")
            && r.contains("b < e")
            && r.contains("e < d"),
        "{r}"
    );
}

#[test]
fn solve_order_takes_unordered_groups_untied() {
    set_seed(20);
    let mut f = Five::default();
    for _ in 0..50 {
        // `b` and `c` unordered, tied only through `a`, chosen before both;
        // `d` tied to nothing.
        randomize_with!(f, {
            solve_order([a], [b]);
            solve_order([a], [c]);
            solve_order([d], [b]);
            a < 100;
            b > a;
            c > a;
        })
        .unwrap();
        assert!(f.a < 100 && f.b > f.a && f.c > f.a);
    }
}

#[test]
fn constant_shifts_alone() {
    set_seed(18);
    let (mut u, mut s) = (0u16, 0i8);
    for _ in 0..200 {
        std_randomize!([u, s], {
            u >> 4 == 3;
            s >> 2 < -1;
            s >> 9 == -1;
        })
        .unwrap();
        assert!((48..=63).contains(&u), "{u}");
        assert!(s <= -5, "{s}");
    }
    // A shift past the width leaves 0, or -1 for a negative value.
    std_randomize!([u], {
        u >> 16 == 0;
        u > 65000;
    })
    .unwrap();
    assert!(u > 65000);
    assert!(
        std_randomize!([u], {
            u >> 20 != 0;
        })
        .is_err()
    );
}

// ---- constraint functions ----

#[constraint_fn]
fn aligned(addr: u32, size: u32) -> bool {
    addr % size == 0
}

#[constraint_fn]
fn bytes(len: u8, size: u8) -> u16 {
    ((len as u16) + 1) << size
}

#[constraint_fn]
fn in_window(v: u32) -> bool {
    (v <= 100 || v < 200) && aligned(v, 2)
}

#[randomize]
#[derive(Default)]
struct Req {
    #[rand]
    addr: u32,
    #[rand]
    len: u8,
    #[rand]
    size: u8,
}

#[constraints]
impl Req {
    fn align() {
        aligned(addr, 16);
        size < 4;
    }
    fn limit() {
        bytes(len, size) <= 64;
        in_window(addr);
    }
}

#[test]
fn constraint_functions_expand() {
    set_seed(14);
    let mut r = Req::default();
    for _ in 0..100 {
        r.randomize().unwrap();
        assert_eq!(r.addr % 16, 0);
        assert!(((r.len as u32 + 1) << r.size) <= 64);
        assert!(r.addr <= 100 || r.addr < 200);
    }
    randomize_with!(r, {
        !aligned(addr, 32);
    })
    .unwrap();
    assert_eq!(r.addr % 32, 16);
}

// A constraint function returning nothing: its items, `dist!` and `soft`
// among them, join the caller's.
#[constraint_fn]
fn delay(d: u32, min: u32, mid: u32, max: u32, weight_short: u32, weight_long: u32) {
    if max > min {
        dist!(d, min..=mid => total weight_short, (mid + 1)..=max => total weight_long);
    } else {
        d == min;
    }
}

#[constraint_fn]
fn small_by_default(v: u32) {
    soft(v < 4);
}

#[constraint_fn]
fn delays(d: u32, max: u32) {
    delay(d, 0, 2, max, 0, 1);
    small_by_default(d);
}

#[randomize(context = Delays)]
#[derive(Default)]
struct Timed {
    #[rand]
    start: u32,
    #[rand]
    beats: Vec<u32>,
    #[rand]
    soft_one: u32,
}

struct Delays {
    max: u32,
    weight_long: u32,
}

#[constraints]
impl Timed {
    fn delays() {
        delay(start, 0, 2, { context.max }, 1, { context.weight_long });
        beats.len() == 4;
        for i in 0..beats.len() {
            delay(beats[i], 5, 5, 5, 1, 1);
        }
        small_by_default(soft_one);
    }
}

#[randomize]
#[derive(Default)]
struct Nested {
    #[rand]
    d: u32,
}

#[constraints]
impl Nested {
    fn nested() {
        delays(d, 9);
    }
}

#[test]
fn constraint_functions_returning_nothing() {
    set_seed(21);
    let mut t = Timed::default();
    let long_only = Delays {
        max: 10,
        weight_long: 1,
    };
    let mut short = 0;
    for _ in 0..200 {
        t.randomize(&long_only).unwrap();
        assert!(t.start <= 10);
        short += (t.start <= 2) as u32;
        assert_eq!(t.beats, [5, 5, 5, 5]);
        assert!(t.soft_one < 4);
    }
    // Both parts weigh 1: about half short.
    assert!((60..140).contains(&short), "{short}");
    // A part weighing 0 is never drawn.
    let no_long = Delays {
        max: 10,
        weight_long: 0,
    };
    for _ in 0..50 {
        t.randomize(&no_long).unwrap();
        assert!(t.start <= 2);
    }
    // Inline constraints add to them; a `soft` gives way.
    randomize_with!(t, &long_only, {
        start == 7;
        soft_one == 9;
    })
    .unwrap();
    assert_eq!((t.start, t.soft_one), (7, 9));
    // Nested: the items of the inner functions join the caller's too.
    let mut n = Nested::default();
    for _ in 0..50 {
        n.randomize().unwrap();
        assert!((3..=9).contains(&n.d) && n.d < 4);
    }
}

// `#[constant]` parameters: Rust values, read as constants.
struct Window {
    lo: u32,
    his: [u32; 2],
    on: bool,
}

#[constraint_fn]
fn in_window_of(v: u32, #[constant] w: Window) {
    if w.on {
        v >= w.lo;
        v <= w.his[1];
        v != { w.his[0] };
    } else {
        v == 0;
    }
}

#[constraint_fn]
fn in_window_of_by(v: u32, #[constant] n: u32, #[constant] w: Window) {
    in_window_of(v, w);
    for i in 0..n {
        v != w.lo + i;
    }
}

#[constraint_fn]
fn above(v: u32, #[constant] w: Window) -> bool {
    v > w.his[1]
}

#[randomize(context = Window)]
#[derive(Default)]
struct Windowed {
    #[rand]
    one: u32,
    #[rand]
    many: u32,
    #[rand]
    over: u32,
}

#[constraints]
impl Windowed {
    fn windows() {
        in_window_of(one, context);
        in_window_of_by(many, { 2 }, context);
        above(over, context);
        over < { context.his[1] + 3 };
    }
}

#[test]
fn const_parameters() {
    set_seed(5);
    let w = Window {
        lo: 4,
        his: [6, 8],
        on: true,
    };
    let mut x = Windowed::default();
    for _ in 0..100 {
        x.randomize(&w).unwrap();
        assert!((4..=8).contains(&x.one) && x.one != 6, "{}", x.one);
        assert!([7, 8].contains(&x.many), "{}", x.many);
        assert!((9..11).contains(&x.over));
    }
    let off = Window { on: false, ..w };
    x.randomize(&off).unwrap();
    assert_eq!(x.one, 0);
    // From `std_randomize!`: a local given as `{ }`, by reference.
    let mut v = 0u32;
    std_randomize!([v], {
        in_window_of(v, { &w });
    })
    .unwrap();
    assert!((4..=8).contains(&v) && v != 6);
}

// `let` names an expression in constraints.
#[constraint_fn]
fn fits(len: u8, size: u8) -> bool {
    let bytes: u16 = ((len as u16) + 1) << size;
    bytes <= 64 && bytes % 8 == 0
}

#[constraint_fn]
fn within(v: u32, lo: u32, span: u32) {
    let hi = lo + span;
    v >= lo;
    v <= hi;
}

#[randomize]
#[derive(Default)]
struct Lets {
    #[rand]
    len: u8,
    #[rand]
    size: u8,
    #[rand]
    a: u32,
    #[rand]
    b: u32,
}

#[constraints]
impl Lets {
    fn c() {
        fits(len, size);
        size < 4;
        within(a, 10, 5);
        let sum = a + b;
        if sum > 20 {
            let half = sum / 2;
            b <= half;
        }
        sum < 40;
    }
}

#[test]
fn lets_name_expressions() {
    set_seed(22);
    let mut l = Lets::default();
    for _ in 0..100 {
        l.randomize().unwrap();
        let bytes = (l.len as u32 + 1) << l.size;
        assert!(bytes <= 64 && bytes.is_multiple_of(8), "{bytes}");
        assert!((10..=15).contains(&l.a));
        let sum = l.a + l.b;
        assert!(sum < 40);
        if sum > 20 {
            assert!(l.b <= sum / 2);
        }
    }
    randomize_with!(l, {
        let total = a + b;
        total == 30;
    })
    .unwrap();
    assert_eq!(l.a + l.b, 30);
}

// ---- wide values ----

#[randomize]
#[derive(Default)]
struct Wide {
    #[rand(width = 200)]
    w: U256,
    #[rand]
    s: I256,
}

#[test]
fn wide_values() {
    set_seed(15);
    let mut w = Wide::default();
    for _ in 0..20 {
        randomize_with!(w, {
            w > { n!(1U256) << 199u32 };
            (w & 0xff) == 0x5a;
            s < { -(n!(1I256) << 200u32) };
        })
        .unwrap();
        // 200 bits wide, the top one set
        assert_eq!(w.w.leading_zeros(), 56);
        assert_eq!(w.w & n!(0xffU256), n!(0x5aU256));
        assert!(w.s < -(n!(1I256) << 200u32));
    }
}

#[randomize]
#[derive(Default)]
struct TooWide {
    #[rand(width = 300)]
    w: U256,
}

#[test]
fn a_width_beyond_the_type_is_an_error() {
    assert!(TooWide::default().randomize().is_err());
}

// ---- literals ----

#[randomize]
#[derive(Clone, Debug, Default)]
struct Lits {
    #[rand]
    a: u8,
    #[rand]
    b: u16,
    #[rand]
    size: u8,
    #[rand]
    addr: u64,
    #[rand]
    strb: u128,
}

#[constraints]
impl Lits {
    fn c() {
        size <= 7;
        addr >> 32 == 0;
    }
}

#[test]
fn literals_take_the_type_they_meet() {
    // As Rust infers them: an unsuffixed literal takes the type of the
    // operand it meets, a suffixed one is of its suffix's type.
    set_seed(21);
    let mut x = Lits::default();
    randomize_with!(x, {
        a == bit_not(0);
        b == bit_not(0u8);
    })
    .unwrap();
    assert_eq!((x.a, x.b), (255, 255));
    randomize_with!(x, {
        let m: u8 = bit_not(1);
        a == m;
        strb == 1 << 100;
    })
    .unwrap();
    assert_eq!((x.a, x.strb), (254, 1 << 100));
    // An address aligned to a size, the shifted literal of the address's
    // type: every size has a solution.
    for _ in 0..50 {
        randomize_with!(x, {
            addr % (1 << size) == 0;
            addr & ((1 << size) - 1) == 0;
        })
        .unwrap();
        assert_eq!(x.addr % (1 << x.size), 0);
    }
    randomize_with!(x, {
        size == 3;
        addr == 8;
        addr % (1u64 << size) == 0;
    })
    .unwrap();
    // Literals meeting no typed operand are `u64`s.
    randomize_with!(x, {
        (1 << 63) >> 63 == 1;
        (1 << 64) >> 64 == 0;
        bit_not(0) == 0xffff_ffff_ffff_ffff;
    })
    .unwrap();
}

// ---- other facilities ----

#[test]
fn std_randomize_randcase_urandom() {
    set_seed(16);
    let mut x: u8 = 0;
    let mut y: u16 = 0;
    for _ in 0..50 {
        std_randomize!([x, y], {
            x < 10;
            y == x * 3;
        })
        .unwrap();
        assert!(x < 10);
        assert_eq!(y, x as u16 * 3);
    }
    let mut hits = [0u32; 2];
    for _ in 0..1000 {
        randcase! {
            1 => hits[0] += 1,
            3 => hits[1] += 1,
            0 => panic!("zero weight"),
        }
    }
    assert!((150..350).contains(&hits[0]), "{hits:?}");
    for _ in 0..100 {
        let v = urandom_range(10, 3);
        assert!((3..=10).contains(&v));
    }
}

// ---- the SAT solver's XORs ----

/// Wide data under a mask, which the draw all at once seldom keeps: drawn
/// by the SAT solver, with random XORs.
#[randomize]
#[derive(Clone, Debug, Default)]
struct Masked {
    #[rand]
    mask: U256,
    #[rand]
    data: U256,
}

#[constraints]
impl Masked {
    fn c() {
        mask != 0;
        data & mask == data;
    }
}

/// Five draws of an object seeded by `seed`, each after one of another
/// object's where `other`.
fn masked_draws(seed: u64, other: bool) -> Vec<(U256, U256)> {
    let mut m = Masked::default();
    m.srandom(seed);
    let mut o = Masked::default();
    o.srandom(seed + 100);
    (0..5)
        .map(|_| {
            if other {
                o.randomize().unwrap();
            }
            m.randomize().unwrap();
            assert!(m.mask != n!(0U256) && m.data & m.mask == m.data);
            (m.mask, m.data)
        })
        .collect()
}

/// The values a seed gives through the SAT solver depend on the object's
/// own calls only: not on the calls before, nor on another object's.
#[test]
fn sat_values_reproduce_whatever_else_is_drawn() {
    let x = masked_draws(3, false);
    assert_eq!(x, masked_draws(3, false));
    assert_eq!(x, masked_draws(3, true));
    assert_ne!(x, masked_draws(4, false));
    // Drawn by the SAT solver with the XORs: without them, other values.
    verald_random::set_xor_limit(0);
    let plain = masked_draws(3, false);
    verald_random::set_xor_limit(16);
    assert_ne!(x, plain);
}
