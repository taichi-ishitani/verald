# Host layer: design

> **Status:** implemented as the crate `verald-host`, with the runtime
> and the assertions as its subscribers: the registrations and the start,
> failures recorded, and a component over a list of subscribers
> (`component!`, and `verald::export!` taking the testbench, the
> assertions or both) are the layer's. Probes wait for changes to Veryl.
> The layer is the code that talks to Veryl's host API, shared by the
> layers above it.

## Contents

- [Goals and constraints](#goals-and-constraints)
- [Overview](#overview)
- [Hooks](#hooks)
- [Services](#services)
- [Types](#types)
- [Registrations and the start](#registrations-and-the-start)
- [Exporting a component](#exporting-a-component)
- [What stays in the layers above](#what-stays-in-the-layers-above)
- [Deferred items](#deferred-items)
- [Decisions and rejected alternatives](#decisions-and-rejected-alternatives)

## Goals and constraints

- Layers other than the testbench use the host API (veryl-component):
  assertions first (see [assertion-design.md](assertion-design.md)),
  coverage likely later. **The types and the APIs the host API deals in are
  shared** among them, not reimplemented by each.
- One component may hold several layers (a testbench and assertions); a
  component has one entry for its hooks, so the layers are dispatched to
  from one place. A component may also hold the assertions without the
  testbench.
- **Used within this project only.** The layer is a crate of Verald, not
  published for other components nor proposed to the SDK.
- A light run comes first: static dispatch, no allocation or host call on
  the per-edge path where it can be avoided.

## Overview

```text
veryl-component             the SDK: the host API
`-- verald-host             the hook entry and dispatch, the hook's context,
    |                       services, the SDK's typed variables and
    |                       modports, Ports / MemberSource, HostError,
    |                       registrations and the start
    +-- verald-tb-runtime   executor, Clock / Reset, clocking, lifecycle,
    |   |                   VERALD_ arguments
    |   `-- verald-tb-core  methodology, report
    +-- verald-assertion    property engine, probes, its lifecycle
    `-- (later layers)
```

**What goes in the layer**: what

- (a) receives a hook from the host API,
- (b) calls a service of the host API, or
- (c) represents a type of the host API, or converts it to Rust types.

**What does not**: what decides when and why to call it: the control of
time (tasks, waits), lifecycles, the meaning of names, and policies
(writing only changed values, reporting). These belong to the layers above.

## Hooks

### The entry and dispatch

The layer implements veryl-component's `Component` hooks once per
component and passes each to the layers above, its subscribers:

```rust
pub trait HookSubscriber: Default {
    /// At `create`: ports and parameters are resolved, probes declared.
    fn on_build(&mut self, ctx: &mut BuildCtx) -> Result<(), HostError> { Ok(()) }
    fn on_init(&mut self) -> Result<(), HostError> { Ok(()) }
    /// At the test module's `start`: the registrations are complete.
    fn on_start(&mut self, test: Option<&str>) -> Result<(), HostError> { Ok(()) }
    fn on_clock(&mut self) -> Result<(), HostError> { Ok(()) }
    fn on_reset(&mut self) -> Result<(), HostError> { Ok(()) }
    fn on_finish(&mut self) -> Result<(), HostError> { Ok(()) }
}
```

- **Static dispatch.** The component struct holds its subscribers as fields
  of their own types, and each hook calls them in turn; no trait objects.
- **Building takes the context as an argument.** At `create` there is no
  `SimCtx` and nothing is published; a subscriber resolves what it needs
  from the `BuildCtx` (parameters, ports, later probes) in `on_build`. It
  is made with `Default` first, as veryl-component makes a component's
  plain state before calling the component's `on_build`. The layer takes
  the seed there first (see [Services](#services)).
- **The other hooks take no context**: the layer publishes it for the
  hook's duration (below), and subscribers use the services.
- **Which clock or reset fired** is a service (`fired(port)`), not an
  argument: a subscriber asks about the ports it knows.
- **Order**: the order the subscribers are given in. Assertions are put
  before the testbench: both read pre-edge values, so the order changes no
  result, but a failure is then reported before what the testbench does at
  that edge.
- **Errors**: a subscriber's `Err` is returned from the hook at once; the
  remaining subscribers are not called for that hook. The layer records
  it as a failure (`failed()`, below).
- **The entry** (`entry::on_build`, `on_init`, `on_clock`, `on_reset`,
  `on_finish`, and `start` and `register` for the test module's calls):
  what the generated component's hooks and methods call, with a closure
  calling the subscribers in order. It frames the hook (below)
  and converts a `HostError` to the host API's error.

### The hook's context

The `SimCtx` of the hook being run is published in a thread-local for the
hook's duration (`HookGuard`), and the services read it.
There is one entry per component, so one guard per hook, entered once
before the subscribers are called; calls never nest. Methods the test
module calls (`set_clock`, `start`, ..) enter it the same way.

### Panic detection

A hook that panicked leaves the component in an unknown state. The layer
marks a hook as running on entry and clears the mark on a normal return;
finding the mark already set on entry means the previous hook unwound (a
panic, reported by Veryl), and every later hook returns at once, except
`on_finish`: it is still dispatched, without the context, so that the
subscribers let go of what they hold (the runtime drops its tasks); the
service `poisoned()` tells them. The flags are the layer's, not a
subscriber's, since a panic concerns the whole component; `on_init`
clears them for a new simulation on the thread.

## Services

Free functions over the published context; outside a hook, those that
need it panic (reads and writes) or do nothing (`time` gives 0, `log`
prints).

Values are read and written through the component SDK's typed variables
(see [Values and typed variables](#values-and-typed-variables)), two-state
for now (see [Two-state signals first](#two-state-signals-first)).

| Service | Notes |
|---|---|
| `load_variable(variable, value, what)` | reads an input variable into `value`; a value that does not convert (no value of an enum) fails the test, naming `what`, and leaves `value` as it was |
| `store_variable(variable, value)`, `force_variable(variable, value)` | drives an output variable if `value` differs from the value last driven, or whatever was last driven. Reach the design at the edge |
| `with_sim(f)`, `load_modport`, `store_modport`, `read_modport` | the hook's `SimCtx` for the SDK's calls, and a modport's reads and writes: every input, every changed output, or one member (`load_<x>`); a value that does not convert fails the test |
| `time()` | the current simulation time |
| `log(line)` | a line of the test's output |
| `fail(message)`, `finish()` | the end of the simulation |
| `failed() -> bool` | whether the simulation has failed: `fail` called, or a subscriber's `Err` returned from a hook. The runtime does not report the finish a failure caused as an unexpected one |
| `fired(port) -> bool` | whether the clock or reset `port` fired the current hook |
| `seed() -> u64` | the instance's seed, taken at `create` |
| `poisoned() -> bool` | whether a hook has unwound (see [Panic detection](#panic-detection)) |
| `runtime_args() -> Vec<RuntimeArg>`, `runtime_arg(name)`, `runtime_arg_value::<T>(name)` | the arguments of `--runtime-arg`, raw, taken at `create`: the last one given wins, values converted by `ArgValue`'s conversions. Prefixes (`VERALD_`) are the layers' |
| `track_reset(port)`, `reset_asserted(port) -> bool` | the state of a reset, below |

In a two-state run a read or a write goes to the port's buffer, staged by
the simulator before the edge, without a host call; a modport passed by
reference reaches its members the same way.

### The state of a reset

The host API calls `on_reset` at every edge while a reset is in force, and
`on_clock` otherwise; the two are exclusive. A layer that needs a reset's
level asks the layer to track the port (`track_reset`), and the layer
updates it before dispatching: asserted when `on_reset` fires for the port,
released on `on_clock`. This is what the runtime does today; waiting for a
reset (`Reset`, its wakers) stays in the runtime.

In Veryl's simulator (`component_event` in `crates/simulator/src/simulator.rs`),
within a reset window the testbench holds (`$tb::reset_gen`'s `assert`),
each clock edge reaches components as the reset's event: one `on_reset` per
edge, in place of `on_clock`, whether the reset is synchronous or
asynchronous; the window's first edge (`assertion_edge`) does not call it
twice. So for the layers above:

- **`on_clock` does not see every edge.** Anything counted per edge (the
  samples `past` reads in the assertions) moves on in `on_reset` too.
- Dropping state at a reset belongs in `on_reset`.

Not checked yet: a reset the design drives (a derived reset). The simulator
fires its event once when it asserts (`fire_asserted_derived_resets`), not
at every edge, so `on_clock` would run during it, with the tracked reset
released.

## Types

### The host API's types

`InputPort`, `OutputPort`, `ClockPort`, `ResetPort`, `ModportRef`,
`MemberPort`, `Value`, `BuildCtx`, `RuntimeArg`, `ArgValue` and `ArgError`
are re-exported by the layer; the layers above name them through it, not
through veryl-component.

### Values and typed variables

Values and typed variables are the component SDK's (`Packed`,
`InputVariable`, `OutputVariable`; see
[veryl-lang/veryl#3772](https://github.com/veryl-lang/veryl/pull/3772)),
re-exported by the layer. A clocking block holds an `InputVariable` per
`#[input]` field and an `OutputVariable` per `#[output]` field; an
assertion block an `InputVariable` per `#[input]` field. Their calls
take a `SimCtx`, which the layer gives from the hook's context
(`load_variable`, `store_variable`, `force_variable`, above); a value
that does not convert fails the test. The layer had types of its own for
these; see [One definition, the SDK's](#one-definition-the-sdks).

A value wider than 128 bits is one of `bnum`'s fixed-width integers
(`U256` .. `U2048`, `I256` ..; `Packed` in the SDK since
[veryl-lang/veryl#3815](https://github.com/veryl-lang/veryl/pull/3815)),
re-exported as `verald::bnum`. A signal is held in the next type up, as a
5-bit one is in a `u8`. The SDK copies a port's words straight into the
value, without an allocation; see
[Wide integers from `bnum`](#wide-integers-from-bnum).

### Where signals come from

```rust
/// Where names bind: resolution to ports only.
pub trait Ports {
    type Members: MemberSource;
    fn modport(&self, name: &str) -> Result<Self::Members, HostError>;
    fn input_port(&self, path: &str) -> Result<InputPort, HostError>;
    fn output_port(&self, path: &str) -> Result<OutputPort, HostError>;
    fn clock_port(&self, name: &str) -> Result<ClockPort, HostError>;
    fn reset_port(&self, name: &str) -> Result<ResetPort, HostError>;
}
```

- `MemberSource`, what supplies a modport's members, is the SDK's; the SDK
  implements it for `ModportRef`. Later the probes of an instance's
  modport port implement it too, since such a port does not arrive as a
  `ModportRef`.
- `Ports` is a vocabulary, not a service: which names exist is decided by
  whoever implements it. The layer implements it over the test module's
  registrations (`Registered`, below), with `type Members = ModportRef`;
  `Start` and the methodology's `Scope` forward to it; the assertions
  implement it over an instance's ports and observed signals, later. Code
  generated over `S: Ports` (an assertion block's binding) then binds the
  same way to either.
- Its methods name what they return, ports (`input_port`, `clock_port`,
  ..), apart from the runtime's `Clocks`, whose `clock` and `reset` give a
  `Clock` and a `Reset`. Users do not call it: the generated code and the
  runtime do, by its full path, and it is not in the prelude.
- What a name means beyond a port (a `Clock` that tasks wait on) is the
  runtime's: see `Clocks` [below](#what-stays-in-the-layers-above).

### Typed modports

Modports are the component SDK's (`#[modport]`, `import!`), re-exported by
the layer, and called through the services above.

### Errors

`HostError`: a binding failure (a missing name, a member of the wrong
direction, a width that does not fit) or an error from the host API. The
runtime converts it to `TestError`; the assertions to their own reports.

## Registrations and the start

The test module names the signals the layers above bind to, then starts
the component. Both are the layer's, so that a component without the
testbench has them too:

- **The registrations** (`registrations`): `set_clock`, `set_reset`,
  `set_modport`, `set_input`, `set_output`, a table of names to ports,
  in the order registered. A name is registered once; an interface's
  clock and reset members are registered as `<name>.<member>`; a
  registered reset is tracked (`track_reset`). `Registered` implements
  `Ports` over the table. The table is made afresh at `on_init`.
- **The constants** (`constants`): `set(key, value)`, a value given once per
  key before `start`, kept as given until a subscriber reads it typed
  (`Packed`): the test's `setup`, or an assertion block's `#[constant]`
  field. It converts by its value, not its width (`Packed::from_value`
  would reject the 32 bits a literal `7` comes with for a `u8`): read at
  the widest width the type takes, it must pack back into the same bits.
  A constant no subscriber read once all have started fails the start, as
  a misspelt one; the runtime checks it before any of its tasks runs.
- **The start**: the test module's `start` ends the registrations (one
  after it is an error) and calls `on_start` of every subscriber, in
  order: the assertions bind their blocks, the runtime starts its test.
  With the testbench `start` takes the test's name; without it, none.

What a name means beyond a port stays above: the runtime builds its
`Clock` and `Reset` over the registered ports at `on_start`, and
`set_master_clock` is its own method, checked against the table.

## Exporting a component

The layer's `component!` defines a component over a list of
subscribers, and the methods a layer adds:

```rust
verald_host::component! {
    pub struct Checks { assertions: MyAssertions }

    fn start(&mut self, ctx: &mut ::veryl_component::SimCtx) -> ::veryl_component::Result<()> {
        verald_host::entry::start(ctx, None, |test| self.__verald_on_start(test))
    }
}
```

- The component struct holds one field per subscriber; each hook enters the
  context and calls them in order (`on_finish` calls every one, returning
  the first error).
- The registration methods and `set` are the layer's and generated for every
  component. `start` is given by the caller, which knows whether it takes
  a test's name; it goes through `entry::start`, which closes the
  registrations and calls the subscribers' `on_start`.
- The runtime's `component!` / `export!` are this with the runtime as the
  subscriber and the testbench's own methods (`start(test)`,
  `set_master_clock`, `option`).
- With the assertions, `verald::export!` takes them, before the
  testbench, or alone (a DUT with `$tb::clock_gen` and no testbench):

  ```rust
  verald::export!("tb", testbench = Methodology, assertions = [BusAssertions, FifoAssertions]);
  verald::export!("checks", assertions = [BusAssertions, FifoAssertions]);
  ```

## What stays in the layers above

**The runtime**:

- the executor, tasks and their concurrency, the shared parts (`sync`);
- `Clock` and `Reset`: handles over the layer's ports that count edges and
  let tasks wait; the runtime asks `fired(port)` and `reset_asserted(port)`;
- over the layer's registrations (`Registered`, which `Start` and the
  methodology's `Scope` forward to), a runtime trait giving the names'
  `Clock` and `Reset`, and clocking:

  ```rust
  pub trait Clocks: Ports {
      fn clock(&self, name: &str) -> Result<Clock, TestError>;
      fn reset(&self, name: &str) -> Result<Reset, TestError>;
      fn clocking<C: Clocking>(&self) -> Result<C, TestError> { .. }
      fn clocking_with<P: ClockingPaths>(&self, paths: P)
          -> Result<P::Block, TestError> { .. }
  }
  ```

  The prelude exports it, so `scope.clocking::<C>()` reads as a method of
  the scope;
- clocking: `tick`, the waits, `drive` (writing only what changed is the
  SDK's `OutputVariable`);
- the lifecycle (setup, running, ended), the timeout, unexpected finishes
  (a finish after a failure, `failed()`, is not one);
- the master clock, the `VERALD_` arguments and the options.

**The assertions** (see [assertion-design.md](assertion-design.md)): the
property engine, the probes (`Ports` and `MemberSource` for an instance),
a subscriber evaluating every bound instance synchronously, their own
lifecycle and reporting trait.

**The methodology** (core) is not affected beyond implementing the traits
again for `Scope`.

## Deferred items

- **Thread-local access on the per-edge path**, to be measured once the
  assertions read every field at every edge. A component is a `cdylib`,
  so each thread-local access goes through `__tls_get_addr`; a signal read
  takes one (`CTX`, for the `SimCtx` the SDK's read takes), and each hook's
  frame about six. The registrations and `FAILED` are off that path.
  Remedies: the context passed down to the subscribers instead of
  published; the runtime's state borrowed once per edge.
- Probes and enumerating instances (changes to Veryl; see
  [assertion-design.md](assertion-design.md#changes-to-veryl)).
- Staging only the inputs bound to the event that fired: today every input
  of a component is copied before every hook of the events it listens to
  (`stage_components` in Veryl's simulator); a change to Veryl.
- Traces and other services as layers need them.
- The SDK's four-state read calls the host per variable (`read_input`);
  reading the port's buffer and its X/Z mask through their pointers, as
  the two-state read does, would remove the call (a change to the SDK).
- Four-state signals: a field type keeping X and Z, checks for unknown
  values, driving X or Z: a `Packed` type of the SDK carrying the mask
  too, so that two-state types keep their paths.
- Fields whose width is known only at run time (structs generated from
  metadata): a bit vector with its width.

## Decisions and rejected alternatives

### A layer at the host API, not at "signals"

Considered first: a layer of the types interfacing Rust with Veryl inside
the runtime, `Clock` and `Reset` included, shared by clocking and the
assertions. `Clock` and `Reset` live on the runtime's state and wake its
tasks, so such a layer stays tied to the runtime, and a layer using it
does too. The cut is drawn at what talks to the host API instead.

### Registrations and the start in the layer

The registrations were the runtime's, so assertions could bind only in a
component with the testbench. In the layer, a component holding the
assertions alone has them too, and one with both registers each signal
once. Only names to ports move: `Clock` and `Reset` wake the runtime's
tasks and stay with it. The start moves with them, since it ends the
registrations and every subscriber needs to know it (see
[assertion-design.md](assertion-design.md#one-component-with-or-without-the-testbench)).

### `Ports` in the layer, not in the runtime

Name resolution is not the host API's, and could stay in the runtime. In
the layer, an assertion block's binding is generated once over
`S: Ports` and binds both to the test module's registrations and to an
instance's probes (later), without the assertions
depending on the runtime. It returns ports only, so it brings no meaning
of the runtime's with it.

### Writing only changed values

It is a policy of the testbench's drivers; the SDK's `OutputVariable`
gives it (`store`), and clocking uses it. The simulator compares outputs
before writing them back (`apply_outputs`) anyway.

### Within the project, not proposed to the SDK

Typed values, variables and modports went to the SDK (veryl-lang/veryl#3772).
The rest of the layer (the dispatch to subscribers, the registrations,
`Ports`) follows Verald's needs and is still changing; it can be
proposed to veryl-component later, which would make the layer thinner.

### Two-state signals first

Testbenches and assertions so far assume two-state values, and X and Z
read as 0 into every field type but `Value`. Four-state support is
deferred until a use needs it; it comes as types of its own without
changing the two-state ones.

### One definition, the SDK's

The layer had its own value trait and typed signals (`SignalValue`,
`InputSignal`, `OutputSignal`), with clocking's `Driven` writing only
what changed. The SDK's `Packed`, `InputVariable` and `OutputVariable`
cover them: the same types and more (signed integers, arrays, the types
`import!` generates, enums checked), the same staged-buffer paths in a
two-state run, and `OutputVariable` driving only a change. Two
definitions of the same thing are not kept, so the layer's were dropped.

The per-edge cost is kept: no host call in a two-state run, and a
primitive (`bool`, an integer) read or written as one word, as the
layer's types did. The calls take the `SimCtx`, given from the hook's
context.

### Wide integers from `bnum`

`BigUint` allocated on each read and each clone, so a wide port cost
allocations on every edge; a 1024-bit signal read and driven per edge
took 231 ns, against 13 ns with `bnum`
([veryl-lang/veryl#3814](https://github.com/veryl-lang/veryl/issues/3814)).
`bnum`'s integers are `Copy` and hold their words inline. They are
`Packed` in the SDK, not in Verald: the orphan rule keeps Verald from
implementing the SDK's trait for another crate's type. Rejected:

- A type generic over the width (`Bits<N>`, its words
  `[u64; (N + 63) / 64]`): it needs `generic_const_exprs`, which is being
  removed from Rust, and its successor (generic const arguments) has no
  date.
- One fixed size for all (2048 bits): every value would be that large,
  and wider ones impossible.
- A type of Verald's own: `bnum` has the operations already.

### Static dispatch to subscribers

Hooks are on the per-edge path; subscribers are known when the component
is exported, so a list of types does without trait objects.
