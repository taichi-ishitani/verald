# TODO

What is left to do, gathered from the design documents. Each item is
described, with its reasons, where it links to; this list only collects
them.

## Contents

- [Framework](#framework)
- [Parts for VIPs](#parts-for-vips)
- [Host layer](#host-layer)
- [Constrained random](#constrained-random)
- [Assertions](#assertions)
- [Configuration file](#configuration-file)
- [DPI host](#dpi-host)
- [Veryl](#veryl)

## Framework

From [design.md](design.md#todo) and [Taken from UVM](design.md#taken-from-uvm).

- A driver stopped by a reset while it holds an item leaves the item
  unfinished in its sequencer (UVM's `stop_sequences`)
  ([Resets of components](design.md#resets-of-components)).
- Drain time: a wait between the test's `run` returning and the end of
  the run phase (UVM's `set_drain_time`).
- A sequencer's own methods sending items (a sequence id per call, as
  UVM's `execute_item`), so that a VIP's API needs no proxy
  ([TODO](design.md#verald)).
- Generic `#[sequence]` structs, for sequences shared over a generic
  sequencer ([Components](design.md#components)).
- Ports put in by the attribute (a driver's `#[seq_item_port]`, a
  monitor's `#[analysis_port]`), once Rust's `default_field_values` is
  stable.
- Utility macros for objects (UVM's `uvm_object_utils`, `uvm_field_*`):
  per-field policies, a fixed printout, recording.
- `` `uvm_do ``-like macros (`start_item!`, `finish_item!`, `send_item!`).
- The register model (RAL), a crate of the testbench's own
  (`verald-tb-ral`): being implemented, the runtime's types, the macros,
  references, indirect registers, external registers, the subscriber and
  the built-in sequences done, with a sample in `examples/regblock`
  ([ral-design.md](ral-design.md#open-items) lists what is still open).
  Later than its first version: the back door and
  the access sequence, memories, randomizing values, coverage,
  user-defined front doors
  ([The first version](ral-design.md#the-first-version)).
- `uvm_barrier`; TLM1 put / get / peek ports and `uvm_tlm_fifo`;
  `grab` / `lock`; the response handler; `uvm_sequence_library`;
  comparators as scoreboard templates; severity actions; transaction
  recording; end_of_elaboration and the other phases.
- Constants read as strings and as `usize`, once the SDK has a trait for
  what a `Value` converts to
  ([the proposal](veryl-proposals.md#a-trait-for-what-a-value-converts-to)).
- Callbacks (`Callbacks<dyn Trait>`, `CallbackContext`): designed, not
  implemented ([Configuration and callbacks](design.md#configuration-and-callbacks)).
- Arbiters other than `FifoArbiter`: weighted, random, strict, round
  robin, a user's own
  ([Arbitration and responses](design.md#arbitration-and-responses)).
- Per-component log levels and message IDs
  ([Components](design.md#components)).
- Setting options from the testbench's code (`set_timeout`,
  `set_report_max_quit_count` in `setup` / `pre_build`)
  ([Runner](design.md#runner)).
- Widening the unbound-handle check to every component's handles
  (`Vec<SequencerHandle<T>>`, `SeqItemPort`)
  ([Implementation notes](design.md#implementation-notes)).
- Not checked yet: the width an unsized literal beyond 32 bits is passed
  with through `option` / `set`; not measured yet: reusing components across tests
  when the harness is identical ([Runner](design.md#runner)).

## Parts for VIPs

From [design.md](design.md#for-the-vips): a common library for VIPs (as
tvip's), not the framework.

- A sequence item dispatcher (`tue_sequence_item_dispatcher`).
- An address allocator (`tue_address_allocator`).

## Host layer

From [host-layer-design.md](host-layer-design.md#deferred-items).

- Thread-local access on the per-edge path: to be measured, then reduced.
- Probes and enumerating instances (a change to Veryl).
- Staging only the inputs bound to the event that fired (a change to
  Veryl).
- Traces and other services as layers need them.
- The SDK's four-state read calling the host per variable: reading the
  buffer and its X/Z mask through their pointers (a change to the SDK).
- Four-state signals: a field type keeping X and Z, checks for unknown
  values, driving X or Z.
- A bit vector with its width, for fields whose width is known only at
  run time.
- Not checked yet: the hooks when the design drives a reset (a derived
  reset), and so the tracked reset's state
  ([The state of a reset](host-layer-design.md#the-state-of-a-reset)).

## Constrained random

From [random-design.md](random-design.md#deferred-items).

- `randc`.
- Multi-dimensional arrays (fixed-size only, if ever).
- `randsequence`.
- The values `solve_order` fixes in the size phase kept as given
  variables instead of constants folded into the items, so that the
  elements phase's plan does not change with them: on hold, tried at a
  cost to every type with a `Vec` and a `solve_order` (see the design).
- Loops in the IR: loops over nested objects with constraints of their
  own, loops reading the index as a value, made independent.
- Caching the IR where its inputs are all known (fields, literals,
  settings passed in, helper functions marked as pure such as `const fn`).
- The chains' proposal narrowed by their variables' own domains where
  those differ much.
- An exact uniform sampler of finite problems as the stage after the
  draw all at once, with a path straight to it for measuring.
- Which shapes reach the SAT solver in real testbenches, measured to
  choose the next shapes.
- Reusing the CNF across calls.
- The XORs' theory updated by each assignment; the XORs' count kept
  where it does not change the values.
- Choosing values: one by one for the variables tied to others without
  a `solve_order` when the draw all at once misses; ranges by SAT; the
  optimization repeated where a pattern needs it.
- The ranges given the `solve_order` choices for the draw all at once
  after stage 6 too.
- Lattices: their fixed bits declared as constants in the circuit; a
  stride by a variable (`addr % (1 << size) == 0`) without `solve_order`.
- Gates shared by their inputs (structural hashing), if a pattern
  repeats subexpressions.
- Operations on a variable whose domain is a few values (all powers of
  two, as a size): a division, remainder or product by it split by its
  values (a shift or a mask for a power of two), and the variable
  declared by an index into its values; after the general
  optimizations.
- Generic `#[randomize]` structs; a random index into an array of
  structs.
- A `sequential` mode for very large arrays.
- `#[rand_fn]` on a trait's methods.
- `pre_randomize` / `post_randomize` hooks in constraint sets.
- The solver's values: a type chosen per problem, so that values up to
  1024 bits are solved off the heap; to be decided after profiling
  again.

## Assertions

From [assertion-design.md](assertion-design.md#deferred-items).

- `#[cover]`, with functional and code coverage (per-test results,
  merging, reports).
- Assertions on module instances (`bind_to_module`), with Veryl's
  metadata and probes.
- Reusing assertion blocks for interfaces of other widths: generic blocks
  and modport structs (the SDK's `#[modport]` rejects generics), or
  fields of a wider `bnum` integer.
- Named sequences and properties across impls and crates.
- A limit on failures (`max_errors`).
- Structs generated from metadata for module instances (ports and
  observed signals).
- The temporal operators left out of the first version (property
  `and` / `or`, `if` / `else`, `intersect`, `within`, `first_match`,
  `[=n]`).
- Reading, while no attempt is running, only what a property's first
  cycle needs
  ([Attempts as bit sets](assertion-design.md#attempts-as-bit-sets)).
- Emitting SVA from the property IR.
- Formal verification.

## Configuration file

- `Verald.toml` ([config-design.md](config-design.md)): designed, not
  implemented.
- The testbench's code asking for a design's signal or interface by its
  path, in place of registered names, once Veryl gives references by path
  ([`connections` as registrations](config-design.md#connections-as-registrations-for-now)).

## DPI host

From [sv-simulators.md](sv-simulators.md#a-prototype): what the prototype
leaves out.

- Constants and options other than 64-bit integers; runtime arguments
  from plusargs; `verald_set_master_clock`.
- More than one testbench per simulation; a clock or reset inside a
  modport.
- Generating the table and the wrapper.
- The cases not tried yet: several clocks, an unexpected finish,
  `verald_set_output`, a release build of the library.

## Veryl

- Proposals to Veryl ([veryl-proposals.md](veryl-proposals.md)): a hook
  on reset release, `%m` as a format specifier (veryl-lang/veryl#3713), a
  trait for what a `Value` converts to.
