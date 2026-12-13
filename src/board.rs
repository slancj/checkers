use std::fmt;

/// Bits 0..=34 excluding ghost bits {8, 17, 26}
pub const VALID_MASK: u64 = 0x0007_FBFD_FEFF;
/// Black starts on PDN squares 1..=12
pub const BLACK_START: u64 = 0x0000_0000_1EFF;
/// White starts on PDN squares 21..=32
pub const WHITE_START: u64 = 0x0007_FBC0_0000;
/// Promotion ranks
pub const PROMO_BLACK: u64 = 0x0007_8000_0000; // PDN 29..=32
pub const PROMO_WHITE: u64 = 0x0000_0000_000F; // PDN 1..=4
/// Exact row-parity systems for Opposition ("The Move")
pub const SYS_EVEN_ROWS: u64 = 0x0000_783C_1E0F; // Ranks 8, 6, 4, 2 (16 squares)
pub const SYS_ODD_ROWS: u64 = 0x0007_83C1_E0F0;  // Ranks 7, 5, 3, 1 (16 squares)

/// 1-cycle L1 LUT mapping internal 35-bit index (0..=34) -> dense 32-square index (0..=31)
#[rustfmt::skip]
pub const SQ35_TO_SQ32: [u8; 36] = [
     0,  1,  2,  3,  4,  5,  6,  7, 0, // bits 0..=7, ghost 8
     8,  9, 10, 11, 12, 13, 14, 15, 0, // bits 9..=16, ghost 17
    16, 17, 18, 19, 20, 21, 22, 23, 0, // bits 18..=25, ghost 26
    24, 25, 26, 27, 28, 29, 30, 31, 0, // bits 27..=34, pad 35
];

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Color {
    Black = 0,
    White = 1,
}

impl Color {
    #[inline]
    pub fn opp(self) -> Self {
        match self {
            Color::Black => Color::White,
            Color::White => Color::Black,
        }
    }
}

/// Convert PDN square (1..=32) -> internal bit index (0..=34)
#[inline]
pub fn pdn_to_bit(pdn: u8) -> u8 {
    debug_assert!((1..=32).contains(&pdn));
    let idx = pdn - 1;
    idx + (idx >> 3)
}

/// Convert dense 32-square index (0..=31) -> internal bit index (0..=34)
#[inline]
pub fn sq32_to_bit(sq32: u8) -> u8 {
    debug_assert!(sq32 < 32);
    sq32 + (sq32 >> 3)
}

/// Convert internal bit index (0..=34) -> dense 32-square index (0..=31)
#[inline]
pub fn bit_to_sq32(bit: u8) -> usize {
    debug_assert!(bit <= 34 && (VALID_MASK & (1u64 << bit)) != 0);
    SQ35_TO_SQ32[bit as usize] as usize
}

/// Convert internal bit index (0..=34) -> PDN square (1..=32)
#[inline]
pub fn bit_to_pdn(bit: u8) -> u8 {
    bit_to_sq32(bit) as u8 + 1
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Board {
    pub black: u64,
    pub white: u64,
    pub kings: u64,
    pub stm: Color,
    pub halfmove_clock: u8,
}

impl Board {
    pub fn new() -> Self {
        Self {
            black: BLACK_START,
            white: WHITE_START,
            kings: 0,
            stm: Color::Black,
            halfmove_clock: 0,
        }
    }

    #[inline]
    pub fn occupied(&self) -> u64 {
        self.black | self.white
    }

    #[inline]
    pub fn empty(&self) -> u64 {
        VALID_MASK & !self.occupied()
    }
}

impl fmt::Display for Board {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "  a b c d e f g h")?;
        for row in 0..8u8 {
            write!(f, "{} ", 8 - row)?;
            for col in 0..8u8 {
                if (row + col) % 2 == 0 {
                    write!(f, "  ")?;
                } else {
                    let pdn = row * 4 + (col / 2) + 1;
                    let mask = 1u64 << pdn_to_bit(pdn);
                    let ch = if (self.black & mask) != 0 {
                        if (self.kings & mask) != 0 { 'B' } else { 'b' }
                    } else if (self.white & mask) != 0 {
                        if (self.kings & mask) != 0 { 'W' } else { 'w' }
                    } else {
                        '.'
                    };
                    write!(f, "{} ", ch)?;
                }
            }
            writeln!(f, "{}", 8 - row)?;
        }
        writeln!(f, "  a b c d e f g h")?;
        writeln!(f, "Turn: {:?} | 40-move ply: {}", self.stm, self.halfmove_clock)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_mask_has_32_squares_and_no_ghost_bits() {
        assert_eq!(VALID_MASK.count_ones(), 32);
        assert_eq!(VALID_MASK & ((1 << 8) | (1 << 17) | (1 << 26)), 0);
        assert_eq!(SYS_EVEN_ROWS.count_ones(), 16);
        assert_eq!(SYS_ODD_ROWS.count_ones(), 16);
        assert_eq!(SYS_EVEN_ROWS & SYS_ODD_ROWS, 0);
        assert_eq!(SYS_EVEN_ROWS | SYS_ODD_ROWS, VALID_MASK);
    }

    #[test]
    fn starting_positions_have_12_pieces_each_and_no_overlap() {
        let b = Board::new();
        assert_eq!(b.black.count_ones(), 12);
        assert_eq!(b.white.count_ones(), 12);
        assert_eq!(b.black & b.white, 0);
        assert_eq!(b.occupied() & !VALID_MASK, 0);
    }

    #[test]
    fn pdn_bit_roundtrip_all_32_squares() {
        for pdn in 1..=32u8 {
            let bit = pdn_to_bit(pdn);
            assert_ne!(VALID_MASK & (1u64 << bit), 0);
            assert_eq!(bit_to_pdn(bit), pdn);
            assert_eq!(sq32_to_bit(bit_to_sq32(bit) as u8), bit);
        }
        assert_eq!(pdn_to_bit(1), 0);
        assert_eq!(pdn_to_bit(4), 3);
        assert_eq!(pdn_to_bit(29), 31);
        assert_eq!(pdn_to_bit(32), 34);
    }
}
