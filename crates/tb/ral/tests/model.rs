//! The model without a bus: building it, its reset values, `get`, and
//! prediction from observed accesses.

mod common;

use common::*;
use verald_tb_ral::*;

fn model(prediction: Prediction) -> Block0 {
    Block0::new(0x1000, prediction, ReadCheck::Off).unwrap()
}

fn observe(
    model: &Block0,
    addr: u64,
    direction: Direction,
    data: u64,
    n_bytes: usize,
    enable: Option<u8>,
) -> Predicted {
    let mut access = RalObserved::new(addr, &data, n_bytes, direction, Status::Ok);
    if let Some(enable) = enable {
        access = access.with_byte_enable(vec![enable]);
    }
    model.predict(&access)
}

#[test]
fn registers_are_placed_from_the_base_address() {
    let m = model(Prediction::Explicit);
    assert_eq!(m.register_0.address(), 0x1000);
    assert_eq!(m.register_1[1].address(), 0x1014);
    assert_eq!(m.register_1[1].offset(), 0x14);
    assert_eq!(m.register_1[1].name(), "register_1[1]");
    assert_eq!(m.register_1[1].indices(), [1]);
    assert_eq!(
        m.register_1[1].bit_field_0[1].base().path(),
        "register_1[1].bit_field_0[1]"
    );
}

#[test]
fn mirrors_start_at_the_reset_values() {
    let m = model(Prediction::Explicit);
    assert_eq!(m.register_0.get_raw(), 0x0001_5af0);
    assert_eq!(m.register_0.bit_field_2.get(), 0x5a);
    assert!(m.register_0.bit_field_3.get());
    // reset values per element, flattened over the register's index and
    // the field's
    assert_eq!(m.register_1[0].get().bit_field_0, [0x1, 0x2]);
    assert_eq!(m.register_1[1].get().bit_field_0, [0x3, 0x4]);
    assert_eq!(m.register_1[1].get_raw(), 0x0403);
}

#[test]
fn get_puts_fields_written_with_an_effect_at_their_value_of_no_effect() {
    let m = model(Prediction::Explicit);
    let v = m.register_0.get();
    // W1C at 0, whatever its mirror
    assert_eq!(m.register_0.bit_field_1.get(), 0xf);
    assert_eq!(v.bit_field_1, 0);
    assert_eq!(v.bit_field_2, 0x5a);
}

#[test]
fn an_observed_write_predicts_by_access_type() {
    let m = model(Prediction::Explicit);
    // RW 0x3, W1C clears bits 0 and 1, RO and RC unchanged, RW 0xab
    let p = observe(&m, 0x1000, Direction::Write, 0xab01_0033, 4, None);
    assert_eq!(p, Predicted::Matched);
    let v = m.register_0.get();
    assert_eq!(v.bit_field_0, 0x3);
    assert_eq!(m.register_0.bit_field_1.get(), 0xc);
    assert_eq!(v.bit_field_2, 0x5a);
    assert!(v.bit_field_3);
    assert_eq!(v.bit_field_4, 0xab);
}

#[test]
fn an_observed_read_predicts_and_read_clear_clears() {
    let m = model(Prediction::Explicit);
    observe(&m, 0x1000, Direction::Read, 0x1201_7799, 4, None);
    let v = m.register_0.get();
    assert_eq!(v.bit_field_0, 0x9);
    assert_eq!(m.register_0.bit_field_1.get(), 0x9);
    assert_eq!(v.bit_field_2, 0x77);
    assert!(!v.bit_field_3, "RC cleared by the read");
    assert_eq!(v.bit_field_4, 0x12);
}

#[test]
fn byte_enables_limit_a_write() {
    let m = model(Prediction::Explicit);
    // only byte 3
    observe(&m, 0x1000, Direction::Write, 0xcd00_0005, 4, Some(0b1000));
    let v = m.register_0.get();
    assert_eq!(v.bit_field_0, 0x0);
    assert_eq!(v.bit_field_4, 0xcd);
}

#[test]
fn a_narrow_transfer_predicts_part_of_a_register() {
    let m = model(Prediction::Explicit);
    // the upper half of register_0, as a 16-bit transfer
    observe(&m, 0x1002, Direction::Write, 0xee00, 2, None);
    let v = m.register_0.get();
    assert_eq!(v.bit_field_4, 0xee);
    assert_eq!(v.bit_field_0, 0x0);
}

#[test]
fn a_wide_transfer_predicts_every_register_it_covers() {
    let m = model(Prediction::Explicit);
    // register_1[0] at 0x10 and register_1[1] at 0x14 in one 8-byte write
    observe(&m, 0x1010, Direction::Write, 0x0000_0807_0000_0605, 8, None);
    assert_eq!(m.register_1[0].get().bit_field_0, [0x5, 0x6]);
    assert_eq!(m.register_1[1].get().bit_field_0, [0x7, 0x8]);
}

#[test]
fn a_read_only_and_a_write_only_register_share_an_address() {
    let m = model(Prediction::Explicit);
    observe(&m, 0x1020, Direction::Write, 0x11, 1, None);
    observe(&m, 0x1020, Direction::Read, 0x22, 1, None);
    assert_eq!(m.register_3.get_raw(), 0x11);
    assert_eq!(m.register_2.get_raw(), 0x22);
}

#[test]
fn an_access_to_no_register_is_unmatched() {
    let m = model(Prediction::Explicit);
    assert_eq!(
        observe(&m, 0x1040, Direction::Write, 0, 4, None),
        Predicted::Unmatched
    );
    assert_eq!(
        observe(&m, 0x1008, Direction::Read, 0, 4, None),
        Predicted::Unmatched
    );
}

#[test]
fn an_observed_error_response_predicts_nothing() {
    let m = model(Prediction::Explicit);
    let access = RalObserved::new(0x1000, &0x5u64, 4, Direction::Write, Status::Error);
    assert_eq!(m.predict(&access), Predicted::Matched);
    assert_eq!(m.register_0.get().bit_field_0, 0);
}

#[test]
fn reset_restores_the_reset_values() {
    let m = model(Prediction::Explicit);
    observe(&m, 0x1000, Direction::Write, 0xffff_ffff, 4, None);
    observe(&m, 0x1014, Direction::Write, 0, 2, None);
    m.reset();
    assert_eq!(m.register_0.get_raw(), 0x0001_5af0);
    assert_eq!(m.register_1[1].get_raw(), 0x0403);
}

#[test]
fn overlapping_registers_are_a_build_error() {
    let error = Overlapping::new(0, Prediction::Auto, ReadCheck::On)
        .err()
        .expect("an error");
    assert_eq!(error.message(), "`b` (0x2..0x3) overlaps `a` (0x0..0x4)");
}
