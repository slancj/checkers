use std::mem::MaybeUninit;

use crate::board::{
    bit_to_pdn, bit_to_sq32, pdn_to_bit, Board, Color, PROMO_BLACK, PROMO_WHITE, VALID_MASK,
};

/// 8-byte packed move: bits 0..6 from, 6..12 to, 12..47 captured bitmask
#[derive(Copy, Clone, Debug, PartialEq, Eq, Default)]
#[repr(transparent)]
pub struct Move(pub u64);

impl Move {
    pub const NULL: Self = Self(0);

    #[inline]
    pub const fn new(from: u8, to: u8, captured: u64) -> Self {
        Self((from as u64) | ((to as u64) << 6) | (captured << 12))
    }

    #[inline]
    pub const fn from(self) -> u8 {
        (self.0 & 0x3F) as u8
    }

    #[inline]
    pub const fn to(self) -> u8 {
        ((self.0 >> 6) & 0x3F) as u8
    }

    #[inline]
    pub const fn captured(self) -> u64 {
        self.0 >> 12
    }

    #[inline]
    pub const fn is_capture(self) -> bool {
        (self.0 >> 12) != 0
    }

    #[inline]
    pub const fn is_null(self) -> bool {
        self.0 == 0
    }
}

/// Zero-init-overhead stack move list (`MaybeUninit` skips per-node memset)
pub struct MoveList {
    moves: [MaybeUninit<Move>; 128],
    len: usize,
}

impl MoveList {
    #[inline]
    pub fn new() -> Self {
        Self {
            moves: [MaybeUninit::uninit(); 128],
            len: 0,
        }
    }

    #[inline]
    pub fn push(&mut self, mv: Move) {
        debug_assert!(self.len < 128);
        if self.len < 128 {
            self.moves[self.len].write(mv);
            self.len += 1;
        }
    }

    #[inline]
    pub fn as_slice(&self) -> &[Move] {
        unsafe { std::slice::from_raw_parts(self.moves.as_ptr() as *const Move, self.len) }
    }

