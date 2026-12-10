//! Verald's field types, each predicted through a front door: run
//! through the exported component with `veryl_component::testing::MockSim`,
//! the bus a byte memory behind an 8-bit front door taking an edge per
//! beat. Each type is a 4-bit field reset to 0x5 in a register of its own.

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
    /// The design's registers, by byte address.
    static MEMORY: RefCell<HashMap<u64, u8>> = RefCell::new(HashMap::new());
}

fn log(entry: impl Into<String>) {
    LOG.with(|l| l.borrow_mut().push(entry.into()));
}

fn take_log() -> Vec<String> {
    LOG.with(|l| std::mem::take(&mut *l.borrow_mut()))
}

fn poke(addr: u64, byte: u8) {
    MEMORY.with(|m| m.borrow_mut().insert(addr, byte));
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
        for mut beat in access.beats::<u8, u8>(1) {
            clk.edge().await;
            let addr = beat.addr();
            match beat.direction() {
                Direction::Write => poke(addr, beat.data()),
                Direction::Read => {
                    beat.set_data(MEMORY.with(|m| m.borrow().get(&addr).copied().unwrap_or(0)))
                }
            }
        }
        access.status = Status::Ok;
        Ok(())
    }
}

/// A register of each type, `$reg` at `$offset` as `$member`, and
/// `exercise_all`, exercising each in order.
macro_rules! types {
    ($($member:ident: $reg:ident($ty:ident) @ $offset:literal,)*) => {
        $(
            #[reg(width = 8)]
            pub struct $reg {
                #[field(lsb = 0, width = 4, reset = 0x5)]
                pub field: $ty,
            }
        )*

        #[block]
        pub struct Types {
            $(
                #[addrmap($offset)]
                pub $member: $reg,
            )*
        }

        async fn exercise_all(
            seqr: &SequencerHandle<BusSequencer>,
            m: &Types,
        ) -> Result<(), TestError> {
            $(
                log(format!(
                    "{}: {}",
                    stringify!($ty),
                    exercise(seqr, &m.$member, 0x1000 + $offset).await?
                ));
            )*
            Ok(())
        }
    };
}

types! {
    rw: RwReg(Rw) @ 0x00,
    ro: RoReg(Ro) @ 0x01,
    wo: WoReg(Wo) @ 0x02,
    rc: RcReg(Rc) @ 0x03,
    rs: RsReg(Rs) @ 0x04,
    wrc: WrcReg(Wrc) @ 0x05,
    wrs: WrsReg(Wrs) @ 0x06,
    wc: WcReg(Wc) @ 0x07,
    ws: WsReg(Ws) @ 0x08,
    wsrc: WsrcReg(Wsrc) @ 0x09,
    wcrs: WcrsReg(Wcrs) @ 0x0a,
    w1c: W1cReg(W1c) @ 0x0b,
    w1s: W1sReg(W1s) @ 0x0c,
    w1t: W1tReg(W1t) @ 0x0d,
    w0c: W0cReg(W0c) @ 0x0e,
    w0s: W0sReg(W0s) @ 0x0f,
    w0t: W0tReg(W0t) @ 0x10,
    w1src: W1srcReg(W1src) @ 0x11,
    w1crs: W1crsReg(W1crs) @ 0x12,
    w0src: W0srcReg(W0src) @ 0x13,
    w0crs: W0crsReg(W0crs) @ 0x14,
    woc: WocReg(Woc) @ 0x15,
    wos: WosReg(Wos) @ 0x16,
    w1: W1Reg(W1) @ 0x17,
    wo1: Wo1Reg(Wo1) @ 0x18,
}

/// The value `get` gives (each field at its value of no effect, if it has
/// one), the mirror after writing 0x3 and then 0xc, and after reading 0xa.
async fn exercise<R: Reg<Raw = u8>>(
    seqr: &SequencerHandle<BusSequencer>,
    reg: &Register<R>,
    addr: u64,
) -> Result<String, TestError> {
    let mut words = [0u64];
    R::value_to_words(&reg.get(), &mut words);
    let get = words[0];
    reg.write_raw(seqr, 0x3).await?;
    let first = reg.get_raw();
    reg.write_raw(seqr, 0xc).await?;
    let second = reg.get_raw();
    poke(addr, 0xa);
    reg.read_raw(seqr).await?;
    let read = reg.get_raw();
    Ok(format!(
        "get {get:#x}, write {first:#x}, {second:#x}, read {read:#x}"
    ))
}

