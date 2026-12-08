//! What the macros generate: register files, arrays of several dimensions,
//! a block in a block, the value types by width, the spans.

use verald_tb_ral::field_types::*;
use verald_tb_ral::prelude::*;
use verald_tb_ral::{Mapped, block, reg, regfile};

#[reg(width = 64, value = WideValue)]
pub struct Wide {
    #[field(lsb = 0, width = 1)]
    pub flag: Rw,
    #[field(lsb = 1, width = 9)]
    pub nine: Rw,
    #[field(lsb = 16, width = 40, reset = 0x12_3456_789a)]
    pub forty: Ro,
}

/// Its reset values over the register file's index, the register's and
/// the field's: 2 * 2 * 2.
#[reg(width = 16)]
pub struct Element {
    #[field(lsb = 0, width = 4, step = 8, array = [2], reset = [0, 1, 2, 3, 4, 5, 6, 7])]
    pub nibble: Rw,
}

#[reg(width = 16)]
pub struct Cell {
    #[field(lsb = 0, width = 4, step = 8, array = [2])]
    pub nibble: Rw,
}

#[regfile]
pub struct File {
    #[addrmap(0x0, array = [2])]
    pub element: Element,
    #[addrmap(0x8)]
    pub wide: Wide,
}

#[block]
pub struct Inner {
    #[addrmap(0x0, array = [2, 3])]
    pub cell: Cell,
}

#[block]
pub struct Top {
    #[addrmap(0x00, step = 0x10, array = [2])]
    pub file: File,
    #[addrmap(0x40)]
    pub inner: Inner,
}

/// A register file not arrayed between arrayed ones.
#[regfile]
pub struct Mid {
    #[addrmap(0x0)]
    pub file: File,
}

#[block]
pub struct Nested {
    #[addrmap(0x0, array = [2])]
    pub mid: Mid,
}

#[test]
fn sizes_are_the_furthest_member_s_end() {
    assert_eq!(<Element as Mapped>::SIZE, 2);
    assert_eq!(<Wide as Mapped>::SIZE, 8);
    assert_eq!(<File as Mapped>::SIZE, 0x10);
    assert_eq!(<Inner as Mapped>::SIZE, 12);
    assert_eq!(<Top as Mapped>::SIZE, 0x4c);
}

#[test]
fn value_types_follow_the_widths() {
    let value = WideValue {
        flag: true,
        nine: 0x1ffu16,
        forty: 0u64,
    };
    assert!(value.flag);
    let m = Top::new(0x1000, Prediction::Auto, ReadCheck::On).unwrap();
    let forty: u64 = m.file[1].wide.forty.get();
    assert_eq!(forty, 0x12_3456_789a);
    assert_eq!(m.file[1].wide.get().forty, 0x12_3456_789a);
}

#[test]
fn placements_and_paths() {
    let m = Top::new(0x1000, Prediction::Auto, ReadCheck::On).unwrap();
    assert_eq!(m.file[1].element[1].address(), 0x1012);
    assert_eq!(m.file[1].element[1].name(), "file[1].element[1]");
    assert_eq!(m.file[1].wide.address(), 0x1018);
    // the last index fastest
    assert_eq!(m.inner.cell[1][2].address(), 0x104a);
    assert_eq!(m.inner.cell[1][2].name(), "inner.cell[1][2]");
    let base = m.file[1].element[0].nibble[1].base();
    assert_eq!(base.regfile_indices(), &[1]);
    assert_eq!(base.register_indices(), &[0]);
    assert_eq!(base.path(), "file[1].element[0].nibble[1]");
    // a block's members are reached by no indices of its parent's
    assert!(
        m.inner.cell[1][2].nibble[0]
            .base()
            .regfile_indices()
            .is_empty()
    );
}

#[test]
fn resets_are_flattened_over_every_level() {
    let m = Top::new(0, Prediction::Auto, ReadCheck::On).unwrap();
    m.reset();
    // (file, element, nibble) = (1, 0, *): 4, 5
    assert_eq!(m.file[1].element[0].get_raw(), 0x0504);
    assert_eq!(m.file[0].element[1].get_raw(), 0x0302);
}

#[test]
fn path_indices_are_per_level() {
    let m = Top::new(0, Prediction::Auto, ReadCheck::On).unwrap();
    let empty: &[usize] = &[];
    assert_eq!(
        m.file[1].element[0].nibble[1].base().path_indices(),
        [&[1][..], &[0], &[1]]
    );
    assert_eq!(
        m.file[1].wide.flag.base().path_indices(),
        [&[1][..], empty, empty]
    );
    // a block's members from that block
    assert_eq!(
        m.inner.cell[1][2].nibble[0].base().path_indices(),
        [&[1, 2][..], &[0]]
    );
    // a level not arrayed is empty
    let n = Nested::new(0, Prediction::Auto, ReadCheck::On).unwrap();
    assert_eq!(
        n.mid[1].file.element[0].nibble[1].base().path_indices(),
        [&[1][..], empty, &[0], &[1]]
    );
}
