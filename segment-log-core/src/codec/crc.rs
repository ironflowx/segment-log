const POLYNOMIAL: u32 = 0x82f63b78;

// A `static`, not a `const`: an unoptimized build copies a `const` array at every use, which
// here would be the whole 16 KiB table for each lookup.
static TABLES: [[u32; 256]; 16] = {
    let mut tables = [[0; 256]; 16];
    let mut index = 0;
    while index < 256 {
        let mut crc = index as u32;
        let mut bit = 0;
        while bit < 8 {
            crc = (crc >> 1) ^ (POLYNOMIAL & 0u32.wrapping_sub(crc & 1));
            bit += 1;
        }
        tables[0][index] = crc;
        index += 1;
    }
    let mut table = 1;
    while table < 16 {
        let mut index = 0;
        while index < 256 {
            let previous = tables[table - 1][index];
            tables[table][index] = (previous >> 8) ^ tables[0][(previous & 0xff) as usize];
            index += 1;
        }
        table += 1;
    }
    tables
};

const STREAM_BYTES: usize = 1024;
const STREAM_SHIFT: u32 = shift(STREAM_BYTES);

/// The CRC register after `bytes` zero bytes, as a factor: `x^(8 * bytes)` modulo the
/// polynomial, in the reflected bit order of the register.
const fn shift(mut bytes: usize) -> u32 {
    let mut result = 1 << 31;
    let mut square = 1 << 23;
    while bytes > 0 {
        if bytes & 1 == 1 {
            result = multiply(result, square);
        }
        square = multiply(square, square);
        bytes >>= 1;
    }
    result
}

/// Carry-less product of two reflected residues, modulo the polynomial.
const fn multiply(mut a: u32, mut b: u32) -> u32 {
    let mut product = 0;
    let mut bit = 0;
    while bit < 32 {
        product ^= b & 0u32.wrapping_sub(a >> 31);
        a <<= 1;
        b = (b >> 1) ^ (POLYNOMIAL & 0u32.wrapping_sub(b & 1));
        bit += 1;
    }
    product
}

fn step(crc: u32, chunk: &[u8; 16]) -> u32 {
    let (low, high) = chunk.split_at(8);
    let low = u64::from_le_bytes(low.try_into().unwrap()) ^ u64::from(crc);
    let high = u64::from_le_bytes(high.try_into().unwrap());
    let byte = |word: u64, i: u32| ((word >> (8 * i)) & 0xff) as usize;
    let mut crc = 0;
    for i in 0..8 {
        crc ^= TABLES[15 - i as usize][byte(low, i)] ^ TABLES[7 - i as usize][byte(high, i)];
    }
    crc
}

/// The CPU's CRC-32C instruction where it has one (ADR 0075), the tables otherwise.
// The core's only `unsafe`: the lint is allowed here and nowhere else.
#[allow(unsafe_code)]
pub(super) fn update(crc: u32, bytes: &[u8]) -> u32 {
    #[cfg(target_arch = "aarch64")]
    if std::arch::is_aarch64_feature_detected!("crc") {
        // SAFETY: the check above found the one CPU feature that `instruction` is compiled for.
        return unsafe { instruction(crc, bytes) };
    }
    #[cfg(target_arch = "x86_64")]
    if std::arch::is_x86_feature_detected!("sse4.2") {
        // SAFETY: as above.
        return unsafe { instruction(crc, bytes) };
    }
    tables(crc, bytes)
}

#[cfg(target_arch = "aarch64")]
#[target_feature(enable = "crc")]
fn word(crc: u32, word: u64) -> u32 {
    std::arch::aarch64::__crc32cd(crc, word)
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "sse4.2")]
fn word(crc: u32, word: u64) -> u32 {
    std::arch::x86_64::_mm_crc32_u64(u64::from(crc), word) as u32
}

#[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
const WORD_STREAM_BYTES: usize = 4096;
#[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
const WORD_STREAM_SHIFT: u32 = shift(WORD_STREAM_BYTES);

