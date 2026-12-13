use crate::board::{
    bit_to_sq32, Board, Color, PROMO_BLACK, PROMO_WHITE, SYS_EVEN_ROWS, VALID_MASK,
};

const fn bit(pdn: u8) -> u64 {
    let idx = pdn - 1;
    1u64 << (idx + (idx >> 3))
}

/// Middlegame Black man PST: favors intact back rank, center cohesion, penalizes edge-clinging
#[rustfmt::skip]
const MAN_MG_PST: [i32; 32] = [
    14, 16, 16, 10, // Row 0 (PDN  1..= 4, back rank)
    -2,  6,  8,  2, // Row 1 (PDN  5..= 8)
     0, 10, 12,  4, // Row 2 (PDN  9..=12)
     0, 16, 16,  6, // Row 3 (PDN 13..=16, center)
     4, 16, 16,  4, // Row 4 (PDN 17..=20, center)
     6, 14, 14,  8, // Row 5 (PDN 21..=24)
    18, 22, 22, 16, // Row 6 (PDN 25..=28, 7th rank)
     0,  0,  0,  0, // Row 7 (PDN 29..=32)
];

/// Endgame Black man PST: aggressive promotion race
#[rustfmt::skip]
const MAN_EG_PST: [i32; 32] = [
     0,  0,  0, -2, // Row 0
     4,  6,  6,  4, // Row 1
    10, 14, 14, 10, // Row 2
    16, 20, 20, 16, // Row 3
    24, 28, 28, 24, // Row 4
    34, 38, 38, 34, // Row 5
    48, 52, 52, 46, // Row 6 (7th rank)
     0,  0,  0,  0, // Row 7
];

/// 180-degree symmetric Middlegame King PST
#[rustfmt::skip]
const KING_MG_PST: [i32; 32] = [
    -6, -8, -8, -14, // Row 0 (double corner=0, single corner=3)
    -6,  2,  2,  -2, // Row 1
    -2,  8, 10,   2, // Row 2
     2, 14, 16,   8, // Row 3 (center)
     8, 16, 14,   2, // Row 4 (center)
     2, 10,  8,  -2, // Row 5
    -2,  2,  2,  -6, // Row 6
   -14, -8, -8,  -6, // Row 7
];

/// 180-degree symmetric Endgame King PST (rewards center + Main Diagonal 4,8,11,15,18,22,25,29)
#[rustfmt::skip]
const KING_EG_PST: [i32; 32] = [
    -4, -8, -8, -12, // Row 0
    -6,  4,  4,   2, // Row 1 (8 is on main diag)
    -2, 10, 14,   2, // Row 2 (11 is on main diag)
     4, 16, 20,  10, // Row 3 (15 is on main diag)
    10, 20, 16,   4, // Row 4 (18 is on main diag)
     2, 14, 10,  -2, // Row 5 (22 is on main diag)
     2,  4,  4,  -6, // Row 6 (25 is on main diag)
   -12, -8, -8,  -4, // Row 7
];

// Back-rank structures (exact 180-degree mirror pairs: p <-> 33 - p)
const BLACK_BRIDGE: u64 = bit(1) | bit(3);
const WHITE_BRIDGE: u64 = bit(30) | bit(32);

const BLACK_OREO: u64 = bit(2) | bit(3) | bit(7);
const WHITE_OREO: u64 = bit(26) | bit(30) | bit(31);

const BLACK_TRIANGLE: u64 = bit(1) | bit(2) | bit(6);
const WHITE_TRIANGLE: u64 = bit(27) | bit(31) | bit(32);

const BLACK_SC_GUARD: u64 = bit(4);
const WHITE_SC_GUARD: u64 = bit(29);

// Dog-hole squares
const SQ_1: u64 = bit(1);
const SQ_5: u64 = bit(5);
const SQ_28: u64 = bit(28);
const SQ_32: u64 = bit(32);

