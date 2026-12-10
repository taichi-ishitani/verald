//! Statistics of the solver for profiling, with the `stats` feature:
//! the calls and time of each stage, and for SAT calls how many were
//! unsatisfiable. Without the feature, recording compiles to nothing.
//!
//! The statistics are per thread; [`reset`] clears them and [`take`]
//! returns and clears them. The problems for which the plan cache missed
//! are kept too ([`Stats::plan_misses`]), to see why a problem does not
//! come back.

#[cfg(feature = "stats")]
mod imp {
    use std::cell::RefCell;
    use std::collections::BTreeMap;
    use std::fmt;
    use std::time::{Duration, Instant};

    /// One stage's calls, unsatisfiable SAT calls and total time.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct Entry {
        pub calls: u64,
        pub unsat: u64,
        pub time: Duration,
    }

    /// The statistics by stage, since the last [`reset`] or [`take`].
    #[derive(Clone, Debug, Default, PartialEq, Eq)]
    pub struct Stats {
        pub stages: BTreeMap<&'static str, Entry>,
        /// The problems for which the plan cache missed, and how often.
        pub misses: BTreeMap<Miss, u64>,
    }

    /// A problem for which the plan cache missed: its owner, its
    /// variables' names and its items, as text.
    #[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
    pub struct Miss {
        pub owner: String,
        pub vars: Vec<String>,
        pub items: Vec<String>,
    }

    impl Stats {
        /// The entry of a stage (a default one if it never ran).
        pub fn get(&self, stage: &str) -> Entry {
            self.stages.get(stage).copied().unwrap_or_default()
        }

        /// The problems for which the plan cache missed, the most often
        /// first.
        pub fn plan_misses(&self) -> Vec<(&Miss, u64)> {
            let mut v: Vec<_> = self.misses.iter().map(|(m, n)| (m, *n)).collect();
            v.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
            v
        }
    }

    impl fmt::Display for Stats {
        /// A table of the stages, per `n` runs given by the `randomize`
        /// stage (the totals when there is none).
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            let n = self.get("randomize").calls.max(1) as f64;
            writeln!(
                f,
                "{:<16} {:>10} {:>10} {:>12}",
                "stage", "calls/run", "unsat/run", "us/run"
            )?;
            for (name, e) in &self.stages {
                writeln!(
                    f,
                    "{:<16} {:>10.2} {:>10.2} {:>12.1}",
                    name,
                    e.calls as f64 / n,
                    e.unsat as f64 / n,
                    e.time.as_secs_f64() * 1e6 / n
                )?;
            }
            Ok(())
        }
    }

    thread_local! {
        static STATS: RefCell<Stats> = RefCell::new(Stats::default());
    }

    /// Clears this thread's statistics.
    pub fn reset() {
        STATS.with(|s| *s.borrow_mut() = Stats::default());
    }

    /// Returns and clears this thread's statistics.
    pub fn take() -> Stats {
        STATS.with(|s| std::mem::take(&mut *s.borrow_mut()))
    }

    pub(crate) fn add(stage: &'static str, time: Duration, unsat: bool) {
        STATS.with(|s| {
            let mut s = s.borrow_mut();
            let e = s.stages.entry(stage).or_default();
            e.calls += 1;
            e.unsat += unsat as u64;
            e.time += time;
        });
    }

    /// Notes a problem for which the plan cache missed.
    pub(crate) fn plan_missed(p: &crate::solve::Problem) {
        let name = |id: usize| p.vars[id].name.clone();
        let m = Miss {
            owner: p.owner.clone(),
            vars: p.vars.iter().map(|v| v.name.clone()).collect(),
            items: p
                .items
                .iter()
                .map(|i| super::text::item(i, &name))
                .collect(),
        };
        STATS.with(|s| *s.borrow_mut().misses.entry(m).or_default() += 1);
    }

    /// Counts a call of a stage with no time of its own, unsatisfiable
    /// (missed) or not.
    pub(crate) fn mark(stage: &'static str, unsat: bool) {
        add(stage, Duration::ZERO, unsat);
    }

    pub(crate) struct Timer(Instant);

    impl Timer {
        pub(crate) fn start() -> Timer {
            Timer(Instant::now())
        }

        pub(crate) fn stop(self, stage: &'static str) {
            add(stage, self.0.elapsed(), false);
        }
    }
}

#[cfg(feature = "stats")]
pub use imp::{Entry, Miss, Stats, reset, take};

#[cfg(feature = "stats")]
pub(crate) use imp::{Timer, add, mark, plan_missed};

