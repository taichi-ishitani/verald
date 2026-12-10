//! Accesses through a front door, run through the exported component with
//! `veryl_component::testing::MockSim`: the bus is a byte memory behind a
//! 16-bit front door taking an edge per beat.

mod common;

use std::cell::RefCell;
use std::collections::HashMap;

use common::refs::RefBlock;
use common::*;
use verald_tb_core::Methodology;
use verald_tb_core::prelude::*;
use verald_tb_ral::*;
use verald_tb_runtime::{TestError, testbench};
use veryl_component::Value;
use veryl_component::testing::MockSim;

thread_local! {
    static LOG: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    /// The design's registers, by byte address.
    static MEMORY: RefCell<HashMap<u64, u8>> = RefCell::new(HashMap::new());
}

fn log(entry: impl Into<String>) {
    LOG.with(|l| l.borrow_mut().push(entry.into()));
}

fn take_log() -> Vec<String> {
    LOG.with(|l| std::mem::take(&mut *l.borrow_mut()))
}

fn poke(addr: u64, bytes: &[u8]) {
    MEMORY.with(|m| {
        let mut m = m.borrow_mut();
        for (i, b) in bytes.iter().enumerate() {
            m.insert(addr + i as u64, *b);
        }
    });
}

#[component(sequencer(item = (), default_build))]
struct BusSequencer {}

