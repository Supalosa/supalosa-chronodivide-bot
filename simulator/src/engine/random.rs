const STATE_SIZE: usize = 624;
const PERIOD_OFFSET: usize = 397;

pub(super) struct MersenneTwister {
    words: [u32; STATE_SIZE],
    next: usize,
}

impl MersenneTwister {
    pub(super) fn new(seed: u32) -> Self {
        let mut words = [0u32; STATE_SIZE];
        words[0] = seed;
        for index in 1..STATE_SIZE {
            let previous = words[index - 1];
            words[index] = 1_812_433_253u32
                .wrapping_mul(previous ^ (previous >> 30))
                .wrapping_add(index as u32);
        }
        Self {
            words,
            next: STATE_SIZE,
        }
    }

    pub(super) fn random(&mut self) -> f64 {
        if self.next == STATE_SIZE {
            for index in 0..STATE_SIZE {
                let combined = (self.words[index] & 0x8000_0000)
                    | (self.words[(index + 1) % STATE_SIZE] & 0x7fff_ffff);
                self.words[index] = self.words[(index + PERIOD_OFFSET) % STATE_SIZE]
                    ^ (combined >> 1)
                    ^ (combined & 1).wrapping_mul(0x9908_b0df);
            }
            self.next = 0;
        }
        let mut value = self.words[self.next];
        self.next += 1;
        value ^= value >> 11;
        value ^= (value << 7) & 0x9d2c_5680;
        value ^= (value << 15) & 0xefc6_0000;
        value ^= value >> 18;
        f64::from(value) / 4_294_967_296.0
    }
}

#[cfg(test)]
mod tests {
    use super::MersenneTwister;

    #[test]
    fn matches_reference_rng_draws() {
        let mut rng = MersenneTwister::new(3_940_000_000);
        assert_eq!(rng.random(), 0.43330775084905326);
        assert_eq!(rng.random(), 0.5721794643905014);
        assert_eq!(rng.random(), 0.5097152020316571);
    }
}