#[component(test)]
struct TypesTest {
    sequencer: SequencerHandle<BusSequencer>,
    model: Types,
}

#[component(test)]
impl Component for TypesTest {
    type Context = ();

    fn build(scope: &Scope, _config: ()) -> Result<Self, TestError> {
        let sequencer = scope.create_instance::<BusSequencer>("bus", ())?;
        Ok(TypesTest {
            sequencer: sequencer.handle(),
            model: Types::new(0x1000, Prediction::Auto, ReadCheck::Off)?,
        })
    }

    async fn run(&mut self, _run_context: &mut RunContext) -> Result<(), TestError> {
        let seqr = &self.sequencer;
        let m = &self.model;
        exercise_all(seqr, m).await?;
        // a reset lets W1 and WO1 be written once more
        m.reset();
        m.w1.write_raw(seqr, 0xc).await?;
        m.wo1.write_raw(seqr, 0xc).await?;
        log(format!(
            "after a reset: W1 {:#x}, WO1 {:#x}",
            m.w1.get_raw(),
            m.wo1.get_raw()
        ));
        Ok(())
    }
}

impl Test for TypesTest {
    fn setup(_setup_context: &mut SetupContext) -> Result<(), TestError> {
        Ok(())
    }
}

register_test!(AllTypes, TypesTest, ());

verald_tb_runtime::component!(Tb, Methodology);

#[test]
fn each_type_predicts_as_its_access() {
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
    sim.call(&mut tb, "start", &[Value::Str("AllTypes".into())])
        .unwrap();
    sim.set_fired_clock("clk");
    for _ in 0..200 {
        sim.clock(&mut tb).unwrap();
    }
    assert!(sim.finish_requested(), "{:?}", sim.failures());
    assert!(sim.failures().is_empty(), "{:?}", sim.failures());
    // Reset 0x5; the writes 0x3 and 0xc, the read 0xa; all ones 0xf.
    assert_eq!(
        take_log(),
        [
            "Rw: get 0x5, write 0x3, 0xc, read 0xa",
            "Ro: get 0x5, write 0x5, 0x5, read 0xa",
            "Wo: get 0x5, write 0x3, 0xc, read 0xc",
            "Rc: get 0x5, write 0x5, 0x5, read 0x0",
            "Rs: get 0x5, write 0x5, 0x5, read 0xf",
            "Wrc: get 0x5, write 0x3, 0xc, read 0x0",
            "Wrs: get 0x5, write 0x3, 0xc, read 0xf",
            "Wc: get 0x5, write 0x0, 0x0, read 0xa",
            "Ws: get 0x5, write 0xf, 0xf, read 0xa",
            "Wsrc: get 0x5, write 0xf, 0xf, read 0x0",
            "Wcrs: get 0x5, write 0x0, 0x0, read 0xf",
            "W1c: get 0x0, write 0x4, 0x0, read 0xa",
            "W1s: get 0x0, write 0x7, 0xf, read 0xa",
            "W1t: get 0x0, write 0x6, 0xa, read 0xa",
            "W0c: get 0xf, write 0x1, 0x0, read 0xa",
            "W0s: get 0xf, write 0xd, 0xf, read 0xa",
            "W0t: get 0xf, write 0x9, 0xa, read 0xa",
            "W1src: get 0x0, write 0x7, 0xf, read 0x0",
            "W1crs: get 0x0, write 0x4, 0x0, read 0xf",
            "W0src: get 0xf, write 0xd, 0xf, read 0x0",
            "W0crs: get 0xf, write 0x1, 0x0, read 0xf",
            "Woc: get 0x5, write 0x0, 0x0, read 0x0",
            "Wos: get 0x5, write 0xf, 0xf, read 0xf",
            "W1: get 0x5, write 0x3, 0x3, read 0xa",
            "Wo1: get 0x5, write 0x3, 0x3, read 0x3",
            "after a reset: W1 0xc, WO1 0xc",
        ]
    );
}
