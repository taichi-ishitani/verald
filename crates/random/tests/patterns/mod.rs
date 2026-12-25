//! Constraint patterns shared by the solver's benchmark
//! (`examples/solver_bench.rs`) and the distribution tests
//! (`tests/distribution.rs`).

#![allow(dead_code)]

use bnum::types::{U256, U512};
use verald_random::{RandEnum, constraints, randomize};

/// A length alone in a narrow range: drawn from its domain, without SAT.
#[randomize]
#[derive(Clone, Debug, Default)]
pub struct Alone {
    #[rand]
    pub len: u32,
}

#[constraints]
impl Alone {
    fn c() {
        len >= 1;
        len <= 32;
    }
}

/// The same narrow range, tied to another variable: solved by SAT.
#[randomize]
#[derive(Clone, Debug, Default)]
pub struct Narrow {
    #[rand]
    pub len: u32,
    #[rand]
    pub beats: u32,
}

#[constraints]
impl Narrow {
    fn c() {
        len >= 1;
        len <= 32;
        beats == (len + 3) / 4;
    }
}

/// Variables tied by a division by a variable.
#[randomize]
#[derive(Clone, Debug, Default)]
pub struct Div {
    #[rand]
    pub x: u32,
    #[rand]
    pub y: u32,
    #[rand]
    pub q: u32,
}

#[constraints]
impl Div {
    fn c() {
        x < 4096;
        y >= 1;
        y <= 16;
        q == x / y;
    }
}

/// A sum fixed by a constant, neither side a variable alone: moving a
/// term across leaves the size alone.
#[randomize]
#[derive(Clone, Debug, Default)]
pub struct Sum {
    #[rand]
    pub addr: u32,
    #[rand]
    pub size: u32,
    pub limit: u32,
}

impl Sum {
    pub fn new() -> Sum {
        Sum {
            limit: 0x1000,
            ..Default::default()
        }
    }
}

#[constraints]
impl Sum {
    fn c() {
        addr + size == limit;
        size >= 1;
        size <= 256;
    }
}

/// A sum fixed by a constant with another tie between its terms: moving a
/// term across still leaves a condition for SAT.
#[randomize]
#[derive(Clone, Debug, Default)]
pub struct SumTied {
    #[rand]
    pub b: u8,
    #[rand]
    pub c: u8,
}

#[constraints]
impl SumTied {
    fn tie() {
        b + c == 100;
        b < c;
    }
}

/// Two variables tied by an order, which no rewriting unties: drawn all
/// at once and checked, uniform over the pairs.
#[randomize]
#[derive(Clone, Debug, Default)]
pub struct Pair {
    #[rand]
    pub x: u8,
    #[rand]
    pub y: u8,
}

#[constraints]
impl Pair {
    fn c() {
        x <= 7;
        y <= 7;
        x < y;
    }
}

/// Variables in a line, strictly and not, one bounded apart: drawn
/// together, sorted, all at once (`chain.rs`).
#[randomize]
#[derive(Clone, Debug, Default)]
pub struct Ordered {
    #[rand]
    pub a: u8,
    #[rand]
    pub b: u8,
    #[rand]
    pub c: u8,
    #[rand]
    pub d: u8,
}

#[constraints]
impl Ordered {
    fn order() {
        a < b;
        c >= b;
        c < d;
        d <= 9;
        b != 4;
    }
}

/// Variables in a line with gaps, one below the one before it: drawn
/// together, sorted, all at once (`chain.rs`).
#[randomize]
#[derive(Clone, Debug, Default)]
pub struct Spaced {
    #[rand]
    pub a: u8,
    #[rand]
    pub b: u8,
    #[rand]
    pub c: u8,
    #[rand]
    pub d: u8,
}

#[constraints]
impl Spaced {
    fn order() {
        b >= a + 2;
        c > b + 1;
        d >= c - 3;
        d <= 12;
        c <= 12;
    }
}

/// Variables in a partial order (an N: `a < b`, `c < b`, `c < d`): split
/// into chains (`a < b`, `c < d`), `c < b` checked after the draw.
#[randomize]
#[derive(Clone, Debug, Default)]
pub struct Poset {
    #[rand]
    pub a: u16,
    #[rand]
    pub b: u16,
    #[rand]
    pub c: u16,
    #[rand]
    pub d: u16,
}

