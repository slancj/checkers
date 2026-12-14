use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Instant;

use crate::board::{Board, Color, PROMO_BLACK, PROMO_WHITE, VALID_MASK};
use crate::movegen::{generate_moves_search, has_captures};
use crate::nnue::Network;
use crate::search::{Engine, MATE_BOUND, TB_BOUND};
use crate::tb::{default_tb_dir, mask35_to_mask32, Tablebase, Wdl};
use crate::tt::compute_hash;

/// Packed 16-byte training sample (little-endian, directly mmappable in NumPy/PyTorch)
#[repr(C)]
#[derive(Copy, Clone)]
pub struct TrainingSample {
    pub black: u32,
    pub white: u32,
    pub kings: u32,
    pub score: i16, // STM perspective centipawns
    pub stm: u8,    // 0 = Black, 1 = White
    pub wdl: u8,    // STM perspective: 0 = Loss, 1 = Draw, 2 = Win
}

const _: () = assert!(std::mem::size_of::<TrainingSample>() == 16);

struct Rng(u64);
impl Rng {
    #[inline]
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    #[inline]
    fn range(&mut self, n: usize) -> usize {
        (self.next() as usize) % n
    }
}

/// Generate a random quiet 7..=10-piece endgame start (right above the 6-piece TB horizon!)
fn random_endgame_board(rng: &mut Rng) -> Board {
    let valid_bits: [u8; 32] = {
        let mut arr = [0u8; 32];
        let mut idx = 0;
        for b in 0..35u8 {
            if (VALID_MASK & (1u64 << b)) != 0 {
                arr[idx] = b;
                idx += 1;
            }
        }
        arr
    };

    loop {
        let total = 7 + rng.range(4); // 7..=10 pieces
        let b_cnt = (total / 2) + if (total & 1) == 1 && rng.range(2) == 1 { 1 } else { 0 };
        let w_cnt = total - b_cnt;

        let mut pool = valid_bits;
        let mut black = 0u64;
        let mut white = 0u64;
        let mut kings = 0u64;
        let mut rem = 32usize;

        for _ in 0..b_cnt {
            let pick = rng.range(rem);
            let bit = pool[pick];
            pool[pick] = pool[rem - 1];
            rem -= 1;
            let m = 1u64 << bit;
            black |= m;
            // Must be king if on promo rank; otherwise ~40% chance of king
            if (m & PROMO_BLACK) != 0 || rng.range(10) < 4 {
                kings |= m;
            }
        }
        for _ in 0..w_cnt {
            let pick = rng.range(rem);
            let bit = pool[pick];
            pool[pick] = pool[rem - 1];
            rem -= 1;
            let m = 1u64 << bit;
            white |= m;
            if (m & PROMO_WHITE) != 0 || rng.range(10) < 4 {
                kings |= m;
            }
        }

        let b = Board {
            black,
            white,
            kings,
            stm: if rng.range(2) == 0 { Color::Black } else { Color::White },
            halfmove_clock: 0,
        };
        if !has_captures(&b) && !generate_moves_search(&b).is_empty() {
            return b;
        }
    }
}

fn random_opening_board(rng: &mut Rng, plies: usize) -> Board {
    loop {
        let mut b = Board::new();
        let mut ok = true;
        for _ in 0..plies {
            let moves = generate_moves_search(&b);
            if moves.is_empty() {
                ok = false;
                break;
            }
            let mv = moves.as_slice()[rng.range(moves.len())];
            b = b.make_move(mv);
        }
        if ok && !generate_moves_search(&b).is_empty() {
            return b;
        }
    }
}

