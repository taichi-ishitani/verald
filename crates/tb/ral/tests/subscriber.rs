//! Prediction from a monitor's items through a subscriber `#[ral_subscriber]`
//! frames, run through the exported component with
//! `veryl_component::testing::MockSim`.

mod common;

use std::cell::RefCell;
use std::rc::Rc;

use common::*;
use verald_tb_core::Methodology;
use verald_tb_core::prelude::*;
use verald_tb_ral::*;
use verald_tb_runtime::{TestError, testbench};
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

/// A monitor's item: one transfer of 4 bytes at most.
#[derive(Clone)]
struct BusItem {
    addr: u64,
    data: u32,
    n_bytes: usize,
    direction: Direction,
    status: Status,
}

impl BusItem {
    fn write(addr: u64, data: u32) -> Self {
        BusItem {
            addr,
            data,
            n_bytes: 4,
            direction: Direction::Write,
            status: Status::Ok,
        }
    }
}

struct BusConfig;

#[component(subscriber)]
#[ral_subscriber]
struct BusRalSubscriber<M: RalModel> {
    #[context]
    context: InstanceContext<BusConfig>,
    #[ral_model]
    model: RalModelRef<M>,
}

#[component(subscriber, passive)]
#[ral_subscriber]
impl<M: RalModel> Component for BusRalSubscriber<M> {
    type Context = InstanceContext<BusConfig>;

    fn build(scope: &Scope, context: Self::Context) -> Result<Self, TestError> {
        scope.reset("rst")?;
        Ok(BusRalSubscriber {
            context,
            model: RalModelRef::new(),
        })
    }

    fn reset(&mut self, _reset_context: &mut ResetContext) {
        log("own reset");
    }
}

impl<M: RalModel> RalSubscriber for BusRalSubscriber<M> {
    type Item = BusItem;

    fn convert(&self, item: &BusItem) -> Vec<RalObserved> {
        vec![RalObserved::new(
            item.addr,
            &item.data,
            item.n_bytes,
            item.direction,
            item.status,
        )]
    }
}

#[component(test)]
struct SubscriberTest {
    model: Rc<Block0>,
    port: AnalysisPort<BusItem>,
    mode: &'static str,
}

#[component(test)]
impl Component for SubscriberTest {
    type Context = &'static str;

    fn build(scope: &Scope, mode: &'static str) -> Result<Self, TestError> {
        let prediction = if mode == "auto" {
            Prediction::Auto
        } else {
            Prediction::Explicit
        };
        let model = Rc::new(Block0::new(0x1000, prediction, ReadCheck::Off)?);
        let sub = scope.create_instance::<BusRalSubscriber<Block0>>("sub", BusConfig.into())?;
        if mode != "unconnected" {
            sub.connect_model(&model)?;
        }
        if mode == "quiet" {
            sub.report_unmatched(false);
        }
        let port = AnalysisPort::default();
        port.connect(&sub, ());
        Ok(SubscriberTest { model, port, mode })
    }

    async fn run(&mut self, _run_context: &mut RunContext) -> Result<(), TestError> {
        let clk = testbench::registered_clock("clk")?;
        let m = &self.model;
        self.port.write(&BusItem::write(0x1000, 0x5));
        log(format!("mirror {:#x}", m.register_0.get_raw()));
        match self.mode {
            "reset" => {
                for _ in 0..3 {
                    clk.edge().await;
                }
                log(format!("mirror {:#x}", m.register_0.get_raw()));
            }
            _ => {
                // matching no register, then an error response
                self.port.write(&BusItem::write(0x1040, 0x1));
                self.port.write(&BusItem {
                    status: Status::Error,
                    ..BusItem::write(0x1000, 0x7)
                });
                log(format!("mirror {:#x}", m.register_0.get_raw()));
            }
        }
        Ok(())
    }
}

impl Test for SubscriberTest {
    fn setup(setup_context: &mut SetupContext) -> Result<&'static str, TestError> {
        Ok(match setup_context.test_name() {
            "Quiet" => "quiet",
            "Auto" => "auto",
            "Unconnected" => "unconnected",
            "Reset" => "reset",
            _ => "predict",
        })
    }
}

register_test!(Predict, SubscriberTest, ());
register_test!(Quiet, SubscriberTest, ());
register_test!(Auto, SubscriberTest, ());
register_test!(Unconnected, SubscriberTest, ());
register_test!(Reset, SubscriberTest, ());

verald_tb_runtime::component!(Tb, Methodology);

fn str(s: &str) -> Value {
    Value::Str(s.to_string())
}

fn build() -> (MockSim, Tb) {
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

fn setup(test: &str) -> (MockSim, Tb) {
    let (mut sim, mut tb) = build();
    sim.call(&mut tb, "start", &[str(test)]).unwrap();
    (sim, tb)
}

/// The error starting `test` returns.
fn start_error(test: &str) -> String {
    let (mut sim, mut tb) = build();
    let error = sim.call(&mut tb, "start", &[str(test)]).unwrap_err();
    error.to_string()
}

fn clock(sim: &mut MockSim, tb: &mut Tb, n: usize) {
    for _ in 0..n {
        sim.set_fired_clock("clk");
        sim.clock(tb).unwrap();
    }
}

fn failures(sim: &MockSim) -> String {
    format!("{:?}", sim.failures())
}

#[test]
fn a_monitor_s_items_predict_the_model() {
    let (mut sim, mut tb) = setup("Predict");
    clock(&mut sim, &mut tb, 4);
    assert_eq!(take_log(), ["mirror 0x15af5", "mirror 0x15af5"]);
    // both warnings: the test goes on and passes
    assert!(!sim.failed(), "{}", failures(&sim));
    let logs = format!("{:?}", sim.logs());
    assert!(
        logs.contains("sub: the Write of 0x1040 matches no register"),
        "{logs}"
    );
    assert!(
        logs.contains("sub: an error response to the Write of 0x1000"),
        "{logs}"
    );
}

#[test]
fn an_unmatched_access_is_reported_as_configured() {
    let (mut sim, mut tb) = setup("Quiet");
    clock(&mut sim, &mut tb, 4);
    assert_eq!(take_log(), ["mirror 0x15af5", "mirror 0x15af5"]);
    let logs = format!("{:?}", sim.logs());
    assert!(!logs.contains("matches no register"), "{logs}");
    assert!(logs.contains("an error response"), "{logs}");
}

#[test]
fn a_model_predicting_automatically_takes_no_subscriber() {
    let error = start_error("Auto");
    assert!(error.contains("it would predict twice"), "{error}");
}

#[test]
fn a_subscriber_left_unconnected_is_an_error_before_the_run() {
    let error = start_error("Unconnected");
    assert!(error.contains("unbound handles: `sub.model`"), "{error}");
}

#[test]
fn the_subscriber_s_reset_resets_the_model() {
    let (mut sim, mut tb) = setup("Reset");
    clock(&mut sim, &mut tb, 1);
    sim.set_fired_clock("rst");
    sim.reset(&mut tb).unwrap();
    clock(&mut sim, &mut tb, 4);
    assert_eq!(
        take_log(),
        ["mirror 0x15af5", "own reset", "mirror 0x15af0"]
    );
    assert!(!sim.failed(), "{}", failures(&sim));
}