/// The IR as short text, for [`Miss`]: variables by name, constants with
/// their type as a suffix (`4u32`).
#[cfg(feature = "stats")]
mod text {
    use crate::ir::{BinOp, Expr, Item, UnOp, VarId};

    pub(super) fn item(it: &Item, name: &dyn Fn(VarId) -> String) -> String {
        let e = |x: &Expr| expr(x, name);
        let items = |v: &[Item]| {
            v.iter()
                .map(|i| item(i, name))
                .collect::<Vec<_>>()
                .join(" ")
        };
        match it {
            Item::Hard(x, _) => format!("{};", e(x)),
            Item::Soft(x, _) => format!("soft({});", e(x)),
            Item::Dist(x, ranges, _) => {
                let rs: Vec<String> = ranges
                    .iter()
                    .map(|r| format!("{}..={} => {}", r.lo, r.hi, r.weight))
                    .collect();
                format!("dist!({}, {});", e(x), rs.join(", "))
            }
            Item::If(c, a, b) if b.is_empty() => format!("if {} {{ {} }}", e(c), items(a)),
            Item::If(c, a, b) => format!("if {} {{ {} }} else {{ {} }}", e(c), items(a), items(b)),
            Item::Each(passes, body) => {
                format!("for ({} passes) {{ {} }}", passes.len(), items(body))
            }
        }
    }

    fn expr(e: &Expr, name: &dyn Fn(VarId) -> String) -> String {
        let x = |e: &Expr| expr(e, name);
        match e {
            Expr::Const(v, ty) => format!("{v}{}{}", if ty.signed { "i" } else { "u" }, ty.width),
            Expr::Var(id, _) => name(*id),
            Expr::Un(UnOp::Neg, a, _) => format!("-{}", x(a)),
            Expr::Un(UnOp::LNot, a, _) => format!("!{}", x(a)),
            Expr::Un(UnOp::BitNot, a, _) => format!("bit_not({})", x(a)),
            Expr::Un(UnOp::Cast, a, ty) => {
                format!(
                    "({} as {}{})",
                    x(a),
                    if ty.signed { "i" } else { "u" },
                    ty.width
                )
            }
            Expr::Bin(op, a, b, _) => {
                let op = match op {
                    BinOp::Add => "+",
                    BinOp::Sub => "-",
                    BinOp::Mul => "*",
                    BinOp::Div => "/",
                    BinOp::Rem => "%",
                    BinOp::And => "&",
                    BinOp::Or => "|",
                    BinOp::Xor => "^",
                    BinOp::Shl => "<<",
                    BinOp::Shr => ">>",
                    BinOp::Eq => "==",
                    BinOp::Ne => "!=",
                    BinOp::Lt => "<",
                    BinOp::Le => "<=",
                    BinOp::Gt => ">",
                    BinOp::Ge => ">=",
                    BinOp::LAnd => "&&",
                    BinOp::LOr => "||",
                };
                format!("({} {op} {})", x(a), x(b))
            }
            Expr::Ite(c, a, b, _) => format!("if {} {{ {} }} else {{ {} }}", x(c), x(a), x(b)),
            Expr::Skip => "_".to_string(),
            Expr::Elem(k, _) => format!("elem{k}"),
            Expr::Index => "index".to_string(),
        }
    }
}

#[cfg(not(feature = "stats"))]
mod off {
    pub(crate) struct Timer;

    impl Timer {
        #[inline(always)]
        pub(crate) fn start() -> Timer {
            Timer
        }

        #[inline(always)]
        pub(crate) fn stop(self, _stage: &'static str) {}
    }
}

#[cfg(not(feature = "stats"))]
pub(crate) use off::Timer;

#[cfg(not(feature = "stats"))]
#[inline(always)]
pub(crate) fn mark(_stage: &'static str, _unsat: bool) {}

/// Times a stage.
#[inline(always)]
pub(crate) fn time<R>(stage: &'static str, f: impl FnOnce() -> R) -> R {
    let t = Timer::start();
    let r = f();
    t.stop(stage);
    r
}

/// Runs a SAT call of a stage, timing it and counting it if
/// unsatisfiable.
#[inline(always)]
pub(crate) fn sat(
    stage: &'static str,
    sat: &mut dyn crate::sat::SatSolver,
    assume: &[crate::sat::Lit],
) -> crate::sat::SolveResult {
    #[cfg(feature = "stats")]
    {
        let t = std::time::Instant::now();
        let r = sat.solve(assume);
        add(stage, t.elapsed(), r == crate::sat::SolveResult::Unsat);
        r
    }
    #[cfg(not(feature = "stats"))]
    {
        let _ = stage;
        sat.solve(assume)
    }
}
