//! The tests: a base test, tests made from it (a `run` of its own,
//! scenarios, functions), and tests through the register model, with the
//! sequences they run.

use std::rc::Rc;

use regblock_vip::agent::*;
use verald::prelude::*;
use verald::tb::ral::{BitBashSequence, HwResetSequence};

use crate::env::RegEnv;
use crate::ral::*;

/// Writes every register, then reads every one back, `rounds` times with
/// different data.
#[sequence(sequencer = BusSequencer, base = BusSeqBase)]
pub struct WriteReadAll {
    rounds: u16,
}

impl Sequence for WriteReadAll {
    async fn body(&mut self, _run_context: &mut RunContext) -> Result<(), TestError> {
        for round in 0..self.rounds {
            for addr in 0..8u8 {
                let data = (0x1111 * u16::from(addr)) ^ (round << 8) ^ 0x00a5;
                self.write(addr, data).await?;
            }
            for addr in 0..8u8 {
                self.read(addr).await?;
            }
        }
        Ok(())
    }
}

pub struct RegTestConfig {
    pub rounds: u16,
}

/// The base of the tests: the configuration, the hierarchy, and what every
/// test does before and after its scenario. It has no scenario of its own;
/// the tests below are made from it.
#[component(test, base)]
pub struct RegTest {
    sequencer: SequencerHandle<BusSequencer>,
    model: Rc<RegModel>,
    rounds: u16,
}

#[component(test, base)]
impl Component for RegTest {
    type Context = RegTestConfig;

    fn setup(_setup_context: &mut SetupContext) -> Result<RegTestConfig, TestError> {
        Ok(RegTestConfig {
            rounds: runtime_arg_value("ROUNDS")?.unwrap_or(2),
        })
    }

    fn build(scope: &Scope, config: RegTestConfig) -> Result<Self, TestError> {
        let context = BusConfig {
            active: true,
            regs: 8,
            driver_if: "bus",
            monitor_if: "bus_mon",
        }
        .into_context();
        let env = scope.create_instance::<RegEnv>("env", context)?;
        // Taken from the child right after making it.
        let sequencer = env.bus.sequencer_handle();
        let model = env.model.clone();
        Ok(RegTest {
            sequencer,
            model,
            rounds: config.rounds,
        })
    }
}

// ---------------------------------------------------------------------------
// The tests, made from RegTest: one writing its `run` itself, the others
// with a scenario each
// ---------------------------------------------------------------------------

/// Runs `WriteReadAll`, its `run` written as a method; RegTest's fields are
/// reached through it.
#[component(test(base = RegTest, run))]
pub struct BasicTest {}

impl BasicTest {
    async fn run(&mut self, _run_context: &mut RunContext) -> Result<(), TestError> {
        WriteReadAll::new(self.rounds).start(&self.sequencer).await
    }
}

register_test!(BasicTest);

/// Writes every register, then reads them back from the last to the first,
/// interleaving a rewrite of each register after its read.
#[sequence(sequencer = BusSequencer, base = BusSeqBase)]
pub struct ReverseReadBack {}

impl Sequence for ReverseReadBack {
    async fn body(&mut self, _run_context: &mut RunContext) -> Result<(), TestError> {
        for addr in 0..8u8 {
            self.write(addr, 0xa000 | u16::from(addr)).await?;
        }
        for addr in (0..8u8).rev() {
            self.read(addr).await?;
            self.write(addr, 0x5000 | u16::from(addr)).await?;
            self.read(addr).await?;
        }
        Ok(())
    }
}

/// Runs `ReverseReadBack` on RegTest's sequencer.
#[derive(Default)]
pub struct ReverseScenario {}

impl Scenario for ReverseScenario {
    type Test = RegTest;

    async fn body(
        &mut self,
        test: &mut RegTest,
        run_context: &mut RunContext,
    ) -> Result<(), TestError> {
        run_context.info("reading back in reverse");
        ReverseReadBack::new().start(&test.sequencer).await
    }
}

#[component(test(base = RegTest, run = ReverseScenario))]
pub struct ReverseTest {}

register_test!(ReverseTest);

/// A write of random data to every register, then random writes and
/// reads, `count` of them, one in four with its data at the corners; each
/// randomized under the agent's configuration (so within its registers).
#[sequence(sequencer = BusSequencer, base = BusSeqBase)]
pub struct RandomAccess {
    count: u16,
}

