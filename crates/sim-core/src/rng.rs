use std::hash::Hasher;

use siphasher::sip128::{Hash128, Hasher128, SipHasher24};

pub const RNG_ALGORITHM_ID: u16 = 1;
const STUB_FIXTURE: u16 = 0x0808;
const SCORE: u16 = 1;

#[derive(Clone, Debug)]
pub(crate) struct WorldRng(Hash128);

impl WorldRng {
    pub(crate) fn new(seed: u64) -> Self {
        let mut hasher = SipHasher24::new_with_keys(seed, 0);
        hasher.write(b"touchline.rng.v1");
        Self(hasher.finish128())
    }

    /// The world's key, to tell one world's memoised draws from another's.
    pub(crate) fn id(&self) -> (u64, u64) {
        (self.0.h1, self.0.h2)
    }

    pub(crate) fn stub_score(&self, fixture: u64, side: u32) -> u8 {
        let roll = self.draw(STUB_FIXTURE, fixture, 0, SCORE, side) >> 56;
        match roll {
            0..64 => 0,
            64..154 => 1,
            154..217 => 2,
            217..243 => 3,
            _ => 4,
        }
    }

    pub(crate) fn draw(
        &self,
        subsystem: u16,
        entity: u64,
        event: u64,
        kind: u16,
        ordinal: u32,
    ) -> u64 {
        self.stream(subsystem, entity, event, kind).draw(ordinal)
    }

    /// The stream for one (subsystem, entity, event, kind) key (spec 08 §5.1, stage 1).
    /// Hot loops derive it once and then draw by ordinal.
    ///
    /// SipHash-2-4-128 of the 20 key bytes, unrolled over their three words: the same
    /// digest as `SipHasher24` (checked by a test) without its byte buffering.
    #[inline]
    pub(crate) fn stream(&self, subsystem: u16, entity: u64, event: u64, kind: u16) -> Stream {
        let (k0, k1) = (self.0.h1, self.0.h2);
        let mut v = [
            k0 ^ 0x736f_6d65_7073_6575,
            k1 ^ 0x646f_7261_6e64_6f6d ^ 0xee,
            k0 ^ 0x6c79_6765_6e65_7261,
            k1 ^ 0x7465_6462_7974_6573,
        ];
        let words = [
            u64::from(subsystem) | u64::from(kind) << 16 | entity << 32,
            entity >> 32 | event << 32,
            event >> 32 | 20 << 56,
        ];
        for word in words {
            v[3] ^= word;
            sip_round(&mut v);
            sip_round(&mut v);
            v[0] ^= word;
        }
        v[2] ^= 0xee;
        for _ in 0..4 {
            sip_round(&mut v);
        }
        let h1 = v[0] ^ v[1] ^ v[2] ^ v[3];
        v[1] ^= 0xdd;
        for _ in 0..4 {
            sip_round(&mut v);
        }
        let h2 = v[0] ^ v[1] ^ v[2] ^ v[3];
        Stream(Hash128 { h1, h2 })
    }
}

