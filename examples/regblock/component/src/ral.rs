//! The register model: the design's registers described as fields.

use verald::tb::ral::field_types::Rw;
use verald::tb::ral::{block, reg};

// The design's registers are plain 16-bit storage: the model gives them
// fields, as a design's documentation would. Each register is 2 bytes.

/// 0x0: bits 4 to 7 are no field's, so neither checked nor bashed.
#[reg(width = 16)]
pub struct Ctrl {
    #[field(lsb = 0, width = 1)]
    pub enable: Rw,
    #[field(lsb = 1, width = 3)]
    pub mode: Rw,
    #[field(lsb = 8, width = 8)]
    pub threshold: Rw,
}

/// 0x2: a bit per channel, an arrayed field.
#[reg(width = 16)]
pub struct Mask {
    #[field(lsb = 0, width = 1, array = [16])]
    pub channel: Rw,
}

/// 0x4 to 0xe: an arrayed register.
#[reg(width = 16)]
pub struct Data {
    #[field(lsb = 0, width = 16)]
    pub value: Rw,
}

#[block]
pub struct RegModel {
    #[addrmap(0x0)]
    pub ctrl: Ctrl,
    #[addrmap(0x2)]
    pub mask: Mask,
    #[addrmap(0x4, array = [6])]
    pub data: Data,
}
