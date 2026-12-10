//! The built-in sequences, run through the exported component with
//! `veryl_component::testing::MockSim`: the design is a byte memory behind
//! an 8-bit front door, with bits that cannot be written and an indirect
//! register's data selected by its index.

use std::cell::RefCell;
use std::collections::HashMap;

use verald_tb_core::Methodology;
use verald_tb_core::prelude::*;
use verald_tb_ral::field_types::*;
use verald_tb_ral::*;
use verald_tb_runtime::{TestError, testbench};
use veryl_component::Value;
use veryl_component::testing::MockSim;

thread_local! {
    static LOG: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    /// The design's bytes, by address.
    static MEMORY: RefCell<HashMap<u64, u8>> = RefCell::new(HashMap::new());
    /// The bits of each byte a write changes; all when missing.
    static WRITABLE: RefCell<HashMap<u64, u8>> = RefCell::new(HashMap::new());
}

fn log(entry: impl Into<String>) {
    LOG.with(|l| l.borrow_mut().push(entry.into()));
}

fn take_log() -> Vec<String> {
    LOG.with(|l| std::mem::take(&mut *l.borrow_mut()))
}

fn byte(addr: u64) -> u8 {
    MEMORY.with(|m| m.borrow().get(&addr).copied().unwrap_or(0))
}

fn poke(addr: u64, value: u8) {
    MEMORY.with(|m| m.borrow_mut().insert(addr, value));
}

const INDEX: u64 = 0x1010;
const TABLE: u64 = 0x1014;
const ERROR: u64 = 0x1018;

/// 0x00: `f0` read-write, bits 4 to 7 no field, `f1` read-only.
#[reg(width = 16)]
pub struct Ctrl {
    #[field(lsb = 0, width = 4)]
    pub f0: Rw,
    #[field(lsb = 8, width = 4, reset = 0x5)]
    pub f1: Ro,
}

/// 0x04: write-only.
#[reg(width = 8, rights = wo)]
pub struct Wonly {
    #[field(lsb = 0, width = 8)]
    pub value: Wo,
}

/// 0x08: volatile: never checked.
#[reg(width = 8)]
pub struct Volatile {
    #[field(lsb = 0, width = 8, volatile)]
    pub value: Rw,
}

#[reg(width = 8)]
pub struct Index {
    #[field(lsb = 0, width = 2)]
    pub index: Rw,
}

/// 0x14, by `index.index`.
#[reg(width = 8, kind = indirect, array = [2], block = SeqBlock, ref(index.index))]
pub struct Table {
    #[field(lsb = 0, width = 8, reset = 0xa0)]
    pub value: Rw,
}

/// 0x18: every access gets an error response.
#[reg(width = 8)]
pub struct Faulty {
    #[field(lsb = 0, width = 8)]
    pub value: Rw,
}

#[block]
pub struct SeqBlock {
    #[addrmap(0x00)]
    pub ctrl: Ctrl,
    #[addrmap(0x04)]
    pub wonly: Wonly,
    #[addrmap(0x08)]
    pub status: Volatile,
    #[addrmap(0x10)]
    pub index: Index,
    #[addrmap(0x14)]
    pub table: Table,
    #[addrmap(0x18)]
    pub faulty: Faulty,
}

#[component(sequencer(item = (), default_build))]
struct BusSequencer {}

/// An 8-bit bus: a beat of a byte per edge.
impl RalFrontdoor for BusSequencer {
    async fn ral_access(
        _sequencer: &SequencerHandle<Self>,
        access: &mut RalAccess<'_>,
    ) -> Result<(), TestError> {
        let clk = testbench::registered_clock("clk")?;
        let mut status = Status::Ok;
        let mut beats = Vec::new();
        for mut beat in access.beats::<u8, u8>(1) {
            clk.edge().await;
            let mut addr = beat.addr();
            if addr == ERROR {
                status |= Status::Error;
            }
            if addr == TABLE {
                addr = 0x1100 + u64::from(byte(INDEX) & 3);
            }
            match beat.direction() {
                Direction::Write => {
                    let mask = WRITABLE.with(|w| w.borrow().get(&addr).copied().unwrap_or(0xff));
                    let data = beat.data();
                    poke(addr, (byte(addr) & !mask) | (data & mask));
                    beats.push(format!("{data:02x}"));
                }
                Direction::Read => {
                    let data = byte(addr);
                    beat.set_data(data);
                    beats.push(format!("{data:02x}"));
                }
            }
        }
        access.status = status;
        log(format!(
            "{} {:#x} [{}]",
            access.direction,
            access.addr,
            beats.join(" ")
        ));
        Ok(())
    }
}

