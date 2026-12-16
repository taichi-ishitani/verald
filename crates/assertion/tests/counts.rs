//! Counts made of constants (`#[constant(range = ..)]`): a block whose
//! counts are constants reports what the same block with the values written
//! as literals does, over random signals.

mod common;

use common::str;
use verald_assertion::{Assertions, assertions, blocks};
use veryl_component::testing::MockSim;
use veryl_component::{Component, Packed, Result, Value};

/// The component over the block `Counts` of the module it is used in.
macro_rules! component {
    () => {
        verald_host::component! {
            pub struct Comp { assertions: Assertions<blocks![Counts]> }

            fn start(&mut self, ctx: &mut ::veryl_component::SimCtx) -> ::veryl_component::Result<()> {
                verald_host::entry::start(ctx, None, |test| self.__verald_on_start(test))
            }

            fn bind_to_instance(
                &mut self,
                _ctx: &mut ::veryl_component::SimCtx,
                path: String,
                block: String,
            ) -> ::veryl_component::Result<()> {
                verald_host::entry::register(self.assertions.bind_to_instance(path, block))
            }
        }
    };
}

/// The block `Counts` in the module `$module`, its counts `$m` (0 to 3) and
/// `$n` (1 to 5), with the fields `$fields` besides its signals.
macro_rules! counts {
    ($module:ident, $m:expr, $n:expr, { $($fields:tt)* }) => {
        mod $module {
            use super::*;

            #[assertions]
            #[derive(Default)]
            pub struct Counts {
                #[clock]
                clk: Clock,
                #[input]
                a: bool,
                #[input]
                b: bool,
                #[input]
                c: bool,
                #[input]
                d: u8,
                $($fields)*
            }

            #[assertions]
            impl Counts {
                #[sequence]
                fn within(n: u8, x: bool) {
                    seq!(delay(1..=n) -> x)
                }

                #[assert]
                fn delay_exactly(&self) {
                    if a {
                        seq!(delay($n) -> b);
                    }
                }

                /// A delay that may be none.
                #[assert]
                fn delay_from_zero(&self) {
                    if a {
                        seq!(delay($m) -> b);
                    }
                }

                #[assert]
                fn delay_up_to(&self) {
                    if a {
                        seq!(delay(1..=$n) -> b && c);
                    }
                }

                /// Two delays, the second entered at several cycles.
                #[assert]
                fn delay_after_delay(&self) {
                    if a {
                        seq!(delay($m..=3) -> b -> delay(1..=$n) -> c);
                    }
                }

                #[assert]
                fn delay_unbounded(&self) {
                    if seq!(a -> delay($m..) -> b && c) {
                        seq!(delay(1) -> c);
                    }
                }

                #[assert]
                fn delay_with_a_let(&self) {
                    if a {
                        seq!(delay(1..=$n) -> let v: u8 = d -> b -> delay(1) -> d != v);
                    }
                }

                #[assert]
                fn repeat_exactly(&self) {
                    if a {
                        seq!(repeat($n, b) -> c);
                    }
                }

                #[assert]
                fn repeat_up_to(&self) {
                    if a {
                        seq!(repeat($m..=3, b) -> c);
                    }
                }

                #[assert]
                fn repeat_a_sequence(&self) {
                    if a {
                        seq!(repeat(1..=$n, seq!(b -> delay(1) -> c)) -> delay(1) -> b);
                    }
                }

                #[assert]
                fn repeat_unbounded(&self) {
                    if a {
                        seq!(repeat($m.., b) -> c);
                    }
                }

                #[assert]
                fn happen_exactly(&self) {
                    if a {
                        seq!(happen($n, b) -> c);
                    }
                }

                #[assert]
                fn happen_unbounded(&self) {
                    if seq!(a -> happen($m.., b) -> c) {
                        b;
                    }
                }

                #[assert]
                fn throughout_a_delay(&self) {
                    if a {
                        seq!(throughout(b, delay(1..=$n)) -> c);
                    }
                }

                #[assert]
                fn never_within(&self) {
                    if a {
                        never(seq!(delay($n) -> b && c));
                    }
                }

                #[assert]
                fn after_an_ended(&self) {
                    if ended(seq!(a -> delay($n) -> b)) {
                        c;
                    }
                }

                #[assert]
                fn named(&self) {
                    if a {
                        seq!(within($n, b) -> delay(1) -> c);
                    }
                }

                #[assert]
                fn past_edges(&self) {
                    if a {
                        past(b || c, $n);
                    }
                }
            }

            component!();
        }
    };
}

