//! `#[constant]` fields: values the test module gives with `set`, read
//! when the block is bound.

mod common;

use common::str;
use verald_assertion::{Assertions, assertions, blocks};
use veryl_component::Value;
use veryl_component::testing::MockSim;

#[assertions]
#[derive(Default)]
struct LimitAssertions {
    #[clock]
    clk: Clock,
    #[reset]
    rst: Reset,
    #[input]
    req: bool,
    #[input]
    data: u8,
    #[constant]
    limit: u8,
    #[constant(default = 2)]
    max_count: u32,
    count: u32,
}

#[assertions]
impl LimitAssertions {
    fn small(&self) -> bool {
        data <= limit
    }

    /// In a helper.
    #[assert]
    fn in_range(&self) {
        self.small();
    }

    /// In a sequence, beside an earlier sample.
    #[assert]
    fn next_in_range(&self) {
        if req {
            seq!(delay(1) -> past(data <= limit) && data <= limit);
        }
    }

    /// In a hook.
    #[on_clock]
    fn update(&mut self) {
        if req {
            self.count += 1;
        }
        check!(self.count <= max_count, "{} of {}", self.count, max_count);
    }
}

verald_host::component! {
    struct Comp { assertions: Assertions<blocks![LimitAssertions]> }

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

/// The block bound at each of `paths`, with `constants` given; not started.
fn setup(paths: &[&str], constants: &[(&str, Value)]) -> (MockSim, Comp) {
    let mut sim = MockSim::new();
    let mut comp = sim.build::<Comp>().unwrap();
    sim.init(&mut comp).unwrap();
    for path in paths {
        let at = |m: &str| match *path {
            "" => m.to_string(),
            path => format!("{path}.{m}"),
        };
        let clk = sim.clock_ref(&at("clk"));
        sim.call_with_refs(&mut comp, "set_clock", &[str(&at("clk")).into(), clk])
            .unwrap();
        let rst = sim.reset_ref(&at("rst"));
        sim.call_with_refs(&mut comp, "set_reset", &[str(&at("rst")).into(), rst])
            .unwrap();
        for (name, width) in [("req", 1), ("data", 8)] {
            let sig = sim.signal_ref(&at(name), false, &[width]);
            sim.call_with_refs(&mut comp, "set_input", &[str(&at(name)).into(), sig])
                .unwrap();
        }
        sim.call(
            &mut comp,
            "bind_to_instance",
            &[str(path), str("LimitAssertions")],
        )
        .unwrap();
    }
    for (key, value) in constants {
        sim.call(&mut comp, "set", &[str(key), value.clone()])
            .unwrap();
    }
    (sim, comp)
}

/// One edge of `clk`.
fn clock(sim: &mut MockSim, comp: &mut Comp, clk: &str) {
    sim.set_fired_clock(clk);
    sim.clock(comp).unwrap();
}

/// The error of `start`.
fn start_error(constants: &[(&str, Value)]) -> String {
    let (mut sim, mut comp) = setup(&[""], constants);
    sim.call(&mut comp, "start", &[]).unwrap_err().to_string()
}

#[test]
fn a_constant_is_read_by_properties_and_hooks() {
    // A value wider than the field, as a literal arrives.
    let (mut sim, mut comp) = setup(&[""], &[("limit", Value::from(10u64))]);
    sim.call(&mut comp, "start", &[]).unwrap();
    sim.set("req", Value::from_u64(1, 1));
    sim.set("data", Value::from_u64(10, 8));
    clock(&mut sim, &mut comp, "clk");
    clock(&mut sim, &mut comp, "clk");
    assert!(!sim.failed(), "{:?}", sim.failures());
    // Over the limit, and a third request over the default `max_count`.
    sim.set("data", Value::from_u64(11, 8));
    clock(&mut sim, &mut comp, "clk");
    let failures = sim.failures();
    assert_eq!(failures.len(), 3, "{failures:?}");
    assert!(failures[0].contains("in_range"), "{failures:?}");
    assert!(failures[1].contains("next_in_range"), "{failures:?}");
    assert!(failures[2].contains("3 of 2"), "{failures:?}");
}

#[test]
fn a_constant_given_wins_over_the_default() {
    let (mut sim, mut comp) = setup(
        &[""],
        &[
            ("limit", Value::from(10u64)),
            ("max_count", Value::from(3u64)),
        ],
    );
    sim.call(&mut comp, "start", &[]).unwrap();
    sim.set("req", Value::from_u64(1, 1));
    for _ in 0..3 {
        clock(&mut sim, &mut comp, "clk");
    }
    assert!(!sim.failed(), "{:?}", sim.failures());
}

#[test]
fn a_reset_keeps_the_constants() {
    let (mut sim, mut comp) = setup(&[""], &[("limit", Value::from(10u64))]);
    sim.call(&mut comp, "start", &[]).unwrap();
    sim.set_fired_clock("rst");
    sim.reset(&mut comp).unwrap();
    sim.set("data", Value::from_u64(10, 8));
    clock(&mut sim, &mut comp, "clk");
    clock(&mut sim, &mut comp, "clk");
    assert!(!sim.failed(), "{:?}", sim.failures());
}

#[test]
fn each_instance_has_its_own() {
    let (mut sim, mut comp) = setup(
        &["a", "b"],
        &[
            ("a.limit", Value::from(10u64)),
            ("b.limit", Value::from(20u64)),
        ],
    );
    sim.call(&mut comp, "start", &[]).unwrap();
    sim.set("a.data", Value::from_u64(15, 8));
    sim.set("b.data", Value::from_u64(15, 8));
    clock(&mut sim, &mut comp, "b.clk");
    assert!(!sim.failed(), "{:?}", sim.failures());
    clock(&mut sim, &mut comp, "a.clk");
    assert_eq!(sim.failures().len(), 1, "{:?}", sim.failures());
    assert!(
        sim.failures()[0].contains("LimitAssertions@a.in_range"),
        "{:?}",
        sim.failures()
    );
}

#[test]
fn a_missing_or_mismatched_constant_fails_the_start() {
    let error = start_error(&[]);
    assert!(
        error.contains("binding `LimitAssertions`: constant `limit` is not given"),
        "{error}"
    );
    let error = start_error(&[("limit", Value::from(256u64))]);
    assert!(
        error.contains("constant `limit`: 0x100 does not fit `u8`"),
        "{error}"
    );
}

#[test]
fn a_constant_no_block_reads_fails_the_start() {
    let error = start_error(&[
        ("limit", Value::from(10u64)),
        ("max_coutn", Value::from(3u64)),
    ]);
    assert!(
        error.contains("constants no one read (misspelt?): `max_coutn`"),
        "{error}"
    );
}

#[test]
fn a_constant_is_given_once_before_start() {
    let (mut sim, mut comp) = setup(&[""], &[("limit", Value::from(10u64))]);
    let again = [str("limit"), Value::from(11u64)];
    let error = sim.call(&mut comp, "set", &again).unwrap_err().to_string();
    assert!(error.contains("`limit` is given twice"), "{error}");
    sim.call(&mut comp, "start", &[]).unwrap();
    let error = sim.call(&mut comp, "set", &again).unwrap_err().to_string();
    assert!(
        error.contains("`set` is only allowed before `start`"),
        "{error}"
    );
}