/// A 16-bit bus: a beat of 2 bytes per edge; an access at 0x1030 gets an
/// error response.
impl RalFrontdoor for BusSequencer {
    async fn ral_access(
        _sequencer: &SequencerHandle<Self>,
        access: &mut RalAccess<'_>,
    ) -> Result<(), TestError> {
        let clk = testbench::registered_clock("clk")?;
        let mut status = Status::Ok;
        let mut beats = Vec::new();
        for mut beat in access.beats::<u16, u8>(2) {
            clk.edge().await;
            let addr = beat.addr();
            if addr == 0x1030 {
                status |= Status::Error;
            }
            match beat.direction() {
                Direction::Write => {
                    let data = beat.data();
                    poke(addr, &data.to_le_bytes());
                    beats.push(format!("{data:04x}"));
                }
                Direction::Read => {
                    let data = MEMORY.with(|m| {
                        let m = m.borrow();
                        let byte = |a| u16::from(m.get(&a).copied().unwrap_or(0));
                        byte(addr) | byte(addr + 1) << 8
                    });
                    beat.set_data(data);
                    beats.push(format!("{data:04x}"));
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

struct RalTestConfig {
    mode: &'static str,
}

#[component(test)]
struct RalTest {
    sequencer: SequencerHandle<BusSequencer>,
    model: Block0,
    refs: RefBlock,
    mode: &'static str,
}

#[component(test)]
impl Component for RalTest {
    type Context = RalTestConfig;

    fn build(scope: &Scope, config: RalTestConfig) -> Result<Self, TestError> {
        let sequencer = scope.create_instance::<BusSequencer>("bus", ())?;
        let prediction = if config.mode == "explicit" {
            Prediction::Explicit
        } else {
            Prediction::Auto
        };
        let read_check = if config.mode == "check" {
            ReadCheck::On
        } else {
            ReadCheck::Off
        };
        Ok(RalTest {
            sequencer: sequencer.handle(),
            model: Block0::new(0x1000, prediction, read_check)?,
            refs: RefBlock::new(0x2000, prediction, read_check)?,
            mode: config.mode,
        })
    }

    async fn run(&mut self, _run_context: &mut RunContext) -> Result<(), TestError> {
        let seqr = &self.sequencer;
        let m = &self.model;
        match self.mode {
            "update" => {
                // the mirror is the reset value: nothing to write
                let v = m.register_0.get();
                m.register_0.update(seqr, v).await?;
                log("no write");
                let mut v = m.register_0.get();
                v.bit_field_0 = 0x6;
                m.register_0.update(seqr, v).await?;
                // written once: the W1C field at 0, the RO field as mirrored
                log(format!("mirror {:#x}", m.register_0.get_raw()));
                m.register_0.update(seqr, v).await?;
                log("no write");
                // a 1 to a W1C field needs a write; it clears the bit
                let mut v = m.register_0.get();
                v.bit_field_1 = 0x1;
                m.register_0.update(seqr, v).await?;
                log(format!("w1c {:#x}", m.register_0.bit_field_1.get()));
            }
            "write_read" => {
                m.register_1[1].write_raw(seqr, 0x0a05).await?;
                log(format!("mirror {:#x}", m.register_1[1].get_raw()));
                poke(0x1014, &[0x0c, 0x0b]);
                let v = m.register_1[1].read(seqr).await?;
                log(format!("read {:?}", v.bit_field_0));
                poke(0x1000, &[0x34, 0x12, 0x01, 0x00]);
                let raw = m.register_0.read_raw(seqr).await?;
                log(format!(
                    "read {raw:#x}, rc {}",
                    m.register_0.bit_field_3.get()
                ));
            }
            "check" => {
                // the RW field differs from the mirror: an error; the
                // volatile one is not checked
                poke(0x1000, &[0xf7, 0x5a, 0x01, 0xff]);
                m.register_0.read(seqr).await?;
                log("read");
            }
            "bus_error" => match m
                .register_4
                .write(seqr, Register4Value { value: 0x12 })
                .await
            {
                Err(RalError::Bus { addr, direction }) => {
                    log(format!("{direction} {addr:#x}: error response"));
                    log(format!("mirror {:#x}", m.register_4.get_raw()));
                }
                other => log(format!("unexpected {other:?}")),
            },
            "indirect" => {
                let r = &self.refs;
                // ctrl updated first: index 2, select 1
                r.table[2].write_raw(seqr, 0x1234).await?;
                // the index already holding: no update
                r.table[2].write_raw(seqr, 0x5678).await?;
                // select 2, the index kept
                let value = r.extra.read_raw(seqr).await?;
                log(format!("extra {value:#x}, ctrl {:#x}", r.ctrl.get_raw()));
                log(format!("table[2] {:#x}", r.table[2].get_raw()));
            }
            "explicit" => {
                m.register_0.write_raw(seqr, 1).await?;
                log("not reached");
            }
            _ => unreachable!(),
        }
        Ok(())
    }
}

impl Test for RalTest {
    fn setup(setup_context: &mut SetupContext) -> Result<RalTestConfig, TestError> {
        Ok(RalTestConfig {
            mode: match setup_context.test_name() {
                "Update" => "update",
                "WriteRead" => "write_read",
                "Check" => "check",
                "BusError" => "bus_error",
                "Indirect" => "indirect",
                _ => "explicit",
            },
        })
    }
}

register_test!(Update, RalTest, ());
register_test!(WriteRead, RalTest, ());
register_test!(Check, RalTest, ());
register_test!(BusError, RalTest, ());
register_test!(Explicit, RalTest, ());
register_test!(Indirect, RalTest, ());

verald_tb_runtime::component!(Tb, Methodology);

fn run(test: &str) -> MockSim {
    take_log();
    MEMORY.with(|m| m.borrow_mut().clear());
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
    for _ in 0..40 {
        sim.clock(&mut tb).unwrap();
    }
    sim
}

#[test]
fn update_writes_only_what_needs_writing() {
    let sim = run("Update");
    assert!(sim.finish_requested(), "{:?}", sim.failures());
    assert!(sim.failures().is_empty(), "{:?}", sim.failures());
    assert_eq!(
        take_log(),
        [
            "no write",
            "write 0x1000 [5a06 0001]",
            "mirror 0x15af6",
            "no write",
            "write 0x1000 [5a16 0001]",
            "w1c 0xe",
        ]
    );
}

#[test]
fn write_and_read_predict_automatically() {
    let sim = run("WriteRead");
    assert!(sim.failures().is_empty(), "{:?}", sim.failures());
    assert_eq!(
        take_log(),
        [
            "write 0x1014 [0a05]",
            "mirror 0xa05",
            "read 0x1014 [0b0c]",
            "read [12, 11]",
            "read 0x1000 [1234 0001]",
            "read 0x11234, rc false",
        ]
    );
}

#[test]
fn a_read_differing_from_the_mirror_is_an_error() {
    let sim = run("Check");
    assert_eq!(take_log(), ["read 0x1000 [5af7 ff01]", "read"]);
    let failures = format!("{:?}", sim.failures());
    assert!(
        failures.contains("1 error; the first: register_0: `bit_field_0` read 0x7, expected 0x0"),
        "{failures}"
    );
    assert!(!failures.contains("bit_field_4"), "{failures}");
}

#[test]
fn an_error_response_is_an_err_and_predicts_nothing() {
    let sim = run("BusError");
    assert!(sim.failures().is_empty(), "{:?}", sim.failures());
    assert_eq!(
        take_log(),
        [
            "write 0x1030 [0012]",
            "write 0x1030: error response",
            "mirror 0x0"
        ]
    );
}

#[test]
fn an_explicitly_predicted_model_needs_a_subscriber() {
    let sim = run("Explicit");
    assert!(take_log().is_empty());
    let failures = format!("{:?}", sim.failures());
    assert!(
        failures.contains("no subscriber is connected"),
        "{failures}"
    );
}

#[test]
fn an_indirect_access_sets_its_index_fields_first() {
    let sim = run("Indirect");
    assert!(sim.failures().is_empty(), "{:?}", sim.failures());
    assert_eq!(
        take_log(),
        [
            "write 0x2000 [0200 0001]",
            "write 0x2010 [1234]",
            "write 0x2010 [5678]",
            "write 0x2000 [0200 0002]",
            "read 0x2010 [5678]",
            "extra 0x5678, ctrl 0x20200",
            "table[2] 0x5678",
        ]
    );
}
