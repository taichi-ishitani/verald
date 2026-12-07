//! Values of fields and registers (`RalValue`), and the `u64` words they
//! travel in between the model and the bus, least significant first.

use std::fmt;
use std::ops::{BitAnd, BitOr, BitXor, Not};

use bnum::Integer;

/// A buffer of `u64` words on the stack: `[u64; N]`, sized by a value's
/// type, with its byte enables, `[u8; N]` (a byte per word).
pub trait WordBuf: AsRef<[u64]> + AsMut<[u64]> + Copy {
    /// The byte enables of as many words: bit `b` of element `i` enables
    /// byte `b` of word `i`.
    type Enables: AsRef<[u8]> + AsMut<[u8]> + Copy;

    fn zeroed() -> Self;

    fn zeroed_enables() -> Self::Enables;
}

impl<const N: usize> WordBuf for [u64; N] {
    type Enables = [u8; N];

    fn zeroed() -> Self {
        [0; N]
    }

    fn zeroed_enables() -> [u8; N] {
        [0; N]
    }
}

/// What fields' and registers' values share: `bool`, `u8` .. `u128` and
/// `bnum`'s unsigned integers (`U256`, ..). Operators, and placing the value
/// in `u64` words and taking it from them.
pub trait RalValue:
    Copy
    + Eq
    + fmt::Debug
    + BitAnd<Output = Self>
    + BitOr<Output = Self>
    + BitXor<Output = Self>
    + Not<Output = Self>
    + 'static
{
    /// The bits the type holds.
    const BITS: usize;
    /// Words enough for `BITS` bits.
    type Words: WordBuf;

    /// The `width` bits from bit `lsb` of `words`; bits past the words are 0.
    fn from_bits(words: &[u64], lsb: usize, width: usize) -> Self;

    /// Writes the value's low `width` bits at bit `lsb` of `words`, leaving
    /// the other bits; bits past the words are dropped.
    fn insert_bits(self, words: &mut [u64], lsb: usize, width: usize);

    fn zero() -> Self {
        Self::from_bits(&[], 0, Self::BITS)
    }

    /// All ones over the low `width` bits.
    fn ones(width: usize) -> Self {
        let mut words = Self::Words::zeroed();
        words.as_mut().fill(u64::MAX);
        Self::from_bits(words.as_ref(), 0, width.min(<Self as RalValue>::BITS))
    }

    /// The value in words, least significant first.
    fn to_words(self) -> Self::Words {
        let mut words = Self::Words::zeroed();
        self.insert_bits(words.as_mut(), 0, Self::BITS);
        words
    }

    /// The value from words, least significant first; missing words are 0.
    fn from_words(words: &[u64]) -> Self {
        Self::from_bits(words, 0, Self::BITS)
    }
}

/// The `width` bits from bit `lsb` of `words`, into `out` from bit 0
/// (`out` cleared first).
pub(crate) fn get_bits(words: &[u64], lsb: usize, width: usize, out: &mut [u64]) {
    get_bits_with(|i| words.get(i).copied().unwrap_or(0), lsb, width, out)
}

/// `get_bits` over words read by `word` (0 past the words).
pub(crate) fn get_bits_with(
    word: impl Fn(usize) -> u64,
    lsb: usize,
    width: usize,
    out: &mut [u64],
) {
    out.fill(0);
    for (j, slot) in out.iter_mut().enumerate() {
        let done = j * 64;
        if done >= width {
            break;
        }
        let pos = lsb + done;
        let (index, shift) = (pos / 64, pos % 64);
        let mut value = word(index) >> shift;
        if shift != 0 {
            value |= word(index + 1) << (64 - shift);
        }
        let n = (width - done).min(64);
        if n < 64 {
            value &= (1u64 << n) - 1;
        }
        *slot = value;
    }
}

/// Writes the low `width` bits of `src` at bit `lsb` of `words`.
pub(crate) fn set_bits(words: &mut [u64], lsb: usize, width: usize, src: &[u64]) {
    set_bits_with(
        |index, value, mask| {
            if let Some(w) = words.get_mut(index) {
                *w = (*w & !mask) | (value & mask);
            }
        },
        lsb,
        width,
        src,
    )
}

/// `set_bits` through `put(index, value, mask)`, which writes the bits
/// `mask` of word `index` (dropped past the words).
pub(crate) fn set_bits_with(
    mut put: impl FnMut(usize, u64, u64),
    lsb: usize,
    width: usize,
    src: &[u64],
) {
    let mut done = 0;
    while done < width {
        let n = (width - done).min(64);
        let mask = if n == 64 { u64::MAX } else { (1u64 << n) - 1 };
        let value = src.get(done / 64).copied().unwrap_or(0) & mask;
        let pos = lsb + done;
        let (index, shift) = (pos / 64, pos % 64);
        put(index, value << shift, mask << shift);
        if shift != 0 && shift + n > 64 {
            put(index + 1, value >> (64 - shift), mask >> (64 - shift));
        }
        done += n;
    }
}

