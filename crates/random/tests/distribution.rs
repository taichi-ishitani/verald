//! The distribution of the solver's values: how far each pattern's values
//! stray from a uniform distribution over the values allowed.
//!
//! A variable with a few values is checked by Pearson's chi-squared
//! statistic over its values, a wide one by the share of ones in each
//! bit. The seeds are fixed, so a result does not change from run to run;
//! the limits are loose (about five standard deviations), so that a
//! change in the solver's draws does not fail a uniform pattern by chance.
//! The patterns the solver does not yet spread uniformly are ignored, with
//! the reason; run them with
//! `cargo test --release -p verald-random --test distribution -- --ignored`
//! (in a debug build they take minutes).

mod patterns;

use verald_random::randomize_with;

use std::collections::BTreeMap;

use patterns::{Aligned, Alone, Array, Cmd, Div, Narrow, Pair, Req, ReqOrder, Spans, Sum, SumTied};

/// Counts of the values seen.
#[derive(Default)]
struct Counts<T: Ord>(BTreeMap<T, u64>);

impl<T: Ord + std::fmt::Debug> Counts<T> {
    fn add(&mut self, v: T) {
        *self.0.entry(v).or_default() += 1;
    }

    /// Checks the counts against a uniform distribution over `values`:
    /// no value outside them, and Pearson's statistic within the limit.
    fn assert_uniform(&self, name: &str, values: impl IntoIterator<Item = T>) {
        let values: Vec<T> = values.into_iter().collect();
        let extra: Vec<&T> = self.0.keys().filter(|v| !values.contains(v)).collect();
        assert!(
            extra.is_empty(),
            "{name}: values outside the range: {extra:?}"
        );
        let n: u64 = self.0.values().sum();
        let expected = n as f64 / values.len() as f64;
        let chi2: f64 = values
            .iter()
            .map(|v| {
                let c = self.0.get(v).copied().unwrap_or(0) as f64;
                (c - expected).powi(2) / expected
            })
            .sum();
        let df = (values.len() - 1) as f64;
        let limit = df + 5.0 * (2.0 * df).sqrt();
        assert!(
            chi2 <= limit,
            "{name}: chi-squared {chi2:.1} over the limit {limit:.1} (df {df}); counts {:?}",
            self.0
        );
    }
}

/// The shares of ones in the bits of a wide variable.
struct Bits {
    ones: Vec<u64>,
    n: u64,
}

impl Bits {
    fn new(width: usize) -> Bits {
        Bits {
            ones: vec![0; width],
            n: 0,
        }
    }

    fn add(&mut self, v: u64) {
        for (i, o) in self.ones.iter_mut().enumerate() {
            *o += (v >> i) & 1;
        }
        self.n += 1;
    }

    /// Checks that each bit is one about half the time.
    fn assert_uniform(&self, name: &str) {
        let n = self.n as f64;
        let limit = 5.0 * (0.25 / n).sqrt();
        let shares: Vec<f64> = self.ones.iter().map(|o| *o as f64 / n).collect();
        let bad: Vec<(usize, f64)> = shares
            .iter()
            .copied()
            .enumerate()
            .filter(|(_, s)| (s - 0.5).abs() > limit)
            .collect();
        assert!(
            bad.is_empty(),
            "{name}: bits whose share of ones strays more than {limit:.3} from 0.5: {bad:?}"
        );
    }
}

#[test]
fn alone_is_uniform() {
    let mut o = Alone::default();
    o.srandom(1);
    let mut len = Counts::default();
    for _ in 0..3200 {
        o.randomize().unwrap();
        len.add(o.len);
    }
    len.assert_uniform("len", 1..=32);
}

#[test]
fn narrow_is_uniform() {
    let mut o = Narrow::default();
    o.srandom(1);
    let mut len = Counts::default();
    for _ in 0..3200 {
        o.randomize().unwrap();
        len.add(o.len);
    }
    len.assert_uniform("len", 1..=32);
}