counts!(constants, m, n, {
    #[constant(range = 0..=3)]
    m: u8,
    #[constant(range = 1..=5)]
    n: u8,
});

/// A packed struct, as `import!` generates one: `m` above `n`, 4 bits each.
#[derive(Clone, Default)]
pub struct Config {
    inner: Inner,
    n: u8,
}

#[derive(Clone, Default)]
pub struct Inner {
    m: u8,
}

impl Packed for Config {
    fn fits(width: u32) -> bool {
        width == 8
    }
    fn unpack(words: &[u64], offset: u32, _width: u32) -> Result<Self> {
        Ok(Config {
            inner: Inner {
                m: u8::unpack(words, offset + 4, 4)?,
            },
            n: u8::unpack(words, offset, 4)?,
        })
    }
    fn pack(&self, words: &mut [u64], offset: u32, _width: u32) {
        self.inner.m.pack(words, offset + 4, 4);
        self.n.pack(words, offset, 4);
    }
}

counts!(members, config.inner.m, config.n, {
    #[constant(range(inner.m = 0..=3, n = 1..=5))]
    config: Config,
});

counts!(m0n1, 0, 1, {});
counts!(m0n5, 0, 5, {});
counts!(m1n2, 1, 2, {});
counts!(m2n3, 2, 3, {});
counts!(m3n4, 3, 4, {});
counts!(m3n5, 3, 5, {});

/// A component with `Counts` bound at the root.
fn start<C: Component>(constants: &[(&str, Value)]) -> (MockSim, C, Result<()>) {
    let mut sim = MockSim::new();
    let mut comp = sim.build::<C>().unwrap();
    sim.init(&mut comp).unwrap();
    let clk = sim.clock_ref("clk");
    sim.call_with_refs(&mut comp, "set_clock", &[str("clk").into(), clk])
        .unwrap();
    for (name, width) in [("a", 1), ("b", 1), ("c", 1), ("d", 8)] {
        let sig = sim.signal_ref(name, false, &[width]);
        sim.call_with_refs(&mut comp, "set_input", &[str(name).into(), sig])
            .unwrap();
    }
    sim.call(&mut comp, "bind_to_instance", &[str(""), str("Counts")])
        .unwrap();
    for (key, value) in constants {
        sim.call(&mut comp, "set", &[str(key), value.clone()])
            .unwrap();
    }
    let started = sim.call(&mut comp, "start", &[]).map(|_| ());
    (sim, comp, started)
}

type Reports = (Vec<String>, Vec<String>);

/// The failures and the logs of 2000 edges of random signals.
fn reports<C: Component>(constants: &[(&str, Value)]) -> Reports {
    let (mut sim, mut comp, started) = start::<C>(constants);
    started.unwrap();
    sim.set_fired_clock("clk");
    let mut x = 0x2545_f491_4f6c_dd1d_u64;
    for t in 1..=2000 {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        // `a` at one edge in four, `b` and `c` at three in four.
        sim.set("a", Value::from_u64(u64::from(x >> 8 & 3 == 0), 1));
        sim.set("b", Value::from_u64(u64::from(x >> 16 & 3 != 0), 1));
        sim.set("c", Value::from_u64(u64::from(x >> 24 & 3 != 0), 1));
        sim.set("d", Value::from_u64(x >> 32 & 3, 8));
        sim.time = t;
        sim.clock(&mut comp).unwrap();
    }
    sim.time += 1;
    sim.finish(&mut comp).unwrap();
    (sim.failures().to_vec(), sim.logs().to_vec())
}

fn compare<C: Component>(m: u64, n: u64) {
    let literal = reports::<C>(&[]);
    // The constants given one by one, and as a struct.
    let constants = reports::<constants::Comp>(&[("m", Value::from(m)), ("n", Value::from(n))]);
    let members = reports::<members::Comp>(&[("config", Value::from_u64(m << 4 | n, 8))]);
    for property in [
        "delay_exactly",
        "delay_from_zero",
        "delay_up_to",
        "delay_after_delay",
        "delay_unbounded",
        "delay_with_a_let",
        "repeat_exactly",
        "repeat_up_to",
        "repeat_a_sequence",
        "repeat_unbounded",
        "happen_exactly",
        "happen_unbounded",
        "throughout_a_delay",
        "never_within",
        "after_an_ended",
        "named",
        "past_edges",
    ] {
        let of = |reports: &Reports| -> Vec<String> {
            let name = format!("`Counts.{property}`");
            let all = reports.0.iter().chain(&reports.1);
            // Without the line, the place each block is expanded at, and
            // `never`'s and `past`'s expressions, which show their counts
            // as written.
            all.filter(|r| r.contains(&name))
                .map(|r| {
                    let r = r.split(" (verald-assertion/").next().unwrap();
                    let r = r.split(": `never(").next().unwrap();
                    r.split(": `past(").next().unwrap().to_string()
                })
                .collect()
        };
        let expected = of(&literal);
        assert_eq!(of(&constants), expected, "{property}, m = {m}, n = {n}");
        assert_eq!(of(&members), expected, "{property}, m = {m}, n = {n}");
    }
}