/// Whether bit `bit` of `words` is set.
pub(crate) fn bit(words: &[u64], bit: usize) -> bool {
    words
        .get(bit / 64)
        .is_some_and(|w| w >> (bit % 64) & 1 == 1)
}

/// Sets bit `bit` of `words`.
pub(crate) fn set_bit(words: &mut [u64], bit: usize) {
    if let Some(w) = words.get_mut(bit / 64) {
        *w |= 1 << (bit % 64);
    }
}

/// `words`, `width` bits of them, in hexadecimal for messages.
pub(crate) fn hex(words: &[u64], width: usize) -> String {
    let n = width.div_ceil(64).max(1);
    let mut s = String::from("0x");
    for (i, w) in words.iter().take(n).enumerate().rev() {
        if i == n - 1 {
            s.push_str(&format!("{w:x}"));
        } else {
            s.push_str(&format!("{w:016x}"));
        }
    }
    s
}

impl RalValue for bool {
    const BITS: usize = 1;
    type Words = [u64; 1];

    fn from_bits(words: &[u64], lsb: usize, width: usize) -> Self {
        width > 0 && bit(words, lsb)
    }

    fn insert_bits(self, words: &mut [u64], lsb: usize, width: usize) {
        if width > 0 {
            set_bits(words, lsb, 1, &[u64::from(self)]);
        }
    }
}

macro_rules! primitive {
    ($($t:ty),*) => {$(
        impl RalValue for $t {
            const BITS: usize = <$t>::BITS as usize;
            type Words = [u64; (<$t>::BITS as usize).div_ceil(64)];

            fn from_bits(words: &[u64], lsb: usize, width: usize) -> Self {
                let mut out = [0u64; 2];
                get_bits(words, lsb, width.min(<Self as RalValue>::BITS), &mut out);
                (u128::from(out[0]) | (u128::from(out[1]) << 64)) as $t
            }

            fn insert_bits(self, words: &mut [u64], lsb: usize, width: usize) {
                let v = self as u128;
                let width = width.min(<Self as RalValue>::BITS);
                set_bits(words, lsb, width, &[v as u64, (v >> 64) as u64]);
            }
        }
    )*};
}

primitive!(u8, u16, u32, u64, u128);

/// `bnum`'s unsigned integers (`U256`, ..): `N` bytes, so `[u64; N]` words
/// are more than enough.
impl<const N: usize, const B: usize, const OM: u8> RalValue for Integer<false, N, B, OM> {
    const BITS: usize = Self::BITS as usize;
    type Words = [u64; N];

    fn from_bits(words: &[u64], lsb: usize, width: usize) -> Self {
        let mut out = [0u64; N];
        get_bits(words, lsb, width.min(<Self as RalValue>::BITS), &mut out);
        let mut bytes = [0u8; N];
        for (i, byte) in bytes.iter_mut().enumerate() {
            *byte = (out[i / 8] >> (i % 8 * 8)) as u8;
        }
        Self::from_bytes(bytes)
    }

    fn insert_bits(self, words: &mut [u64], lsb: usize, width: usize) {
        let mut src = [0u64; N];
        for (i, byte) in self.as_bytes().iter().enumerate() {
            src[i / 8] |= u64::from(*byte) << (i % 8 * 8);
        }
        set_bits(words, lsb, width.min(<Self as RalValue>::BITS), &src);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bnum::types::U256;

    #[test]
    fn bits_across_words() {
        let words = [0xf000_0000_0000_0000u64, 0x0000_0000_0000_0abc];
        assert_eq!(u16::from_bits(&words, 60, 16), 0xabcf);
        let mut w = [0u64; 2];
        0xabcdu16.insert_bits(&mut w, 56, 16);
        assert_eq!(w, [0xcd00_0000_0000_0000, 0xab]);
        // only the width is written
        0xffu8.insert_bits(&mut w, 0, 4);
        assert_eq!(w[0] & 0xff, 0x0f);
    }

    #[test]
    fn ones_and_words() {
        assert_eq!(u8::ones(4), 0x0f);
        assert_eq!(u128::ones(128), u128::MAX);
        assert!(bool::ones(1));
        assert_eq!(u32::from_words(&0x1234u32.to_words()), 0x1234);
        let wide = U256::ones(200);
        let words = wide.to_words();
        assert_eq!(words[3], (1 << 8) - 1);
        assert_eq!(U256::from_words(&words), wide);
    }

    #[test]
    fn hex_of_words() {
        assert_eq!(hex(&[0x12], 8), "0x12");
        assert_eq!(hex(&[0x1, 0x2], 72), "0x20000000000000001");
    }
}