#[test]
fn div_is_uniform() {
    let mut o = Div::default();
    o.srandom(1);
    let mut y = Counts::default();
    let mut x = Bits::new(12);
    for _ in 0..800 {
        o.randomize().unwrap();
        y.add(o.y);
        x.add(o.x as u64);
    }
    y.assert_uniform("y", 1..=16);
    x.assert_uniform("x");
}

#[test]
fn sum_is_uniform() {
    let mut o = Sum::new();
    o.srandom(1);
    let mut size = Counts::default();
    for _ in 0..2560 {
        o.randomize().unwrap();
        assert_eq!(o.addr + o.size, 0x1000);
        size.add(o.size);
    }
    size.assert_uniform("size", 1..=256);
}

#[test]
fn sum_tied_is_uniform() {
    let mut o = SumTied::default();
    o.srandom(1);
    let mut c = Counts::default();
    for _ in 0..1000 {
        o.randomize().unwrap();
        c.add(o.c);
    }
    c.assert_uniform("c", 51..=100);
}

#[test]
fn pair_is_uniform() {
    let mut o = Pair::default();
    o.srandom(1);
    let mut pairs = Counts::default();
    for _ in 0..1400 {
        o.randomize().unwrap();
        pairs.add((o.x, o.y));
    }
    let all = (0..8u8).flat_map(|x| (x + 1..8).map(move |y| (x, y)));
    pairs.assert_uniform("(x, y)", all);
}

/// The elements of a loop solved one by one, by its template: each
/// element's pair uniform, and the length too.
#[test]
fn loop_elements_are_uniform() {
    let mut o = Spans::default();
    o.srandom(1);
    let (mut pairs, mut lens) = (Counts::default(), Counts::default());
    for _ in 0..800 {
        o.randomize().unwrap();
        lens.add(o.spans.len());
        for s in &o.spans {
            pairs.add((s.lo, s.hi));
        }
    }
    let all = (0..8u8).flat_map(|lo| (lo + 1..8).map(move |hi| (lo, hi)));
    pairs.assert_uniform("(lo, hi)", all);
    lens.assert_uniform("len", 1..=4);
}

#[test]
fn pair_in_order_is_uniform_given_the_first() {
    // `x` first: uniform over 0..=6; `y`, given `x`, uniform over
    // `x + 1..=7`.
    let mut o = Pair::default();
    o.srandom(1);
    let mut xs = Counts::default();
    let mut ys: Vec<Counts<u8>> = (0..7).map(|_| Counts::default()).collect();
    for _ in 0..2800 {
        randomize_with!(o, {
            solve_before([x], [y]);
        })
        .unwrap();
        xs.add(o.x);
        ys[o.x as usize].add(o.y);
    }
    xs.assert_uniform("x", 0..7);
    for x in [0u8, 3] {
        ys[x as usize].assert_uniform(&format!("y given x == {x}"), x + 1..8);
    }
}

#[test]
fn aligned_size_first_is_uniform() {
    // The size first: uniform over 0..=7, and the address aligned to it.
    let mut o = Aligned::default();
    o.srandom(1);
    let mut sizes = Counts::default();
    for _ in 0..1600 {
        o.randomize_size_first();
        sizes.add(o.size);
        assert_eq!(o.addr % (1 << o.size), 0, "{o:?}");
        assert!(o.addr >> 32 == 0);
    }
    sizes.assert_uniform("size", 0..8);
}

/// A first side whose values leave solutions of very different sizes: one
/// a single `y`, which the draw all at once misses every time, the others
/// a few percent of `y`'s values.
#[verald_random::randomize]
#[derive(Clone, Debug, Default)]
struct Skewed {
    #[rand]
    x: u8,
    #[rand]
    y: u16,
}

#[verald_random::constraints]
impl Skewed {
    fn c() {
        x < 4;
        if x == 0 {
            y == 1234;
        } else {
            y < 2000;
        }
    }
}