#[constraints]
impl Poset {
    fn order() {
        a < b;
        c < b;
        c < d;
        b < 1000;
        d < 1000;
    }
}

/// A grid increasing along its rows and its columns (a partial order of
/// nine variables): its rows chains, its columns checked after the draw.
#[randomize]
#[derive(Clone, Debug, Default)]
pub struct Grid {
    #[rand]
    pub x: [u16; 9],
}

#[constraints]
impl Grid {
    fn order() {
        x[8] < 1000;
        x[0] < x[1];
        x[1] < x[2];
        x[3] < x[4];
        x[4] < x[5];
        x[6] < x[7];
        x[7] < x[8];
        x[0] < x[3];
        x[3] < x[6];
        x[1] < x[4];
        x[4] < x[7];
        x[2] < x[5];
        x[5] < x[8];
    }
}

/// The same in few values, for the distribution tests.
#[randomize]
#[derive(Clone, Debug, Default)]
pub struct SmallPoset {
    #[rand]
    pub a: u8,
    #[rand]
    pub b: u8,
    #[rand]
    pub c: u8,
    #[rand]
    pub d: u8,
}

#[constraints]
impl SmallPoset {
    fn order() {
        a < b;
        c < b;
        c < d;
        b <= 9;
        d <= 9;
    }
}

/// Two variables within two of each other (a cycle of orders, not
/// chained) and a third above one of them.
#[randomize]
#[derive(Clone, Debug, Default)]
pub struct Near {
    #[rand]
    pub x: u8,
    #[rand]
    pub y: u8,
    #[rand]
    pub z: u8,
}

#[constraints]
impl Near {
    fn order() {
        x <= y + 2;
        y <= x + 2;
        z > y;
        z <= 9;
        x <= 9;
    }
}

/// The elements of a list in order, by a loop: a chain once unrolled.
#[randomize]
#[derive(Clone, Debug, Default)]
pub struct Sorted {
    #[rand]
    pub list: Vec<u8>,
}

#[constraints]
impl Sorted {
    fn c() {
        list.len() == 4;
        for i in 0..list.len() {
            list[i] < 8;
            if i + 1 < list.len() {
                list[i] <= list[i + 1];
            }
        }
    }
}

/// Bus data wider than 128 bits, each element bounded alone: drawn from
/// its domain, without SAT.
#[randomize]
#[derive(Clone, Debug, Default)]
pub struct WideAlone {
    #[rand]
    pub data: Vec<U512>,
}

#[constraints]
impl WideAlone {
    fn c() {
        data.len() >= 1;
        data.len() <= 8;
        for i in 0..data.len() {
            data[i] >> 384 == 0;
            data[i] != 0;
        }
    }
}

/// Wide variables tied by an order and a definition: drawn all at once
/// (half the draws hold), the definition computed.
#[randomize]
#[derive(Clone, Debug, Default)]
pub struct WideTied {
    #[rand]
    pub a: U512,
    #[rand]
    pub b: U512,
    #[rand]
    pub c: U512,
}

#[constraints]
impl WideTied {
    fn tie() {
        a < b;
        c == a ^ b;
    }
}

/// Wide data under a random mask, which draws seldom keep: solved by SAT
/// over 512-bit variables.
#[randomize]
#[derive(Clone, Debug, Default)]
pub struct WideMask {
    #[rand]
    pub mask: U512,
    #[rand]
    pub data: Vec<U512>,
}

#[constraints]
impl WideMask {
    fn c() {
        mask != 0;
        data.len() >= 1;
        data.len() <= 4;
        for i in 0..data.len() {
            data[i] & mask == data[i];
        }
    }
}

impl WideMask {
    /// With the mask chosen first: a constant to the elements.
    pub fn randomize_mask_first(&mut self) {
        verald_random::randomize_with!(*self, {
            solve_order([mask], [data]);
        })
        .unwrap();
    }
}

/// `WideMask` over a fixed-size array, the mask chosen first: chosen in
/// the size phase, it is a constant to the loop, solved element by
/// element. The
/// elements are named one by one, as a version without arrays in
/// `solve_order` takes them, for the benchmark to compare.
#[randomize]
#[derive(Clone, Debug, Default)]
pub struct WideMaskArray {
    #[rand]
    pub mask: U512,
    #[rand]
    pub data: [U512; 8],
}

