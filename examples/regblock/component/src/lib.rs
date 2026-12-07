//! A testbench for a register block on a simple valid/ready bus, over the
//! bus's VIP (`regblock_vip`): a scoreboard holding a model of the
//! registers, a register model the VIP's subscriber predicts, an
//! environment, and tests that write every register and read it back,
//! some through the register model. The bus's assertions (the VIP's) run
//! beside it.

#![allow(async_fn_in_trait)]

pub mod env;
pub mod ral;
pub mod test;

use regblock_vip::assertions::BusAssertions;
use verald::prelude::*;

// The testbench and the bus's assertions (the VIP's) in one component.
verald::export!(
    "verald_regblock",
    testbench = Methodology,
    assertions = [BusAssertions]
);