// Classic Checkers cramp patterns (exact 180-degree mirrors)
const BLACK_SC_CRAMP_OWN: u64 = bit(13);
const BLACK_SC_CRAMP_OPP: u64 = bit(17) | bit(21);
const WHITE_SC_CRAMP_OWN: u64 = bit(20);
const WHITE_SC_CRAMP_OPP: u64 = bit(12) | bit(16);

const BLACK_DC_CRAMP_OWN: u64 = bit(19) | bit(20);
const BLACK_DC_CRAMP_OPP_A: u64 = bit(24) | bit(28);
const BLACK_DC_CRAMP_OPP_B: u64 = bit(27) | bit(28);
const WHITE_DC_CRAMP_OWN: u64 = bit(13) | bit(14);
const WHITE_DC_CRAMP_OPP_A: u64 = bit(5) | bit(9);
const WHITE_DC_CRAMP_OPP_B: u64 = bit(5) | bit(6);

// Trapped single-corner kings
const SQ_4: u64 = bit(4);
const SQ_12: u64 = bit(12);
const SQ_21: u64 = bit(21);
const SQ_29: u64 = bit(29);

// 7th rank masks
const RANK_7_BLACK: u64 = bit(25) | bit(26) | bit(27) | bit(28);
const RANK_7_WHITE: u64 = bit(5) | bit(6) | bit(7) | bit(8);

// Left wing (cols 0..=3) vs Right wing (cols 4..=7)
const LEFT_SIDE: u64 = bit(1)
    | bit(2)
    | bit(5)
    | bit(6)
    | bit(9)
    | bit(10)
    | bit(13)
    | bit(14)
    | bit(17)
    | bit(18)
    | bit(21)
    | bit(22)
    | bit(25)
    | bit(26)
    | bit(29)
    | bit(30);
const RIGHT_SIDE: u64 = VALID_MASK & !LEFT_SIDE;

const DOUBLE_CORNERS: u64 = bit(1) | bit(5) | bit(28) | bit(32);
const SINGLE_CORNERS: u64 = bit(4) | bit(29);

const fn sq32_to_rc(sq: usize) -> (i32, i32) {
    let r = (sq / 4) as i32;
    let c = ((sq % 4) * 2 + if r % 2 == 0 { 1 } else { 0 }) as i32;
    (r, c)
}

const fn rotate_180_const(mut mask: u64) -> u64 {
    let mut out = 0u64;
    while mask != 0 {
        let b = mask.trailing_zeros() as u8;
        mask &= mask - 1;
        out |= 1u64 << (34 - b);
    }
    out & VALID_MASK
}

