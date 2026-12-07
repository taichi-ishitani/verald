//! One access of the model's through the bus (`RalAccess`), splitting it
//! into the bus's transfers (`beats`), and a transfer a monitor observed
//! (`RalObserved`).

use std::cell::Cell;
use std::fmt;
use std::ops::{BitOr, BitOrAssign};

use std::marker::PhantomData;

use crate::value::{RalValue, WordBuf, get_bits_with, set_bits_with};

/// A read or a write.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Direction {
    Read,
    Write,
}

impl fmt::Display for Direction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Direction::Read => "read",
            Direction::Write => "write",
        })
    }
}

/// An access's response: `Ok`, or an error response. `|` keeps an error, so
/// a VIP gathers its transfers' responses with `status |= ..`.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Status {
    #[default]
    Ok,
    Error,
}

impl BitOr for Status {
    type Output = Status;

    fn bitor(self, rhs: Status) -> Status {
        if self == Status::Error || rhs == Status::Error {
            Status::Error
        } else {
            Status::Ok
        }
    }
}

impl BitOrAssign for Status {
    fn bitor_assign(&mut self, rhs: Status) {
        *self = *self | rhs;
    }
}

/// The model's request to a front door: a whole register. Its data is
/// the model's, borrowed (sized by the register's width, on the stack),
/// so the VIP fills a read in place and nothing is allocated.
#[derive(Debug)]
pub struct RalAccess<'a> {
    /// The register's address.
    pub addr: u64,
    pub direction: Direction,
    /// The register's size.
    pub n_bytes: usize,
    /// Least significant word first: given for a write, filled in for a
    /// read (starting with zeros).
    pub data: &'a mut [u64],
    /// Written by the VIP: the response.
    pub status: Status,
}

impl<'a> RalAccess<'a> {
    pub(crate) fn transfer(&self) -> Transfer<'_> {
        Transfer {
            addr: self.addr,
            direction: self.direction,
            n_bytes: self.n_bytes,
            data: self.data,
            byte_enable: &[],
            status: self.status,
        }
    }

    /// The access split into transfers of `n_bytes` each, from its address
    /// up, for a VIP's front door: each beat's address, its data typed as
    /// the VIP's data `V` (`u32`, `U1024`, ..), its byte enables typed as
    /// the VIP's `E` (`u8`, `u128`, ..), and `set_data` for a read.
    /// `n_bytes` is the bus's width, which may be narrower than `V` (an AXI
    /// VIP keeps `U1024` whatever its configured width); wider than `V`, or
    /// more bytes than `E` has bits, is a fault of the VIP's (a panic).
    pub fn beats<V: RalValue, E: RalValue>(&mut self, n_bytes: usize) -> Beats<'_, V, E> {
        assert!(
            n_bytes > 0 && n_bytes * 8 <= V::BITS && n_bytes <= E::BITS,
            "a beat of {n_bytes} bytes, its data in {} bits and its byte enables in {} bits",
            V::BITS,
            E::BITS
        );
        Beats {
            addr: self.addr,
            direction: self.direction,
            n_bytes,
            total: self.n_bytes,
            count: self.n_bytes.div_ceil(n_bytes),
            next: 0,
            words: Cell::from_mut(&mut *self.data).as_slice_of_cells(),
            _types: PhantomData,
        }
    }
}

/// The beats of an access (`RalAccess::beats`).
pub struct Beats<'a, V, E> {
    addr: u64,
    direction: Direction,
    n_bytes: usize,
    /// The access's bytes.
    total: usize,
    count: usize,
    next: usize,
    words: &'a [Cell<u64>],
    _types: PhantomData<(V, E)>,
}

impl<'a, V: RalValue, E: RalValue> Iterator for Beats<'a, V, E> {
    type Item = Beat<'a, V, E>;

    fn next(&mut self) -> Option<Beat<'a, V, E>> {
        if self.next >= self.count {
            return None;
        }
        let i = self.next;
        self.next += 1;
        Some(Beat {
            addr: self.addr + (i * self.n_bytes) as u64,
            direction: self.direction,
            words: self.words,
            lsb: i * self.n_bytes * 8,
            width: self.n_bytes * 8,
            enabled: (self.total - i * self.n_bytes).min(self.n_bytes),
            _types: PhantomData,
        })
    }
}

/// One transfer of an access: its address, its data, its byte enables, and
/// `set_data` for a read's. Beats share the access's words, each its own
/// bits.
pub struct Beat<'a, V, E> {
    addr: u64,
    direction: Direction,
    words: &'a [Cell<u64>],
    lsb: usize,
    width: usize,
    /// The beat's bytes in the access, from the first.
    enabled: usize,
    _types: PhantomData<(V, E)>,
}

impl<V: RalValue, E: RalValue> Beat<'_, V, E> {
    pub fn addr(&self) -> u64 {
        self.addr
    }

    pub fn direction(&self) -> Direction {
        self.direction
    }

    /// The beat's byte enables, a bit per byte: set for the bytes in the
    /// register (all but in a last beat the register does not fill).
    pub fn byte_enable(&self) -> E {
        E::ones(self.enabled)
    }

    /// The beat's data (a write's); bits past the register are 0.
    pub fn data(&self) -> V {
        let mut words = V::Words::zeroed();
        get_bits_with(
            |i| self.words.get(i).map_or(0, Cell::get),
            self.lsb,
            self.width,
            words.as_mut(),
        );
        V::from_words(words.as_ref())
    }

    /// Sets the beat's data (a read's); bits past the beat or the register
    /// are dropped.
    pub fn set_data(&mut self, data: V) {
        let words = data.to_words();
        set_bits_with(
            |index, value, mask| {
                if let Some(word) = self.words.get(index) {
                    word.set((word.get() & !mask) | (value & mask));
                }
            },
            self.lsb,
            self.width,
            words.as_ref(),
        );
    }
}

