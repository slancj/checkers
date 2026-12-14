#!/usr/bin/env python3
"""
Automated Paired 3-Move Opening Match Runner & SPRT Tester.
Runs two Mini-UCI Checkers bots against each other on randomized 3-ply openings
(playing both Black and White on every opening).

Usage:
  python3 tools/sprt.py ./target/release/checkers ./old_bot --games 100 --movetime 100
"""

import argparse
import concurrent.futures
import math
import random
import sys
import threading
from typing import List, Tuple

from ui import CheckersGame, UciEngine


def generate_openings(num_openings: int, plies: int, seed: int) -> List[List[str]]:
    rng = random.Random(seed)
    openings: List[List[str]] = []
    seen = set()
    attempts = 0
    while len(openings) < num_openings and attempts < num_openings * 20:
        attempts += 1
        g = CheckersGame()
        seq: List[str] = []
        ok = True
        for _ in range(plies):
            legal = g.legal_moves()
            if not legal:
                ok = False
                break
            mv = rng.choice(legal)
            g.apply_move(mv)
            seq.append(mv)
        if ok and g.status()[0] == "playing":
            key = tuple(seq)
            if key not in seen:
                seen.add(key)
                openings.append(seq)
    return openings


def play_game(
    black_eng: UciEngine,
    white_eng: UciEngine,
    opening: List[str],
    movetime_ms: int,
    grace_ms: int = 250,
) -> Tuple[float, str]:
    """Returns (black_score, reason): 1.0 = Black win, 0.5 = Draw, 0.0 = White win."""
    g = CheckersGame()
    for mv in opening:
        assert g.apply_move(mv)

    black_eng.new_game()
    if white_eng is not black_eng:
        white_eng.new_game()

    while True:
        status_code, reason = g.status()
        if status_code == "black_win":
            return 1.0, reason
        if status_code == "white_win":
            return 0.0, reason
        if status_code == "draw":
            return 0.5, reason

        eng = black_eng if g.stm == "b" else white_eng
        res = eng.think(g.moves, movetime_ms)
        mv = res["move"]

        if res["elapsed_ms"] > movetime_ms + grace_ms:
            loser = "Black" if g.stm == "b" else "White"
            return (0.0 if g.stm == "b" else 1.0), f"{loser} timeout ({res['elapsed_ms']}ms)"

        if not g.apply_move(mv):
            loser = "Black" if g.stm == "b" else "White"
            return (0.0 if g.stm == "b" else 1.0), f"{loser} illegal move '{mv}'"


def compute_elo_and_llr(w: int, d: int, l: int, elo0: float, elo1: float) -> Tuple[float, float]:
    n = w + d + l
    if n == 0:
        return 0.0, 0.0
    s = (w + 0.5 * d) / n
    s_clamped = max(1e-6, min(1.0 - 1e-6, s))
    elo = -400.0 * math.log10(1.0 / s_clamped - 1.0)

    var = (w * (1.0 - s) ** 2 + d * (0.5 - s) ** 2 + l * (0.0 - s) ** 2) / n
    if var < 1e-9:
        return elo, 0.0

    s0 = 1.0 / (1.0 + 10.0 ** (-elo0 / 400.0))
    s1 = 1.0 / (1.0 + 10.0 ** (-elo1 / 400.0))
    llr = 0.5 * n * ((s - s0) ** 2 - (s - s1) ** 2) / var
    return elo, llr


