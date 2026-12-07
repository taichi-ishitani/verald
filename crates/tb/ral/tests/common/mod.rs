//! A model declared with the macros: a block of registers with fields of
//! several access types, an array of registers, a read-only and a
//! write-only register at one address.

#![allow(dead_code)]

pub mod refs;

use verald_tb_ral::field_types::*;
use verald_tb_ral::{block, field_types, reg};

/// 0x00: `bit_field_4` volatile.
#[reg(width = 32)]
pub struct Register0 {
    #[field(lsb = 0, width = 4)]
    pub bit_field_0: Rw,
    #[field(lsb = 4, width = 4, reset = 0xf)]
    pub bit_field_1: W1c,
    #[field(lsb = 8, width = 8, reset = 0x5a)]
    pub bit_field_2: Ro,
    #[field(lsb = 16, width = 1, reset = 1)]
    pub bit_field_3: field_types::Rc,
    #[field(lsb = 24, width = 8, volatile)]
    pub bit_field_4: Rw,
}

/// 0x10 + 4 * i, an array of 2: an array of 2 fields of 4 bits from bit 0
/// with a step of 8, reset per element.
#[reg(width = 16)]
pub struct Register1 {
    #[field(lsb = 0, width = 4, step = 8, array = [2], reset = [0x1, 0x2, 0x3, 0x4])]
    pub bit_field_0: Rw,
}

#[reg(width = 8, rights = ro)]
pub struct Register2 {
    #[field(lsb = 0, width = 8)]
    pub value: Ro,
}

#[reg(width = 8, rights = wo)]
pub struct Register3 {
    #[field(lsb = 0, width = 8)]
    pub value: Wo,
}

#[reg(width = 8)]
pub struct Register4 {
    #[field(lsb = 0, width = 8)]
    pub value: Rw,
}

/// 0x00 `register_0`; 0x10 `register_1[2]`; 0x20 `register_2` (RO) and
/// `register_3` (WO); 0x30 `register_4`, whose accesses get an error
/// response.
#[block]
pub struct Block0 {
    #[addrmap(0x00)]
    pub register_0: Register0,
    #[addrmap(0x10, step = 4, array = [2])]
    pub register_1: Register1,
    #[addrmap(0x20)]
    pub register_2: Register2,
    #[addrmap(0x20)]
    pub register_3: Register3,
    #[addrmap(0x30)]
    pub register_4: Register4,
}

/// Two registers overlapping: a build error.
#[block]
pub struct Overlapping {
    #[addrmap(0x0)]
    pub a: Register0,
    #[addrmap(0x2)]
    pub b: Register4,
}
