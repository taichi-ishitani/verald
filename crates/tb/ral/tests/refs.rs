//! References and indirect registers without a bus: binding, the referring
//! fields' behaviour, the indirect registers' prediction, and the errors
//! of the build.

mod common;

use common::refs::*;
use verald_tb_ral::field_types::*;
use verald_tb_ral::*;

fn model() -> RefBlock {
    RefBlock::new(0x2000, Prediction::Explicit, ReadCheck::Off).unwrap()
}

fn write(model: &impl RalModel, addr: u64, data: u64, n_bytes: usize) -> Predicted {
    let access = RalObserved::new(addr, &data, n_bytes, Direction::Write, Status::Ok);
    model.predict(&access)
}

#[test]
fn a_referring_field_follows_its_mode() {
    let m = model();
    // modes 0: nothing written
    write(&m, 0x2004, 0xffff, 2);
    assert_eq!(m.guarded.get_raw(), 0);
    // ctrl.mode and ctrl.modes[1]
    write(&m, 0x2000, 0x21, 4);
    write(&m, 0x2004, 0xffff, 2);
    assert_eq!(m.guarded.get_raw(), 0xf00f);
}

#[test]
fn an_arrayed_path_gives_each_element_its_own() {
    let m = model();
    // ctrl.modes[0] only: b[0] written, b[1] not
    write(&m, 0x2000, 0x10, 4);
    write(&m, 0x2004, 0xffff, 2);
    assert_eq!(m.guarded.get_raw(), 0x0f00);
}

#[test]
fn a_register_file_s_registers_are_bound_by_the_block() {
    let m = model();
    write(&m, 0x2000, 0x20, 4);
    write(&m, 0x2008, 0xab, 1);
    write(&m, 0x200c, 0xcd, 1);
    assert_eq!(m.file[0].in_file.get_raw(), 0xab);
    assert_eq!(m.file[1].in_file.get_raw(), 0xcd);
}

#[test]
fn an_indirect_access_is_predicted_at_the_element_selected() {
    let m = model();
    assert_eq!(m.table[2].name(), "table[2]");
    assert_eq!(m.table[2].address(), 0x2010);
    // select 1, index 2
    write(&m, 0x2000, 0x1_0200, 4);
    assert_eq!(write(&m, 0x2010, 0x1234, 2), Predicted::Matched);
    assert_eq!(m.table[2].get_raw(), 0x1234);
    assert_eq!(m.table[0].get_raw(), 0);
    // select 2: the other register
    write(&m, 0x2000, 0x2_0000, 4);
    write(&m, 0x2010, 0x5678, 2);
    assert_eq!(m.extra.get_raw(), 0x5678);
    assert_eq!(m.table[2].get_raw(), 0x1234);
    // index out of the array, or no select holding: unmatched
    write(&m, 0x2000, 0x1_0300, 4);
    assert_eq!(write(&m, 0x2010, 0x1, 2), Predicted::Unmatched);
    write(&m, 0x2000, 0x3_0000, 4);
    assert_eq!(write(&m, 0x2010, 0x1, 2), Predicted::Unmatched);
    // each element is reset
    m.reset();
    assert_eq!(m.table[2].get_raw(), 0);
    assert_eq!(m.extra.get_raw(), 0);
}

#[test]
fn an_indirect_register_iterates_as_an_array() {
    let m = model();
    let names: Vec<&str> = m.table.into_iter().map(|e| e.name()).collect();
    assert_eq!(names, ["table[0]", "table[1]", "table[2]"]);
}

// The errors of the build.

#[reg(width = 8, block = BadWidth)]
pub struct WideMode {
    #[field(lsb = 0, width = 8, ref(ctrl.index))]
    pub value: Rwe,
}

#[block]
pub struct BadWidth {
    #[addrmap(0x0)]
    pub ctrl: Ctrl,
    #[addrmap(0x4)]
    pub wide: WideMode,
}

#[reg(width = 8, kind = indirect, block = Conflict, ref(ctrl.select, 1))]
pub struct SelectA {
    #[field(lsb = 0, width = 8)]
    pub value: Rw,
}

#[reg(width = 8, kind = indirect, array = [2], block = Conflict,
      ref(ctrl.index), ref(ctrl.select, 1))]
pub struct SelectB {
    #[field(lsb = 0, width = 8)]
    pub value: Rw,
}

#[block]
pub struct Conflict {
    #[addrmap(0x0)]
    pub ctrl: Ctrl,
    #[addrmap(0x4)]
    pub a: SelectA,
    #[addrmap(0x4)]
    pub b: SelectB,
}

#[reg(width = 8, kind = indirect, array = [2], block = InArray, ref(ctrl.modes[0]))]
pub struct ByArrayed {
    #[field(lsb = 0, width = 8)]
    pub value: Rw,
}

#[block]
pub struct InArray {
    #[addrmap(0x0)]
    pub ctrl: Ctrl,
    #[addrmap(0x4)]
    pub by_arrayed: ByArrayed,
}

#[reg(width = 8, kind = indirect, array = [2, 2], block = Missing, ref(ctrl.index))]
pub struct TwoDims {
    #[field(lsb = 0, width = 8)]
    pub value: Rw,
}

#[block]
pub struct Missing {
    #[addrmap(0x0)]
    pub ctrl: Ctrl,
    #[addrmap(0x4)]
    pub two_dims: TwoDims,
}

fn error<T>(built: Result<T, BuildError>) -> String {
    built.err().expect("a build error").message().to_string()
}

#[test]
fn errors_of_the_build_say_where() {
    let (p, c) = (Prediction::Auto, ReadCheck::On);
    assert_eq!(
        error(BadWidth::new(0, p, c)),
        "`wide.value`: ref(ctrl.index): `ctrl.index` is 4 bits wide, read as 1 bits"
    );
    assert_eq!(
        error(Conflict::new(0, p, c)),
        "`b` (0x4..0x5) overlaps `a` (0x4..0x5): their index fields do not tell them apart"
    );
    assert_eq!(
        error(InArray::new(0, p, c)),
        "`by_arrayed`: ref(ctrl.modes[0]): `ctrl.modes[0]` is in an array: an index field is \
         in none"
    );
    assert_eq!(
        error(Missing::new(0, p, c)),
        "`two_dims`: ref(ctrl.index): 1 array index for 2 dimensions"
    );
}
