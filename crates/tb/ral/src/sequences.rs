//! The built-in sequences, UVM's hw_reset and bit_bash with tue's
//! corrections: a register with no readable field is left out with a
//! warning, and a field is checked as its type says (`expected_read`), so
//! neither an unreadable nor a volatile field nor the bits outside the
//! fields are.

use std::any::TypeId;
use std::fmt;

use verald_tb_core::{SequencerHandle, Severity};
use verald_tb_runtime::TestError;

use crate::error::RalError;
use crate::frontdoor::{AnyFrontdoor, RalFrontdoor};
use crate::model::ReadCheck;
use crate::value::RalValue;
use crate::visit::{BlockView, RegFields, RegView};

/// After a reset: reads every register of `target` (the model, or a block
/// in it) and checks it against its reset value: the
/// sequence itself with `ReadCheck::Off`, the model at the read with
/// `ReadCheck::On`. The registers' mirrors are reset
/// first. A mismatch and an error response are reported as errors at the
/// register, and the sequence goes on.
///
/// ```ignore
/// HwResetSequence::new(&model).skip::<Register5>().start(&seqr).await?;
/// ```
pub struct HwResetSequence<'a> {
    target: &'a dyn BlockView,
    skipped: Vec<TypeId>,
}

impl<'a> HwResetSequence<'a> {
    pub fn new(target: &'a dyn BlockView) -> Self {
        HwResetSequence {
            target,
            skipped: Vec::new(),
        }
    }

    /// Leaves out the registers declared as `U` (an indirect register's
    /// every element).
    pub fn skip<U: RegFields>(mut self) -> Self {
        self.skipped.push(TypeId::of::<U::Fields>());
        self
    }

    /// Runs it through `sequencer`. An `Err` is a fatal error of an access.
    pub async fn start<S: RalFrontdoor>(
        &self,
        sequencer: &SequencerHandle<S>,
    ) -> Result<(), TestError> {
        let check = checks(self.target);
        for reg in prepare(self.target) {
            hw_reset(reg, sequencer, &self.skipped, check).await?;
        }
        Ok(())
    }
}

/// Writes each bit of every register of `target` (the model, or a block in
/// it) its fields' types check
/// to 0 and 1 and reads it back, expecting what the model predicts
/// (checked as `HwResetSequence` checks, by `ReadCheck`). A
/// register with no readable field, or not writable at its address (a
/// read-only register), is left out. A mismatch and an error response are
/// reported as errors at the register, and the sequence goes on with the
/// next register.
///
/// ```ignore
/// BitBashSequence::new(&model.block_1).start(&seqr).await?;
/// ```
pub struct BitBashSequence<'a> {
    target: &'a dyn BlockView,
    skipped: Vec<TypeId>,
}

impl<'a> BitBashSequence<'a> {
    pub fn new(target: &'a dyn BlockView) -> Self {
        BitBashSequence {
            target,
            skipped: Vec::new(),
        }
    }

    /// Leaves out the registers declared as `U` (an indirect register's
    /// every element).
    pub fn skip<U: RegFields>(mut self) -> Self {
        self.skipped.push(TypeId::of::<U::Fields>());
        self
    }

    /// Runs it through `sequencer`. An `Err` is a fatal error of an access.
    pub async fn start<S: RalFrontdoor>(
        &self,
        sequencer: &SequencerHandle<S>,
    ) -> Result<(), TestError> {
        let check = checks(self.target);
        for reg in prepare(self.target) {
            bit_bash(reg, sequencer, &self.skipped, check).await?;
        }
        Ok(())
    }
}

/// The target's registers, their mirrors reset, as UVM's `model.reset()`.
fn prepare(target: &dyn BlockView) -> Vec<&dyn RegView> {
    let regs = target.regs();
    for reg in &regs {
        reg.__reset();
    }
    regs
}

/// Whether the sequence checks a read itself: not when the model does
/// (`ReadCheck::On`), which reports a mismatch at the read.
fn checks(target: &dyn BlockView) -> bool {
    target.__map().read_check() == ReadCheck::Off
}