pub fn run_datagen(
    out_path: &Path,
    target_positions: u64,
    nodes_per_move: u64,
    threads: usize,
    seed: u64,
    net: Option<Arc<Network>>,
) {
    let tb = Arc::new(Tablebase::load_dir(&default_tb_dir()));
    eprintln!(
        "Datagen: target={target_positions} positions, nodes={nodes_per_move}/move, threads={threads}, TB=2..={}, eval={}",
        tb.max_pieces,
        if net.is_some() { "NNUE" } else { "HCE" }
    );

    let file = File::create(out_path).expect("failed creating datagen output file");
    let writer = Arc::new(Mutex::new(BufWriter::with_capacity(1 << 20, file)));

    let total_pos = Arc::new(AtomicU64::new(0));
    let total_games = Arc::new(AtomicU64::new(0));
    let w_cnt = Arc::new(AtomicU64::new(0));
    let d_cnt = Arc::new(AtomicU64::new(0));
    let l_cnt = Arc::new(AtomicU64::new(0));
    let t0 = Instant::now();

    thread::scope(|s| {
        for tid in 0..threads.max(1) {
            let tb = Arc::clone(&tb);
            let net = net.clone();
            let writer = Arc::clone(&writer);
            let total_pos = Arc::clone(&total_pos);
            let total_games = Arc::clone(&total_games);
            let w_cnt = Arc::clone(&w_cnt);
            let d_cnt = Arc::clone(&d_cnt);
            let l_cnt = Arc::clone(&l_cnt);

            s.spawn(move || {
                let mut eng = Engine::new_shared(16, tb.clone(), net, 1);
                let mut rng = Rng(seed ^ ((tid as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15)));
                let mut game_buf: Vec<(Board, i16)> = Vec::with_capacity(128);
                let mut out_batch: Vec<TrainingSample> = Vec::with_capacity(4096);
                let mut history: Vec<u64> = Vec::with_capacity(256);

                while total_pos.load(Ordering::Relaxed) < target_positions {
                    eng.new_game();
                    game_buf.clear();
                    history.clear();

                    // 60% 4..6-ply random opening | 20% 7..9-ply opening | 20% 7..10-piece endgame
                    let roll = rng.range(10);
                    let mut board = if roll < 6 {
                        let p = 4 + rng.range(3);
                        random_opening_board(&mut rng, p)
                    } else if roll < 8 {
                        let p = 7 + rng.range(3);
                        random_opening_board(&mut rng, p)
                    } else {
                        random_endgame_board(&mut rng)
                    };
                    let is_endgame_start = roll >= 8;
                    history.push(compute_hash(&board));

                    let mut ply = 0usize;
                    let mut win_streak = 0u32;
                    let mut loss_streak = 0u32;
                    let mut draw_streak = 0u32;
                    let mut tb_draw_plies = 0u32;

                    // Final result from Black's perspective: 2 = Black win, 1 = Draw, 0 = White win
                    let black_result: u8 = loop {
                        let moves = generate_moves_search(&board);
                        if moves.is_empty() {
                            break if board.stm == Color::Black { 0 } else { 2 };
                        }
                        if board.halfmove_clock >= 80 {
                            break 1;
                        }
                        let h = *history.last().unwrap();
                        if history.iter().filter(|&&x| x == h).count() >= 3 {
                            break 1;
                        }

                        // Instant exact TB adjudication when <= 6 pieces
                        let total_pieces = (board.black | board.white).count_ones() as u8;
                        if total_pieces <= tb.max_pieces {
                            if let Some(wdl) = tb.probe_wdl(&board) {
                                match wdl {
                                    Wdl::Win => {
                                        // Record exact TB-labelled quiet endgames (~25%) so NNUE
                                        // output buckets 0..1 learn Wins/Losses, not only Draws.
                                        if !has_captures(&board) && rng.range(4) == 0 {
                                            game_buf.push((board, 900));
                                        }
                                        break if board.stm == Color::Black { 2 } else { 0 };
                                    }
                                    Wdl::Loss => {
                                        if !has_captures(&board) && rng.range(4) == 0 {
                                            game_buf.push((board, -900));
                                        }
                                        break if board.stm == Color::Black { 0 } else { 2 };
                                    }
                                    Wdl::Draw => {
                                        tb_draw_plies += 1;
                                        if tb_draw_plies >= 6 {
                                            break 1;
                                        }
                                    }
                                }
                            }
                        }

                        // Small exploration noise on early plies of non-endgame starts
                        if !is_endgame_start && ply < 4 && moves.len() > 1 && rng.range(10) == 0 {
                            // Random move: positions recorded so far would get a
                            // WDL label belonging to the post-blunder game.
                            game_buf.clear();
                            let mv = moves.as_slice()[rng.range(moves.len())];
                            board = board.make_move(mv);
                            history.push(compute_hash(&board));
                            ply += 1;
                            continue;
                        }

                        let res = eng.search_fixed_nodes(&board, &history, nodes_per_move);
                        let Some(mv) = res.best_move else {
                            break if board.stm == Color::Black { 0 } else { 2 };
                        };

                        // Record quiet positions only (clean TB score clamping).
                        // Never record forced single-move positions: search_fixed_nodes
                        // returns a fake score=0/depth=1 for them (fast_forced).
                        let quiet_pos = !has_captures(&board)
                            && !mv.is_capture()
                            && moves.len() > 1
                            && res.depth >= 4;
                        let keep_piece_cnt = total_pieces >= 7 || rng.range(10) == 0;
                        if quiet_pos && keep_piece_cnt && res.score.abs() < MATE_BOUND {
                            let clean_sc = if res.score >= TB_BOUND {
                                900i16
                            } else if res.score <= -TB_BOUND {
                                -900i16
                            } else {
                                res.score.clamp(-2000, 2000) as i16
                            };
                            game_buf.push((board, clean_sc));
                        }

                        // Score-based adjudication (from Black's view)
                        let black_sc = if board.stm == Color::Black {
                            res.score
                        } else {
                            -res.score
                        };
                        // Forced single-move searches return fake score=0: never let
                        // them move the adjudication streaks.
                        if moves.len() > 1 {
                            if black_sc >= 800 {
                                win_streak += 1;
                                loss_streak = 0;
                                draw_streak = 0;
                            } else if black_sc <= -800 {
                                loss_streak += 1;
                                win_streak = 0;
                                draw_streak = 0;
                            } else if ply >= 45 && black_sc.abs() <= 15 {
                                draw_streak += 1;
                                win_streak = 0;
                                loss_streak = 0;
                            } else {
                                win_streak = 0;
                                loss_streak = 0;
                                draw_streak = 0;
                            }
                        }

                        if win_streak >= 4 {
                            break 2;
                        }
                        if loss_streak >= 4 {
                            break 0;
                        }
                        if draw_streak >= 14 || ply >= 240 {
                            break 1;
                        }

                        board = board.make_move(mv);
                        history.push(compute_hash(&board));
                        ply += 1;
                    };

                    match black_result {
                        2 => {
                            w_cnt.fetch_add(1, Ordering::Relaxed);
                        }
                        1 => {
                            d_cnt.fetch_add(1, Ordering::Relaxed);
                        }
                        _ => {
                            l_cnt.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                    let g = total_games.fetch_add(1, Ordering::Relaxed) + 1;

                    for &(b, sc) in &game_buf {
                        let stm_wdl = if b.stm == Color::Black {
                            black_result
                        } else {
                            2 - black_result
                        };
                        out_batch.push(TrainingSample {
                            black: mask35_to_mask32(b.black),
                            white: mask35_to_mask32(b.white),
                            kings: mask35_to_mask32(b.kings),
                            score: sc,
                            stm: b.stm as u8,
                            wdl: stm_wdl,
                        });
                    }

                    if out_batch.len() >= 2048 || total_pos.load(Ordering::Relaxed) >= target_positions {
                        let n_new = out_batch.len() as u64;
                        let bytes = unsafe {
                            std::slice::from_raw_parts(
                                out_batch.as_ptr() as *const u8,
                                out_batch.len() * std::mem::size_of::<TrainingSample>(),
                            )
                        };
                        {
                            let mut w = writer.lock().unwrap();
                            w.write_all(bytes).expect("failed writing training batch");
                        }
                        out_batch.clear();
                        let pos_now = total_pos.fetch_add(n_new, Ordering::Relaxed) + n_new;
                        if tid == 0 && g % 50 == 0 {
                            let secs = t0.elapsed().as_secs_f64().max(0.001);
                            eprintln!(
                                "[{:.1}s] games={} pos={}/{} ({:.0} pos/s) W:{} D:{} L:{}",
                                secs,
                                g,
                                pos_now,
                                target_positions,
                                pos_now as f64 / secs,
                                w_cnt.load(Ordering::Relaxed),
                                d_cnt.load(Ordering::Relaxed),
                                l_cnt.load(Ordering::Relaxed),
                            );
                        }
                    }
                }

                if !out_batch.is_empty() {
                    let bytes = unsafe {
                        std::slice::from_raw_parts(
                            out_batch.as_ptr() as *const u8,
                            out_batch.len() * std::mem::size_of::<TrainingSample>(),
                        )
                    };
                    let mut w = writer.lock().unwrap();
                    w.write_all(bytes).expect("failed writing final batch");
                    total_pos.fetch_add(out_batch.len() as u64, Ordering::Relaxed);
                }
            });
        }
    });

    writer.lock().unwrap().flush().expect("flush failed");
    let secs = t0.elapsed().as_secs_f64().max(0.001);
    let final_pos = total_pos.load(Ordering::Relaxed);
    eprintln!(
        "Datagen complete: {final_pos} positions in {secs:.1}s ({:.0} pos/s) -> {}",
        final_pos as f64 / secs,
        out_path.display()
    );
}
