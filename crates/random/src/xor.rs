//! The SAT solver's last model drawn nearly uniformly: random XORs over
//! the random variables' bits split the solutions into cells, the XORs'
//! parities draw one, and the solver finds a solution in it.
//!
//! Each XOR takes every bit with probability 1/2 and a random parity, so
//! that it keeps each solution with probability 1/2, independently of the
//! others two by two: `k` XORs leave a cell of about `N / 2^k` of the `N`
//! solutions, drawn uniformly. The solver's choice within the cell is its
//! own (random polarities), so the smaller the cell the more uniform the
//! draw. The most XORs that leave a solution, up to the limit
//! (`set_xor_limit`), are found in each draw by a binary search over the
//! prefixes of the XORs (fewer XORs leave more solutions), so that a draw
//! depends only on the object's generator, not on the calls before.
//!
//! The XORs are given to the solver as such (`SatSolver::solve_xors`):
//! batsat reasons on them by Gaussian elimination, whereas in CNF long
//! XORs are hard for a SAT solver.

use crate::blast::Blaster;
use crate::rng::SplitMix64;
use crate::sat::{Lit, SolveResult, Var};

/// The XORs added at most by default.
pub const DEFAULT_LIMIT: usize = 16;

/// The solver was interrupted (the call's time limit).
pub struct Interrupted;

/// Solves under `base` with up to `limit` random XORs over `bits`, as many
/// as leave a solution, and leaves the model in the solver; false where
/// even one leaves none (the model is not chosen: the caller solves
/// without them).
pub fn draw(
    bl: &mut Blaster,
    base: &[Lit],
    bits: &[Lit],
    limit: usize,
    rng: &mut SplitMix64,
) -> Result<bool, Interrupted> {
    let top = limit.min(bits.len());
    if top == 0 {
        return Ok(false);
    }
    let xors: Vec<(Vec<Var>, bool)> = (0..top).map(|_| random_xor(bits, rng)).collect();
    let mut solve = |k: usize| match bl.sat.solve_xors(base, &xors[..k]) {
        SolveResult::Sat => Ok(true),
        SolveResult::Unsat => Ok(false),
        SolveResult::Interrupted => Err(Interrupted),
    };
    if solve(top)? {
        return Ok(true);
    }
    // The largest count that leaves a solution, between `lo` (one, or
    // none) and `hi` (none): each solve with a solution raises `lo`, so
    // that the model left is that of `lo` XORs.
    let (mut lo, mut hi) = (0, top);
    while hi - lo > 1 {
        let mid = (lo + hi) / 2;
        if solve(mid)? {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    Ok(lo > 0)
}

/// An XOR over `bits`, each in with probability 1/2: its variables and the
/// parity of their values (a random parity of the bits' values).
fn random_xor(bits: &[Lit], rng: &mut SplitMix64) -> (Vec<Var>, bool) {
    let mut parity = rng.next_u64() & 1 == 1;
    let mut vars = Vec::with_capacity(bits.len() / 2 + 1);
    let mut word = 0;
    for (i, b) in bits.iter().enumerate() {
        if i % 64 == 0 {
            word = rng.next_u64();
        }
        if word >> (i % 64) & 1 == 1 {
            // A negative literal's value is its variable's negated.
            parity ^= !b.positive;
            vars.push(b.var);
        }
    }
    (vars, parity)
}

#[cfg(all(test, feature = "batsat"))]
mod tests {
    use super::*;
    use crate::sat::batsat_impl::Batsat;

    const N: u32 = 6;

    /// Clauses over `N` bits whose solutions are few and uneven for a
    /// solver's search.
    fn clauses(bits: &[Lit]) -> Vec<Vec<Lit>> {
        let [a, b, c, d, e, f] = bits else {
            unreachable!()
        };
        vec![
            vec![*a, *b],
            vec![!*c, *d, *e],
            vec![*f, !*a],
            vec![!*b, !*d, *f],
            vec![*c, *e, !*f],
        ]
    }

    fn solutions() -> Vec<u32> {
        let bits: Vec<Lit> = (0..N).map(|i| Lit::pos(Var(i))).collect();
        let cs = clauses(&bits);
        (0..1u32 << N)
            .filter(|x| {
                cs.iter()
                    .all(|c| c.iter().any(|l| (x >> l.var.0 & 1 == 1) == l.positive))
            })
            .collect()
    }

    /// One draw, as the last stage makes it: a new solver, the bits with
    /// random preferred values, the XORs drawn.
    fn draw_one(limit: usize, rng: &mut SplitMix64) -> u32 {
        let mut s = Batsat::new(rng.next_u64());
        let mut bl = Blaster::new(&mut s);
        let bits: Vec<Lit> = (0..N)
            .map(|_| Lit::pos(bl.sat.new_var(Some(rng.next_u64() & 1 == 1))))
            .collect();
        for c in clauses(&bits) {
            bl.sat.add_clause(&c);
        }
        let drawn = draw(&mut bl, &[], &bits, limit, rng)
            .ok()
            .expect("no deadline");
        if !drawn {
            assert_eq!(bl.sat.solve(&[]), SolveResult::Sat);
        }
        bits.iter()
            .enumerate()
            .map(|(i, b)| (bl.sat.value(b.var) as u32) << i)
            .sum()
    }

    /// Pearson's statistic of `draws` draws against a uniform distribution
    /// over the solutions.
    fn chi2(limit: usize, draws: usize) -> (f64, usize) {
        let sols = solutions();
        let mut counts = vec![0u64; 1 << N];
        let mut rng = SplitMix64::new(7);
        for _ in 0..draws {
            let x = draw_one(limit, &mut rng);
            assert!(sols.contains(&x), "not a solution: {x:#b}");
            counts[x as usize] += 1;
        }
        let e = draws as f64 / sols.len() as f64;
        let stat = sols
            .iter()
            .map(|&x| (counts[x as usize] as f64 - e).powi(2) / e)
            .sum();
        (stat, sols.len() - 1)
    }

    #[test]
    fn draws_are_uniform_over_the_solutions() {
        let (stat, df) = chi2(DEFAULT_LIMIT, 4000);
        // About five standard deviations (2 df) above the mean (df).
        let limit = df as f64 + 5.0 * (2.0 * df as f64).sqrt();
        assert!(
            stat < limit,
            "chi2 {stat:.1} over {df} df (limit {limit:.1})"
        );
        // The solver's own models are not: the XORs make the difference.
        let (plain, _) = chi2(0, 4000);
        assert!(plain > limit, "the solver alone: chi2 {plain:.1}");
    }
}