#[component(test)]
struct SeqTest {
    sequencer: SequencerHandle<BusSequencer>,
    model: SeqBlock,
    mode: &'static str,
}

#[component(test)]
impl Component for SeqTest {
    type Context = &'static str;

    fn build(scope: &Scope, mode: &'static str) -> Result<Self, TestError> {
        let sequencer = scope.create_instance::<BusSequencer>("bus", ())?;
        Ok(SeqTest {
            sequencer: sequencer.handle(),
            model: SeqBlock::new(
                0x1000,
                Prediction::Auto,
                if mode == "hw_reset_on" {
                    ReadCheck::On
                } else {
                    ReadCheck::Off
                },
            )?,
            mode,
        })
    }

    async fn run(&mut self, _run_context: &mut RunContext) -> Result<(), TestError> {
        let seqr = &self.sequencer;
        let m = &self.model;
        match self.mode {
            "hw_reset" | "hw_reset_on" => HwResetSequence::new(m).start(seqr).await?,
            "hw_reset_skip" => {
                HwResetSequence::new(m)
                    .skip::<Ctrl>()
                    .skip::<Table>()
                    .start(seqr)
                    .await?
            }
            "bit_bash" => {
                BitBashSequence::new(m)
                    .skip::<Index>()
                    .skip::<Table>()
                    .skip::<Faulty>()
                    .start(seqr)
                    .await?
            }
            _ => {
                BitBashSequence::new(m)
                    .skip::<Ctrl>()
                    .skip::<Index>()
                    .skip::<Faulty>()
                    .start(seqr)
                    .await?
            }
        }
        log("done");
        Ok(())
    }
}

impl Test for SeqTest {
    fn setup(setup_context: &mut SetupContext) -> Result<&'static str, TestError> {
        Ok(match setup_context.test_name() {
            "HwReset" => "hw_reset",
            "HwResetOn" => "hw_reset_on",
            "HwResetSkip" => "hw_reset_skip",
            "BitBash" => "bit_bash",
            _ => "bit_bash_table",
        })
    }
}

register_test!(HwReset, SeqTest, ());
register_test!(HwResetOn, SeqTest, ());
register_test!(HwResetSkip, SeqTest, ());
register_test!(BitBash, SeqTest, ());
register_test!(BitBashTable, SeqTest, ());

verald_tb_runtime::component!(Tb, Methodology);

/// The design after its reset: the registers at their reset values.
fn reset_design() {
    take_log();
    MEMORY.with(|m| m.borrow_mut().clear());
    WRITABLE.with(|w| w.borrow_mut().clear());
    poke(0x1001, 0x05);
    poke(0x1100, 0xa0);
    poke(0x1101, 0xa0);
    // f1 read-only, bits 4 to 7 nothing
    WRITABLE.with(|w| {
        let mut w = w.borrow_mut();
        w.insert(0x1000, 0x0f);
        w.insert(0x1001, 0xf0);
    });
}

fn run(test: &str) -> MockSim {
    let mut sim = MockSim::new();
    let mut tb = sim.build::<Tb>().unwrap();
    sim.init(&mut tb).unwrap();
    let clk = sim.clock_ref("clk");
    sim.call_with_refs(
        &mut tb,
        "set_clock",
        &[Value::Str("clk".into()).into(), clk],
    )
    .unwrap();
    sim.call(&mut tb, "start", &[Value::Str(test.into())])
        .unwrap();
    sim.set_fired_clock("clk");
    for _ in 0..200 {
        sim.clock(&mut tb).unwrap();
    }
    sim
}

