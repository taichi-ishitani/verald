//! The test module's constants: values given under a key
//! (`tb.set(key, value)`) before `start`, read by the subscribers when they
//! start. Kept by the layer so that every subscriber reads them, with or
//! without the testbench.

use std::any::type_name;
use std::cell::RefCell;
use std::fmt::Display;
use std::ops::RangeInclusive;

use veryl_component::{Packed, Value};

use super::{HostError, registry};

struct Constant {
    key: String,
    value: Value,
    read: bool,
}

thread_local! {
    /// The constants of the simulation running on this thread.
    static CONSTANTS: RefCell<Vec<Constant>> = const { RefCell::new(Vec::new()) };
}

/// Starts with no constant (`on_init`).
pub(crate) fn init() {
    CONSTANTS.with(|s| s.borrow_mut().clear());
}

/// `set(key, value)`: gives a constant, once per key, before `start`.
pub fn set(key: String, value: Value) -> Result<(), HostError> {
    registry::check_open("set")?;
    CONSTANTS.with(|s| {
        let mut constants = s.borrow_mut();
        if constants.iter().any(|constant| constant.key == key) {
            return Err(HostError::new(format!("constant `{key}` is given twice")));
        }
        constants.push(Constant {
            key,
            value,
            read: false,
        });
        Ok(())
    })
}

/// The constant `key` as given, if any; it counts as read.
pub fn value(key: &str) -> Option<Value> {
    CONSTANTS.with(|s| {
        let mut constants = s.borrow_mut();
        let constant = constants.iter_mut().find(|constant| constant.key == key)?;
        constant.read = true;
        Some(constant.value.clone())
    })
}

/// The constant `key`, typed; an error if it is missing or does not convert.
pub fn get<V: Packed>(key: &str) -> Result<V, HostError> {
    find(key)?.ok_or_else(|| HostError::new(format!("constant `{key}` is not given")))
}

/// The constant `key`, typed, or `None` if it is not given; an error if it
/// does not convert.
pub fn find<V: Packed>(key: &str) -> Result<Option<V>, HostError> {
    value(key)
        .map(|value| convert(&value))
        .transpose()
        .map_err(|e| HostError::new(format!("constant `{key}`: {e}")))
}

/// Checks that `value`, the constant `name`, is within the range declared
/// for it.
pub fn check_range<V: PartialOrd + Display>(
    name: &str,
    value: &V,
    range: RangeInclusive<V>,
) -> Result<(), HostError> {
    if range.contains(value) {
        return Ok(());
    }
    Err(HostError::new(format!(
        "constant `{name}`: {value} is out of its range, {}..={}",
        range.start(),
        range.end()
    )))
}

/// `value` as a `V`, by the value rather than its width: an argument comes
/// with the width of its expression (32 bits for `7`), often wider than the
/// type that reads it, where `Packed::from_value` rejects it. It is read at
/// the widest width `V` takes, and must pack back into the same bits.
fn convert<V: Packed>(value: &Value) -> Result<V, String> {
    let Value::Bits {
        words,
        mask_xz,
        width,
    } = value
    else {
        return Err(format!("not bits, as `{}` is read from", type_name::<V>()));
    };
    if V::fits(*width) {
        return V::from_value(value).map_err(|e| format!("{e:#}"));
    }
    let Some(narrow) = (1..*width).rev().find(|w| V::fits(*w)) else {
        return Err(format!(
            "a value of {width} bits does not convert to `{}`",
            type_name::<V>()
        ));
    };
    // X and Z read as 0, as `Packed::from_value` reads them.
    let words: Vec<u64> = words
        .iter()
        .enumerate()
        .map(|(i, w)| w & !mask_xz.get(i).copied().unwrap_or(0))
        .collect();
    let read = V::unpack(&words, 0, narrow).map_err(|e| format!("{e:#}"))?;
    if read.to_value(*width).as_slice() == words {
        Ok(read)
    } else {
        let digits: String = words.iter().rev().map(|w| format!("{w:016x}")).collect();
        Err(format!(
            "0x{} does not fit `{}`",
            digits.trim_start_matches('0'),
            type_name::<V>()
        ))
    }
}

/// An error naming the constants no one has read, if any: a misspelt key is
/// not ignored.
pub fn check_read() -> Result<(), HostError> {
    let unread: Vec<String> = CONSTANTS.with(|s| {
        s.borrow()
            .iter()
            .filter(|constant| !constant.read)
            .map(|constant| format!("`{}`", constant.key))
            .collect()
    });
    if unread.is_empty() {
        Ok(())
    } else {
        Err(HostError::new(format!(
            "constants no one read (misspelt?): {}",
            unread.join(", ")
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bits(value: u64, width: u32) -> Value {
        Value::from_u64(value, width)
    }

    #[test]
    fn a_value_converts_by_value_not_by_width() {
        assert_eq!(convert::<u8>(&bits(7, 32)), Ok(7));
        assert_eq!(
            convert::<u8>(&bits(256, 32)),
            Err("0x100 does not fit `u8`".to_string())
        );
        assert_eq!(convert::<u64>(&bits(7, 3)), Ok(7));
        assert_eq!(convert::<u128>(&bits(7, 32)), Ok(7));
        assert_eq!(convert::<bool>(&bits(1, 32)), Ok(true));
        assert!(convert::<bool>(&bits(2, 32)).is_err());
        assert_eq!(convert::<[u8; 2]>(&bits(0x0201, 16)), Ok([1, 2]));
    }

    #[test]
    fn a_signed_value_keeps_its_sign() {
        assert_eq!(convert::<i8>(&bits(0xffff_ffff, 32)), Ok(-1));
        assert_eq!(convert::<i32>(&bits(0xf, 4)), Ok(-1));
        assert!(convert::<i8>(&bits(200, 32)).is_err());
    }

    #[test]
    fn a_string_is_not_bits() {
        let error = convert::<u8>(&Value::Str("7".into())).unwrap_err();
        assert!(error.contains("not bits"), "{error}");
    }
}
