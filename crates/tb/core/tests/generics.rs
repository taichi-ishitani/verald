//! Components with type parameters: tests over their scoreboard, and an
//! agent and its parts over a protocol, run through the exported component
//! with `veryl_component::testing::MockSim`.

use std::cell::RefCell;

use verald_tb_core::Methodology;
use verald_tb_core::prelude::*;
use verald_tb_runtime::TestError;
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

// ---------------------------------------------------------------------------
// Tests over their scoreboard
// ---------------------------------------------------------------------------

/// What the env needs of a scoreboard.
trait Board: Component<Context = ()> + Subscriber<u64, Id = ()> {}

impl<T: Component<Context = ()> + Subscriber<u64, Id = ()>> Board for T {}

/// Adds up what it is sent.
#[component(scoreboard)]
struct SumBoard {
    sum: u64,
}

#[component(scoreboard, passive)]
impl Component for SumBoard {
    type Context = ();

    fn build(_scope: &Scope, (): ()) -> Result<Self, TestError> {
        Ok(SumBoard { sum: 0 })
    }

    fn check(&mut self, check_context: &mut CheckContext) {
        log(format!("{}: sum {}", check_context.path(), self.sum));
    }
}

impl Subscriber<u64> for SumBoard {
    type Id = ();

    fn write(&mut self, (): (), value: &u64, _run_context: &mut RunContext) {
        self.sum += value;
    }
}

/// Counts what it is sent.
#[component(scoreboard)]
struct CountBoard {
    count: usize,
}

#[component(scoreboard, passive)]
impl Component for CountBoard {
    type Context = ();

    fn build(_scope: &Scope, (): ()) -> Result<Self, TestError> {
        Ok(CountBoard { count: 0 })
    }

    fn check(&mut self, check_context: &mut CheckContext) {
        log(format!("{}: count {}", check_context.path(), self.count));
    }
}

impl Subscriber<u64> for CountBoard {
    type Id = ();

    fn write(&mut self, (): (), _value: &u64, _run_context: &mut RunContext) {
        self.count += 1;
    }
}

#[component(env)]
struct Env<S: Board> {
    board: Instance<S>,
}

#[component(env, passive)]
impl<S: Board> Component for Env<S> {
    type Context = ();

    fn build(scope: &Scope, (): ()) -> Result<Self, TestError> {
        let board = scope.create_instance::<S>("board", ())?;
        Ok(Env { board })
    }
}

/// A base test over its scoreboard, its bounds in a where clause.
#[component(test, base)]
struct BaseTest<S>
where
    S: Board,
{
    env: Instance<Env<S>>,
    values: Vec<u64>,
}

#[component(test, base)]
impl<S> Component for BaseTest<S>
where
    S: Board,
{
    type Context = Vec<u64>;

    fn setup(_setup_context: &mut SetupContext) -> Result<Vec<u64>, TestError> {
        Ok(vec![3, 4])
    }

    fn build(scope: &Scope, values: Vec<u64>) -> Result<Self, TestError> {
        let env = scope.create_instance::<Env<S>>("env", ())?;
        Ok(BaseTest { env, values })
    }
}

impl<S: Board> BaseTest<S> {
    fn send(&self, run_context: &mut RunContext) {
        let env = self.env.borrow();
        for value in &self.values {
            env.board.borrow_mut().write((), value, run_context);
        }
    }
}

/// A scenario for the base test with any scoreboard.
struct Feed<S>(std::marker::PhantomData<S>);

impl<S> Default for Feed<S> {
    fn default() -> Self {
        Feed(std::marker::PhantomData)
    }
}

impl<S: Board> Scenario for Feed<S> {
    type Test = BaseTest<S>;

    async fn body(
        &mut self,
        test: &mut BaseTest<S>,
        run_context: &mut RunContext,
    ) -> Result<(), TestError> {
        test.send(run_context);
        Ok(())
    }
}

/// Not generic, from a generic base.
#[component(test(base = BaseTest<SumBoard>, run = Feed<SumBoard>))]
struct SumTest {}

register_test!(SumTest);