#[constraints]
impl WideMaskArray {
    fn c() {
        mask != 0;
        for x in data {
            x & mask == x;
        }
        solve_order(
            [mask],
            [
                data[0], data[1], data[2], data[3], data[4], data[5], data[6], data[7],
            ],
        );
    }
}

/// An address aligned by a constant modulus (4 KB): one draw in 4096
/// holds, if drawn from the whole range.
#[randomize]
#[derive(Clone, Debug, Default)]
pub struct ModConst {
    #[rand]
    pub addr: u64,
}

#[constraints]
impl ModConst {
    fn c() {
        addr >> 32 == 0;
        addr % 4096 == 0;
    }
}

/// A remainder by a modulus not a power of two.
#[randomize]
#[derive(Clone, Debug, Default)]
pub struct ModOdd {
    #[rand]
    pub a: u16,
}

#[constraints]
impl ModOdd {
    fn c() {
        a % 3 == 1;
        a >= 100;
    }
}

/// Bits fixed by constant masks: 9 bits fixed, by `&` and by `|`.
#[randomize]
#[derive(Clone, Debug, Default)]
pub struct MaskFixed {
    #[rand]
    pub a: u32,
}

#[constraints]
impl MaskFixed {
    fn c() {
        a & 0x00f0_0f0f == 0x0050_0101;
        a | 0x8000_0000 == a;
    }
}

/// An address aligned by a mask and tied to a length (a boundary it must
/// not cross, as AXI's 4 KB one).
#[randomize]
#[derive(Clone, Debug, Default)]
pub struct MaskTied {
    #[rand]
    pub addr: u32,
    #[rand]
    pub len: u8,
}

#[constraints]
impl MaskTied {
    fn c() {
        addr & 0xfff == 0;
        len >= 1;
        len <= 16;
        addr + len * 256 <= 0x10000;
    }
}

/// A bus request's kind: the fields' constraints branch on it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, RandEnum)]
pub enum Op {
    #[default]
    Read,
    Write,
    Atomic,
    Message,
}

/// A bus request whose fields `if`s on its kind decide (as pzcorebus's
/// master item): the beats one value from the kind and the length, chosen
/// after them; an atomic's operation and a message's code 0 for the other
/// kinds; the data by the beats.
#[randomize]
#[derive(Clone, Debug, Default)]
pub struct BusReq {
    #[rand]
    pub op: Op,
    #[rand]
    pub length: u32,
    #[rand]
    pub beats: u32,
    #[rand]
    pub atomic_op: u32,
    #[rand]
    pub code: u32,
    #[rand]
    pub data: Vec<u32>,
}

#[constraints]
impl BusReq {
    fn c() {
        solve_order([op], [length], [beats], [data]);
        if op == Op::Message {
            length == 0;
        } else {
            length >= 1;
            length <= 16;
        }
        beats <= 16;
        if op == Op::Message {
            beats == 0;
        } else if op == Op::Atomic {
            beats == (length + 3) / 4;
        } else {
            beats == (length + 1) / 2;
        }
        if op == Op::Atomic {
            atomic_op >> 4 == 0;
        } else {
            atomic_op == 0;
        }
        if op == Op::Message {
            code >> 8 == 0;
        } else {
            code == 0;
        }
        if op == Op::Read {
            data.len() == 0;
        } else {
            data.len() == beats;
        }
        for d in data {
            d >> 16 == 0;
        }
    }
}

/// An address aligned to a transfer size (as AXI's `AxSIZE`), the size
/// usually chosen first: the share of addresses allowed halves with each
/// size.
#[randomize]
#[derive(Clone, Debug, Default)]
pub struct Aligned {
    #[rand]
    pub size: u8,
    #[rand]
    pub addr: u64,
}

#[constraints]
impl Aligned {
    fn c() {
        size <= 7;
        addr >> 32 == 0;
        addr % (1 << size) == 0;
    }
}

impl Aligned {
    /// With the size chosen first.
    pub fn randomize_size_first(&mut self) {
        verald_random::randomize_with!(*self, {
            solve_order([size], [addr]);
        })
        .unwrap();
    }
}

/// A pair of a span, tied to each other.
#[randomize]
#[derive(Clone, Debug, Default)]
pub struct Span {
    #[rand]
    pub lo: u8,
    #[rand]
    pub hi: u8,
}

