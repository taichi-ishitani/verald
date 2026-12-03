//! `impl_rand_enum!`: a type of Veryl's component SDK as a random
//! variable.
#![cfg(feature = "veryl")]

use std::collections::HashSet;

use verald_random::{impl_rand_enum, randomize, randomize_with, set_seed};
use veryl_component::{Enum, FixedWidth, Packed, bail};

/// As `import!` generates an enum: 3 bits, not every pattern a value.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
enum Size {
    #[default]
    One = 0,
    Two = 1,
    Four = 2,
    Eight = 6,
}

impl FixedWidth for Size {
    const WIDTH: u32 = 3;
}

impl Packed for Size {
    fn fits(width: u32) -> bool {
        width == 3
    }

    fn unpack(words: &[u64], offset: u32, width: u32) -> veryl_component::Result<Self> {
        Ok(match u8::unpack(words, offset, width)? {
            0 => Size::One,
            1 => Size::Two,
            2 => Size::Four,
            6 => Size::Eight,
            v => bail!("{v} is no value of `Size`"),
        })
    }

    fn pack(&self, words: &mut [u64], offset: u32, width: u32) {
        (*self as u8).pack(words, offset, width);
    }
}

impl Enum for Size {
    const VARIANTS: &'static [(Self, u128)] = &[
        (Size::One, 0),
        (Size::Two, 1),
        (Size::Four, 2),
        (Size::Eight, 6),
    ];
}

/// A wide one: its values are listed, never searched for.
#[repr(u32)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
enum Code {
    #[default]
    Low = 1,
    High = 0xdead_beef,
}

impl FixedWidth for Code {
    const WIDTH: u32 = 32;
}

impl Packed for Code {
    fn fits(width: u32) -> bool {
        width == 32
    }

    fn unpack(words: &[u64], offset: u32, width: u32) -> veryl_component::Result<Self> {
        Ok(match u32::unpack(words, offset, width)? {
            1 => Code::Low,
            0xdead_beef => Code::High,
            v => bail!("{v} is no value of `Code`"),
        })
    }

    fn pack(&self, words: &mut [u64], offset: u32, width: u32) {
        (*self as u32).pack(words, offset, width);
    }
}

impl Enum for Code {
    const VARIANTS: &'static [(Self, u128)] = &[(Code::Low, 1), (Code::High, 0xdead_beef)];
}

impl_rand_enum!(Size, Code);

#[randomize]
#[derive(Default)]
struct Burst {
    #[rand]
    size: Size,
    #[rand]
    len: u8,
    #[rand]
    code: Code,
}

#[test]
fn a_type_of_the_sdk_takes_its_values() {
    set_seed(1);
    let mut b = Burst::default();
    let (mut seen, mut codes) = (HashSet::new(), HashSet::new());
    for _ in 0..200 {
        b.randomize().unwrap();
        seen.insert(b.size);
        codes.insert(b.code);
    }
    assert_eq!(seen.len(), 4, "every variant, and no other value: {seen:?}");
    assert_eq!(codes.len(), 2, "{codes:?}");
    randomize_with!(b, {
        size == Size::Eight;
        len == 3;
        code != Code::Low;
    })
    .unwrap();
    assert_eq!((b.size, b.len, b.code), (Size::Eight, 3, Code::High));
    // Above `Four` in value: only `Eight`.
    for _ in 0..20 {
        randomize_with!(b, {
            size > Size::Four;
        })
        .unwrap();
        assert_eq!(b.size, Size::Eight);
    }
}
