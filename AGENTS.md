# Working on Verald

Verald is a UVM-style verification framework in Rust for Veryl. The design
is recorded in [docs/design.md](docs/design.md); read it before working on the
framework. Implementation proceeds step by step (the runtime's core first);
`examples/` holds Veryl projects run with `veryl +nightly test` (see
"Building and testing").

## How to work

- Write code comments and documents in English.
- Before changing code, explain the purpose and get the user's approval.
- The user decides where a piece of work ends.
- Record design decisions in `docs/design.md` as they are made.
- Keep [docs/todo.md](docs/todo.md), the list of what is left, in step
  with the design documents' TODO and deferred items: add an item there
  when one is deferred, and remove it when it is done.
- Before relying on when the simulator calls a component's hooks, read
  [docs/host-layer-design.md](docs/host-layer-design.md) ("Hooks", "The
  state of a reset"): in a reset the testbench holds, each edge calls
  `on_reset`, not `on_clock`.
- Design choices favour a light run over convenience, and follow the
  principles at the top of `docs/design.md`.

## Git

- Commit and push only when asked.
- Commit messages are one line.
- Fix a pull request by amending its commit.
- Make a new commit for each piece of work unless told to amend.

## Building and testing

- Test with `cargo test`. Run test, fmt and clippy together when verifying.
- Fetching git dependencies needs `CARGO_NET_GIT_FETCH_WITH_CLI=true`
  (git URLs are rewritten to ssh).
- Veryl is run as `veryl +nightly` (`verylup install nightly` to update
  it), with `veryl-component` from veryl-lang/veryl at a commit the
  nightly contains (the component's ABI follows Veryl's), until a release
  has what Verald needs; then `veryl +latest`, with the released
  `veryl-component`. Unreleased work of Veryl's, when needed, is run as
  `veryl +local`, built with `verylup install local` in the veryl
  repository from the same commit as the lock's `veryl-component`.
  Now: `veryl +nightly`, with `veryl-component` at the nightly's commit
  (see the table below).

## Related repositories

For design reference only; code is not copied from them unless the user asks.

| Repository | For | State |
|---|---|---|
| [taichi-ishitani/tue](https://github.com/taichi-ishitani/tue) | the UVM extensions taken in (see "Extensions from tue" in the design) | |
| [taichi-ishitani/tvip-axi](https://github.com/taichi-ishitani/tvip-axi) | an AXI VIP's structure | |
| [taichi-ishitani/tvip-common](https://github.com/taichi-ishitani/tvip-common) | common parts for VIPs | |
| [rggen/rggen-sv-ral](https://github.com/rggen/rggen-sv-ral) | a register model | |
| [rggen/rggen-sample-testbench](https://github.com/rggen/rggen-sample-testbench) | a testbench using the register model | |
| [accellera-official/uvm-core](https://github.com/accellera-official/uvm-core) | UVM's behaviour | |
| [veryl-lang/veryl](https://github.com/veryl-lang/veryl) | veryl-component (`crates/component`) and the simulator (`crates/simulator`) | PR #3809: `Enum`, the variants of a generated enum, from issue #3808, merged (b2f5a05) but not released. The documentation of #3701 is pushed to the veryl-doc fork (branch `component_method_ref_args`), no PR yet. Issue #3814: `Packed` for `bnum`'s fixed-width integers; PR #3815 implements it, merged (7e5c4e6) but not released. Verald and its examples depend on `veryl-component` at the nightly's commit (6e3ab8a, which has both), and are run with `veryl +nightly`. |

tue and tvip may be named in this repository's documents.