/// Generic, from a generic base, with a `run` of its own.
#[component(test(base = BaseTest<S>, run))]
struct SendTest<S: Board> {}

impl<S: Board> SendTest<S> {
    async fn run(&mut self, run_context: &mut RunContext) -> Result<(), TestError> {
        self.send(run_context);
        Ok(())
    }
}

register_test!(SendToSum, SendTest<SumBoard>, ());
register_test!(SendToCount, SendTest<CountBoard>, ());

/// A spec for the base test with any scoreboard.
struct OneMore;

impl<S: Board> Spec<BaseTest<S>> for OneMore {
    fn pre_build(&self, values: &mut Vec<u64>) {
        values.push(5);
    }
}

register_test!(SendMore, SendTest<CountBoard>, OneMore);

#[testcase(base = BaseTest<CountBoard>)]
async fn function_test(
    test: &mut BaseTest<CountBoard>,
    run_context: &mut RunContext,
) -> Result<(), TestError> {
    test.send(run_context);
    Ok(())
}

/// Generic, with no base.
#[component(test)]
struct PlainTest<S: Board> {
    board: Instance<S>,
}

#[component(test)]
impl<S: Board> Component for PlainTest<S> {
    type Context = ();

    fn setup(_setup_context: &mut SetupContext) -> Result<(), TestError> {
        Ok(())
    }

    fn build(scope: &Scope, (): ()) -> Result<Self, TestError> {
        let board = scope.create_instance::<S>("board", ())?;
        Ok(PlainTest { board })
    }

    async fn run(&mut self, run_context: &mut RunContext) -> Result<(), TestError> {
        self.board.borrow_mut().write((), &7, run_context);
        Ok(())
    }
}

register_test!(PlainSum, PlainTest<SumBoard>, ());

// ---------------------------------------------------------------------------
// An agent and its parts over a protocol
// ---------------------------------------------------------------------------

trait Protocol: 'static {
    type Item: Clone + std::fmt::Debug + 'static;
}

struct Bytes;

impl Protocol for Bytes {
    type Item = u8;
}

struct Config;

impl AgentConfig for Config {
    fn active(&self) -> bool {
        true
    }
}

type Context = InstanceContext<Config>;

#[component(monitor)]
struct Monitor<P: Protocol> {
    #[analysis_port]
    port: AnalysisPort<P::Item>,
}

#[component(monitor, passive)]
impl<P: Protocol> Component for Monitor<P> {
    type Context = Context;

    fn build(_scope: &Scope, _context: Context) -> Result<Self, TestError> {
        Ok(Monitor {
            port: AnalysisPort::new(),
        })
    }
}

/// Logs the items it is given.
#[component(driver)]
struct Driver<P: Protocol> {
    #[seq_item_port]
    port: SeqItemPort<P::Item>,
}

#[component(driver)]
impl<P: Protocol> Component for Driver<P> {
    type Context = Context;

    fn build(_scope: &Scope, _context: Context) -> Result<Self, TestError> {
        Ok(Driver {
            port: SeqItemPort::new(),
        })
    }

    async fn run(&mut self, run_context: &mut RunContext) -> Result<(), TestError> {
        loop {
            let item = self.port.get_next_item().await?;
            log(format!("{}: {item:?}", run_context.path()));
            self.port.item_done()?;
        }
    }
}

/// Its `build` generated.
#[component(sequencer(item = P::Item, default_build))]
struct Sequencer<P: Protocol> {
    #[context]
    context: Context,
}

/// Its `build` written here.
#[component(sequencer(item = P::Item))]
struct OwnSequencer<P: Protocol> {
    #[context]
    context: Context,
}

#[component(sequencer)]
impl<P: Protocol> Component for OwnSequencer<P> {
    type Context = Context;

    fn build(_scope: &Scope, context: Context) -> Result<Self, TestError> {
        Ok(OwnSequencer { context })
    }
}

#[component(agent(
    monitor = Monitor<P>,
    sequencer = Sequencer<P>,
    driver = Driver<P>,
    default_build
))]
struct Agent<P: Protocol> {}

