//! Components following a reset: their runs stopped and their reset hooks
//! called, children first, at each assertion; their runs started at the
//! release, the first at the first release.

use std::cell::RefCell;

use verald_tb_core::prelude::*;
use verald_tb_core::{Kind, Methodology};
use verald_tb_runtime::testbench::Registered;
use verald_tb_runtime::{Clock, Clocks, TestError};
use veryl_component::Value;
use veryl_component::testing::MockSim;

thread_local! {
    static LOG: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

fn log(entry: impl Into<String>) {
    LOG.with(|l| l.borrow_mut().push(entry.into()));
}

fn take_log() -> Vec<String> {
    LOG.with(|l| std::mem::take(&mut *l.borrow_mut()))
}

/// Logs each edge it sees while it runs.
struct Driver {
    clk: Clock,
}

impl Component for Driver {
    type Context = Clock;
    const KIND: Kind = Kind::Driver;

    fn build(scope: &Scope, clk: Clock) -> Result<Self, TestError> {
        scope.reset("rst")?;
        Ok(Driver { clk })
    }

    async fn run(&mut self, _run_context: &mut RunContext) -> Result<(), TestError> {
        loop {
            self.clk.edge().await;
            log("tick");
        }
    }

    fn reset(&mut self, reset_context: &mut ResetContext) {
        log(format!(
            "reset {} ({})",
            reset_context.path(),
            reset_context.reset().name()
        ));
    }
}

/// Passive: only its hook.
struct Board;

impl Component for Board {
    type Context = ();
    const KIND: Kind = Kind::Scoreboard;
    const PASSIVE: bool = true;

    fn build(scope: &Scope, (): ()) -> Result<Self, TestError> {
        scope.reset("rst")?;
        Ok(Board)
    }

    fn reset(&mut self, reset_context: &mut ResetContext) {
        log(format!("reset {}", reset_context.path()));
    }
}

struct Env {
    _driver: Instance<Driver>,
    _board: Instance<Board>,
}

impl Component for Env {
    type Context = Clock;
    const KIND: Kind = Kind::Env;
    const PASSIVE: bool = true;

    fn build(scope: &Scope, clk: Clock) -> Result<Self, TestError> {
        scope.reset("rst")?;
        Ok(Env {
            _driver: scope.create_instance("driver", clk)?,
            _board: scope.create_instance("board", ())?,
        })
    }

    fn reset(&mut self, reset_context: &mut ResetContext) {
        log(format!("reset {}", reset_context.path()));
    }
}

#[component(test)]
struct ResetTest {
    _env: Instance<Env>,
    clk: Clock,
}

impl Component for ResetTest {
    type Context = (Clock, bool);
    const KIND: Kind = Kind::Test;

    fn build(scope: &Scope, (clk, follow): (Clock, bool)) -> Result<Self, TestError> {
        if follow {
            scope.reset("rst")?;
        }
        Ok(ResetTest {
            _env: scope.create_instance("env", clk)?,
            clk,
        })
    }

    async fn run(&mut self, _run_context: &mut RunContext) -> Result<(), TestError> {
        self.clk.wait(20).await;
        Ok(())
    }
}

impl Test for ResetTest {
    fn setup(setup_context: &mut SetupContext) -> Result<(Clock, bool), TestError> {
        Ok((
            Clocks::clock(&Registered, "clk")?,
            setup_context.get_or("follow", false)?,
        ))
    }
}

register_test!(ResetTest);

verald_tb_runtime::component!(Tb, Methodology);

fn str(s: &str) -> Value {
    Value::Str(s.to_string())
}

fn setup() -> (MockSim, Tb) {
    take_log();
    let mut sim = MockSim::new();
    let mut tb = sim.build::<Tb>().unwrap();
    sim.init(&mut tb).unwrap();
    let clk = sim.clock_ref("clk");
    sim.call_with_refs(&mut tb, "set_clock", &[str("clk").into(), clk])
        .unwrap();
    let rst = sim.reset_ref("rst");
    sim.call_with_refs(&mut tb, "set_reset", &[str("rst").into(), rst])
        .unwrap();
    (sim, tb)
}

fn clock(sim: &mut MockSim, tb: &mut Tb) {
    sim.set_fired_clock("clk");
    sim.clock(tb).unwrap();
}

fn reset(sim: &mut MockSim, tb: &mut Tb) {
    sim.set_fired_clock("rst");
    sim.reset(tb).unwrap();
}

const HOOKS: [&str; 3] = ["reset env.driver (rst)", "reset env.board", "reset env"];

#[test]
fn followers_wait_for_the_first_release_and_restart_at_each() {
    let (mut sim, mut tb) = setup();
    sim.call(&mut tb, "start", &[str("ResetTest")]).unwrap();
    // Nothing before the first reset: no hook, no run.
    clock(&mut sim, &mut tb);
    assert!(take_log().is_empty());
    // The assertion calls the hooks, children first; once per reset.
    reset(&mut sim, &mut tb);
    reset(&mut sim, &mut tb);
    assert_eq!(take_log(), HOOKS);
    // The release starts the run, which sees the next edges.
    clock(&mut sim, &mut tb);
    clock(&mut sim, &mut tb);
    clock(&mut sim, &mut tb);
    assert_eq!(take_log(), ["tick", "tick"]);
    // Another stops it, and the release starts it again.
    reset(&mut sim, &mut tb);
    assert_eq!(take_log(), HOOKS);
    clock(&mut sim, &mut tb);
    clock(&mut sim, &mut tb);
    assert_eq!(take_log(), ["tick"]);
    assert!(!sim.failed(), "{:?}", sim.failures());
}

#[test]
fn the_test_cannot_follow_a_reset() {
    let (mut sim, mut tb) = setup();
    sim.call(&mut tb, "set", &[str("follow"), Value::from_u64(1, 1)])
        .unwrap();
    let error = sim.call(&mut tb, "start", &[str("ResetTest")]).unwrap_err();
    assert!(error.to_string().contains("cannot follow"), "{error}");
}