#[inline(always)]
fn sip_round(v: &mut [u64; 4]) {
    v[0] = v[0].wrapping_add(v[1]);
    v[2] = v[2].wrapping_add(v[3]);
    v[1] = v[1].rotate_left(13) ^ v[0];
    v[3] = v[3].rotate_left(16) ^ v[2];
    v[0] = v[0].rotate_left(32);
    v[2] = v[2].wrapping_add(v[1]);
    v[0] = v[0].wrapping_add(v[3]);
    v[1] = v[1].rotate_left(17) ^ v[2];
    v[3] = v[3].rotate_left(21) ^ v[0];
    v[2] = v[2].rotate_left(32);
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Stream(Hash128);

impl Stream {
    /// Stage 2: Philox4x32-10 on the ordinal.
    #[inline]
    pub(crate) fn draw(self, ordinal: u32) -> u64 {
        self.pair(ordinal / 2)[(ordinal % 2) as usize]
    }

    /// Ordinals `2 * block` and `2 * block + 1`, which share one Philox block.
    #[inline(always)]
    fn pair(self, block: u32) -> [u64; 2] {
        let stream = self.0;
        let counter = [block, stream.h2 as u32, (stream.h2 >> 32) as u32, 0];
        let key = [stream.h1 as u32, (stream.h1 >> 32) as u32];
        let words = philox(counter, key);
        [0, 2].map(|lane| u64::from(words[lane]) | (u64::from(words[lane + 1]) << 32))
    }

    /// `unit(n)` for every `n` below `out.len()`, two to a Philox block.
    #[inline]
    pub(crate) fn units(self, out: &mut [f64]) {
        for (block, pair) in out.chunks_mut(2).enumerate() {
            let draws = self.pair(block as u32);
            for (value, draw) in pair.iter_mut().zip(draws) {
                *value = (draw >> 11) as f64 / (1_u64 << 53) as f64;
            }
        }
    }

    /// Uniform in [0, 1) from the top 53 bits.
    pub(crate) fn unit(self, ordinal: u32) -> f64 {
        (self.draw(ordinal) >> 11) as f64 / (1_u64 << 53) as f64
    }

    /// Uniform in 0..n (n > 0). Multiply-shift; the bias is below 2^-32 for the small n
    /// used here, so no rejection step is needed and each call uses one ordinal.
    pub(crate) fn below(self, ordinal: u32, n: usize) -> usize {
        ((u128::from(self.draw(ordinal)) * n as u128) >> 64) as usize
    }
}

#[inline(always)]
fn philox(mut words: [u32; 4], mut key: [u32; 2]) -> [u32; 4] {
    for _ in 0..10 {
        let left = u64::from(words[0]) * 0xd251_1f53;
        let right = u64::from(words[2]) * 0xcd9e_8d57;
        words = [
            (right >> 32) as u32 ^ words[1] ^ key[0],
            right as u32,
            (left >> 32) as u32 ^ words[3] ^ key[1],
            left as u32,
        ];
        key[0] = key[0].wrapping_add(0x9e37_79b9);
        key[1] = key[1].wrapping_add(0xbb67_ae85);
    }
    words
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn philox_matches_random123_vector() {
        // https://github.com/DEShawResearch/random123/blob/main/tests/kat_vectors
        assert_eq!(
            philox([0; 4], [0; 2]),
            [0x6627_e8d5, 0xe169_c58d, 0xbc57_ac4c, 0x9b00_dbd8],
        );
    }

    #[test]
    fn streams_match_siphash_and_units_match_single_draws() {
        let rng = WorldRng::new(11);
        for i in 0..2_000_u64 {
            let wide = i.wrapping_mul(0x9e37_79b9_7f4a_7c15);
            let (subsystem, entity, event, kind) = (wide as u16, wide.rotate_left(7), i, (wide >> 40) as u16);
            let mut hash = SipHasher24::new_with_keys(rng.0.h1, rng.0.h2);
            hash.write(&subsystem.to_le_bytes());
            hash.write(&kind.to_le_bytes());
            hash.write(&entity.to_le_bytes());
            hash.write(&event.to_le_bytes());
            let stream = rng.stream(subsystem, entity, event, kind);
            assert_eq!(stream.0, hash.finish128());
            let mut units = [0.0; 13];
            stream.units(&mut units);
            for (n, unit) in units.iter().enumerate() {
                assert_eq!(unit.to_bits(), stream.unit(n as u32).to_bits());
            }
        }
    }

    #[test]
    fn draws_are_pure_functions_of_their_key() {
        let rng = WorldRng::new(7);
        assert_eq!(rng.draw(0x0201, 9, 1, 2, 3), WorldRng::new(7).draw(0x0201, 9, 1, 2, 3));
        let base = rng.draw(0x0201, 9, 1, 2, 3);
        for other in [
            rng.draw(0x0202, 9, 1, 2, 3),
            rng.draw(0x0201, 10, 1, 2, 3),
            rng.draw(0x0201, 9, 2, 2, 3),
            rng.draw(0x0201, 9, 1, 3, 3),
            rng.draw(0x0201, 9, 1, 2, 4),
            WorldRng::new(8).draw(0x0201, 9, 1, 2, 3),
        ] {
            assert_ne!(base, other);
        }
    }

    #[test]
    fn draws_are_uniform_enough_for_simulation() {
        let rng = WorldRng::new(1);
        let n = 100_000_u32;
        let mut buckets = [0_u32; 16];
        let mut sum = 0.0;
        for ordinal in 0..n {
            let value = rng.draw(0x0806, 1, 0, 1, ordinal);
            buckets[(value >> 60) as usize] += 1;
            sum += (value >> 11) as f64 / (1_u64 << 53) as f64;
        }
        assert!((sum / f64::from(n) - 0.5).abs() < 0.005);
        let expected = f64::from(n) / 16.0;
        let chi_square: f64 = buckets
            .iter()
            .map(|&count| (f64::from(count) - expected).powi(2) / expected)
            .sum();
        // 15 degrees of freedom: 99.9th percentile is 37.7.
        assert!(chi_square < 37.7, "chi-square {chi_square}");
    }
}

