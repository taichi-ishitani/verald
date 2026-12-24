//! The random number generator of objects and of the per-thread seed
//! source: SplitMix64, the algorithm also behind the sequencer's arbitration.

use num_bigint::{BigInt, BigUint, Sign};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SplitMix64 {
    state: u64,
}

impl SplitMix64 {
    pub fn new(seed: u64) -> SplitMix64 {
        SplitMix64 { state: seed }
    }

    pub fn state(&self) -> u64 {
        self.state
    }

    pub fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    /// A value in `0..n`; `n` must be positive.
    pub fn below(&mut self, n: u64) -> u64 {
        // Rejection sampling avoids the modulo bias.
        let zone = u64::MAX - u64::MAX % n;
        loop {
            let v = self.next_u64();
            if v < zone {
                return v % n;
            }
        }
    }

    /// A value in `0..n` for a positive `n` of any size: words drawn
    /// least significant first, the top one masked to `n`'s bits, until
    /// the value is below `n`. Values of one word need no `BigUint` but
    /// the result; wider ones are compared by their words.
    pub fn below_big(&mut self, n: &BigInt) -> BigInt {
        assert!(n.sign() == Sign::Plus, "positive bound");
        let bits = n.bits();
        let extra = bits.div_ceil(64) * 64 - bits;
        let top_mask = u64::MAX >> extra;
        if bits <= 64 {
            let n = n.iter_u64_digits().next().unwrap_or(0);
            loop {
                let v = self.next_u64() & top_mask;
                if v < n {
                    return BigInt::from(v);
                }
            }
        }
        let n: Vec<u64> = n.iter_u64_digits().collect();
        let mut digits = vec![0u64; n.len()];
        loop {
            for d in digits.iter_mut() {
                *d = self.next_u64();
            }
            *digits.last_mut().expect("two words or more") &= top_mask;
            // Below `n`: the first word that differs, from the top, is less.
            let below = digits
                .iter()
                .rev()
                .zip(n.iter().rev())
                .find(|(d, n)| d != n)
                .is_some_and(|(d, n)| d < n);
            if below {
                let words: Vec<u32> = digits
                    .iter()
                    .flat_map(|d| [*d as u32, (*d >> 32) as u32])
                    .collect();
                return BigInt::from(BigUint::new(words));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `below_big` as it was, with a `BigUint` made for each try: the
    /// values drawn must not change.
    fn below_big_reference(rng: &mut SplitMix64, n: &BigInt) -> BigInt {
        let n = n.to_biguint().expect("positive bound");
        let bits = n.bits();
        let words = bits.div_ceil(64) as usize;
        loop {
            let mut digits: Vec<u64> = (0..words).map(|_| rng.next_u64()).collect();
            let extra = (words as u64) * 64 - bits;
            if let Some(top) = digits.last_mut()
                && extra > 0
            {
                *top &= u64::MAX >> extra;
            }
            let v = BigUint::from_slice(
                &digits
                    .iter()
                    .flat_map(|d| [*d as u32, (*d >> 32) as u32])
                    .collect::<Vec<u32>>(),
            );
            if v < n {
                return BigInt::from(v);
            }
        }
    }

    #[test]
    fn below_big_draws_as_it_did() {
        let mut bounds = SplitMix64::new(1);
        for width in 1..=300u32 {
            let one = BigInt::from(1u8);
            let pow = &one << width;
            let random = BigInt::from(bounds.next_u64()) << width.saturating_sub(64);
            let random = random % &pow + &one;
            for n in [one.clone(), pow.clone(), &pow - &one, &pow + &one, random] {
                let (mut a, mut b) = (SplitMix64::new(width as u64), SplitMix64::new(width as u64));
                for _ in 0..20 {
                    assert_eq!(a.below_big(&n), below_big_reference(&mut b, &n), "n = {n}");
                }
                assert_eq!(a, b, "the same words drawn, n = {n}");
            }
        }
    }
}
