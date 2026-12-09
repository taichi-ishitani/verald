//! Statistics of the solver for profiling, with the `stats` feature:
//! the calls and time of each stage, and for SAT calls how many were
//! unsatisfiable. Without the feature, recording compiles to nothing.
//!
//! The statistics are per thread; [`reset`] clears them and [`take`]
//! returns and clears them.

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
    }

    impl Stats {
        /// The entry of a stage (a default one if it never ran).
        pub fn get(&self, stage: &str) -> Entry {
            self.stages.get(stage).copied().unwrap_or_default()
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
pub use imp::{Entry, Stats, reset, take};

#[cfg(feature = "stats")]
pub(crate) use imp::{Timer, add, mark};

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