fn messages(sim: &MockSim) -> String {
    format!("{:?} {:?}", sim.failures(), sim.logs())
}

#[test]
fn hw_reset_reads_every_register_checked() {
    reset_design();
    let sim = run("HwReset");
    assert_eq!(
        take_log(),
        [
            "read 0x1000 [00 05]",
            // the write-only register left out; the volatile one not read
            "read 0x1010 [00]",
            // the index already 0: written only for the second element
            "read 0x1014 [a0]",
            "write 0x1010 [01]",
            "read 0x1014 [a0]",
            "read 0x1018 [00]",
            "done",
        ]
    );
    let messages = messages(&sim);
    assert!(
        messages.contains("wonly: no field is readable: left out"),
        "{messages}"
    );
    // the only error: the error response, after which the sequence went on
    assert!(
        messages.contains("1 error; the first: faulty: an error response to the read of 0x1018"),
        "{messages}"
    );
}

#[test]
fn hw_reset_reports_a_value_differing_from_the_reset_value() {
    reset_design();
    poke(0x1000, 0x03);
    let sim = run("HwReset");
    let messages = messages(&sim);
    assert!(
        messages.contains("ctrl: reset value: `f0` read 0x3, expected 0x0"),
        "{messages}"
    );
}

#[test]
fn hw_reset_leaves_out_the_registers_skipped() {
    reset_design();
    run("HwResetSkip");
    assert_eq!(take_log(), ["read 0x1010 [00]", "read 0x1018 [00]", "done"]);
}

#[test]
fn bit_bash_writes_and_reads_back_each_bit_checked() {
    reset_design();
    let sim = run("BitBash");
    let log = take_log();
    // f0's 4 bits and f1's 4, each twice: a write and a read
    assert_eq!(log.len(), 8 * 2 * 2 + 1, "{log:?}");
    assert_eq!(
        &log[..4],
        [
            "write 0x1000 [01 05]",
            "read 0x1000 [01 05]",
            "write 0x1000 [00 05]",
            "read 0x1000 [00 05]",
        ]
    );
    // f1 read-only: written, unchanged, as predicted
    assert_eq!(log[16], "write 0x1000 [00 04]");
    assert_eq!(log[17], "read 0x1000 [00 05]");
    assert!(!sim.failed(), "{}", messages(&sim));
}

#[test]
fn bit_bash_reports_a_bit_that_does_not_change() {
    reset_design();
    WRITABLE.with(|w| w.borrow_mut().insert(0x1000, 0x0b));
    let sim = run("BitBash");
    let messages = messages(&sim);
    assert!(
        messages.contains("ctrl: writing 1 to bit 2: `f0` read 0x0, expected 0x4"),
        "{messages}"
    );
}

#[test]
fn bit_bash_reaches_an_indirect_register_s_elements() {
    reset_design();
    let sim = run("BitBashTable");
    let log = take_log();
    // the first element at the index as it is; the second's set first
    assert_eq!(&log[..2], ["write 0x1014 [a1]", "read 0x1014 [a1]"]);
    let at = log.iter().position(|e| e == "write 0x1010 [01]");
    assert_eq!(at, Some(8 * 2 * 2), "{log:?}");
    assert!(
        !log[at.unwrap() + 1..]
            .iter()
            .any(|e| e.starts_with("write 0x1010")),
        "{log:?}"
    );
    assert!(!sim.failed(), "{}", messages(&sim));
}

#[test]
fn a_model_checking_reads_reports_a_mismatch_once() {
    reset_design();
    poke(0x1000, 0x03);
    let sim = run("HwResetOn");
    let messages = messages(&sim);
    // the model's report at the read, not the sequence's; and the error
    // response
    assert!(
        messages.contains("ctrl: `f0` read 0x3, expected 0x0"),
        "{messages}"
    );
    assert!(!messages.contains("reset value:"), "{messages}");
    assert!(messages.contains("2 errors"), "{messages}");
}