#[component(agent(monitor = Monitor<P>, sequencer = OwnSequencer<P>, driver = Driver<P>))]
struct OwnAgent<P: Protocol> {}

#[component(agent, passive)]
impl<P: Protocol> Component for OwnAgent<P> {
    type Context = Context;

    fn build(scope: &Scope, context: Context) -> Result<Self, TestError> {
        let (monitor, sequencer, driver) = Self::create_agent_components(scope, &context)?;
        Ok(OwnAgent {
            monitor,
            sequencer,
            driver,
            context,
        })
    }
}

#[sequence(sequencer = Sequencer<Bytes>)]
struct SendByte {
    value: u8,
}

impl Sequence for SendByte {
    async fn body(&mut self, _run_context: &mut RunContext) -> Result<(), TestError> {
        let mut item = self.value;
        self.start_item(&mut item).await?;
        self.finish_item(item).await?;
        Ok(())
    }
}

#[sequence(sequencer = OwnSequencer<Bytes>)]
struct SendOwnByte {
    value: u8,
}

impl Sequence for SendOwnByte {
    async fn body(&mut self, _run_context: &mut RunContext) -> Result<(), TestError> {
        let mut item = self.value;
        self.start_item(&mut item).await?;
        self.finish_item(item).await?;
        Ok(())
    }
}

#[component(test)]
struct AgentTest {
    sequencer: SequencerHandle<Sequencer<Bytes>>,
    own: SequencerHandle<OwnSequencer<Bytes>>,
}

#[component(test)]
impl Component for AgentTest {
    type Context = ();

    fn setup(_setup_context: &mut SetupContext) -> Result<(), TestError> {
        Ok(())
    }

    fn build(scope: &Scope, (): ()) -> Result<Self, TestError> {
        let agent = scope.create_instance::<Agent<Bytes>>("agent", InstanceContext::new(Config))?;
        let own = scope.create_instance::<OwnAgent<Bytes>>("own", InstanceContext::new(Config))?;
        Ok(AgentTest {
            sequencer: agent.sequencer_handle(),
            own: own.sequencer_handle(),
        })
    }

    async fn run(&mut self, _run_context: &mut RunContext) -> Result<(), TestError> {
        SendByte::new(1).start(&self.sequencer).await?;
        SendOwnByte::new(2).start(&self.own).await
    }
}

register_test!(AgentTest);

verald_tb_runtime::component!(Tb, Methodology);

/// Runs the test `name` to its end, and returns what it logged.
fn run(name: &str) -> Vec<String> {
    take_log();
    let str = |s: &str| Value::Str(s.to_string());
    let mut sim = MockSim::new();
    let mut tb = sim.build::<Tb>().unwrap();
    sim.init(&mut tb).unwrap();
    let clk = sim.clock_ref("clk");
    sim.call_with_refs(&mut tb, "set_clock", &[str("clk").into(), clk])
        .unwrap();
    sim.call(&mut tb, "start", &[str(name)]).unwrap();
    sim.set_fired_clock("clk");
    sim.clock(&mut tb).unwrap();
    assert!(sim.finish_requested(), "{:?}", sim.failures());
    assert!(!sim.failed(), "{:?}", sim.failures());
    take_log()
}

#[test]
fn a_test_is_made_from_a_generic_base() {
    assert_eq!(run("SumTest"), ["env.board: sum 7"]);
    assert_eq!(run("FunctionTest"), ["env.board: count 2"]);
}

#[test]
fn a_generic_test_is_registered_with_each_scoreboard() {
    assert_eq!(run("SendToSum"), ["env.board: sum 7"]);
    assert_eq!(run("SendToCount"), ["env.board: count 2"]);
    assert_eq!(run("PlainSum"), ["board: sum 7"]);
}

#[test]
fn a_spec_reaches_a_generic_base() {
    assert_eq!(run("SendMore"), ["env.board: count 3"]);
}

#[test]
fn an_agent_and_its_parts_are_generic() {
    assert_eq!(run("AgentTest"), ["agent.driver: 1", "own.driver: 2"]);
}