/// Spans, each constrained by a loop over the elements: the elements are
/// independent, each a small problem of one shape.
#[randomize]
#[derive(Clone, Debug, Default)]
pub struct Spans {
    #[rand]
    pub spans: Vec<Span>,
}

#[constraints]
impl Spans {
    fn size() {
        spans.len() >= 1;
        spans.len() <= 4;
    }
    fn order() {
        for s in spans {
            s.lo < s.hi;
            s.hi < 8;
        }
    }
}

/// A `Vec` of increasing elements: a size phase and an elements phase
/// where the elements depend on each other.
#[randomize]
#[derive(Clone, Debug, Default)]
pub struct Array {
    #[rand]
    pub list: Vec<u16>,
}

#[constraints]
impl Array {
    fn size() {
        list.len() >= 1;
        list.len() <= 16;
    }
    fn increasing() {
        for i in 0..list.len() {
            list[i] < 1000;
            if i + 1 < list.len() {
                list[i] < list[i + 1];
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, RandEnum)]
pub enum Cmd {
    #[default]
    Null,
    Read,
    Write,
    WriteNp,
    Broadcast,
    Atomic,
    AtomicNp,
    Message,
    MessageNp,
}

/// A bus request: an enum, narrow and wide integers tied by arithmetic,
/// and a `Vec` sized by them. The `solve_order`s are given inline
/// (see `REQ_*` in the users).
#[randomize]
#[derive(Clone, Debug, Default)]
pub struct Req {
    #[rand]
    pub cmd: Cmd,
    #[rand]
    pub id: u32,
    #[rand]
    pub addr: u64,
    #[rand]
    pub len: u32,
    #[rand]
    pub beats: u32,
    #[rand]
    pub data: Vec<U512>,
}

#[constraints]
impl Req {
    fn c() {
        cmd != Cmd::Null;
        id >> 4 == 0;
        addr >> 32 == 0;
        len >= 1;
        len <= 32;
        let offset: u32 = (addr >> 2) % 4;
        beats == (len + offset + 3) / 4;
        beats <= 32;
        if cmd.inside([Cmd::Write, Cmd::WriteNp]) {
            data.len() == beats;
        } else {
            data.len() == 0;
        }
        for i in 0..data.len() {
            data[i] >> 128 == 0;
        }
    }
}

/// `Req` in each order: none, the data after the command and the beats
/// together, and the command, the address and the length together, then
/// the beats, then the data.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReqOrder {
    None,
    Ordered1,
    Ordered2,
}

impl Req {
    pub fn randomize_in(&mut self, order: ReqOrder) {
        use verald_random::randomize_with;
        match order {
            ReqOrder::None => self.randomize().unwrap(),
            ReqOrder::Ordered1 => randomize_with!(*self, {
                solve_order([cmd, beats], [data]);
            })
            .unwrap(),
            ReqOrder::Ordered2 => randomize_with!(*self, {
                solve_order([cmd, addr, len], [beats], [data]);
            })
            .unwrap(),
        }
    }
}

// ---- An AXI request, as tvip-axi's `tvip_axi_item` constrains it ----

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, RandEnum)]
pub enum AccessType {
    #[default]
    Read,
    Write,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, RandEnum)]
pub enum BurstType {
    Fixed,
    #[default]
    Incr,
    Wrap,
}

/// A delay's configuration (tvip-common's `tvip_delay_configuration`).
#[derive(Clone, Debug, Default)]
pub struct DelayConfig {
    pub min: i32,
    pub mid: [i32; 2],
    pub max: i32,
    pub weight_zero: u32,
    pub weight_short: u32,
    pub weight_long: u32,
}

impl DelayConfig {
    pub fn new(min: i32, mid: [i32; 2], max: i32, weights: [u32; 3]) -> DelayConfig {
        DelayConfig {
            min,
            mid,
            max,
            weight_zero: weights[0],
            weight_short: weights[1],
            weight_long: weights[2],
        }
    }
}

/// The agent's configuration the item's constraints read.
pub struct AxiConfig {
    pub id_width: u32,
    pub address_width: u32,
    pub data_width: u32,
    pub strobe_width: u32,
    pub max_burst_length: u32,
    pub qos: [u8; 2],
    pub request_start_delay: DelayConfig,
    pub write_data_delay: DelayConfig,
    pub bready_delay: DelayConfig,
    pub rready_delay: DelayConfig,
}

