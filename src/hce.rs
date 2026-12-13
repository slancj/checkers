use crate::board::{bit_to_sq32, sq32_to_bit, Board, Color, SYS_EVEN_ROWS, VALID_MASK};

/// Positional bonus for a Black man (rows 0..7, moving downward toward 28..31).
/// White men index `[31 - sq]` for exact 180-degree symmetry.
#[rustfmt::skip]
const MAN_PST: [i32; 32] = [
    10, 12, 12,  8, // Row 0 (PDN  1..= 4, back rank)
     2,  6,  6,  4, // Row 1 (PDN  5..= 8)
     4, 10, 10,  6, // Row 2 (PDN  9..=12)
     6, 14, 14,  8, // Row 3 (PDN 13..=16, center)
     8, 16, 16,  8, // Row 4 (PDN 17..=20, center)
    14, 18, 18, 14, // Row 5 (PDN 21..=24)
    24, 26, 26, 22, // Row 6 (PDN 25..=28, 7th rank)
     0,  0,  0,  0, // Row 7 (PDN 29..=32, promotes immediately)
];

/// 180-degree symmetric positional bonus for Kings.
#[rustfmt::skip]
const KING_PST: [i32; 32] = [
    -4, -6, -6, -12, // Row 0 (double corner=0, single corner=3)
    -6,  2,  2,  -2, // Row 1
    -2,  8,  8,   2, // Row 2
     4, 14, 14,   8, // Row 3 (center)
     8, 14, 14,   4, // Row 4 (center)
     2,  8,  8,  -2, // Row 5
    -2,  2,  2,  -6, // Row 6
   -12, -6, -6,  -4, // Row 7 (single corner=28, double corner=31)
];

const BLACK_BRIDGE: u64 = (1u64 << 0) | (1u64 << 2);   // PDN 1 & 3
const WHITE_BRIDGE: u64 = (1u64 << 32) | (1u64 << 34); // PDN 30 & 32
const DOUBLE_CORNERS: u64 = (1u64 << 0) | (1u64 << 4) | (1u64 << 30) | (1u64 << 34); // PDN 1,5,28,32
const SINGLE_CORNERS: u64 = (1u64 << 3) | (1u64 << 31); // PDN 4, 29

const fn sq32_to_rc(sq: usize) -> (i32, i32) {
    let r = (sq / 4) as i32;
    let c = ((sq % 4) * 2 + if r % 2 == 0 { 1 } else { 0 }) as i32;
    (r, c)
}

const fn rotate_180_const(mut mask: u64) -> u64 {
    let mut out = 0u64;
    while mask != 0 {
        let bit = mask.trailing_zeros() as u8;
        mask &= mask - 1;
        out |= 1u64 << (34 - bit);
    }
    out & VALID_MASK
}

/// Forward interception cones for Black & White men (rows 3..=6).
/// White's cones are exact 180-degree rotations of Black's cones.
const RUNAWAY_CONES: ([u64; 32], [u64; 32]) = {
    let mut black = [VALID_MASK; 32];
    let mut white = [VALID_MASK; 32];

    let mut sq = 0usize;
    while sq < 32 {
        let (r, c) = sq32_to_rc(sq);
        if r >= 3 && r <= 6 {
            let dist = 7 - r;
            let mut cone = 0u64;
            let mut osq = 0usize;
            while osq < 32 {
                let (or, oc) = sq32_to_rc(osq);
                let dc = if oc >= c { oc - c } else { c - oc };
                if or > r && dc <= dist {
                    let bit = (osq as u8) + ((osq as u8) >> 3);
                    cone |= 1u64 << bit;
                }
                osq += 1;
            }
            black[sq] = cone;
            white[31 - sq] = rotate_180_const(cone);
        }
        sq += 1;
    }

    (black, white)
};

#[inline]
fn chebyshev_dist(sq_a: usize, sq_b: usize) -> i32 {
    let (ra, ca) = sq32_to_rc(sq_a);
    let (rb, cb) = sq32_to_rc(sq_b);
    (ra - rb).abs().max((ca - cb).abs())
}

