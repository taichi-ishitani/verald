//! The SAT solver interface. The bit-blaster and the solving stages use
//! only [`SatSolver`], so another solver can be plugged in with
//! [`set_solver_factory`](super::set_solver_factory).

use std::time::Instant;

/// A variable of the SAT solver.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Var(pub u32);

/// A literal: a variable or its negation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Lit {
    pub var: Var,
    pub positive: bool,
}

impl Lit {
    pub fn pos(var: Var) -> Lit {
        Lit {
            var,
            positive: true,
        }
    }
}

impl std::ops::Not for Lit {
    type Output = Lit;

    fn not(self) -> Lit {
        Lit {
            var: self.var,
            positive: !self.positive,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SolveResult {
    Sat,
    Unsat,
    /// Stopped by the deadline.
    Interrupted,
}

/// A SAT solver with assumptions and unsat cores.
pub trait SatSolver {
    /// A new variable; `polarity` is the value the solver tries first.
    fn new_var(&mut self, polarity: Option<bool>) -> Var;
    fn add_clause(&mut self, lits: &[Lit]);
    fn solve(&mut self, assumptions: &[Lit]) -> SolveResult;
    /// The value of a variable in the last model.
    fn value(&self, var: Var) -> bool;
    /// After `Unsat`: whether the assumption on `var` is in the core.
    fn in_unsat_core(&self, var: Var) -> bool;
    /// Stops a running `solve` once the deadline passes.
    fn set_deadline(&mut self, deadline: Option<Instant>);

    /// Solves under `assumptions` and the XORs `xors`: each the variables
    /// whose values' parity is its `bool`. By default each XOR in CNF, a
    /// chain of Tseitin gates whose last literal is assumed; a solver that
    /// reasons on XORs (Gaussian elimination) may do better.
    fn solve_xors(&mut self, assumptions: &[Lit], xors: &[(Vec<Var>, bool)]) -> SolveResult {
        let mut a = assumptions.to_vec();
        for (vars, parity) in xors {
            let mut acc: Option<Lit> = None;
            for &v in vars {
                let l = Lit::pos(v);
                acc = Some(match acc {
                    None => l,
                    Some(p) => {
                        let o = Lit::pos(self.new_var(None));
                        self.add_clause(&[!o, p, l]);
                        self.add_clause(&[!o, !p, !l]);
                        self.add_clause(&[o, !p, l]);
                        self.add_clause(&[o, p, !l]);
                        o
                    }
                });
            }
            match acc {
                Some(x) => a.push(if *parity { x } else { !x }),
                None if *parity => return SolveResult::Unsat,
                None => {}
            }
        }
        self.solve(&a)
    }
}

/// The default solver: batsat (MiniSat 2.2).
#[cfg(feature = "batsat")]
pub mod batsat_impl {
    use super::*;
    use batsat::{BasicCallbacks, SolverInterface, SolverOpts, lbool};

    pub struct Batsat {
        solver: batsat::BasicSolver,
        model: Vec<bool>,
        core: Vec<u32>,
        /// The clause being added, kept to reuse its allocation.
        buf: Vec<batsat::Lit>,
    }

    impl Batsat {
        pub fn new(seed: u64) -> Batsat {
            let opts = SolverOpts {
                // batsat wants a seed in (0, 1e9) as a float.
                random_seed: (seed % 999_999_937 + 1) as f64,
                rnd_init_act: true,
                ..SolverOpts::default()
            };
            Batsat {
                solver: batsat::Solver::new(opts, BasicCallbacks::new()),
                model: Vec::new(),
                core: Vec::new(),
                buf: Vec::new(),
            }
        }

        /// Reads a solve's result: the model, or the unsat core.
        fn result(&mut self, r: lbool) -> SolveResult {
            if r == lbool::TRUE {
                let n = self.solver.num_vars();
                self.model = (0..n)
                    .map(|i| self.solver.value_var(batsat_var(i)) == lbool::TRUE)
                    .collect();
                SolveResult::Sat
            } else if r == lbool::FALSE {
                self.core = self
                    .solver
                    .unsat_core()
                    .iter()
                    .map(|l| l.var().idx())
                    .collect();
                SolveResult::Unsat
            } else {
                SolveResult::Interrupted
            }
        }

        fn lit(l: Lit) -> batsat::Lit {
            batsat::Lit::new(
                // Variables are created in order, so the index is the id.
                batsat_var(l.var.0),
                l.positive,
            )
        }
    }

    /// XORs as a theory of batsat's: Gaussian elimination over the values
    /// assigned so far, at each of the solver's checks, so that an XOR
    /// implied by them propagates its last variable, and one they break
    /// is a conflict, however long the XORs.
    mod xor {
        use super::super::Var;
        use batsat::{Theory, TheoryArg, lbool};
        use std::collections::HashMap;

        /// A set of columns.
        type Row = Vec<u64>;

        fn flip(r: &mut Row, o: &Row) {
            for (a, b) in r.iter_mut().zip(o) {
                *a ^= b;
            }
        }

        fn has(r: &Row, j: usize) -> bool {
            r[j / 64] >> (j % 64) & 1 == 1
        }

        fn first(r: &Row) -> Option<usize> {
            r.iter()
                .enumerate()
                .find(|(_, w)| **w != 0)
                .map(|(i, w)| i * 64 + w.trailing_zeros() as usize)
        }

        pub struct Xors {
            /// The variables of the XORs, as columns.
            cols: Vec<batsat::Var>,
            /// Each XOR: its columns and parity.
            rows: Vec<(Row, bool)>,
            /// At each level, `seen` and `assigned` as it began.
            marks: Vec<(usize, usize)>,
            /// Whether each variable (by index) is a column.
            is_col: Vec<bool>,
            /// The trail's length when last looked at, and the columns
            /// assigned in it.
            seen: usize,
            assigned: usize,
            /// The true literals each propagation follows from.
            why: HashMap<u32, Vec<batsat::Lit>>,
            /// The literal the XORs hold under.
            act: batsat::Lit,
        }

        impl Xors {
            pub fn new(xors: &[(Vec<Var>, bool)], act: batsat::Lit) -> Xors {
                let mut at: HashMap<u32, usize> = HashMap::new();
                let mut cols = Vec::new();
                for (vars, _) in xors {
                    for v in vars {
                        at.entry(v.0).or_insert_with(|| {
                            cols.push(batsat::Var::unsafe_from_idx(v.0));
                            cols.len() - 1
                        });
                    }
                }
                let words = cols.len().div_ceil(64);
                let rows = xors
                    .iter()
                    .map(|(vars, parity)| {
                        let mut r = vec![0u64; words];
                        for v in vars {
                            let j = at[&v.0];
                            r[j / 64] ^= 1 << (j % 64);
                        }
                        (r, *parity)
                    })
                    .collect();
                let mut is_col =
                    vec![false; cols.iter().map(|v| v.idx() as usize + 1).max().unwrap_or(0)];
                for v in &cols {
                    is_col[v.idx() as usize] = true;
                }
                Xors {
                    cols,
                    rows,
                    marks: Vec::new(),
                    is_col,
                    seen: 0,
                    assigned: 0,
                    why: HashMap::new(),
                    act,
                }
            }

            /// Whether the XORs alone have a solution.
            pub fn consistent(&self) -> bool {
                let mut m = self.rows.clone();
                for i in 0..m.len() {
                    let Some(c) = first(&m[i].0) else {
                        if m[i].1 {
                            return false;
                        }
                        continue;
                    };
                    let (pivot, pp) = m[i].clone();
                    for (k, row) in m.iter_mut().enumerate() {
                        if k != i && has(&row.0, c) {
                            flip(&mut row.0, &pivot);
                            row.1 ^= pp;
                        }
                    }
                }
                m.iter().all(|(r, p)| first(r).is_some() || !p)
            }

            /// The true literals of the columns of `r` but `skip` (all
            /// assigned), after the literal the XORs hold under.
            fn reason(&self, acts: &TheoryArg, r: &Row, skip: Option<usize>) -> Vec<batsat::Lit> {
                let mut out = vec![self.act];
                for (w, &word) in r.iter().enumerate() {
                    let mut b = word;
                    while b != 0 {
                        let j = w * 64 + b.trailing_zeros() as usize;
                        b &= b - 1;
                        if Some(j) != skip {
                            let v = self.cols[j];
                            out.push(batsat::Lit::new(v, acts.value(v) == lbool::TRUE));
                        }
                    }
                }
                out
            }

            /// The sum of the original rows `origin` marks.
            fn sum(&self, origin: &Row) -> Row {
                let mut r = vec![0u64; self.rows.first().map_or(0, |x| x.0.len())];
                for (w, &word) in origin.iter().enumerate() {
                    let mut b = word;
                    while b != 0 {
                        let i = w * 64 + b.trailing_zeros() as usize;
                        b &= b - 1;
                        flip(&mut r, &self.rows[i].0);
                    }
                }
                r
            }

            fn check(&mut self, acts: &mut TheoryArg) {
                if acts.value(self.act.var()) != lbool::TRUE {
                    return;
                }
                // The assigned columns and those true, as sets.
                let words = self.rows.first().map_or(0, |x| x.0.len());
                let mut assigned = vec![0u64; words];
                let mut truth = vec![0u64; words];
                for (j, &v) in self.cols.iter().enumerate() {
                    let val = acts.value(v);
                    if val != lbool::UNDEF {
                        assigned[j / 64] |= 1 << (j % 64);
                        if val == lbool::TRUE {
                            truth[j / 64] |= 1 << (j % 64);
                        }
                    }
                }
                // Each row's free columns and parity, the assigned values
                // moved to it, with the original rows it sums.
                let ow = self.rows.len().div_ceil(64);
                let mut m: Vec<(Row, bool, Row)> = self
                    .rows
                    .iter()
                    .enumerate()
                    .map(|(i, (r, p))| {
                        let mut ones = 0u32;
                        let free = r
                            .iter()
                            .zip(&assigned)
                            .zip(&truth)
                            .map(|((&x, &a), &t)| {
                                ones += (x & t).count_ones();
                                x & !a
                            })
                            .collect();
                        let mut origin = vec![0u64; ow];
                        origin[i / 64] |= 1 << (i % 64);
                        (free, *p ^ (ones & 1 == 1), origin)
                    })
                    .collect();
                // Reduced row echelon form over the free columns.
                for i in 0..m.len() {
                    let Some(c) = first(&m[i].0) else { continue };
                    let (pivot, pp, po) = m[i].clone();
                    for (k, row) in m.iter_mut().enumerate() {
                        if k != i && has(&row.0, c) {
                            flip(&mut row.0, &pivot);
                            row.1 ^= pp;
                            flip(&mut row.2, &po);
                        }
                    }
                }
                for (free, p, origin) in &m {
                    match first(free) {
                        None if *p => {
                            let orig = self.sum(origin);
                            let lits: Vec<batsat::Lit> = self
                                .reason(acts, &orig, None)
                                .into_iter()
                                .map(|l| !l)
                                .collect();
                            acts.raise_conflict(&lits, false);
                            return;
                        }
                        None => {}
                        Some(c) => {
                            let mut rest = free.clone();
                            rest[c / 64] ^= 1 << (c % 64);
                            if first(&rest).is_some() {
                                continue;
                            }
                            let orig = self.sum(origin);
                            let why = self.reason(acts, &orig, Some(c));
                            let v = self.cols[c];
                            self.why.insert(v.idx(), why);
                            if !acts.propagate(batsat::Lit::new(v, *p)) {
                                return;
                            }
                        }
                    }
                }
            }
        }

        impl Theory for Xors {
            fn final_check(&mut self, acts: &mut TheoryArg) {
                self.check(acts);
            }

            fn partial_check(&mut self, acts: &mut TheoryArg) {
                // The columns assigned, counted on the trail's new part.
                let trail = acts.model();
                if self.seen > trail.len() {
                    (self.seen, self.assigned) = (0, 0);
                }
                for l in &trail[self.seen..] {
                    if self.is_col.get(l.var().idx() as usize) == Some(&true) {
                        self.assigned += 1;
                    }
                }
                self.seen = trail.len();
                let free = self.cols.len() - self.assigned;
                // A sum of the XORs leaves a single free variable only
                // when few are free (dense XORs); before that, the check
                // is left (a partial check may miss, the final one does
                // not).
                if free > 2 * self.rows.len() {
                    return;
                }
                self.check(acts);
            }

            fn create_level(&mut self) {
                self.marks.push((self.seen, self.assigned));
            }

            fn pop_levels(&mut self, n: usize) {
                let at = self.marks.len() - n;
                (self.seen, self.assigned) = self.marks[at];
                self.marks.truncate(at);
            }

            fn n_levels(&self) -> usize {
                self.marks.len()
            }

            fn explain_propagation(&mut self, p: batsat::Lit) -> &[batsat::Lit] {
                &self.why[&p.var().idx()]
            }
        }
    }

    fn batsat_var(i: u32) -> batsat::Var {
        batsat::Var::unsafe_from_idx(i)
    }

    impl SatSolver for Batsat {
        fn new_var(&mut self, polarity: Option<bool>) -> Var {
            let pol = match polarity {
                None => lbool::UNDEF,
                Some(b) => lbool::new(b),
            };
            let v = self.solver.new_var(pol, true);
            Var(v.idx())
        }

        fn add_clause(&mut self, lits: &[Lit]) {
            self.buf.clear();
            self.buf.extend(lits.iter().map(|l| Self::lit(*l)));
            self.solver.add_clause_reuse(&mut self.buf);
        }

        fn solve_xors(&mut self, assumptions: &[Lit], xors: &[(Vec<Var>, bool)]) -> SolveResult {
            if xors.is_empty() {
                return self.solve(assumptions);
            }
            // The XORs hold under a fresh literal, assumed first: every
            // reason and conflict the theory gives has it, so that the
            // clauses learnt from them hold only in this call.
            let act = batsat::Lit::new(self.solver.new_var(lbool::UNDEF, true), true);
            let mut th = xor::Xors::new(xors, act);
            if !th.consistent() {
                self.core.clear();
                return SolveResult::Unsat;
            }
            let mut a = vec![act];
            a.extend(assumptions.iter().map(|l| Self::lit(*l)));
            let r = self.solver.solve_limited_th(&mut th, &a);
            let r = self.result(r);
            self.solver.add_clause_reuse(&mut vec![!act]);
            r
        }

        fn solve(&mut self, assumptions: &[Lit]) -> SolveResult {
            let a: Vec<batsat::Lit> = assumptions.iter().map(|l| Self::lit(*l)).collect();
            let r = self.solver.solve_limited(&a);
            self.result(r)
        }

        fn value(&self, var: Var) -> bool {
            self.model.get(var.0 as usize).copied().unwrap_or(false)
        }

        fn in_unsat_core(&self, var: Var) -> bool {
            self.core.contains(&var.0)
        }

        fn set_deadline(&mut self, deadline: Option<Instant>) {
            if let Some(d) = deadline {
                self.solver.cb_mut().set_stop(move || Instant::now() >= d);
            }
        }
    }
}

#[cfg(all(test, feature = "batsat"))]
mod tests {
    use super::batsat_impl::Batsat;
    use super::*;
    use crate::rng::SplitMix64;

    /// A solver with the default `solve_xors` (the XORs in CNF).
    struct Cnf(Batsat);

    impl SatSolver for Cnf {
        fn new_var(&mut self, polarity: Option<bool>) -> Var {
            self.0.new_var(polarity)
        }
        fn add_clause(&mut self, lits: &[Lit]) {
            self.0.add_clause(lits)
        }
        fn solve(&mut self, assumptions: &[Lit]) -> SolveResult {
            self.0.solve(assumptions)
        }
        fn value(&self, var: Var) -> bool {
            self.0.value(var)
        }
        fn in_unsat_core(&self, var: Var) -> bool {
            self.0.in_unsat_core(var)
        }
        fn set_deadline(&mut self, deadline: Option<Instant>) {
            self.0.set_deadline(deadline)
        }
    }

    type Xors = Vec<(Vec<Var>, bool)>;

    fn holds(x: u32, lit: &Lit) -> bool {
        (x >> lit.var.0 & 1 == 1) == lit.positive
    }

    fn satisfies(x: u32, clauses: &[Vec<Lit>], xors: &Xors, assume: &[Lit]) -> bool {
        clauses.iter().all(|c| c.iter().any(|l| holds(x, l)))
            && xors
                .iter()
                .all(|(vs, p)| vs.iter().map(|v| x >> v.0 & 1).sum::<u32>() & 1 == *p as u32)
            && assume.iter().all(|l| holds(x, l))
    }

    fn random_lit(n: u32, rng: &mut SplitMix64) -> Lit {
        Lit {
            var: Var((rng.next_u64() % n as u64) as u32),
            positive: rng.next_u64() & 1 == 1,
        }
    }

    /// `solve_xors`, by batsat's XOR theory and in CNF, against every
    /// assignment of a few variables: random clauses, then several calls
    /// on the same solver with random XORs and assumptions (a call's XORs
    /// must not hold in the next), then one without XORs.
    #[test]
    fn solve_xors_agrees_with_every_assignment() {
        const N: u32 = 8;
        for trial in 0..300 {
            let mut rng = SplitMix64::new(trial);
            let clauses: Vec<Vec<Lit>> = (0..rng.next_u64() % 12)
                .map(|_| (0..3).map(|_| random_lit(N, &mut rng)).collect())
                .collect();
            let mut theory = Batsat::new(trial);
            let mut cnf = Cnf(Batsat::new(trial));
            for s in [&mut theory as &mut dyn SatSolver, &mut cnf] {
                for _ in 0..N {
                    s.new_var(None);
                }
                for c in &clauses {
                    s.add_clause(c);
                }
            }
            for call in 0..4 {
                let xors: Xors = if call == 3 {
                    Vec::new()
                } else {
                    (0..rng.next_u64() % 6)
                        .map(|_| {
                            let mask = rng.next_u64();
                            let vars = (0..N).filter(|i| mask >> i & 1 == 1).map(Var).collect();
                            (vars, rng.next_u64() & 1 == 1)
                        })
                        .collect()
                };
                let assume: Vec<Lit> = (0..rng.next_u64() % 3)
                    .map(|_| random_lit(N, &mut rng))
                    .collect();
                let any = (0..1u32 << N).any(|x| satisfies(x, &clauses, &xors, &assume));
                for s in [&mut theory as &mut dyn SatSolver, &mut cnf] {
                    let r = s.solve_xors(&assume, &xors);
                    assert_eq!(
                        r == SolveResult::Sat,
                        any,
                        "trial {trial}, call {call}: {clauses:?} {xors:?} {assume:?}"
                    );
                    if r == SolveResult::Sat {
                        let x = (0..N).map(|i| (s.value(Var(i)) as u32) << i).sum::<u32>();
                        assert!(
                            satisfies(x, &clauses, &xors, &assume),
                            "trial {trial}, call {call}: model {x:#b}"
                        );
                    }
                }
            }
        }
    }

    /// XORs that contradict each other, however the variables are set.
    #[test]
    fn contradicting_xors_have_no_solution() {
        let mut s = Batsat::new(1);
        let (a, b) = (s.new_var(None), s.new_var(None));
        let xors = vec![(vec![a, b], true), (vec![b], false), (vec![a], false)];
        assert_eq!(s.solve_xors(&[], &xors), SolveResult::Unsat);
        assert_eq!(s.solve(&[]), SolveResult::Sat);
    }
}