impl Sequence for RandomAccess {
    async fn body(&mut self, _run_context: &mut RunContext) -> Result<(), TestError> {
        // Fills every register first: an inline constraint makes each
        // transfer a write to the given address.
        for addr in 0..self.config().regs {
            let mut item = BusItem::default();
            self.start_item(&mut item).await?;
            randomize_with!(item, &self.config(), {
                write == true;
                addr == local::addr;
            })?;
            self.finish_item(item).await?;
        }
        // Then random transfers, one in four with its data at the corners.
        for i in 0..self.count {
            let mut item = if i % 4 == 0 {
                BusItem::default().with_constraints(CornerData)
            } else {
                BusItem::default()
            };
            self.start_item(&mut item).await?;
            self.randomize_item(&mut item)?;
            self.finish_item(item).await?;
        }
        Ok(())
    }
}

/// Runs `RandomAccess` on RegTest's sequencer, 24 transfers a round.
#[derive(Default)]
pub struct RandomScenario {}

impl Scenario for RandomScenario {
    type Test = RegTest;

    async fn body(
        &mut self,
        test: &mut RegTest,
        run_context: &mut RunContext,
    ) -> Result<(), TestError> {
        let count = 24 * test.rounds;
        run_context.info(format!("{count} random transfers"));
        RandomAccess::new(count).start(&test.sequencer).await
    }
}

#[component(test(base = RegTest, run = RandomScenario))]
pub struct RandomTest {}

register_test!(RandomTest);

// ---------------------------------------------------------------------------
// A test written as a function, calling the VIP's methods as tasks
// ---------------------------------------------------------------------------

/// Writes a few registers and reads them back one by one, checking each
/// read where it is made, as a scenario of task calls on the VIP's
/// `BusBfm`: `BusSequence`'s `write` and `read`, through the sequencer.
#[testcase(base = RegTest)]
async fn direct_test(test: &mut RegTest, run_context: &mut RunContext) -> Result<(), TestError> {
    let mut bus = BusBfm::new(&test.sequencer);
    for addr in 0..4u8 {
        bus.write(addr, 0x0f00 | u16::from(addr)).await?;
    }
    for addr in 0..4u8 {
        let data = bus.read(addr).await?;
        if data != 0x0f00 | u16::from(addr) {
            run_context.error(format!("read {addr}: got {data:#06x}"));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Tests through the register model
// ---------------------------------------------------------------------------

/// Accesses through the register model: a register written by its fields'
/// values, a field written alone (`update`, from the mirror), and reads,
/// checked by the model against its mirror (`ReadCheck::On`).
#[testcase(base = RegTest)]
async fn ral_test(test: &mut RegTest, run_context: &mut RunContext) -> Result<(), TestError> {
    let seqr = &test.sequencer;
    let m = &test.model;
    m.ctrl
        .write(
            seqr,
            CtrlValue {
                enable: true,
                mode: 5,
                threshold: 0x80,
            },
        )
        .await?;
    // only `mode` changed: the others as mirrored
    m.ctrl
        .update(
            seqr,
            CtrlValue {
                mode: 2,
                ..m.ctrl.get()
            },
        )
        .await?;
    let mut channel = [false; 16];
    channel[3] = true;
    m.mask.write(seqr, MaskValue { channel }).await?;
    for (i, data) in m.data.iter().enumerate() {
        data.write_raw(seqr, 0x1000 + i as u16).await?;
    }
    let ctrl = m.ctrl.read(seqr).await?;
    run_context.info(format!("ctrl: {ctrl:?}"));
    m.mask.read(seqr).await?;
    for data in &m.data {
        data.read(seqr).await?;
    }
    if m.data[5].value.get() != 0x1005 {
        run_context.error("data[5]'s mirror is not what was written");
    }
    Ok(())
}

/// Checks every register's reset value (`HwResetSequence`).
#[testcase(base = RegTest)]
async fn hw_reset_test(test: &mut RegTest, _run_context: &mut RunContext) -> Result<(), TestError> {
    HwResetSequence::new(&*test.model)
        .start(&test.sequencer)
        .await
}

/// Writes each bit of every register's fields to 0 and 1 and reads it back
/// (`BitBashSequence`), leaving out the data registers.
#[testcase(base = RegTest)]
async fn bit_bash_test(test: &mut RegTest, _run_context: &mut RunContext) -> Result<(), TestError> {
    BitBashSequence::new(&*test.model)
        .skip::<Data>()
        .start(&test.sequencer)
        .await
}