/// Static evaluation in centipawns from `board.stm`'s perspective.
pub fn evaluate(board: &Board) -> i32 {
    let black_cnt = board.black.count_ones() as i32;
    let white_cnt = board.white.count_ones() as i32;
    let total_pieces = black_cnt + white_cnt;

    let king_val = 160 + ((24 - total_pieces) * 15) / 24;
    let man_val = 100;

    let black_men = board.black & !board.kings;
    let white_men = board.white & !board.kings;
    let black_kings = board.black & board.kings;
    let white_kings = board.white & board.kings;

    let mut black_score = 0i32;
    let mut white_score = 0i32;

    let mut m = black_men;
    while m != 0 {
        let bit = m.trailing_zeros() as u8;
        m &= m - 1;
        let sq = bit_to_sq32(bit);
        black_score += man_val + MAN_PST[sq];
        // Unstoppable runaway bonus when no enemy piece sits in the forward cone
        if white_kings == 0 && sq >= 12 && (white_men & RUNAWAY_CONES.0[sq]) == 0 {
            let rank = (sq / 4) as i32; // 3..=6
            black_score += 20 + (rank - 2) * 12;
        }
    }

    let mut m = white_men;
    while m != 0 {
        let bit = m.trailing_zeros() as u8;
        m &= m - 1;
        let sq = bit_to_sq32(bit);
        white_score += man_val + MAN_PST[31 - sq];
        if black_kings == 0 && sq <= 19 && (black_men & RUNAWAY_CONES.1[sq]) == 0 {
            let rank = ((31 - sq) / 4) as i32; // 3..=6
            white_score += 20 + (rank - 2) * 12;
        }
    }

    let mut k = black_kings;
    while k != 0 {
        let bit = k.trailing_zeros() as u8;
        k &= k - 1;
        black_score += king_val + KING_PST[bit_to_sq32(bit)];
    }

    let mut k = white_kings;
    while k != 0 {
        let bit = k.trailing_zeros() as u8;
        k &= k - 1;
        white_score += king_val + KING_PST[bit_to_sq32(bit)];
    }

    // Back-rank bridge bonus while enemy still has advancing men
    if (black_men & BLACK_BRIDGE) == BLACK_BRIDGE && white_men != 0 {
        black_score += 12;
    }
    if (white_men & WHITE_BRIDGE) == WHITE_BRIDGE && black_men != 0 {
        white_score += 12;
    }

    // Sparse all-king endgame mop-up (2K vs 1K, 3K vs 2K): drive enemy from double corners
    if total_pieces <= 5 {
        if white_men == 0 && black_kings.count_ones() > white_kings.count_ones() && white_kings != 0
        {
            black_score += endgame_mopup(black_kings, white_kings);
        } else if black_men == 0
            && white_kings.count_ones() > black_kings.count_ones()
            && black_kings != 0
        {
            white_score += endgame_mopup(white_kings, black_kings);
        }
    }

    let mut score = match board.stm {
        Color::Black => black_score - white_score,
        Color::White => white_score - black_score,
    };

    // Exact Opposition ("The Move") parity bonus when piece counts are equal in late game
    if black_cnt == white_cnt && total_pieces <= 14 {
        let stm_has_move = (((board.black | board.white) & SYS_EVEN_ROWS).count_ones() & 1) != 0;
        score += if stm_has_move { 10 } else { -10 };
    }

    // Smoothly scale score down as 80-halfmove draw approaches
    if board.halfmove_clock > 32 {
        let scale = (84 - board.halfmove_clock as i32).max(4);
        score = (score * scale) / 52;
    }

    score
}

fn endgame_mopup(strong_kings: u64, weak_kings: u64) -> i32 {
    let mut bonus = 0i32;

    // Reward pushing weak kings away from safe double corners toward trapped single corners
    let mut wk = weak_kings;
    while wk != 0 {
        let wbit = wk.trailing_zeros() as u8;
        wk &= wk - 1;
        let wmask = 1u64 << wbit;
        if (wmask & DOUBLE_CORNERS) != 0 {
            bonus -= 10;
        } else if (wmask & SINGLE_CORNERS) != 0 {
            bonus += 14;
        }

        let wsq = bit_to_sq32(wbit);
        let mut min_dist = 8i32;
        let mut sk = strong_kings;
        while sk != 0 {
            let sbit = sk.trailing_zeros() as u8;
            sk &= sk - 1;
            let d = chebyshev_dist(bit_to_sq32(sbit), wsq);
            if d < min_dist {
                min_dist = d;
            }
        }
        bonus += (7 - min_dist) * 3;
    }

    let _ = sq32_to_bit; // keep import clean if unused directly
    bonus
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starting_position_is_equal() {
        assert_eq!(evaluate(&Board::new()), 0);
    }

    #[test]
    fn evaluation_is_180_degree_symmetric() {
        // Test asymmetric middlegame, equal-material opposition, runaway man, and 2K vs 1K mop-up
        let cases = [
            Board {
                black: (1 << 0) | (1 << 2) | (1 << 14),
                white: (1 << 23) | (1 << 31),
                kings: (1 << 14) | (1 << 31),
                stm: Color::Black,
                halfmove_clock: 0,
            },
            Board {
                black: (1 << 3) | (1 << 14),
                white: (1 << 20) | (1 << 28),
                kings: (1 << 3) | (1 << 28),
                stm: Color::Black,
                halfmove_clock: 0,
            },
            Board {
                black: (1 << 27), // Black runaway on rank 2
                white: (1 << 4),
                kings: 0,
                stm: Color::Black,
                halfmove_clock: 0,
            },
            Board {
                black: (1 << 14) | (1 << 19),
                white: (1 << 3),
                kings: (1 << 14) | (1 << 19) | (1 << 3),
                stm: Color::Black,
                halfmove_clock: 0,
            },
        ];

        for b in cases {
            let flipped = Board {
                black: rotate_180_const(b.white),
                white: rotate_180_const(b.black),
                kings: rotate_180_const(b.kings),
                stm: b.stm.opp(),
                halfmove_clock: b.halfmove_clock,
            };
            assert_eq!(evaluate(&b), evaluate(&flipped), "asymmetric eval on {b:?}");
        }
    }
}
