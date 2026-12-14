use std::io::{self, BufRead, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use crate::board::{Board, Color};
use crate::movegen::{generate_moves, move_to_pdn, parse_pdn};
use crate::nnue::Network;
use crate::search::Engine;
use crate::tt::compute_hash;

/// Which evaluator the engine should use.
#[derive(Clone)]
pub enum EvalMode {
    /// Embedded NNUE if compiled in, otherwise HCE.
    Auto,
    /// Force Gen-0 HCE (ignore any NNUE).
    Hce,
    /// Load NNUE weights from a file.
    File(PathBuf),
}

pub fn apply_eval_mode(eng: &mut Engine, mode: &EvalMode) {
    match mode {
        EvalMode::Auto => {}
        EvalMode::Hce => eng.set_network(None),
        EvalMode::File(p) => match Network::load_file(p) {
            Ok(net) => eng.set_network(Some(Arc::from(net))),
            Err(e) => eprintln!("info string failed to load NNUE {}: {e}", p.display()),
        },
    }
}

fn make_engine(threads: usize, mode: &EvalMode) -> Engine {
    let mut eng = Engine::new_with_threads(256, threads);
    apply_eval_mode(&mut eng, mode);
    eng
}

fn is_threefold(history: &[u64], cur: u64) -> bool {
    history.iter().filter(|&&k| k == cur).count() >= 3
}

/// Apply `position startpos [moves ...]` and return updated (board, Zobrist history)
pub fn apply_position_cmd(args: &str) -> Result<(Board, Vec<u64>), String> {
    let mut tokens = args.split_whitespace();
    let mut board = match tokens.next() {
        Some("startpos") => Board::new(),
        other => return Err(format!("unsupported position target: {other:?}")),
    };
    let mut history = vec![compute_hash(&board)];

    if let Some(tok) = tokens.next() {
        if tok != "moves" {
            return Err(format!("expected 'moves', got '{tok}'"));
        }
        for mv_str in tokens {
            let mv = parse_pdn(&board, mv_str)
                .ok_or_else(|| format!("illegal move '{mv_str}' in position"))?;
            board = board.make_move(mv);
            history.push(compute_hash(&board));
        }
    }

    Ok((board, history))
}

pub fn run_uci_loop(threads: usize, mut eval_mode: EvalMode) {
    let stdin = io::stdin();

    // Engine (TT allocation + TB/EGDB load) is built lazily on `isready`
    // (per SPEC.md the bot finishes loading before `readyok`), or on the
    // first `newgame`/`go` if a harness skips `isready`. This keeps the
    // `uci` handshake instant even with large tablebases on disk.
    // Stdout is locked per-command only, never held across `search()`
    // (which prints `info ...` lines via `println!`).
    let mut threads = threads.clamp(1, 64);
    let mut engine: Option<Engine> = None;
    let mut board = Board::new();
    let mut history = vec![compute_hash(&board)];

    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let line = line.trim();
        if line.is_empty() {
            continue;
        }

        let (cmd, rest) = match line.split_once(char::is_whitespace) {
            Some((c, r)) => (c, r.trim()),
            None => (line, ""),
        };

        match cmd {
            "uci" => {
                let mut out = io::stdout().lock();
                let _ = writeln!(out, "id name CheckersBot");
                let _ = writeln!(out, "id author FromScratch");
                let _ = writeln!(out, "option name Threads type spin default {threads} min 1 max 64");
                let _ = writeln!(out, "option name EvalFile type string default embedded");
                let _ = writeln!(out, "uciok");
                let _ = out.flush();
            }
            "isready" => {
                if engine.is_none() {
                    engine = Some(make_engine(threads, &eval_mode));
                }
                let mut out = io::stdout().lock();
                let _ = writeln!(out, "readyok");
                let _ = out.flush();
            }
            "setoption" => {
                let toks: Vec<&str> = rest.split_whitespace().collect();
                if toks.len() >= 4
                    && toks[0].eq_ignore_ascii_case("name")
                    && toks[1].eq_ignore_ascii_case("threads")
                    && toks[2].eq_ignore_ascii_case("value")
                {
                    if let Ok(n) = toks[3].parse::<usize>() {
                        threads = n.clamp(1, 64);
                        if let Some(eng) = &mut engine {
                            eng.set_threads(threads);
                        }
                    }
                } else if toks.len() >= 4
                    && toks[0].eq_ignore_ascii_case("name")
                    && toks[1].eq_ignore_ascii_case("evalfile")
                    && toks[2].eq_ignore_ascii_case("value")
                {
                    let val = toks[3];
                    if val.eq_ignore_ascii_case("hce") || val.eq_ignore_ascii_case("none") {
                        eval_mode = EvalMode::Hce;
                        if let Some(eng) = &mut engine {
                            eng.set_network(None);
                        }
                    } else if val.eq_ignore_ascii_case("embedded") {
                        eval_mode = EvalMode::Auto;
                        if let Some(eng) = &mut engine {
                            eng.set_network(Network::load_embedded().map(Arc::from));
                        }
                    } else {
                        eval_mode = EvalMode::File(PathBuf::from(val));
                        apply_eval_mode(
                            engine
                                .get_or_insert_with(|| make_engine(threads, &eval_mode)),
                            &eval_mode,
                        );
                    }
                }
            }
            "newgame" | "ucinewgame" => {
                engine
                    .get_or_insert_with(|| make_engine(threads, &eval_mode))
                    .new_game();
                board = Board::new();
                history.clear();
                history.push(compute_hash(&board));
            }
            "position" => match apply_position_cmd(rest) {
                Ok((b, h)) => {
                    board = b;
                    history = h;
                }
                Err(e) => eprintln!("info string position error: {e}"),
            },
            "go" => {
                let mut movetime_ms: u64 = 2000;
                let mut it = rest.split_whitespace();
                while let Some(tok) = it.next() {
                    if tok == "movetime" {
                        if let Some(ms_str) = it.next() {
                            if let Ok(ms) = ms_str.parse::<u64>() {
                                movetime_ms = ms;
                            }
                        }
                    }
                }

                let res = engine
                    .get_or_insert_with(|| make_engine(threads, &eval_mode))
                    .search(&board, &history, movetime_ms, true, false);
                let mut out = io::stdout().lock();
                if let Some(mv) = res.best_move {
                    let pdn = move_to_pdn(&board, mv);
                    let _ = writeln!(out, "bestmove {pdn}");
                } else {
                    let _ = writeln!(out, "bestmove 0000");
                }
                let _ = out.flush();
            }
            "d" => {
                let mut out = io::stdout().lock();
                let _ = write!(out, "{board}");
                let _ = out.flush();
            }
            "quit" => break,
            other => {
                eprintln!("info string unknown command: {other}");
            }
        }
    }
}

