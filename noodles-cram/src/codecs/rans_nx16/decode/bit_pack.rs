mod context;

use std::io;

use self::context::Context;
pub use self::context::read_context;

pub fn decode(src: &[u8], ctx: &Context<'_>) -> io::Result<Vec<u8>> {
    let mapping_table = ctx.mapping_table;

    let mut dst = vec![0; ctx.uncompressed_size];

    match ctx.symbol_count.get() {
        1 => dst.fill(mapping_table[0]),
        2 => unpack::<8>(src, mapping_table, &mut dst)?,
        3..=4 => unpack::<4>(src, mapping_table, &mut dst)?,
        5..=16 => unpack::<2>(src, mapping_table, &mut dst)?,
        n => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("expected bit pack symbol count to be <= 16, got {n}"),
            ));
        }
    }

    Ok(dst)
}

/// Unpacks `N` symbols from the low bits of each byte.
///
/// A byte's symbols are looked up together, in a table of what each of the 256 bytes unpacks to,
/// as in pasta (https://github.com/DylanCosto/pasta).
fn unpack<const N: usize>(src: &[u8], mapping_table: &[u8], dst: &mut [u8]) -> io::Result<()> {
    const BITS: usize = u8::BITS as usize;

    let shift = BITS / N;
    let mask = (1 << shift) - 1;

    validate_codes::<N>(src, mapping_table, dst.len())?;

    // Codes past the symbols are rejected above where they are read; other table entries are 0.
    let symbol = |code: usize| mapping_table.get(code).copied().unwrap_or(0);

    let table: [[u8; N]; 256] =
        std::array::from_fn(|b| std::array::from_fn(|i| symbol((b >> (shift * i)) & mask)));

    let (chunks, last_chunk) = dst.as_chunks_mut::<N>();

    for (chunk, &b) in chunks.iter_mut().zip(src) {
        *chunk = table[usize::from(b)];
    }

    if let Some(&b) = src.get(chunks.len()) {
        last_chunk.copy_from_slice(&table[usize::from(b)][..last_chunk.len()]);
    }

    Ok(())
}

/// Checks that every code read to unpack `len` symbols has an entry in the mapping table.
///
/// The unused bits of a last, partial byte and bytes past `len` symbols are not read.
fn validate_codes<const N: usize>(src: &[u8], mapping_table: &[u8], len: usize) -> io::Result<()> {
    let shift = u8::BITS as usize / N;
    let mask = (1 << shift) - 1;

    if mapping_table.len() > mask {
        return Ok(());
    }

    let max_code = |b: u8, n: usize| {
        (0..n)
            .map(|i| usize::from(b >> (i * shift)) & mask)
            .max()
            .unwrap_or(0)
    };

    let chunk_count = len / N;
    let chunks = &src[..chunk_count.min(src.len())];
    let mut max = chunks.iter().fold(0, |m, &b| m.max(max_code(b, N)));

    if let Some(&b) = src.get(chunk_count) {
        max = max.max(max_code(b, len % N));
    }

    if max < mapping_table.len() {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "invalid bit pack code: expected < {}, got {max}",
                mapping_table.len()
            ),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_unpack() -> io::Result<()> {
        let mut dst = [0; 4];
        unpack::<8>(&[0b00001100], b"nd", &mut dst)?;
        assert_eq!(&dst, b"nndd");

        let mut dst = [0; 4];
        unpack::<4>(&[0b11100100], b"ndls", &mut dst)?;
        assert_eq!(&dst, b"ndls");

        let mut dst = [0; 2];
        unpack::<2>(&[0b00100000], b"nodles", &mut dst)?;
        assert_eq!(&dst, b"nd");

        // A last, partial byte.
        let mut dst = [0; 11];
        unpack::<8>(&[0b10001100, 0b101], b"nd", &mut dst)?;
        assert_eq!(&dst, b"nnddnnnddnd");

        // Too few bytes leave the rest of the output 0.
        let mut dst = [0; 6];
        unpack::<4>(&[0b11100100], b"ndls", &mut dst)?;
        assert_eq!(&dst, b"ndls\0\0");

        Ok(())
    }

    fn context(symbol_count: usize, mapping_table: &[u8], uncompressed_size: usize) -> Context<'_> {
        Context {
            symbol_count: std::num::NonZero::new(symbol_count).unwrap(),
            mapping_table,
            uncompressed_size,
        }
    }

    #[test]
    fn test_decode() -> io::Result<()> {
        // 1 symbol, which reads no bits.
        assert_eq!(decode(&[], &context(1, b"n", 3))?, b"nnn");
        // 2 symbols, 8 to a byte.
        assert_eq!(decode(&[0b00001100], &context(2, b"nd", 4))?, b"nndd");
        // 3 symbols, 4 to a byte.
        assert_eq!(decode(&[0b100100], &context(3, b"ndl", 3))?, b"ndl");
        // 16 symbols, 2 to a byte.
        let mapping_table = b"0123456789abcdef";
        assert_eq!(
            decode(&[0xf0, 0x5a], &context(16, mapping_table, 4))?,
            b"0fa5"
        );

        Ok(())
    }

    #[test]
    fn test_decode_with_a_code_past_the_mapping_table() -> io::Result<()> {
        for (src, ctx) in [
            (&[0b11100100][..], context(3, b"ndl", 4)),
            (&[0x00, 0x60], context(6, b"nodles", 4)),
            (&[0xf0], context(5, b"nodle", 2)),
        ] {
            assert!(matches!(
                decode(src, &ctx),
                Err(e) if e.kind() == io::ErrorKind::InvalidData
            ));
        }

        // A code past the mapping table in the unused bits of a last, partial byte is not read.
        assert_eq!(decode(&[0b11100100], &context(3, b"ndl", 3))?, b"ndl");
        assert_eq!(decode(&[0x60], &context(6, b"nodles", 1))?, b"n");

        Ok(())
    }
}