/// A transfer a monitor observed, for prediction (a subscriber's
/// `convert`, or `predict`): owning its data, since its size is the
/// item's, not the model's.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RalObserved {
    /// The transfer's address.
    pub addr: u64,
    pub direction: Direction,
    /// The transfer's size: the bytes from `addr` it covers.
    pub n_bytes: usize,
    /// Least significant word first.
    pub data: Vec<u64>,
    /// Bit `b` of element `i` enables byte `b` of `data[i]`: empty, every
    /// byte enabled; else as long as `data` (a fault of the VIP's
    /// otherwise: a panic).
    pub byte_enable: Vec<u8>,
    /// What the monitor saw: the response.
    pub status: Status,
}

impl RalObserved {
    /// A transfer of the VIP's data `V` (`u16`, `U1024`, ..), every byte
    /// enabled.
    pub fn new<V: RalValue>(
        addr: u64,
        data: &V,
        n_bytes: usize,
        direction: Direction,
        status: Status,
    ) -> Self {
        RalObserved {
            addr,
            direction,
            n_bytes,
            data: data.to_words().as_ref().to_vec(),
            byte_enable: Vec::new(),
            status,
        }
    }

    /// With the VIP's byte enables (its strobes), a byte per word of
    /// `data`.
    pub fn with_byte_enable(mut self, byte_enable: Vec<u8>) -> Self {
        self.byte_enable = byte_enable;
        self
    }

    pub(crate) fn transfer(&self) -> Transfer<'_> {
        assert!(
            self.byte_enable.is_empty() || self.byte_enable.len() == self.data.len(),
            "the byte enables are as long as the data, a byte per word, or empty"
        );
        Transfer {
            addr: self.addr,
            direction: self.direction,
            n_bytes: self.n_bytes,
            data: &self.data,
            byte_enable: &self.byte_enable,
            status: self.status,
        }
    }
}

/// What prediction reads of an access, borrowed: a front door's
/// (`Prediction::Auto`) or an observed one.
pub(crate) struct Transfer<'a> {
    pub addr: u64,
    pub direction: Direction,
    pub n_bytes: usize,
    pub data: &'a [u64],
    /// Empty: every byte enabled.
    pub byte_enable: &'a [u8],
    pub status: Status,
}

/// The value of `V` from words, least significant first: a `bnum` integer
/// from a beat's data.
pub fn from_words<V: RalValue>(words: &[u64]) -> V {
    V::from_words(words)
}

/// `value` in words, least significant first: a `bnum` integer for an
/// observed access.
pub fn to_words<V: RalValue>(value: &V) -> V::Words {
    value.to_words()
}

#[cfg(test)]
mod tests {
    use super::*;
    use bnum::types::U256;

    fn access(data: &mut [u64], n_bytes: usize) -> RalAccess<'_> {
        RalAccess {
            addr: 0x100,
            direction: Direction::Write,
            n_bytes,
            data,
            status: Status::Ok,
        }
    }

    #[test]
    fn beats_split_a_register() {
        let mut data = [0x1122_3344_5566_7788u64, 0x99aa];
        let mut a = access(&mut data, 10);
        let beats: Vec<(u64, u32, u8)> = a
            .beats::<u32, u8>(4)
            .map(|b| (b.addr(), b.data(), b.byte_enable()))
            .collect();
        assert_eq!(
            beats,
            [
                (0x100, 0x5566_7788, 0b1111),
                (0x104, 0x1122_3344, 0b1111),
                (0x108, 0x99aa, 0b0011)
            ]
        );
        // a 3-byte bus, crossing words
        let mut a = access(&mut data, 10);
        let beats: Vec<u32> = a.beats::<u32, u8>(3).map(|b| b.data()).collect();
        assert_eq!(beats, [0x66_7788, 0x33_4455, 0xaa_1122, 0x99]);
    }

    #[test]
    fn set_data_puts_beats_back() {
        let mut data = [0u64; 2];
        let mut a = access(&mut data, 12);
        for (i, mut beat) in a.beats::<u32, u8>(4).enumerate() {
            beat.set_data(0xa0 + i as u32);
        }
        assert_eq!(data, [0xa1_0000_00a0, 0xa2]);
        let mut data = [0u64; 2];
        let mut a = access(&mut data, 16);
        for (i, mut beat) in a.beats::<u64, u8>(8).enumerate() {
            beat.set_data(i as u64 + 1);
        }
        assert_eq!(data, [1, 2]);
    }

    #[test]
    fn a_wide_beat_takes_the_whole_register() {
        let mut data = [0x1234u64];
        let mut a = access(&mut data, 2);
        let mut beats = a.beats::<U256, u16>(16);
        let mut beat = beats.next().unwrap();
        assert_eq!(beat.data(), U256::from_words(&[0x1234]));
        assert_eq!(beat.byte_enable(), 0b11);
        beat.set_data(U256::ones(256));
        assert!(beats.next().is_none());
        assert_eq!(data, [u64::MAX]);
    }

    #[test]
    fn status_keeps_an_error() {
        let mut s = Status::Ok;
        s |= Status::Error;
        s |= Status::Ok;
        assert_eq!(s, Status::Error);
    }
}
