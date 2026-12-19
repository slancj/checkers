#!/usr/bin/env python3
"""Mini-UCI wrapper around the friend's tabular Q-learning bot.

The Q-table (checkers_q_table.pkl) was trained in a simplified men-only
environment ((row,col) moves, single jumps, forward only, Red=player 1).
This wrapper lets it play the real SPEC rules over the Mini-UCI protocol:

- Replays `position startpos moves ...` with ui.CheckersGame (real referee).
- Converts the position to the friend's 8x8 encoding (kings encoded as men;
  colour: SPEC Black <-> his player 1, SPEC White <-> his player -1).
- Generates his style of moves (forward quiet/single-jump only), ranks them
  by q_table.get((state, move), 0.0) argmax (stable: ties keep generation
  order, exactly like his play scripts), converts to PDN, and plays the
  first candidate that is legal in the real rules.
- If no candidate is real-rules legal (e.g. a mandatory multi-jump or a
  king move is required, or White-to-move where his table has no entries),
  falls back to a deterministic legal move: the capture taking the most
  pieces, else the first legal move.

Per-move source is appended to /tmp/friend_move_stats.log as
"TABLE b|w" or "FALLBACK b|w" (TABLE includes zero-value ties when every
candidate defaults to 0.0).

Q-table location: $FRIEND_QTABLE, else ./checkers_q_table.pkl relative to
cwd, this script's directory, or the repo root (parent of tools/).

Run with a numpy-enabled python (unpickling requires numpy), e.g.:
  ~/nnue-venv/bin/python3 tools/friend_uci.py
"""

import os
import pickle
import sys
from pathlib import Path

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from ui import CheckersGame, pdn_to_rc, rc_to_pdn  # noqa: E402

import numpy as np  # noqa: E402

STATS_PATH = os.environ.get("FRIEND_STATS", "/tmp/friend_move_stats.log")

_q_table = None
_game = CheckersGame()


def find_qtable() -> Path:
    env = os.environ.get("FRIEND_QTABLE")
    if env:
        return Path(env)
    here = Path(__file__).resolve()
    candidates = [
        Path.cwd() / "checkers_q_table.pkl",
        here.parent / "checkers_q_table.pkl",
        here.parents[1] / "checkers_q_table.pkl",
    ]
    for c in candidates:
        if c.exists():
            return c
    return candidates[-1]


def load_table() -> None:
    global _q_table
    if _q_table is not None:
        return
    path = find_qtable()
    with open(path, "rb") as f:
        _q_table = pickle.load(f)
    print(f"loaded Q-table {path} ({len(_q_table)} entries)", file=sys.stderr, flush=True)


def log_stats(kind: str, stm: str) -> None:
    try:
        with open(STATS_PATH, "a") as f:
            f.write(f"{kind} {stm}\n")
    except OSError:
        pass


def encode_board(game: CheckersGame) -> np.ndarray:
    arr = np.zeros((8, 8), dtype=int)
    for sq, piece in game.board.items():
        if piece == ".":
            continue
        r, c = pdn_to_rc(sq)
        arr[r, c] = 1 if piece.lower() == "b" else -1
    return arr


def friend_moves(board: np.ndarray, player: int):
    """His SimplifiedCheckers.get_valid_moves logic on the encoded board."""
    moves = []
    direction = 1 if player == 1 else -1
    for r in range(8):
        for c in range(8):
            if board[r, c] != player:
                continue
            for dc in (-1, 1):
                nr, nc = r + direction, c + dc
                if 0 <= nr < 8 and 0 <= nc < 8:
                    if board[nr, nc] == 0:
                        moves.append(((r, c), (nr, nc), False))
                    elif board[nr, nc] == -player:
                        jr, jc = nr + direction, nc + dc
                        if 0 <= jr < 8 and 0 <= jc < 8 and board[jr, jc] == 0:
                            moves.append(((r, c), (jr, jc), True))
    jumps = [m for m in moves if m[2]]
    return jumps if jumps else moves


def choose_move(game: CheckersGame) -> str:
    legal = game.legal_moves()
    if not legal:
        return "0000"
    stm = game.stm
    player = 1 if stm == "b" else -1
    board = encode_board(game)
    state = tuple(board.flatten())
    cands = friend_moves(board, player)
    ranked = sorted(cands, key=lambda m: _q_table.get((state, m), 0.0), reverse=True)
    legal_set = set(legal)
    for (r1, c1), (r2, c2), is_jump in ranked:
        a, b = rc_to_pdn(r1, c1), rc_to_pdn(r2, c2)
        if a is None or b is None:
            continue
        pdn = f"{a}x{b}" if is_jump else f"{a}-{b}"
        if pdn in legal_set:
            log_stats("TABLE", stm)
            return pdn
    caps = [m for m in legal if "x" in m]
    chosen = max(caps, key=lambda m: m.count("x")) if caps else legal[0]
    log_stats("FALLBACK", stm)
    return chosen


def apply_position(moves) -> None:
    global _game
    _game = CheckersGame()
    for mv in moves:
        _game.apply_move(mv)


def main() -> None:
    out = sys.stdout
    for line in sys.stdin:
        parts = line.split()
        if not parts:
            continue
        cmd = parts[0]
        if cmd == "uci":
            print("id name FriendQTable", file=out, flush=True)
            print("uciok", file=out, flush=True)
        elif cmd == "isready":
            load_table()
            print("readyok", file=out, flush=True)
        elif cmd == "newgame":
            apply_position([])
        elif cmd == "position":
            moves = []
            if "moves" in parts:
                moves = parts[parts.index("moves") + 1:]
            apply_position(moves)
        elif cmd == "go":
            load_table()
            mv = choose_move(_game)
            print(f"bestmove {mv}", file=out, flush=True)
        elif cmd == "quit":
            break


if __name__ == "__main__":
    main()