/// Reads `reg` and checks it against its reset value.
async fn hw_reset(
    reg: &dyn RegView,
    frontdoor: &dyn AnyFrontdoor,
    skipped: &[TypeId],
    check: bool,
) -> Result<(), TestError> {
    let Some(expected) = checked(reg, skipped) else {
        return Ok(());
    };
    if expected.fields.is_empty() {
        return Ok(());
    }
    let read = match reg.read(frontdoor).await {
        Ok(read) => read,
        Err(error) => return bus_error(reg, error),
    };
    if check {
        for mismatch in expected.mismatches(&read) {
            report(
                reg,
                Severity::Error,
                format_args!("reset value: {mismatch}"),
            );
        }
    }
    Ok(())
}

/// Writes each bit of `reg` checked to 0 and 1 and reads it back, as UVM's
/// `bash_kth_bit`; stops at an error response.
async fn bit_bash(
    reg: &dyn RegView,
    frontdoor: &dyn AnyFrontdoor,
    skipped: &[TypeId],
    check: bool,
) -> Result<(), TestError> {
    // a write at a read-only register's address reaches another register
    if !reg.rights().writable() {
        return Ok(());
    }
    let Some(expected) = checked(reg, skipped) else {
        return Ok(());
    };
    for bit in expected.bits() {
        for _ in 0..2 {
            let mut words = reg.get_raw();
            words[bit / 64] ^= 1 << (bit % 64);
            let value = (words[bit / 64] >> (bit % 64)) & 1;
            if let Err(error) = reg.write(frontdoor, &words).await {
                return bus_error(reg, error);
            }
            // what the model predicts of the write
            let expected = Expected::of(reg);
            let read = match reg.read(frontdoor).await {
                Ok(read) => read,
                Err(error) => return bus_error(reg, error),
            };
            if !check {
                continue;
            }
            for mismatch in expected.mismatches(&read) {
                report(
                    reg,
                    Severity::Error,
                    format_args!("writing {value} to bit {bit}: {mismatch}"),
                );
            }
        }
    }
    Ok(())
}

/// What a read of `reg` is expected to give, if it is checked: not when
/// skipped, nor when no field is readable (a warning).
fn checked(reg: &dyn RegView, skipped: &[TypeId]) -> Option<Expected> {
    if skipped.contains(&reg.__fields_type()) {
        return None;
    }
    let expected = Expected::of(reg);
    if !expected.readable {
        report(
            reg,
            Severity::Warning,
            format_args!("no field is readable: left out"),
        );
        return None;
    }
    Some(expected)
}

/// An error response, reported as an error, the sequence going on with
/// the next register; a fatal error ends it.
fn bus_error(reg: &dyn RegView, error: RalError) -> Result<(), TestError> {
    match error {
        RalError::Bus { .. } => {
            report(reg, Severity::Error, format_args!("{error}"));
            Ok(())
        }
        RalError::Fatal(error) => Err(error),
    }
}

fn report(reg: &dyn RegView, severity: Severity, message: fmt::Arguments<'_>) {
    verald_tb_core::__private::report(severity, reg.name(), message);
}

/// The fields a read is checked on and their expected values, from the
/// mirror as it is.
struct Expected {
    readable: bool,
    /// Each field checked: its name, its bits, its expected value.
    fields: Vec<(String, usize, usize, u128)>,
}

impl Expected {
    fn of(reg: &dyn RegView) -> Expected {
        let fields = reg.fields();
        Expected {
            readable: fields.iter().any(|f| f.readable),
            fields: fields
                .into_iter()
                .filter_map(|f| {
                    f.expected_read
                        .map(|expected| (f.name, f.lsb, f.width, expected))
                })
                .collect(),
        }
    }

    /// The bits checked.
    fn bits(&self) -> Vec<usize> {
        self.fields
            .iter()
            .flat_map(|(_, lsb, width, _)| *lsb..lsb + width)
            .collect()
    }

    /// Each field `read` differs on, as a message.
    fn mismatches(&self, read: &[u64]) -> Vec<String> {
        self.fields
            .iter()
            .filter_map(|(name, lsb, width, expected)| {
                let got = u128::from_bits(read, *lsb, *width);
                (got != *expected)
                    .then(|| format!("`{name}` read {got:#x}, expected {expected:#x}"))
            })
            .collect()
    }
}
