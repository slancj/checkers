//! Cake EGDB fallback tablebase wrapper.
//!
//! The real FFI implementation is compiled only with `--features cake-egdb`
//! (which also makes `build.rs` compile/link `vendor/egdb`). The default build
//! uses the stub below: the pure-Rust 2..=6 TB supersedes Cake, so the
//! competition binary stays 100% from-scratch Rust with zero Cake code linked.

use crate::board::Board;
use crate::tb::Wdl;

#[cfg(feature = "cake-egdb")]
use std::ffi::CString;
#[cfg(feature = "cake-egdb")]
use std::os::raw::{c_char, c_int, c_uint, c_void};
#[cfg(feature = "cake-egdb")]
use std::path::Path;

#[cfg(feature = "cake-egdb")]
use crate::board::Color;
#[cfg(feature = "cake-egdb")]
use crate::movegen::{generate_moves_search, has_captures};
#[cfg(feature = "cake-egdb")]
use crate::tb::mask35_to_mask32;

#[cfg(feature = "cake-egdb")]
const EGDB_WIN: c_int = 1;
#[cfg(feature = "cake-egdb")]
const EGDB_LOSS: c_int = 2;
#[cfg(feature = "cake-egdb")]
const EGDB_DRAW: c_int = 3;

#[cfg(feature = "cake-egdb")]
extern "C" {
    fn egdb_cake_open_ffi(pieces: c_int, cache_mb: c_int, directory: *const c_char) -> *mut c_void;
    fn egdb_cake_lookup_ffi(
        handle: *mut c_void,
        black: c_uint,
        white: c_uint,
        king: c_uint,
        color: c_int,
        cl: c_int,
    ) -> c_int;
    fn egdb_cake_close_ffi(handle: *mut c_void);
}

pub struct Egdb {
    #[cfg(feature = "cake-egdb")]
    handle: *mut c_void,
    pub max_pieces: u8,
}

#[cfg(feature = "cake-egdb")]
unsafe impl Send for Egdb {}
#[cfg(feature = "cake-egdb")]
unsafe impl Sync for Egdb {}

#[cfg(feature = "cake-egdb")]
impl Drop for Egdb {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe { egdb_cake_close_ffi(self.handle) };
            self.handle = std::ptr::null_mut();
        }
    }
}

impl Egdb {
    pub fn empty() -> Self {
        Self {
            #[cfg(feature = "cake-egdb")]
            handle: std::ptr::null_mut(),
            max_pieces: 0,
        }
    }

    #[cfg(feature = "cake-egdb")]
    pub fn open_dir(dir: &Path, max_pieces: u8, cache_mb: usize) -> Self {
        if !dir.exists() {
            return Self::empty();
        }
        let Ok(c_dir) = CString::new(dir.to_string_lossy().as_bytes()) else {
            return Self::empty();
        };
        let handle = unsafe { egdb_cake_open_ffi(max_pieces as c_int, cache_mb as c_int, c_dir.as_ptr()) };
        if handle.is_null() {
            Self::empty()
        } else {
            Self { handle, max_pieces }
        }
    }

    #[cfg(not(feature = "cake-egdb"))]
    pub fn open_dir(_dir: &std::path::Path, _max_pieces: u8, _cache_mb: usize) -> Self {
        Self::empty()
    }

    #[inline]
    pub fn is_open(&self) -> bool {
        #[cfg(feature = "cake-egdb")]
        {
            !self.handle.is_null()
        }
        #[cfg(not(feature = "cake-egdb"))]
        {
            false
        }
    }

    #[cfg(feature = "cake-egdb")]
    #[inline]
    fn has_opp_captures(board: &Board) -> bool {
        let flipped_stm = Board {
            stm: board.stm.opp(),
            ..*board
        };
        has_captures(&flipped_stm)
    }

    /// Probe Cake WLD for a quiet position (neither side has captures).
    #[cfg(feature = "cake-egdb")]
    #[inline]
    pub fn probe_quiet_wdl(&self, board: &Board) -> Option<Wdl> {
        if self.handle.is_null() {
            return None;
        }
        if board.black == 0 || board.white == 0 {
            let stm_has = match board.stm {
                Color::Black => board.black != 0,
                Color::White => board.white != 0,
            };
            return Some(if stm_has { Wdl::Win } else { Wdl::Loss });
        }
        if has_captures(board) || Self::has_opp_captures(board) {
            return None;
        }

        let b32 = mask35_to_mask32(board.black);
        let w32 = mask35_to_mask32(board.white);
        let k32 = mask35_to_mask32(board.kings);
        let color = board.stm as c_int;

        let res = unsafe { egdb_cake_lookup_ffi(self.handle, b32, w32, k32, color, 0) };
        match res {
            EGDB_WIN => Some(Wdl::Win),
            EGDB_LOSS => Some(Wdl::Loss),
            EGDB_DRAW => Some(Wdl::Draw),
            _ => None,
        }
    }

    #[cfg(not(feature = "cake-egdb"))]
    #[inline]
    pub fn probe_quiet_wdl(&self, _board: &Board) -> Option<Wdl> {
        None
    }

    /// Probe Cake WLD for any position (resolving mandatory captures recursively).
    #[cfg(feature = "cake-egdb")]
    pub fn probe_wdl(&self, board: &Board) -> Option<Wdl> {
        if self.handle.is_null() {
            return None;
        }
        if board.black == 0 || board.white == 0 {
            let stm_has = match board.stm {
                Color::Black => board.black != 0,
                Color::White => board.white != 0,
            };
            return Some(if stm_has { Wdl::Win } else { Wdl::Loss });
        }

        if has_captures(board) {
            let moves = generate_moves_search(board);
            let mut best = Wdl::Loss;
            for &mv in moves.as_slice() {
                let next = board.make_move(mv);
                let child = self.probe_wdl(&next)?;
                let val = child.neg();
                if val == Wdl::Win {
                    return Some(Wdl::Win);
                }
                if val == Wdl::Draw {
                    best = Wdl::Draw;
                }
            }
            return Some(best);
        }

        self.probe_quiet_wdl(board)
    }

    #[cfg(not(feature = "cake-egdb"))]
    pub fn probe_wdl(&self, _board: &Board) -> Option<Wdl> {
        None
    }
}