    #[inline]
    pub fn as_mut_slice(&mut self) -> &mut [Move] {
        unsafe {
            std::slice::from_raw_parts_mut(self.moves.as_mut_ptr() as *mut Move, self.len)
        }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.len
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}

pub fn generate_moves(board: &Board) -> MoveList {
    let mut list = MoveList::new();

    let (own, opp, down_movers, up_movers, promo_mask) = match board.stm {
        Color::Black => (
            board.black,
            board.white,
            board.black,
            board.black & board.kings,
            PROMO_BLACK,
        ),
        Color::White => (
            board.white,
            board.black,
            board.white & board.kings,
            board.white,
            PROMO_WHITE,
        ),
    };

    let empty = VALID_MASK & !(own | opp);

    // Branchless capture check across all 4 diagonal directions
    let jumpers = ((((empty >> 4) & opp) >> 4) & down_movers)
        | ((((empty >> 5) & opp) >> 5) & down_movers)
        | ((((empty << 4) & opp) << 4) & up_movers)
        | ((((empty << 5) & opp) << 5) & up_movers);

    if jumpers != 0 {
        let mut j = jumpers;
        while j != 0 {
            let from = j.trailing_zeros() as u8;
            j &= j - 1;

            let from_mask = 1u64 << from;
            let is_king = (board.kings & from_mask) != 0;
            // Clear origin so a King can complete a closed loop back to `from`
            let empty_with_origin = empty | from_mask;

            recurse_captures(
                from,
                from,
                is_king,
                0,
                opp,
                empty_with_origin,
                promo_mask,
                board.stm,
                &mut list,
            );
        }
        return list;
    }

    // No captures available -> generate quiet 1-step moves
    let mut dl = (down_movers << 4) & empty;
    while dl != 0 {
        let to = dl.trailing_zeros() as u8;
        dl &= dl - 1;
        list.push(Move::new(to - 4, to, 0));
    }

    let mut dr = (down_movers << 5) & empty;
    while dr != 0 {
        let to = dr.trailing_zeros() as u8;
        dr &= dr - 1;
        list.push(Move::new(to - 5, to, 0));
    }

    let mut ur = (up_movers >> 4) & empty;
    while ur != 0 {
        let to = ur.trailing_zeros() as u8;
        ur &= ur - 1;
        list.push(Move::new(to + 4, to, 0));
    }

    let mut ul = (up_movers >> 5) & empty;
    while ul != 0 {
        let to = ul.trailing_zeros() as u8;
        ul &= ul - 1;
        list.push(Move::new(to + 5, to, 0));
    }

    list
}

/// 10-instruction branchless capture check (zero MoveList allocation)
#[inline]
pub fn has_captures(board: &Board) -> bool {
    let (own, opp, down_movers, up_movers) = match board.stm {
        Color::Black => (
            board.black,
            board.white,
            board.black,
            board.black & board.kings,
        ),
        Color::White => (
            board.white,
            board.black,
            board.white & board.kings,
            board.white,
        ),
    };
    let empty = VALID_MASK & !(own | opp);
    let jumpers = ((((empty >> 4) & opp) >> 4) & down_movers)
        | ((((empty >> 5) & opp) >> 5) & down_movers)
        | ((((empty << 4) & opp) << 4) & up_movers)
        | ((((empty << 5) & opp) << 5) & up_movers);
    jumpers != 0
}

/// 9-instruction branchless quiet-move check (for instant leaf stalemate detection)
#[inline]
pub fn has_any_quiet_move(board: &Board) -> bool {
    let (own, opp, down_movers, up_movers) = match board.stm {
        Color::Black => (
            board.black,
            board.white,
            board.black,
            board.black & board.kings,
        ),
        Color::White => (
            board.white,
            board.black,
            board.white & board.kings,
            board.white,
        ),
    };
    let empty = VALID_MASK & !(own | opp);
    ((((empty >> 4) | (empty >> 5)) & down_movers)
        | (((empty << 4) | (empty << 5)) & up_movers))
        != 0
}

/// Search move generator: deduplicates identical `(from, to, captured)` king-loop paths
#[inline]
pub fn generate_moves_search(board: &Board) -> MoveList {
    let mut list = generate_moves(board);
    if list.len > 1 && list.as_slice()[0].is_capture() {
        let len = list.len;
        let slice = list.as_mut_slice();
        let mut write = 1usize;
        for read in 1..len {
            let cand = slice[read];
            let mut dup = false;
            for j in 0..write {
                if slice[j] == cand {
                    dup = true;
                    break;
                }
            }
            if !dup {
                slice[write] = cand;
                write += 1;
            }
        }
        list.len = write;
    }
    list
}

/// Maps any quiet move to a unique L1-cache-friendly ID in `0..128` (`32 squares x 4 dirs`)
#[inline]
pub fn quiet_move_id(mv: Move) -> usize {
    debug_assert_eq!(mv.captured(), 0);
    let from32 = bit_to_sq32(mv.from());
    let dir = match (mv.to() as i8) - (mv.from() as i8) {
        4 => 0,
        5 => 1,
        -4 => 2,
        -5 => 3,
        _ => 0,
    };
    (from32 << 2) | dir
}

#[allow(clippy::too_many_arguments)]
fn recurse_captures(
    origin: u8,
    cur: u8,
    is_king: bool,
    cap_so_far: u64,
    opp_rem: u64,
    empty: u64,
    promo_mask: u64,
    stm: Color,
    out: &mut MoveList,
) {
    let cur_mask = 1u64 << cur;
    let allow_down = stm == Color::Black || is_king;
    let allow_up = stm == Color::White || is_king;

    let candidates = [
        (allow_down, cur_mask << 4, cur_mask << 8),
        (allow_down, cur_mask << 5, cur_mask << 10),
        (allow_up, cur_mask >> 4, cur_mask >> 8),
        (allow_up, cur_mask >> 5, cur_mask >> 10),
    ];

    let mut found_next = false;
    for (allowed, mid, land) in candidates {
        if allowed && (mid & opp_rem) != 0 && (land & empty) != 0 {
            found_next = true;
            let next_sq = land.trailing_zeros() as u8;
            let next_cap = cap_so_far | mid;

            // Promotion immediately ends the turn
            if !is_king && (land & promo_mask) != 0 {
                out.push(Move::new(origin, next_sq, next_cap));
            } else {
                recurse_captures(
                    origin,
                    next_sq,
                    is_king,
                    next_cap,
                    opp_rem & !mid,
                    empty,
                    promo_mask,
                    stm,
                    out,
                );
            }
        }
    }

    if !found_next && cap_so_far != 0 {
        out.push(Move::new(origin, cur, cap_so_far));
    }
}

impl Board {
    #[inline]
    pub fn make_move(&self, mv: Move) -> Board {
        let from_mask = 1u64 << mv.from();
        let to_mask = 1u64 << mv.to();
        let is_king = (self.kings & from_mask) != 0;

        let (mut black, mut white) = match self.stm {
            Color::Black => (
                (self.black & !from_mask) | to_mask,
                self.white & !mv.captured(),
            ),
            Color::White => (
                self.black & !mv.captured(),
                (self.white & !from_mask) | to_mask,
            ),
        };

        let mut kings = self.kings & !from_mask & !mv.captured();
        let promo_mask = match self.stm {
            Color::Black => PROMO_BLACK,
            Color::White => PROMO_WHITE,
        };
        if is_king || (to_mask & promo_mask) != 0 {
            kings |= to_mask;
        }

        // 40-move clock resets on any capture or any regular man move
        let halfmove_clock = if mv.is_capture() || !is_king {
            0
        } else {
            self.halfmove_clock.saturating_add(1)
        };

        // Keep unused mut bindings clean if refactored later
        let _ = (&mut black, &mut white);

        Board {
            black,
            white,
            kings,
            stm: self.stm.opp(),
            halfmove_clock,
        }
    }
}

/// Format a legal move into SPEC.md PDN (`11-15`, `15x22`, `11x18x25`)
pub fn move_to_pdn(board: &Board, mv: Move) -> String {
    if !mv.is_capture() {
        return format!("{}-{}", bit_to_pdn(mv.from()), bit_to_pdn(mv.to()));
    }

    let (own, opp, promo_mask) = match board.stm {
        Color::Black => (board.black, board.white, PROMO_BLACK),
        Color::White => (board.white, board.black, PROMO_WHITE),
    };
    let is_king = (board.kings & (1u64 << mv.from())) != 0;
    let empty = (VALID_MASK & !(own | opp)) | (1u64 << mv.from());

    let mut path = vec![mv.from()];
    let found = find_capture_path(
        mv.from(),
        mv.to(),
        mv.captured(),
        is_king,
        0,
        opp,
        empty,
        promo_mask,
        board.stm,
        &mut path,
    );
    debug_assert!(found, "move_to_pdn called with invalid capture move");

    path.into_iter()
        .map(|b| bit_to_pdn(b).to_string())
        .collect::<Vec<_>>()
        .join("x")
}

#[allow(clippy::too_many_arguments)]
fn find_capture_path(
    cur: u8,
    target_to: u8,
    target_cap: u64,
    is_king: bool,
    cap_so_far: u64,
    opp_rem: u64,
    empty: u64,
    promo_mask: u64,
    stm: Color,
    path: &mut Vec<u8>,
) -> bool {
    let cur_mask = 1u64 << cur;
    let allow_down = stm == Color::Black || is_king;
    let allow_up = stm == Color::White || is_king;

    let candidates = [
        (allow_down, cur_mask << 4, cur_mask << 8),
        (allow_down, cur_mask << 5, cur_mask << 10),
        (allow_up, cur_mask >> 4, cur_mask >> 8),
        (allow_up, cur_mask >> 5, cur_mask >> 10),
    ];

    let mut has_child = false;
    for (allowed, mid, land) in candidates {
        if allowed && (mid & opp_rem) != 0 && (land & empty) != 0 {
            has_child = true;
            let next_sq = land.trailing_zeros() as u8;
            let next_cap = cap_so_far | mid;
            path.push(next_sq);

            if !is_king && (land & promo_mask) != 0 {
                if next_sq == target_to && next_cap == target_cap {
                    return true;
                }
            } else if find_capture_path(
                next_sq,
                target_to,
                target_cap,
                is_king,
                next_cap,
                opp_rem & !mid,
                empty,
                promo_mask,
                stm,
                path,
            ) {
                return true;
            }
            path.pop();
        }
    }

    !has_child && cur == target_to && cap_so_far == target_cap
}

/// Parse a PDN move string (`11-15`, `15x22`, `11x18x25`) and validate legality
pub fn parse_pdn(board: &Board, s: &str) -> Option<Move> {
    let s = s.trim();
    if let Some((a, b)) = s.split_once('-') {
        let from_pdn: u8 = a.parse().ok()?;
        let to_pdn: u8 = b.parse().ok()?;
        if !(1..=32).contains(&from_pdn) || !(1..=32).contains(&to_pdn) {
            return None;
        }
        let from = pdn_to_bit(from_pdn);
        let to = pdn_to_bit(to_pdn);
        let moves = generate_moves(board);
        return moves
            .as_slice()
            .iter()
            .copied()
            .find(|m| !m.is_capture() && m.from() == from && m.to() == to);
    }

    if s.contains('x') {
        let mut steps = Vec::new();
        for part in s.split('x') {
            let pdn: u8 = part.parse().ok()?;
            if !(1..=32).contains(&pdn) {
                return None;
            }
            steps.push(pdn_to_bit(pdn));
        }
        if steps.len() < 2 {
            return None;
        }

        let (own, opp, promo_mask) = match board.stm {
            Color::Black => (board.black, board.white, PROMO_BLACK),
            Color::White => (board.white, board.black, PROMO_WHITE),
        };
        let from = steps[0];
        let from_mask = 1u64 << from;
        if (own & from_mask) == 0 {
            return None;
        }

        let is_king = (board.kings & from_mask) != 0;
        let allow_down = board.stm == Color::Black || is_king;
        let allow_up = board.stm == Color::White || is_king;
        let empty = (VALID_MASK & !(own | opp)) | from_mask;

        let mut cur = from;
        let mut opp_rem = opp;
        let mut captured = 0u64;

        for (idx, &next) in steps[1..].iter().enumerate() {
            let diff = next as i8 - cur as i8;
            let mid = match diff {
                8 if allow_down => cur + 4,
                10 if allow_down => cur + 5,
                -8 if allow_up => cur - 4,
                -10 if allow_up => cur - 5,
                _ => return None,
            };
            let mid_mask = 1u64 << mid;
            let land_mask = 1u64 << next;
            if (opp_rem & mid_mask) == 0 || (empty & land_mask) == 0 {
                return None;
            }
            opp_rem &= !mid_mask;
            captured |= mid_mask;
            cur = next;

            // Promotion ends turn immediately: no more jumps allowed after this step
            if !is_king && (land_mask & promo_mask) != 0 {
                return if idx + 1 == steps.len() - 1 {
                    Some(Move::new(from, cur, captured))
                } else {
                    None
                };
            }
        }

        // Verify the capture sequence is complete (no further jumps left from `cur`)
        let cur_mask = 1u64 << cur;
        let can_continue = (allow_down
            && (((cur_mask << 4) & opp_rem) != 0 && ((cur_mask << 8) & empty) != 0))
            || (allow_down
                && (((cur_mask << 5) & opp_rem) != 0 && ((cur_mask << 10) & empty) != 0))
            || (allow_up
                && (((cur_mask >> 4) & opp_rem) != 0 && ((cur_mask >> 8) & empty) != 0))
            || (allow_up
                && (((cur_mask >> 5) & opp_rem) != 0 && ((cur_mask >> 10) & empty) != 0));

        if can_continue {
            return None;
        }

        return Some(Move::new(from, cur, captured));
    }

    None
}

pub fn perft(board: &Board, depth: u8) -> u64 {
    if depth == 0 {
        return 1;
    }
    let moves = generate_moves(board);
    if depth == 1 {
        return moves.len() as u64;
    }
    let mut nodes = 0u64;
    for &mv in moves.as_slice() {
        let next = board.make_move(mv);
        nodes += perft(&next, depth - 1);
    }
    nodes
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mask_of(pdns: &[u8]) -> u64 {
        pdns.iter().fold(0u64, |acc, &p| acc | (1u64 << pdn_to_bit(p)))
    }

    #[test]
    fn move_packing_roundtrip_and_size() {
        assert_eq!(std::mem::size_of::<Move>(), 8);
        let cap = mask_of(&[15, 23, 22, 14]);
        let mv = Move::new(pdn_to_bit(10), pdn_to_bit(32), cap);
        assert_eq!(mv.from(), pdn_to_bit(10));
        assert_eq!(mv.to(), pdn_to_bit(32));
        assert_eq!(mv.captured(), cap);
        assert!(mv.is_capture());
        assert!(!mv.is_null());
        assert!(Move::NULL.is_null());
    }

    #[test]
    fn perft_start_depths_1_to_8() {
        let b = Board::new();
        let expected = [
            (1, 7),
            (2, 49),
            (3, 302),
            (4, 1_469),
            (5, 7_361),
            (6, 36_768),
            (7, 179_740),
            (8, 845_931),
        ];
        for (depth, want) in expected {
            assert_eq!(perft(&b, depth), want, "failed at perft depth {depth}");
        }
    }

    #[test]
    fn mandatory_capture_overrides_quiet_moves() {
        let b = Board {
            black: mask_of(&[10, 11]),
            white: mask_of(&[14]),
            kings: 0,
            stm: Color::Black,
            halfmove_clock: 0,
        };
        let moves = generate_moves(&b);
        assert_eq!(moves.len(), 1);
        assert_eq!(move_to_pdn(&b, moves.as_slice()[0]), "10x17");
    }

    #[test]
    fn promotion_ends_multi_jump_immediately() {
        // Black man on 22 jumps White on 26 -> lands on 31 (promo rank),
        // even though White on 27 -> 24 would be jumpable as a King.
        let b = Board {
            black: mask_of(&[22]),
            white: mask_of(&[26, 27]),
            kings: 0,
            stm: Color::Black,
            halfmove_clock: 0,
        };
        let moves = generate_moves(&b);
        assert_eq!(moves.len(), 1);
        let mv = moves.as_slice()[0];
        assert_eq!(move_to_pdn(&b, mv), "22x31");
        assert_eq!(parse_pdn(&b, "22x31x24"), None);

        let next = b.make_move(mv);
        assert_eq!(next.white, mask_of(&[27]));
        assert_eq!(next.kings, mask_of(&[31]));
    }

    #[test]
    fn king_four_jump_diamond_loop_and_no_double_jump() {
        // Black King on 10 jumps 15, 23, 22, 14 in a closed loop back to 10.
        let b = Board {
            black: mask_of(&[10]),
            white: mask_of(&[15, 23, 22, 14]),
            kings: mask_of(&[10]),
            stm: Color::Black,
            halfmove_clock: 0,
        };
        let moves = generate_moves(&b);
        // Both clockwise (10x19x26x17x10) and counter-clockwise (10x17x26x19x10) are valid
        assert_eq!(moves.len(), 2);
        for &mv in moves.as_slice() {
            assert_eq!(mv.from(), pdn_to_bit(10));
            assert_eq!(mv.to(), pdn_to_bit(10));
            assert_eq!(mv.captured().count_ones(), 4);
            let next = b.make_move(mv);
            assert_eq!(next.black, mask_of(&[10]));
            assert_eq!(next.kings, mask_of(&[10]));
            assert_eq!(next.white, 0);
        }
        assert!(parse_pdn(&b, "10x19x26x17x10").is_some());
        assert!(parse_pdn(&b, "10x17x26x19x10").is_some());
        assert!(parse_pdn(&b, "10x19").is_none()); // incomplete jump is illegal
    }
}