/// Forward interception cones for Black & White men (rows 3..=6).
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
                    let b = (osq as u8) + ((osq as u8) >> 3);
                    cone |= 1u64 << b;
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
    let phase = total_pieces.clamp(0, 24); // 24 = opening/MG, 0 = pure EG

    let black_men = board.black & !board.kings;
    let white_men = board.white & !board.kings;
    let black_kings = board.black & board.kings;
    let white_kings = board.white & board.kings;

    let mut b_mg = 0i32;
    let mut b_eg = 0i32;
    let mut w_mg = 0i32;
    let mut w_eg = 0i32;

    // 1. Material + Tapered PST + Unstoppable Runaway Cones
    let mut m = black_men;
    while m != 0 {
        let b = m.trailing_zeros() as u8;
        m &= m - 1;
        let sq = bit_to_sq32(b);
        b_mg += 100 + MAN_MG_PST[sq];
        b_eg += 100 + MAN_EG_PST[sq];
        if white_kings == 0 && sq >= 12 && (white_men & RUNAWAY_CONES.0[sq]) == 0 {
            let rank = (sq / 4) as i32; // 3..=6
            let bonus = 28 + (rank - 2) * 16;
            b_mg += bonus / 2;
            b_eg += bonus;
        }
    }

    let mut m = white_men;
    while m != 0 {
        let b = m.trailing_zeros() as u8;
        m &= m - 1;
        let sq = bit_to_sq32(b);
        let rsq = 31 - sq;
        w_mg += 100 + MAN_MG_PST[rsq];
        w_eg += 100 + MAN_EG_PST[rsq];
        if black_kings == 0 && sq <= 19 && (black_men & RUNAWAY_CONES.1[sq]) == 0 {
            let rank = (rsq / 4) as i32; // 3..=6
            let bonus = 28 + (rank - 2) * 16;
            w_mg += bonus / 2;
            w_eg += bonus;
        }
    }

    let mut k = black_kings;
    while k != 0 {
        let b = k.trailing_zeros() as u8;
        k &= k - 1;
        let sq = bit_to_sq32(b);
        b_mg += 158 + KING_MG_PST[sq];
        b_eg += 180 + KING_EG_PST[sq];
    }

    let mut k = white_kings;
    while k != 0 {
        let b = k.trailing_zeros() as u8;
        k &= k - 1;
        let sq = bit_to_sq32(b);
        w_mg += 158 + KING_MG_PST[sq];
        w_eg += 180 + KING_EG_PST[sq];
    }

    // 2. Back-Rank Structures (Bridge, Oreo, Triangle, Single-Corner Guard)
    if white_men != 0 {
        if (black_men & BLACK_BRIDGE) == BLACK_BRIDGE {
            b_mg += 14;
            b_eg += 6;
        }
        if (black_men & BLACK_OREO) == BLACK_OREO {
            b_mg += 12;
        }
        if (black_men & BLACK_TRIANGLE) == BLACK_TRIANGLE {
            b_mg += 10;
        }
        if (black_men & BLACK_SC_GUARD) != 0 {
            b_mg += 5;
        }
    }
    if black_men != 0 {
        if (white_men & WHITE_BRIDGE) == WHITE_BRIDGE {
            w_mg += 14;
            w_eg += 6;
        }
        if (white_men & WHITE_OREO) == WHITE_OREO {
            w_mg += 12;
        }
        if (white_men & WHITE_TRIANGLE) == WHITE_TRIANGLE {
            w_mg += 10;
        }
        if (white_men & WHITE_SC_GUARD) != 0 {
            w_mg += 5;
        }
    }

    // 3. Dog-Hole Trap (enemy man stuck behind corner man)
    if (black_men & SQ_1) != 0 && (white_men & SQ_5) != 0 {
        w_mg -= 22;
        w_eg -= 14;
    }
    if (white_men & SQ_32) != 0 && (black_men & SQ_28) != 0 {
        b_mg -= 22;
        b_eg -= 14;
    }

    // 4. Classic Checkers Cramps & Trapped Single-Corner Kings
    if (black_men & BLACK_SC_CRAMP_OWN) == BLACK_SC_CRAMP_OWN
        && (white_men & BLACK_SC_CRAMP_OPP) == BLACK_SC_CRAMP_OPP
    {
        b_mg += 16;
        b_eg += 8;
    }
    if (white_men & WHITE_SC_CRAMP_OWN) == WHITE_SC_CRAMP_OWN
        && (black_men & WHITE_SC_CRAMP_OPP) == WHITE_SC_CRAMP_OPP
    {
        w_mg += 16;
        w_eg += 8;
    }

    if (black_men & BLACK_DC_CRAMP_OWN) == BLACK_DC_CRAMP_OWN
        && ((white_men & BLACK_DC_CRAMP_OPP_A) == BLACK_DC_CRAMP_OPP_A
            || (white_men & BLACK_DC_CRAMP_OPP_B) == BLACK_DC_CRAMP_OPP_B)
    {
        b_mg += 18;
        b_eg += 10;
    }
    if (white_men & WHITE_DC_CRAMP_OWN) == WHITE_DC_CRAMP_OWN
        && ((black_men & WHITE_DC_CRAMP_OPP_A) == WHITE_DC_CRAMP_OPP_A
            || (black_men & WHITE_DC_CRAMP_OPP_B) == WHITE_DC_CRAMP_OPP_B)
    {
        w_mg += 18;
        w_eg += 10;
    }

    if (black_kings & SQ_4) != 0 && (board.white & SQ_12) != 0 {
        b_mg -= 30;
        b_eg -= 35;
    }
    if (white_kings & SQ_29) != 0 && (board.black & SQ_21) != 0 {
        w_mg -= 30;
        w_eg -= 35;
    }

    // 5. Branchless Safe Mobility & Immobile-King Detection
    let empty = VALID_MASK & !(board.black | board.white);
    let unsafe_for_black = ((board.white >> 4) & (empty << 4))
        | ((board.white >> 5) & (empty << 5))
        | ((white_kings << 4) & (empty >> 4))
        | ((white_kings << 5) & (empty >> 5));
    let unsafe_for_white = ((board.black << 4) & (empty >> 4))
        | ((board.black << 5) & (empty >> 5))
        | ((black_kings >> 4) & (empty << 4))
        | ((black_kings >> 5) & (empty << 5));

    let safe_b = empty & !unsafe_for_black;
    let safe_w = empty & !unsafe_for_white;

    let b_mob = ((board.black << 4) & safe_b).count_ones() as i32
        + ((board.black << 5) & safe_b).count_ones() as i32
        + ((black_kings >> 4) & safe_b).count_ones() as i32
        + ((black_kings >> 5) & safe_b).count_ones() as i32;
    let w_mob = ((board.white >> 4) & safe_w).count_ones() as i32
        + ((board.white >> 5) & safe_w).count_ones() as i32
        + ((white_kings << 4) & safe_w).count_ones() as i32
        + ((white_kings << 5) & safe_w).count_ones() as i32;

    b_mg += b_mob * 3;
    b_eg += b_mob * 4;
    w_mg += w_mob * 3;
    w_eg += w_mob * 4;

    if black_kings != 0 {
        let mobile_bk = ((safe_b >> 4) | (safe_b >> 5) | (safe_b << 4) | (safe_b << 5))
            & black_kings;
        let frozen_bk = (black_kings & !mobile_bk).count_ones() as i32;
        b_mg -= frozen_bk * 18;
        b_eg -= frozen_bk * 24;
    }
    if white_kings != 0 {
        let mobile_wk = ((safe_w >> 4) | (safe_w >> 5) | (safe_w << 4) | (safe_w << 5))
            & white_kings;
        let frozen_wk = (white_kings & !mobile_wk).count_ones() as i32;
        w_mg -= frozen_wk * 18;
        w_eg -= frozen_wk * 24;
    }

    // 6. Tempo-Aware Immediate Safe Crowning Bonus (even when enemy has kings!)
    match board.stm {
        Color::Black => {
            let b7 = black_men & RANK_7_BLACK;
            if b7 != 0 && (((b7 << 4) | (b7 << 5)) & PROMO_BLACK & safe_b) != 0 {
                b_mg += 30;
                b_eg += 45;
            }
        }
        Color::White => {
            let w7 = white_men & RANK_7_WHITE;
            if w7 != 0 && (((w7 >> 4) | (w7 >> 5)) & PROMO_WHITE & safe_w) != 0 {
                w_mg += 30;
                w_eg += 45;
            }
        }
    }

    // 7. Middlegame Left/Right Wing Balance (penalize lopsided man clusters)
    let b_imbal =
        ((black_men & LEFT_SIDE).count_ones() as i32 - (black_men & RIGHT_SIDE).count_ones() as i32)
            .abs();
    let w_imbal =
        ((white_men & LEFT_SIDE).count_ones() as i32 - (white_men & RIGHT_SIDE).count_ones() as i32)
            .abs();
    b_mg -= b_imbal * 3;
    w_mg -= w_imbal * 3;

    // 8. Sparse All-King Endgame Mop-Up (drive weak kings from double corners)
    if total_pieces <= 6 {
        if white_men == 0 && black_kings.count_ones() > white_kings.count_ones() && white_kings != 0
        {
            b_eg += endgame_mopup(black_kings, white_kings);
        } else if black_men == 0
            && white_kings.count_ones() > black_kings.count_ones()
            && black_kings != 0
        {
            w_eg += endgame_mopup(white_kings, black_kings);
        }
    }

    let mg_diff = b_mg - w_mg;
    let eg_diff = b_eg - w_eg;
    let black_total = (mg_diff * phase + eg_diff * (24 - phase)) / 24;

    let mut score = match board.stm {
        Color::Black => black_total,
        Color::White => -black_total,
    };

    // 9. Opposition ("The Move"): stronger when men are still on the board
    if black_cnt == white_cnt && total_pieces <= 14 {
        let stm_has_move = (((board.black | board.white) & SYS_EVEN_ROWS).count_ones() & 1) != 0;
        let opp_bonus = if (black_men | white_men) != 0 { 14 } else { 6 };
        score += if stm_has_move { opp_bonus } else { -opp_bonus };
    }

    // 10. Smooth 40-move draw decay
    if board.halfmove_clock > 32 {
        let scale = (84 - board.halfmove_clock as i32).max(4);
        score = (score * scale) / 52;
    }

    score
}

