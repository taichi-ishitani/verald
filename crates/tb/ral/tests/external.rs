//! External registers: a block's region holding another model, a type
//! parameter of the block, or nothing (`NullBlock`).

mod common;

use common::refs::Rwe;
use verald_tb_ral::field_types::*;
use verald_tb_ral::*;

#[reg(width = 8)]
pub struct Mode {
    #[field(lsb = 0, width = 1)]
    pub mode: Rw,
}

/// Refers to its own block's `mode`.
#[reg(width = 8, block = Inner)]
pub struct InnerGuarded {
    #[field(lsb = 0, width = 8, ref(mode.mode))]
    pub value: Rwe,
}

/// The model integrated: its references its own.
#[block]
pub struct Inner {
    #[addrmap(0x0)]
    pub mode: Mode,
    #[addrmap(0x4)]
    pub guarded: InnerGuarded,
}

/// Refers to its block's `mode`, the block with an external register.
#[reg(width = 8, block = Outer<_>)]
pub struct OuterGuarded {
    #[field(lsb = 0, width = 8, ref(mode.mode))]
    pub value: Rwe,
}

#[regfile(block = Outer<_>)]
pub struct OuterFile {
    #[addrmap(0x0)]
    pub guarded: OuterGuarded,
}

/// 0x00 `mode`, 0x04 `guarded`, 0x08 `file`; 0x80..0x100 `ext`.
#[block]
pub struct Outer<R: Block = NullBlock> {
    #[addrmap(0x00)]
    pub mode: Mode,
    #[addrmap(0x04)]
    pub guarded: OuterGuarded,
    #[addrmap(0x08)]
    pub file: OuterFile,
    #[addrmap(0x80, size = 0x80)]
    pub ext: R,
}

/// A register in the external register's region: a build error.
#[block]
pub struct Clash<R: Block = NullBlock> {
    #[addrmap(0x00)]
    pub mode: Mode,
    #[addrmap(0x00, size = 0x10)]
    pub ext: R,
}

fn write(model: &impl RalModel, addr: u64, data: u64) -> Predicted {
    let access = RalObserved::new(addr, &data, 1, Direction::Write, Status::Ok);
    model.predict(&access)
}

#[test]
fn an_integrated_model_is_placed_in_its_region() {
    let m = Outer::<Inner>::new(0x1000, Prediction::Explicit, ReadCheck::On).unwrap();
    assert_eq!(m.ext.guarded.address(), 0x1084);
    assert_eq!(m.ext.guarded.name(), "ext.guarded");
    // its own references, bound in its own build
    write(&m, 0x1084, 0xff);
    assert_eq!(m.ext.guarded.get_raw(), 0);
    write(&m, 0x1080, 1);
    write(&m, 0x1084, 0xff);
    assert_eq!(m.ext.guarded.get_raw(), 0xff);
    // the parent's, a block with type parameters
    assert_eq!(m.mode.get_raw(), 0);
    write(&m, 0x1000, 1);
    write(&m, 0x1004, 0x12);
    write(&m, 0x1008, 0x34);
    assert_eq!(m.guarded.get_raw(), 0x12);
    assert_eq!(m.file.guarded.get_raw(), 0x34);
}

#[test]
fn the_region_s_size_is_its_own() {
    assert_eq!(<Outer as Mapped>::SIZE, 0x100);
    assert_eq!(<Outer<Inner> as Mapped>::SIZE, 0x100);
}

#[test]
fn a_region_holding_nothing_matches_and_predicts_nothing() {
    let m: Outer = Outer::new(0x1000, Prediction::Explicit, ReadCheck::On).unwrap();
    assert_eq!(write(&m, 0x1080, 1), Predicted::Matched);
    assert_eq!(write(&m, 0x10ff, 1), Predicted::Matched);
    assert_eq!(write(&m, 0x1100, 1), Predicted::Unmatched);
    assert_eq!(m.mode.get_raw(), 0);
}

#[test]
fn a_register_in_a_region_is_a_build_error() {
    let error = Clash::<NullBlock>::new(0, Prediction::Auto, ReadCheck::On)
        .err()
        .expect("an error");
    assert_eq!(
        error.message(),
        "`ext` (0x0..0x10) overlaps `mode` (0x0..0x1)"
    );
}

/// Each register, its address and its fields.
fn names(node: &impl HasRegs) -> Vec<String> {
    node.regs()
        .iter()
        .map(|reg| {
            let fields: Vec<String> = reg
                .fields()
                .iter()
                .map(|f| {
                    format!(
                        "{}@{}:{}{}{}",
                        f.name,
                        f.lsb,
                        f.width,
                        if f.readable { "r" } else { "" },
                        if f.expected_read.is_some() { "c" } else { "" },
                    )
                })
                .collect();
            format!("{} {:#x} {}", reg.name(), reg.address(), fields.join(" "))
        })
        .collect()
}

#[test]
fn every_register_is_listed_in_declaration_order() {
    let m = Outer::<Inner>::new(0x1000, Prediction::Explicit, ReadCheck::On).unwrap();
    assert_eq!(
        names(&m),
        [
            "mode 0x1000 mode@0:1rc",
            "guarded 0x1004 value@0:8rc",
            "file.guarded 0x1008 value@0:8rc",
            "ext.mode 0x1080 mode@0:1rc",
            "ext.guarded 0x1084 value@0:8rc",
        ]
    );
    // a register file alone, and nothing in a region holding nothing
    let m: Outer = Outer::new(0x1000, Prediction::Explicit, ReadCheck::On).unwrap();
    assert_eq!(names(&m.file), ["file.guarded 0x1008 value@0:8rc"]);
    assert!(names(&m.ext).is_empty());
}

#[test]
fn a_field_view_gives_its_values() {
    let m = Outer::<Inner>::new(0x1000, Prediction::Explicit, ReadCheck::On).unwrap();
    write(&m, 0x1000, 1);
    let regs = m.regs();
    let field = &regs[0].fields()[0];
    assert_eq!((field.reset, field.value), (0, 1));
    assert_eq!(regs[0].get_raw(), [1]);
    assert_eq!(regs[0].reset_value(), [0]);
}