def main() -> None:
    parser = argparse.ArgumentParser(description="Paired 3-move opening SPRT match runner")
    parser.add_argument("new_bot", help="Command for NEW bot (tested)")
    parser.add_argument("old_bot", help="Command for BASELINE bot")
    parser.add_argument("--games", type=int, default=100, help="Total games (rounded to even)")
    parser.add_argument("--movetime", type=int, default=100, help="Milliseconds per move")
    parser.add_argument("--plies", type=int, default=3, help="Random opening plies (default: 3)")
    parser.add_argument("--seed", type=int, default=42, help="RNG seed for opening book")
    parser.add_argument("--elo0", type=float, default=0.0, help="SPRT H0 Elo")
    parser.add_argument("--elo1", type=float, default=15.0, help="SPRT H1 Elo")
    parser.add_argument("--no-sprt", action="store_true", help="Disable early SPRT stopping and play all games")
    parser.add_argument("--concurrency", type=int, default=1, help="Parallel engine pairs (games in flight)")
    args = parser.parse_args()

    pairs = max(1, args.games // 2)
    openings = generate_openings(pairs, args.plies, args.seed)

    lower = math.log(0.05 / 0.95)  # -2.944
    upper = math.log(0.95 / 0.05)  # +2.944
    concurrency = max(1, args.concurrency)

    # One engine pair per worker thread (engines are stateful subprocesses).
    thread_local = threading.local()
    created_pairs = []
    created_lock = threading.Lock()

    def get_engines():
        if not hasattr(thread_local, "pair"):
            pair = (UciEngine(args.new_bot, "NEW"), UciEngine(args.old_bot, "OLD"))
            thread_local.pair = pair
            with created_lock:
                created_pairs.append(pair)
        return thread_local.pair

    def run_pair(op):
        new_eng, old_eng = get_engines()
        # Game A: NEW = Black, OLD = White
        score_b, reason_a = play_game(new_eng, old_eng, op, args.movetime)
        # Game B: OLD = Black, NEW = White (swapped colors on same opening!)
        score_b2, reason_b = play_game(old_eng, new_eng, op, args.movetime)
        dw = dd = dl = 0
        if score_b == 1.0:
            dw += 1
        elif score_b == 0.0:
            dl += 1
        else:
            dd += 1
        if score_b2 == 0.0:
            dw += 1
        elif score_b2 == 1.0:
            dl += 1
        else:
            dd += 1
        return op, dw, dd, dl, reason_a, reason_b

    w = d = l = 0
    executor = concurrent.futures.ThreadPoolExecutor(max_workers=concurrency)
    try:
        print(f"Match: NEW ({args.new_bot}) vs OLD ({args.old_bot}) | {pairs * 2} games @ {args.movetime}ms/move")
        print(f"SPRT: elo0={args.elo0}, elo1={args.elo1}, bounds=[{lower:.2f}, {upper:.2f}], concurrency={concurrency}\n")

        pending = {}
        next_idx = 0

        def submit_more():
            nonlocal next_idx
            while len(pending) < concurrency and next_idx < len(openings):
                fut = executor.submit(run_pair, openings[next_idx])
                pending[fut] = next_idx
                next_idx += 1

        submit_more()
        verdict = None
        while pending:
            done, _ = concurrent.futures.wait(pending, return_when=concurrent.futures.FIRST_COMPLETED)
            for fut in done:
                del pending[fut]
                op, dw, dd, dl, reason_a, reason_b = fut.result()
                w += dw
                d += dd
                l += dl

                elo, llr = compute_elo_and_llr(w, d, l, args.elo0, args.elo1)
                played = w + d + l
                print(
                    f"[{played:3d}/{pairs * 2}] W:{w:3d} D:{d:3d} L:{l:3d} | "
                    f"Elo: {elo:+6.1f} | LLR: {llr:+5.2f}  "
                    f"(op: {' '.join(op)} -> {reason_a} / {reason_b})"
                )
                sys.stdout.flush()

                if not args.no_sprt:
                    if llr >= upper:
                        verdict = "SPRT PASSED (H1 accepted: NEW is stronger!)"
                    elif llr <= lower:
                        verdict = "SPRT FAILED (H0 accepted: NEW is NOT stronger)"
            if verdict is not None:
                print(f"\n{verdict}")
                break
            submit_more()
    finally:
        executor.shutdown(wait=True, cancel_futures=True)
        for new_eng, old_eng in created_pairs:
            try:
                new_eng.close()
            except Exception:
                pass
            try:
                old_eng.close()
            except Exception:
                pass


if __name__ == "__main__":
    main()