fn endgame_mopup(strong_kings: u64, weak_kings: u64) -> i32 {
    let mut bonus = 0i32;

    let mut wk = weak_kings;
    while wk != 0 {
        let wbit = wk.trailing_zeros() as u8;
        wk &= wk - 1;
        let wmask = 1u64 << wbit;
        if (wmask & DOUBLE_CORNERS) != 0 {
            bonus -= 12;
        } else if (wmask & SINGLE_CORNERS) != 0 {
            bonus += 16;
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
        bonus += (7 - min_dist) * 4;
    }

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
        let cases = [
            // Asymmetric middlegame with bridge + oreo + mobility
            Board {
                black: bit(1) | bit(2) | bit(3) | bit(7) | bit(14) | bit(19) | bit(20),
                white: bit(24) | bit(27) | bit(28) | bit(31),
                kings: bit(14) | bit(31),
                stm: Color::Black,
                halfmove_clock: 0,
            },
            // Dog-hole + single-corner cramp + trapped king
            Board {
                black: bit(1) | bit(4) | bit(13),
                white: bit(5) | bit(12) | bit(17) | bit(21),
                kings: bit(4) | bit(12),
                stm: Color::Black,
                halfmove_clock: 0,
            },
            // Equal-material opposition
            Board {
                black: bit(4) | bit(15),
                white: bit(19) | bit(26),
                kings: bit(4) | bit(26),
                stm: Color::Black,
                halfmove_clock: 0,
            },
            // Tempo-aware 7th-rank runaway with enemy king present
            Board {
                black: bit(25),
                white: bit(6),
                kings: bit(6),
                stm: Color::Black,
                halfmove_clock: 0,
            },
            // 2K vs 1K mop-up
            Board {
                black: bit(15) | bit(18),
                white: bit(4),
                kings: bit(15) | bit(18) | bit(4),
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

    #[test]
    fn evaluation_symmetric_on_random_boards() {
        // Deterministic splitmix64 stream: 4000 random disjoint boards must
        // evaluate identically under 180-degree rotation + color swap.
        let mut state = 0x1234_5678_9ABC_DEF0u64;
        let mut next = move || {
            state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = state;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^ (z >> 31)
        };
        for _ in 0..4000 {
            let occupied = next() & VALID_MASK & next();
            let black = occupied & next();
            let white = occupied & !black;
            let kings = (black | white) & next();
            let b = Board {
                black,
                white,
                kings,
                stm: if next() & 1 == 0 { Color::Black } else { Color::White },
                halfmove_clock: (next() % 81) as u8,
            };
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