#[test]
fn constants_count_as_literals_do() {
    compare::<m0n1::Comp>(0, 1);
    compare::<m0n5::Comp>(0, 5);
    compare::<m1n2::Comp>(1, 2);
    compare::<m2n3::Comp>(2, 3);
    compare::<m3n4::Comp>(3, 4);
    compare::<m3n5::Comp>(3, 5);
}

/// The random signals fail every kind of property, or the comparison
/// above would compare nothing.
#[test]
fn the_signals_fail_the_properties() {
    let (failures, _) = reports::<m1n2::Comp>(&[]);
    let mut failed: Vec<&str> = failures
        .iter()
        .filter_map(|f| f.split('`').nth(1))
        .collect();
    failed.sort_unstable();
    failed.dedup();
    assert!(failed.len() >= 15, "{failed:?}");
}

#[test]
fn a_constant_out_of_its_range_fails_the_start() {
    let error = |constants: &[(&str, Value)]| {
        let (_, _, started) = start::<constants::Comp>(constants);
        started.unwrap_err().to_string()
    };
    let e = error(&[("m", Value::from(0u64)), ("n", Value::from(6u64))]);
    assert!(
        e.contains("binding `Counts`: constant `n`: 6 is out of its range, 1..=5"),
        "{e}"
    );
    let (_, _, started) = start::<members::Comp>(&[("config", Value::from_u64(0x41, 8))]);
    let e = started.unwrap_err().to_string();
    assert!(
        e.contains("constant `config.inner.m`: 4 is out of its range, 0..=3"),
        "{e}"
    );
}

mod crossing {
    use super::*;

    #[assertions]
    #[derive(Default)]
    pub struct Counts {
        #[clock]
        clk: Clock,
        #[input]
        a: bool,
        #[constant(range = 0..=100, default = 2)]
        least: u32,
        #[constant(range = 1..=200, default = 4)]
        most: u32,
    }

    #[assertions]
    impl Counts {
        #[assert]
        fn comes(&self) {
            seq!(delay(least..=most) -> a);
        }
    }

    component!();
}

#[test]
fn a_range_the_constants_make_empty_fails_the_start() {
    let (_, _, started) = start_crossing(&[("least", Value::from(5u64))]);
    let e = started.unwrap_err().to_string();
    assert!(
        e.contains("the count `least ..= most` is an empty range, 5..=4"),
        "{e}"
    );
}

/// A delay across the words of the bit set: the last state used is in the
/// third, the one reached in the second.
#[test]
fn a_long_delay_ends_at_the_constants_value() {
    let (mut sim, mut comp, started) =
        start_crossing(&[("least", Value::from(64u64)), ("most", Value::from(130u64))]);
    started.unwrap();
    sim.set_fired_clock("clk");
    for t in 0..=130 {
        assert!(!sim.failed(), "at {t}: {:?}", sim.failures());
        sim.time = t;
        sim.clock(&mut comp).unwrap();
    }
    assert_eq!(sim.failures().len(), 1, "{:?}", sim.failures());
    assert!(
        sim.failures()[0].contains("failed at 130 (started at 0)"),
        "{:?}",
        sim.failures()
    );
}

fn start_crossing(constants: &[(&str, Value)]) -> (MockSim, crossing::Comp, Result<()>) {
    let mut sim = MockSim::new();
    let mut comp = sim.build::<crossing::Comp>().unwrap();
    sim.init(&mut comp).unwrap();
    let clk = sim.clock_ref("clk");
    sim.call_with_refs(&mut comp, "set_clock", &[str("clk").into(), clk])
        .unwrap();
    let sig = sim.signal_ref("a", false, &[1]);
    sim.call_with_refs(&mut comp, "set_input", &[str("a").into(), sig])
        .unwrap();
    sim.call(&mut comp, "bind_to_instance", &[str(""), str("Counts")])
        .unwrap();
    for (key, value) in constants {
        sim.call(&mut comp, "set", &[str(key), value.clone()])
            .unwrap();
    }
    let started = sim.call(&mut comp, "start", &[]).map(|_| ());
    (sim, comp, started)
}
