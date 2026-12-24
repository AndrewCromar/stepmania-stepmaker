//! The same random numbers as NumPy's `default_rng`, so a song gets the same
//! arrows on every computer and matches charts made by version 1.

const MULT: u128 = 0x2360_ED05_1FC6_5DA4_4385_DF64_9FCC_F645;

pub struct Rng {
    state: u128,
    inc: u128,
    spare: Option<u32>,
}

impl Rng {
    /// Equivalent to `np.random.default_rng([a, b])`.
    pub fn new(a: u32, b: u32) -> Self {
        let word = seed_words([a, b]);
        let pair = |i: usize| (word[i] as u128) << 64 | word[i + 1] as u128;
        let inc = pair(2) << 1 | 1;
        let state = inc.wrapping_add(pair(0)).wrapping_mul(MULT).wrapping_add(inc);
        Rng { state, inc, spare: None }
    }

    fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_mul(MULT).wrapping_add(self.inc);
        let folded = (self.state >> 64) as u64 ^ self.state as u64;
        folded.rotate_right((self.state >> 122) as u32)
    }

    fn next_u32(&mut self) -> u32 {
        if let Some(high) = self.spare.take() {
            return high;
        }
        let v = self.next_u64();
        self.spare = Some((v >> 32) as u32);
        v as u32
    }

    /// Uniform in `0..n`, like `rng.integers(n)`.
    pub fn below(&mut self, n: u32) -> usize {
        let mut m = self.next_u32() as u64 * n as u64;
        if (m as u32) < n {
            let threshold = n.wrapping_neg() % n;
            while (m as u32) < threshold {
                m = self.next_u32() as u64 * n as u64;
            }
        }
        (m >> 32) as usize
    }

    /// Pick an index with the given weights, like `rng.choice(len, p=...)`.
    pub fn weighted(&mut self, weights: &[f64]) -> usize {
        let total: f64 = weights.iter().sum();
        let mut sums = Vec::with_capacity(weights.len());
        let mut acc = 0.0;
        for w in weights {
            acc += w / total;
            sums.push(acc);
        }
        let draw = (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64;
        sums.iter().position(|s| draw < s / acc).unwrap_or(weights.len() - 1)
    }
}

/// NumPy's `SeedSequence`, for two 32-bit words of entropy.
fn seed_words(entropy: [u32; 2]) -> [u64; 4] {
    let mut k: u32 = 0x43b0_d7e5;
    let mut hash = |mut v: u32| {
        v ^= k;
        k = k.wrapping_mul(0x931e_8875);
        v = v.wrapping_mul(k);
        v ^ v >> 16
    };
    let mut pool = [hash(entropy[0]), hash(entropy[1]), hash(0), hash(0)];
    for src in 0..4 {
        for dst in 0..4 {
            if src != dst {
                let y = hash(pool[src]);
                let r = 0xca01_f9dd_u32.wrapping_mul(pool[dst]).wrapping_sub(0x4973_f715_u32.wrapping_mul(y));
                pool[dst] = r ^ r >> 16;
            }
        }
    }
    let mut k: u32 = 0x8b51_f9dd;
    let mut out = [0u64; 4];
    for i in 0..8 {
        let mut v = pool[i % 4] ^ k;
        k = k.wrapping_mul(0x58f3_8ded);
        v = v.wrapping_mul(k);
        v ^= v >> 16;
        out[i / 2] |= (v as u64) << (32 * (i % 2));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_numpy() {
        // rng = np.random.default_rng([123456789, 3])
        let mut rng = Rng::new(123_456_789, 3);
        let ints: Vec<usize> = (0..6).map(|_| rng.below(4)).collect();
        let picks: Vec<usize> = (0..8).map(|_| rng.weighted(&[1.0, 0.5, 2.5])).collect();
        assert_eq!(ints, NUMPY_INTS);
        assert_eq!(picks, NUMPY_PICKS);
    }

    const NUMPY_INTS: [usize; 6] = [0, 3, 1, 1, 2, 1];
    const NUMPY_PICKS: [usize; 8] = [1, 0, 1, 2, 2, 2, 1, 2];
}