#[test]
fn first_side_is_uniform_however_narrow_its_solutions() {
    // `x` first: uniform over 0..4, though the rest is not drawn all at
    // once for `x == 0` (it is checked by the SAT solver instead).
    let mut o = Skewed::default();
    o.srandom(1);
    let mut xs = Counts::default();
    for _ in 0..2000 {
        randomize_with!(o, {
            solve_before([x], [y]);
        })
        .unwrap();
        xs.add(o.x);
        assert!(if o.x == 0 { o.y == 1234 } else { o.y < 2000 });
    }
    xs.assert_uniform("x", 0..4);
}

/// First sides some of whose choices leave no solution, out of their
/// domains' sight (under an `if`), and a rest the draw all at once misses
/// (one value of `y` in a thousand): solved by circuits with the choices
/// as constants.
#[verald_random::randomize]
#[derive(Clone, Debug, Default)]
struct Holes {
    #[rand]
    x: u8,
    #[rand]
    z: u8,
    #[rand]
    y: u16,
}

#[verald_random::constraints]
impl Holes {
    fn c() {
        x < 4;
        z < 4;
        y % 1000 == 7;
        if x == 1 {
            y < 10;
            y > 20;
        }
        if x + z == 5 {
            y < 10;
            y > 20;
        }
    }
}

#[test]
fn choices_without_a_solution_are_drawn_again() {
    // `x` uniform over those with a solution (0, 2, 3), and `z` given `x`
    // over those with one (`x + z != 5`).
    let mut o = Holes::default();
    o.srandom(1);
    let mut xs = Counts::default();
    let mut zs: Vec<Counts<u8>> = (0..4).map(|_| Counts::default()).collect();
    for _ in 0..3000 {
        randomize_with!(o, {
            solve_before([x, z], [y]);
        })
        .unwrap();
        assert_eq!(o.y % 1000, 7);
        xs.add(o.x);
        zs[o.x as usize].add(o.z);
    }
    xs.assert_uniform("x", [0, 2, 3]);
    zs[2].assert_uniform("z given x == 2", [0, 1, 2]);
    zs[3].assert_uniform("z given x == 3", [0, 1, 3]);
}

#[test]
fn array_length_is_uniform() {
    // The elements' constraints off: only the length is looked at here.
    let mut o = Array::default();
    o.constraint_off(Array::INCREASING);
    o.srandom(1);
    let mut len = Counts::default();
    for _ in 0..1600 {
        o.randomize().unwrap();
        len.add(o.list.len());
    }
    len.assert_uniform("list.len()", 1..=16);
}

/// `Req` in an order: the command and `id` (tied to nothing) uniform, and
/// the variables the order chooses uniformly. Without an order, every
/// solution is equally likely, and one is given by its command, `id`,
/// address and length, so these are uniform each; with the beats first
/// (`Before1`), the beats are, and the length is not (a beat count stands
/// for more lengths or fewer); with the address and the length first
/// (`Before2`), these are.
fn req_is_uniform(order: ReqOrder) {
    let mut o = Req::default();
    o.srandom(1);
    let mut cmd = Counts::default();
    let mut id = Counts::default();
    let mut len = Counts::default();
    let mut beats = Counts::default();
    let mut addr = Bits::new(32);
    for _ in 0..1600 {
        o.randomize_in(order);
        cmd.add(o.cmd);
        id.add(o.id);
        len.add(o.len);
        beats.add(o.beats);
        addr.add(o.addr);
    }
    use Cmd::*;
    let cmds = [
        Read, Write, WriteNp, Broadcast, Atomic, AtomicNp, Message, MessageNp,
    ];
    cmd.assert_uniform("cmd", cmds);
    id.assert_uniform("id", 0..16);
    if order == ReqOrder::Before1 {
        beats.assert_uniform("beats", 1..=9);
    } else {
        len.assert_uniform("len", 1..=32);
        addr.assert_uniform("addr");
    }
}

#[test]
fn req_is_uniform_without_order() {
    req_is_uniform(ReqOrder::None);
}

#[test]
fn req_is_uniform_in_one_order() {
    req_is_uniform(ReqOrder::Before1);
}

#[test]
fn req_is_uniform_in_two_orders() {
    req_is_uniform(ReqOrder::Before2);
}