impl AxiConfig {
    /// AXI4, 32-bit addresses, 256-bit data, bursts up to 256.
    pub fn axi4() -> AxiConfig {
        AxiConfig {
            id_width: 4,
            address_width: 32,
            data_width: 256,
            strobe_width: 32,
            max_burst_length: 256,
            qos: [0, 15],
            request_start_delay: DelayConfig::new(0, [2, 5], 10, [6, 3, 1]),
            write_data_delay: DelayConfig::new(0, [1, 3], 8, [8, 2, 1]),
            bready_delay: DelayConfig::new(0, [1, 2], 4, [4, 2, 1]),
            rready_delay: DelayConfig::new(0, [1, 2], 4, [4, 2, 1]),
        }
    }
}

/// tvip-common's `tvip_delay_constraint`.
#[verald_random::constraint_fn]
pub fn delay(d: i32, #[constant] cfg: DelayConfig) {
    if cfg.max > cfg.min {
        (d >= cfg.min && d <= cfg.mid[0]) || (d >= cfg.mid[1] && d <= cfg.max);
        if cfg.min == 0 {
            dist!(d, 0 => each cfg.weight_zero,
                     1..=cfg.mid[0] => total cfg.weight_short,
                     cfg.mid[1]..=cfg.max => total cfg.weight_long);
        } else {
            dist!(d, cfg.min..=cfg.mid[0] => total cfg.weight_short,
                     cfg.mid[1]..=cfg.max => total cfg.weight_long);
        }
    } else {
        d == cfg.min;
    }
}

/// A request of an AXI4 master (the request's constraints of
/// `tvip_axi_item`, the protocol AXI4).
#[randomize(context = AxiConfig)]
#[derive(Clone, Debug, Default)]
pub struct AxiRequest {
    #[rand]
    pub access_type: AccessType,
    #[rand]
    pub id: u32,
    #[rand]
    pub address: u64,
    #[rand]
    pub burst_length: u32,
    #[rand]
    pub burst_size: u32,
    #[rand]
    pub burst_type: BurstType,
    #[rand]
    pub qos: u8,
    #[rand]
    pub data: Vec<U256>,
    #[rand]
    pub strobe: Vec<u32>,
    #[rand]
    pub start_delay: i32,
    #[rand]
    pub write_data_delay: Vec<i32>,
    #[rand]
    pub response_ready_delay: Vec<i32>,
}

#[constraints]
impl AxiRequest {
    fn c_valid_id() {
        id >> context.id_width == 0;
    }
    fn c_valid_address() {
        address >> context.address_width == 0;
    }
    fn c_valid_burst_length() {
        burst_length.inside([1..=context.max_burst_length]);
    }
    fn c_valid_burst_size() {
        burst_size.inside([1, 2, 4, 8, 16, 32, 64, 128]);
        8 * burst_size <= context.data_width;
    }
    fn c_boundary_4kb() {
        (address & (0x1000 - burst_size)) + burst_length * burst_size <= 4096;
    }
    fn c_valid_qos() {
        qos.inside([context.qos[0]..=context.qos[1]]);
    }
    fn c_valid_write_data() {
        solve_order([access_type, burst_length], [data, strobe]);
        if access_type == AccessType::Write {
            data.len() == burst_length;
            strobe.len() == burst_length;
        } else {
            data.len() == 0;
            strobe.len() == 0;
        }
        for d in data {
            d >> context.data_width == 0;
        }
        for s in strobe {
            s >> context.strobe_width == 0;
        }
    }
    fn c_address_start_delay() {
        delay(start_delay, context.request_start_delay);
    }
    fn c_write_data_delay() {
        solve_order([access_type, burst_length], [write_data_delay]);
        if access_type == AccessType::Write {
            write_data_delay.len() == burst_length;
        } else {
            write_data_delay.len() == 0;
        }
        for d in write_data_delay {
            delay(d, context.write_data_delay);
        }
    }
    fn c_response_ready_delay() {
        solve_order([access_type, burst_length], [response_ready_delay]);
        if access_type == AccessType::Write {
            response_ready_delay.len() == 1;
        } else {
            response_ready_delay.len() == burst_length;
        }
        for d in response_ready_delay {
            if access_type == AccessType::Write {
                delay(d, context.bready_delay);
            } else {
                delay(d, context.rready_delay);
            }
        }
    }
}