/// Three streams at a time, because the instruction takes three cycles and the CPU starts one
/// each cycle. They are joined as the table streams are.
#[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
#[cfg_attr(target_arch = "aarch64", target_feature(enable = "crc"))]
#[cfg_attr(target_arch = "x86_64", target_feature(enable = "sse4.2"))]
fn instruction(mut crc: u32, bytes: &[u8]) -> u32 {
    let (rounds, rest) = bytes.as_chunks::<{ 3 * WORD_STREAM_BYTES }>();
    for round in rounds {
        let words = round.as_chunks::<8>().0;
        let (a, rest) = words.split_at(WORD_STREAM_BYTES / 8);
        let (b, c) = rest.split_at(WORD_STREAM_BYTES / 8);
        let mut sums = [crc, 0, 0];
        for ((a, b), c) in a.iter().zip(b).zip(c) {
            sums = [
                word(sums[0], u64::from_le_bytes(*a)),
                word(sums[1], u64::from_le_bytes(*b)),
                word(sums[2], u64::from_le_bytes(*c)),
            ];
        }
        crc = sums[1..].iter().fold(sums[0], |crc, &next| {
            multiply(crc, WORD_STREAM_SHIFT) ^ next
        });
    }
    let (words, rest) = rest.as_chunks::<8>();
    for bytes in words {
        crc = word(crc, u64::from_le_bytes(*bytes));
    }
    // The last seven bytes at most: the tables are as fast as the byte instruction here.
    tables(crc, rest)
}

/// Four streams at a time, because each 16-byte step waits on the previous one's table lookups.
/// The streams start from zero and are joined by CRC linearity: the CRC of `a` then `b` is the
/// CRC of `a` shifted past `b`'s length, XOR the CRC of `b` from zero.
fn tables(mut crc: u32, bytes: &[u8]) -> u32 {
    let (rounds, rest) = bytes.as_chunks::<{ 4 * STREAM_BYTES }>();
    for round in rounds {
        let streams = round.as_chunks::<16>().0;
        let (a, rest) = streams.split_at(STREAM_BYTES / 16);
        let (b, rest) = rest.split_at(STREAM_BYTES / 16);
        let (c, d) = rest.split_at(STREAM_BYTES / 16);
        let mut sums = [crc, 0, 0, 0];
        for (((a, b), c), d) in a.iter().zip(b).zip(c).zip(d) {
            sums = [
                step(sums[0], a),
                step(sums[1], b),
                step(sums[2], c),
                step(sums[3], d),
            ];
        }
        crc = sums[1..]
            .iter()
            .fold(sums[0], |crc, &next| multiply(crc, STREAM_SHIFT) ^ next);
    }
    let (chunks, rest) = rest.as_chunks::<16>();
    for chunk in chunks {
        crc = step(crc, chunk);
    }
    for &byte in rest {
        crc = (crc >> 8) ^ TABLES[0][((crc ^ u32::from(byte)) & 0xff) as usize];
    }
    crc
}

pub(crate) fn crc32c(bytes: &[u8]) -> u32 {
    !update(!0, bytes)
}

#[cfg(test)]
mod tests {
    /// Given byte strings whose lengths cross the stream sizes of both paths
    /// When `update`, which uses the CPU's instruction where the host has one, and the tables
    /// each checksum them
    /// Then they agree from any starting register
    /// Cases: CODEC-GROUP
    #[test]
    fn the_instruction_and_the_tables_agree() {
        let bytes: Vec<u8> = (0..40_000u32)
            .map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8)
            .collect();
        let lengths = (0..300).chain([4095, 4096, 4097, 12_287, 12_288, 12_289, 24_576, 40_000]);
        for length in lengths {
            for start in [0, !0, 0x1234_5678] {
                assert_eq!(
                    super::update(start, &bytes[..length]),
                    super::tables(start, &bytes[..length]),
                    "length {length}"
                );
            }
        }
    }
}
