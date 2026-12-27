//! The hashes of texts by which programs share a key among themselves, `hashtext`: Bob Jenkins'
//! `lookup3` as PostgreSQL has it, and the sums of `crc32` and `crc32c`.

/// How many bytes are mixed at once.
const BLOCK: usize = 12;

/// The hash of `bytes` in 64 bits, of which the lower 32 are `hashtext` where the `seed` is 0.
pub(super) fn text(bytes: &[u8], seed: u64) -> u64 {
    let length = u32::try_from(bytes.len()).unwrap_or(u32::MAX);
    let start = 0x9e37_79b9_u32.wrapping_add(length).wrapping_add(3_923_095);
    let mut state = [start; 3];
    if seed != 0 {
        state = mixed(added(state, [upper(seed), lower(seed), 0]));
    }
    let (blocks, rest) = bytes.as_chunks::<BLOCK>();
    for block in blocks {
        state = mixed(added(state, words(block)));
    }
    let mut last = [0; BLOCK];
    // The lowest byte of the last word is the one of the length.
    let places = (0..8).chain(9..BLOCK);
    for (place, byte) in places.zip(rest) {
        if let Some(last) = last.get_mut(place) {
            *last = *byte;
        }
    }
    let [_, b, c] = ended(added(state, words(&last)));
    u64::from(b) << 32 | u64::from(c)
}

/// The lower half of `whole`.
pub(super) const fn lower(whole: u64) -> u32 {
    let [a, b, c, d, ..] = whole.to_le_bytes();
    u32::from_le_bytes([a, b, c, d])
}

const fn upper(whole: u64) -> u32 {
    lower(whole >> 32)
}

fn words(block: &[u8; BLOCK]) -> [u32; 3] {
    let words = block.as_chunks::<4>().0;
    std::array::from_fn(|place| words.get(place).map_or(0, |word| u32::from_le_bytes(*word)))
}

const fn added([a, b, c]: [u32; 3], more: [u32; 3]) -> [u32; 3] {
    let [with_a, with_b, with_c] = more;
    [
        a.wrapping_add(with_a),
        b.wrapping_add(with_b),
        c.wrapping_add(with_c),
    ]
}

/// The state between two blocks.
fn mixed([mut a, mut b, mut c]: [u32; 3]) -> [u32; 3] {
    for turns in [[4, 6, 8], [16, 19, 4]] {
        a = a.wrapping_sub(c) ^ c.rotate_left(turns[0]);
        c = c.wrapping_add(b);
        b = b.wrapping_sub(a) ^ a.rotate_left(turns[1]);
        a = a.wrapping_add(c);
        c = c.wrapping_sub(b) ^ b.rotate_left(turns[2]);
        b = b.wrapping_add(a);
    }
    [a, b, c]
}

/// The state after the last block.
fn ended([mut a, mut b, mut c]: [u32; 3]) -> [u32; 3] {
    c = (c ^ b).wrapping_sub(b.rotate_left(14));
    a = (a ^ c).wrapping_sub(c.rotate_left(11));
    b = (b ^ a).wrapping_sub(a.rotate_left(25));
    c = (c ^ b).wrapping_sub(b.rotate_left(16));
    a = (a ^ c).wrapping_sub(c.rotate_left(4));
    b = (b ^ a).wrapping_sub(a.rotate_left(14));
    c = (c ^ b).wrapping_sub(b.rotate_left(24));
    [a, b, c]
}

/// A polynomial of a cyclic redundancy check, its lowest bit first.
#[derive(Clone, Copy)]
pub(super) struct Polynomial(u32);

/// That of `crc32`.
pub(super) const ETHERNET: Polynomial = Polynomial(0xedb8_8320);

/// That of `crc32c`.
pub(super) const CASTAGNOLI: Polynomial = Polynomial(0x82f6_3b78);

impl Polynomial {
    /// The sum of `bytes`.
    pub(super) fn sum(self, bytes: &[u8]) -> u32 {
        let sum = bytes.iter().fold(u32::MAX, |sum, byte| {
            (0..8).fold(sum ^ u32::from(*byte), |sum, _| {
                let is_odd = sum & 1 == 1;
                (sum >> 1) ^ if is_odd { self.0 } else { 0 }
            })
        });
        !sum
    }
}

#[cfg(test)]
mod tests {
    //! The answers are those of PostgreSQL 18.

    use super::*;

    #[test]
    fn a_text_is_hashed_as_in_postgresql() {
        for (spelt, hash) in [
            ("a", 1_075_015_857_i32),
            ("", -1_477_818_771),
            ("hello world", 1_021_725_223),
            ("0123456789abcdef", 1_934_520_157),
        ] {
            let found = lower(text(spelt.as_bytes(), 0)).cast_signed();
            assert_eq!(found, hash, "{spelt}");
        }
        for (spelt, seed, hash) in [
            ("a", 0, 3_591_986_179_850_072_241_i64),
            ("hello world, more", 5, 4_865_407_562_093_091_492),
            ("", 0, -6_939_563_903_564_495_251),
        ] {
            let found = text(spelt.as_bytes(), seed).cast_signed();
            assert_eq!(found, hash, "{spelt}");
        }
    }

    #[test]
    fn bytes_have_a_sum() {
        assert_eq!(ETHERNET.sum(b"a"), 3_904_355_907);
        assert_eq!(ETHERNET.sum(b"123456789"), 0xcbf4_3926);
        assert_eq!(CASTAGNOLI.sum(b"123456789"), 0xe306_9283);
        assert_eq!(ETHERNET.sum(b""), 0);
    }
}