/// Interactive terminal Checkers (Human = Black, Bot = White)
pub fn run_interactive_play(threads: usize, eval_mode: EvalMode) {
    let stdin = io::stdin();
    let mut lines = stdin.lock().lines();
    let mut engine = make_engine(threads, &eval_mode);
    let mut board = Board::new();
    let mut history = vec![compute_hash(&board)];

    println!("Interactive Checkers (You = Black 'b', Bot = White 'w'). Type 'quit' to exit.\n");

    loop {
        println!("{board}");
        let moves = generate_moves(&board);
        if moves.is_empty() {
            println!(
                "Game Over: {:?} wins (opponent has no legal moves)!",
                board.stm.opp()
            );
            break;
        }
        if board.halfmove_clock >= 80 {
            println!("Game Over: Draw by 40-move rule!");
            break;
        }
        if is_threefold(&history, compute_hash(&board)) {
            println!("Game Over: Draw by 3-fold repetition!");
            break;
        }

        if board.stm == Color::Black {
            let legal_pdns: Vec<String> = moves
                .as_slice()
                .iter()
                .map(|&m| move_to_pdn(&board, m))
                .collect();
            println!("Legal moves: {}", legal_pdns.join(", "));
            print!("Your move> ");
            let _ = io::stdout().flush();

            let Some(Ok(input)) = lines.next() else {
                break;
            };
            let input = input.trim();
            if input.eq_ignore_ascii_case("quit") {
                break;
            }
            if let Some(mv) = parse_pdn(&board, input) {
                board = board.make_move(mv);
                history.push(compute_hash(&board));
            } else {
                println!("Invalid move '{input}', try again.\n");
            }
        } else {
            let t0 = Instant::now();
            let res = engine.search(&board, &history, 1500, false, false);
            let mv = res.best_move.expect("checked non-empty");
            let pdn = move_to_pdn(&board, mv);
            println!(
                "Bot plays: {pdn}  [depth {}, score {:+}, {} nodes, {:.2}s]\n",
                res.depth,
                res.score,
                res.nodes,
                t0.elapsed().as_secs_f64()
            );
            board = board.make_move(mv);
            history.push(compute_hash(&board));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn position_startpos_and_moves_replay() {
        let (b, h) = apply_position_cmd("startpos moves 11-15 23-19 8-11 22-17").unwrap();
        assert_eq!(b.stm, Color::Black);
        assert_eq!(h.len(), 5);
        assert!(!is_threefold(&h, compute_hash(&b)));
    }

    #[test]
    fn rejects_illegal_move_in_position() {
        let res = apply_position_cmd("startpos moves 11-20");
        assert!(res.is_err());
    }

    #[test]
    fn detects_threefold_repetition() {
        let b = Board::new();
        let k = compute_hash(&b);
        assert!(!is_threefold(&[k, k], k));
        assert!(is_threefold(&[k, k, k], k));
    }
}
