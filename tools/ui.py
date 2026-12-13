#!/usr/bin/env python3
"""
Local Web UI for the Checkers Mini-UCI Engine.
Zero external dependencies (Python 3 stdlib only).

Usage:
  python3 tools/ui.py
  python3 tools/ui.py --black ./target/release/checkers --white ./target/release/checkers
  python3 tools/ui.py --black ./target/release/checkers --white "python3 friend_bot.py"
"""

import argparse
import atexit
import json
import os
import shlex
import subprocess
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from typing import Dict, List, Optional, Tuple


# ============================================================================
# Exact SPEC.md 8x8 English Draughts Rules Engine (Referee)
# ============================================================================

def pdn_to_rc(pdn: int) -> Tuple[int, int]:
    row = (pdn - 1) // 4
    col = ((pdn - 1) % 4) * 2 + (1 if row % 2 == 0 else 0)
    return row, col


def rc_to_pdn(row: int, col: int) -> Optional[int]:
    if 0 <= row < 8 and 0 <= col < 8 and (row + col) % 2 == 1:
        return row * 4 + (col // 2) + 1
    return None


class CheckersGame:
    def __init__(self) -> None:
        self.reset()

    def reset(self) -> None:
        # 1-indexed board: squares 1..32, '.' empty, 'b'/'B' Black, 'w'/'W' White
        self.board: Dict[int, str] = {i: "." for i in range(1, 33)}
        for i in range(1, 13):
            self.board[i] = "b"
        for i in range(21, 33):
            self.board[i] = "w"
        self.stm: str = "b"
        self.halfmove_clock: int = 0
        self.moves: List[str] = []
        self.history: List[Tuple[Tuple[str, ...], str]] = [self._pos_key()]
        self.snapshots: List[Tuple[Dict[int, str], str, int, List[str], List[Tuple[Tuple[str, ...], str]]]] = []

    def _pos_key(self) -> Tuple[Tuple[str, ...], str]:
        return (tuple(self.board[i] for i in range(1, 33)), self.stm)

    def _is_own(self, piece: str, side: str) -> bool:
        return piece.lower() == side

    def _is_opp(self, piece: str, side: str) -> bool:
        return piece != "." and piece.lower() != side

    def legal_moves(self) -> List[str]:
        captures: List[str] = []
        quiets: List[str] = []

        for sq in range(1, 33):
            p = self.board[sq]
            if not self._is_own(p, self.stm):
                continue

            is_king = p.isupper()
            dirs = [(-1, -1), (-1, 1), (1, -1), (1, 1)] if is_king else (
                [(1, -1), (1, 1)] if self.stm == "b" else [(-1, -1), (-1, 1)]
            )

            # Check captures from `sq`
            temp_board = dict(self.board)
            temp_board[sq] = "."  # vacate origin to allow King diamond loops
            found_caps = self._recurse_captures(sq, p, temp_board, [sq])
            if found_caps:
                captures.extend(found_caps)
                continue

            if not captures:
                r, c = pdn_to_rc(sq)
                for dr, dc in dirs:
                    nxt = rc_to_pdn(r + dr, c + dc)
                    if nxt is not None and self.board[nxt] == ".":
                        quiets.append(f"{sq}-{nxt}")

        if captures:
            # Preserve order, remove exact duplicate strings
            return list(dict.fromkeys(captures))
        return quiets

    def _recurse_captures(
        self, cur: int, piece: str, board: Dict[int, str], path: List[int]
    ) -> List[str]:
        is_king = piece.isupper()
        side = piece.lower()
        dirs = [(-1, -1), (-1, 1), (1, -1), (1, 1)] if is_king else (
            [(1, -1), (1, 1)] if side == "b" else [(-1, -1), (-1, 1)]
        )
        r, c = pdn_to_rc(cur)
        results: List[str] = []
        found_next = False

        for dr, dc in dirs:
            mid = rc_to_pdn(r + dr, c + dc)
            land = rc_to_pdn(r + 2 * dr, c + 2 * dc)
            if mid is None or land is None:
                continue
            if self._is_opp(board[mid], side) and board[land] == ".":
                found_next = True
                next_board = dict(board)
                next_board[mid] = "."  # cannot jump same enemy twice
                next_path = path + [land]

                land_r, _ = pdn_to_rc(land)
                promotes = (not is_king) and (
                    (side == "b" and land_r == 7) or (side == "w" and land_r == 0)
                )
                if promotes:
                    # Promotion immediately ends the turn
                    results.append("x".join(str(x) for x in next_path))
                else:
                    results.extend(self._recurse_captures(land, piece, next_board, next_path))

        if not found_next and len(path) > 1:
            results.append("x".join(str(x) for x in path))

        return results

    def status(self) -> Tuple[str, str]:
        """Returns (status_code, human_message). status_code in {'playing','black_win','white_win','draw'}."""
        legal = self.legal_moves()
        if not legal:
            if self.stm == "b":
                return "white_win", "White wins (Black has no legal moves)"
            return "black_win", "Black wins (White has no legal moves)"
        if self.halfmove_clock >= 80:
            return "draw", "Draw by 40-move rule (80 half-moves)"
        if self.history.count(self._pos_key()) >= 3:
            return "draw", "Draw by 3-fold repetition"
        return "playing", ("Black to move" if self.stm == "b" else "White to move")

    def apply_move(self, mv_str: str) -> bool:
        legal = self.legal_moves()
        if mv_str not in legal:
            return False

        self.snapshots.append(
            (dict(self.board), self.stm, self.halfmove_clock, list(self.moves), list(self.history))
        )

        is_capture = "x" in mv_str
        parts = [int(x) for x in (mv_str.split("x") if is_capture else mv_str.split("-"))]
        start_sq, end_sq = parts[0], parts[-1]
        piece = self.board[start_sq]
        was_king = piece.isupper()
        self.board[start_sq] = "."

        if is_capture:
            for a, b in zip(parts, parts[1:]):
                ra, ca = pdn_to_rc(a)
                rb, cb = pdn_to_rc(b)
                mid = rc_to_pdn((ra + rb) // 2, (ca + cb) // 2)
                if mid is not None:
                    self.board[mid] = "."

        end_r, _ = pdn_to_rc(end_sq)
        if not was_king and ((self.stm == "b" and end_r == 7) or (self.stm == "w" and end_r == 0)):
            piece = piece.upper()
        self.board[end_sq] = piece

        if is_capture or not was_king:
            self.halfmove_clock = 0
        else:
            self.halfmove_clock += 1

        self.moves.append(mv_str)
        self.stm = "w" if self.stm == "b" else "b"
        self.history.append(self._pos_key())
        return True

    def undo(self, steps: int = 1) -> bool:
        if not self.snapshots:
            return False
        for _ in range(min(steps, len(self.snapshots))):
            b, stm, clk, mvs, hist = self.snapshots.pop()
            self.board, self.stm, self.halfmove_clock, self.moves, self.history = b, stm, clk, mvs, hist
        return True


# ============================================================================
# Mini-UCI Engine Subprocess Wrapper
# ============================================================================

class UciEngine:
    def __init__(self, cmd_str: str, label: str) -> None:
        self.cmd_str = cmd_str
        self.label = label
        self.name = label
        self.lock = threading.Lock()
        self.proc: Optional[subprocess.Popen] = None
        self._start()

    def _start(self) -> None:
        argv = shlex.split(self.cmd_str)
        self.proc = subprocess.Popen(
            argv,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
            text=True,
            bufsize=1,
        )
        self._send("uci")
        deadline = time.monotonic() + 5.0
        while time.monotonic() < deadline:
            line = self._readline()
            if line is None:
                break
            if line.startswith("id name "):
                self.name = line[len("id name "):].strip()
            elif line == "uciok":
                break
        self._send("isready")
        while True:
            line = self._readline()
            if line is None or line == "readyok":
                break

    def _send(self, msg: str) -> None:
        assert self.proc and self.proc.stdin
        self.proc.stdin.write(msg + "\n")
        self.proc.stdin.flush()

    def _readline(self) -> Optional[str]:
        assert self.proc and self.proc.stdout
        line = self.proc.stdout.readline()
        if not line:
            return None
        return line.strip()

    def new_game(self) -> None:
        with self.lock:
            if not self.proc or self.proc.poll() is not None:
                self._start()
            self._send("newgame")
            self._send("isready")
            while True:
                line = self._readline()
                if line is None or line == "readyok":
                    break

    def think(self, moves: List[str], movetime_ms: int) -> dict:
        with self.lock:
            if not self.proc or self.proc.poll() is not None:
                self._start()
            if moves:
                self._send("position startpos moves " + " ".join(moves))
            else:
                self._send("position startpos")
            t0 = time.monotonic()
            self._send(f"go movetime {movetime_ms}")

            info = {"depth": 0, "score_cp": 0, "nodes": 0, "nps": 0, "pv": ""}
            bestmove = "0000"

            while True:
                line = self._readline()
                if line is None:
                    break
                if line.startswith("info "):
                    toks = line.split()
                    i = 1
                    while i < len(toks):
                        if toks[i] == "depth" and i + 1 < len(toks):
                            info["depth"] = int(toks[i + 1])
                            i += 2
                        elif toks[i] == "score" and i + 2 < len(toks) and toks[i + 1] == "cp":
                            info["score_cp"] = int(toks[i + 2])
                            i += 3
                        elif toks[i] == "nodes" and i + 1 < len(toks):
                            info["nodes"] = int(toks[i + 1])
                            i += 2
                        elif toks[i] == "nps" and i + 1 < len(toks):
                            info["nps"] = int(toks[i + 1])
                            i += 2
                        elif toks[i] == "pv":
                            info["pv"] = " ".join(toks[i + 1:])
                            break
                        else:
                            i += 1
                elif line.startswith("bestmove "):
                    bestmove = line.split()[1]
                    break

            elapsed_ms = int((time.monotonic() - t0) * 1000)
            return {"move": bestmove, "elapsed_ms": elapsed_ms, "engine": self.name, **info}

    def close(self) -> None:
        if self.proc and self.proc.poll() is None:
            try:
                self._send("quit")
                self.proc.wait(timeout=1.0)
            except Exception:
                self.proc.terminate()


# ============================================================================
# Shared Server State
# ============================================================================

class AppState:
    def __init__(self, black_cmd: str, white_cmd: str) -> None:
        self.lock = threading.Lock()
        self.game = CheckersGame()
        self.generation = 0
        self.black_engine = UciEngine(black_cmd, "BlackBot")
        if white_cmd == black_cmd:
            self.white_engine = self.black_engine
        else:
            self.white_engine = UciEngine(white_cmd, "WhiteBot")
        self.last_error: str = ""
        self.last_info: dict = {
            "black_cp": 0,
            "depth": 0,
            "nodes": 0,
            "nps": 0,
            "pv": "",
            "elapsed_ms": 0,
            "engine": "",
        }

    def snapshot_json(self) -> dict:
        status_code, status_text = self.game.status()
        return {
            "board": {str(k): v for k, v in self.game.board.items()},
            "stm": self.game.stm,
            "halfmove_clock": self.game.halfmove_clock,
            "moves": self.game.moves,
            "legal_moves": self.game.legal_moves() if status_code == "playing" else [],
            "status": status_code,
            "status_text": status_text,
            "error": self.last_error,
            "last_info": self.last_info,
            "black_name": self.black_engine.name,
            "white_name": self.white_engine.name,
        }

    def close(self) -> None:
        self.black_engine.close()
        if self.white_engine is not self.black_engine:
            self.white_engine.close()


APP: Optional[AppState] = None


# ============================================================================
# Embedded Lichess-Inspired Web Frontend
# ============================================================================

HTML_PAGE = r"""<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8" />
<meta name="viewport" content="width=device-width, initial-scale=1" />
<title>Checkers Bot Arena</title>
<style>
  :root {
    --bg: #0f1419;
    --panel: #182028;
    --panel-border: #273340;
    --text: #e6edf3;
    --muted: #8b98a5;
    --light-sq: #e6d5b8;
    --dark-sq: #765339;
    --dark-sq-sel: #9b7938;
    --last-sq: rgba(246, 196, 69, 0.42);
    --accent: #3b82f6;
    --good: #22c55e;
  }
  * { box-sizing: border-box; }
  body {
    margin: 0;
    font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, sans-serif;
    background: var(--bg);
    color: var(--text);
    min-height: 100vh;
    display: flex;
    align-items: center;
    justify-content: center;
    padding: 18px;
  }
  .layout {
    display: flex;
    gap: 18px;
    align-items: stretch;
    max-width: 1120px;
    width: 100%;
    justify-content: center;
    flex-wrap: wrap;
  }
  .board-wrap {
    display: flex;
    gap: 12px;
    align-items: stretch;
  }
  /* Live Evaluation Bar */
  .eval-bar {
    width: 34px;
    border-radius: 8px;
    overflow: hidden;
    background: #ece8df;
    border: 1px solid var(--panel-border);
    position: relative;
    display: flex;
    flex-direction: column;
    box-shadow: 0 10px 28px rgba(0,0,0,0.45);
  }
  .eval-fill-top {
    background: #1f242b;
    width: 100%;
    height: 50%;
    transition: height 0.35s ease;
  }
  .eval-label {
    position: absolute;
    left: 0;
    right: 0;
    text-align: center;
    font-size: 10px;
    font-weight: 700;
    padding: 4px 2px;
    pointer-events: none;
    user-select: none;
  }
  .eval-label.top { top: 2px; color: #f5f5f5; }
  .eval-label.bottom { bottom: 2px; color: #1a1a1a; }

  /* 8x8 Checkerboard */
  .board {
    display: grid;
    grid-template-columns: repeat(8, 72px);
    grid-template-rows: repeat(8, 72px);
    border: 4px solid #2b211a;
    border-radius: 8px;
    overflow: hidden;
    box-shadow: 0 14px 36px rgba(0,0,0,0.55);
    user-select: none;
  }
  .sq {
    width: 72px;
    height: 72px;
    position: relative;
    display: flex;
    align-items: center;
    justify-content: center;
  }
  .sq.light { background: var(--light-sq); }
  .sq.dark { background: var(--dark-sq); cursor: pointer; }
  .sq.last-move::after {
    content: "";
    position: absolute;
    inset: 0;
    background: var(--last-sq);
    pointer-events: none;
  }
  .sq.selected {
    background: var(--dark-sq-sel) !important;
  }
  .sq-num {
    position: absolute;
    top: 3px;
    left: 5px;
    font-size: 10px;
    font-weight: 700;
    color: rgba(255, 240, 220, 0.55);
    pointer-events: none;
    z-index: 1;
  }
  .sq-num.hidden { display: none; }

  /* Pieces */
  .piece {
    width: 54px;
    height: 54px;
    border-radius: 50%;
    position: relative;
    z-index: 2;
    display: flex;
    align-items: center;
    justify-content: center;
    font-size: 26px;
    transition: transform 0.12s ease;
    box-shadow: 0 4px 8px rgba(0,0,0,0.5), inset 0 2px 3px rgba(255,255,255,0.28);
  }
  .piece.black {
    background: radial-gradient(circle at 35% 30%, #d93829, #8c1911 72%, #590d08);
    border: 2px solid #3f0805;
    color: #ffd86b;
  }
  .piece.white {
    background: radial-gradient(circle at 35% 30%, #ffffff, #e2d9c8 72%, #bfb39b);
    border: 2px solid #968971;
    color: #b7791f;
  }
  .sq.movable:hover .piece { transform: scale(1.06); }
  .sq.movable .piece { outline: 2px solid rgba(59, 130, 246, 0.65); }

  /* Target dots */
  .target-dot {
    width: 22px;
    height: 22px;
    border-radius: 50%;
    background: rgba(34, 197, 94, 0.85);
    box-shadow: 0 0 0 4px rgba(34, 197, 94, 0.25);
    z-index: 3;
    pointer-events: none;
  }
  .target-dot.step {
    background: rgba(250, 204, 21, 0.9);
    box-shadow: 0 0 0 4px rgba(250, 204, 21, 0.28);
  }
  .target-ring {
    position: absolute;
    inset: 5px;
    border-radius: 50%;
    border: 4px solid rgba(34, 197, 94, 0.9);
    z-index: 3;
    pointer-events: none;
  }

  /* Side Panel */
  .sidebar {
    width: 340px;
    background: var(--panel);
    border: 1px solid var(--panel-border);
    border-radius: 10px;
    padding: 16px;
    display: flex;
    flex-direction: column;
    gap: 12px;
    box-shadow: 0 12px 30px rgba(0,0,0,0.45);
  }
  .title-row {
    display: flex;
    justify-content: space-between;
    align-items: center;
  }
  .title { font-size: 18px; font-weight: 800; letter-spacing: 0.2px; }
  .badge {
    font-size: 11px;
    font-weight: 700;
    padding: 3px 8px;
    border-radius: 999px;
    background: #233040;
    color: #93c5fd;
  }
  .status-box {
    padding: 10px 12px;
    border-radius: 8px;
    background: #111820;
    border: 1px solid var(--panel-border);
    font-weight: 600;
    font-size: 14px;
    display: flex;
    justify-content: space-between;
    align-items: center;
  }
  .thinking { color: #facc15; font-size: 12px; }
  .error-banner {
    display: none;
    padding: 8px 10px;
    border-radius: 8px;
    background: rgba(239, 68, 68, 0.16);
    border: 1px solid #ef4444;
    color: #fca5a5;
    font-size: 12px;
    font-weight: 600;
  }
  label {
    font-size: 12px;
    color: var(--muted);
    display: block;
    margin-bottom: 4px;
  }
  select, button {
    font-family: inherit;
    font-size: 13px;
    border-radius: 7px;
    border: 1px solid var(--panel-border);
    background: #111820;
    color: var(--text);
    padding: 8px 10px;
  }
  select { width: 100%; }
  .btn-row {
    display: grid;
    grid-template-columns: repeat(3, 1fr);
    gap: 8px;
  }
  button {
    cursor: pointer;
    font-weight: 600;
    transition: background 0.15s, border-color 0.15s;
  }
  button:hover { background: #1e2a38; border-color: #3f5266; }
  button.primary { background: #2563eb; border-color: #3b82f6; }
  button.primary:hover { background: #1d4ed8; }
  .time-row {
    display: grid;
    grid-template-columns: repeat(4, 1fr);
    gap: 6px;
  }
  .time-btn.active {
    background: #1d4ed8;
    border-color: #60a5fa;
  }
  .stats-grid {
    display: grid;
    grid-template-columns: repeat(2, 1fr);
    gap: 8px;
    background: #111820;
    border: 1px solid var(--panel-border);
    border-radius: 8px;
    padding: 10px;
    font-size: 12px;
  }
  .stat-k { color: var(--muted); font-size: 11px; }
  .stat-v { font-weight: 700; font-size: 13px; margin-top: 2px; }
  .pv-box {
    grid-column: 1 / -1;
    font-family: ui-monospace, SFMono-Regular, Menlo, monospace;
    font-size: 11px;
    color: #93c5fd;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .moves-box {
    flex: 1;
    min-height: 150px;
    max-height: 210px;
    overflow-y: auto;
    background: #111820;
    border: 1px solid var(--panel-border);
    border-radius: 8px;
    padding: 8px 10px;
    font-family: ui-monospace, SFMono-Regular, Menlo, monospace;
    font-size: 12px;
    line-height: 1.65;
  }
  .move-row {
    display: grid;
    grid-template-columns: 32px 1fr 1fr;
    gap: 6px;
  }
  .move-num { color: var(--muted); }
  .toggle-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    font-size: 12px;
    color: var(--muted);
  }
</style>
</head>
<body>
<div class="layout">
  <div class="board-wrap">
    <div class="eval-bar" id="evalBar">
      <div class="eval-fill-top" id="evalFillTop"></div>
      <div class="eval-label top" id="evalTop">0.0</div>
      <div class="eval-label bottom" id="evalBottom"></div>
    </div>
    <div class="board" id="board"></div>
  </div>

  <div class="sidebar">
    <div class="title-row">
      <div class="title">Checkers Arena</div>
      <div class="badge" id="clockBadge">40-move: 0/80</div>
    </div>

    <div class="status-box">
      <span id="statusText">Loading...</span>
      <span class="thinking" id="thinkingTag"></span>
    </div>
    <div class="error-banner" id="errorBanner"></div>

    <div>
      <label for="modeSelect">Match Mode</label>
      <select id="modeSelect">
        <option value="human_black">You (Red/Black) vs Bot (White)</option>
        <option value="human_white">Bot (Red/Black) vs You (White)</option>
        <option value="bot_vs_bot">Bot vs Bot (Live Spectate)</option>
        <option value="human_vs_human">Human vs Human</option>
      </select>
    </div>

    <div>
      <label>Bot Think Time</label>
      <div class="time-row">
        <button class="time-btn" data-ms="100">0.1s</button>
        <button class="time-btn" data-ms="500">0.5s</button>
        <button class="time-btn active" data-ms="1000">1.0s</button>
        <button class="time-btn" data-ms="2000">2.0s</button>
      </div>
    </div>

    <div class="btn-row">
      <button class="primary" id="newBtn">New Game</button>
      <button id="undoBtn">Undo</button>
      <button id="flipBtn">Flip</button>
    </div>

    <button id="pauseBtn" style="display:none;">Pause Match</button>

    <div class="stats-grid">
      <div><div class="stat-k">Depth</div><div class="stat-v" id="stDepth">-</div></div>
      <div><div class="stat-k">Score (Black)</div><div class="stat-v" id="stScore">0.00</div></div>
      <div><div class="stat-k">Nodes</div><div class="stat-v" id="stNodes">-</div></div>
      <div><div class="stat-k">Speed (NPS)</div><div class="stat-v" id="stNps">-</div></div>
      <div class="pv-box" id="stPv">PV: -</div>
    </div>

    <div class="moves-box" id="movesBox"></div>

    <div class="toggle-row">
      <label style="margin:0; cursor:pointer;">
        <input type="checkbox" id="showNums" checked /> Show PDN squares (1–32)
      </label>
      <span id="engineNames"></span>
    </div>
  </div>
</div>

<script>
let state = null;
let flipped = false;
let movetimeMs = 1000;
let mode = "human_black";
let botBusy = false;
let paused = false;

// Click-to-move selection state (supports step-by-step OR final-square multi-jumps)
let selectedPath = []; // e.g. [11] or [11, 18]

function rcToPdn(r, c) {
  if ((r + c) % 2 === 1) return r * 4 + Math.floor(c / 2) + 1;
  return null;
}

function parseSteps(mv) {
  return mv.includes("x") ? mv.split("x").map(Number) : mv.split("-").map(Number);
}

function isHumanTurn() {
  if (!state || state.status !== "playing") return false;
  if (mode === "human_vs_human") return true;
  if (mode === "human_black") return state.stm === "b";
  if (mode === "human_white") return state.stm === "w";
  return false;
}

function isBotTurn() {
  if (!state || state.status !== "playing" || state.error) return false;
  if (mode === "bot_vs_bot") return !paused;
  if (mode === "human_black") return state.stm === "w";
  if (mode === "human_white") return state.stm === "b";
  return false;
}

function formatNum(n) {
  if (!n) return "-";
  if (n >= 1e6) return (n / 1e6).toFixed(2) + "M";
  if (n >= 1e3) return (n / 1e3).toFixed(1) + "k";
  return String(n);
}

function updateEvalBar() {
  const cp = (state && state.last_info && state.last_info.black_cp) || 0;
  // Sigmoid mapping to 5%..95%
  const blackPct = Math.max(5, Math.min(95, 100 / (1 + Math.exp(-cp / 220))));
  const fillTop = document.getElementById("evalFillTop");
  const topLbl = document.getElementById("evalTop");
  const botLbl = document.getElementById("evalBottom");

  // Top color is Black unless flipped (when flipped, White is on top)
  const scoreStr = Math.abs(cp) >= 19000
    ? (cp > 0 ? "+M" : "-M")
    : ((cp >= 0 ? "+" : "") + (cp / 100).toFixed(1));

  if (!flipped) {
    fillTop.style.background = "#1f242b";
    document.getElementById("evalBar").style.background = "#ece8df";
    fillTop.style.height = blackPct.toFixed(1) + "%";
    topLbl.style.color = "#f5f5f5";
    botLbl.style.color = "#1a1a1a";
    topLbl.textContent = cp >= 0 ? scoreStr : "";
    botLbl.textContent = cp < 0 ? scoreStr : "";
  } else {
    const whitePct = 100 - blackPct;
    fillTop.style.background = "#ece8df";
    document.getElementById("evalBar").style.background = "#1f242b";
    fillTop.style.height = whitePct.toFixed(1) + "%";
    topLbl.style.color = "#1a1a1a";
    botLbl.style.color = "#f5f5f5";
    topLbl.textContent = cp < 0 ? scoreStr : "";
    botLbl.textContent = cp >= 0 ? scoreStr : "";
  }
}

function render() {
  if (!state) return;
  const boardEl = document.getElementById("board");
  boardEl.innerHTML = "";
  const showNums = document.getElementById("showNums").checked;

  // Last move highlights
  const lastSquares = new Set();
  if (state.moves.length > 0) {
    const steps = parseSteps(state.moves[state.moves.length - 1]);
    lastSquares.add(steps[0]);
    lastSquares.add(steps[steps.length - 1]);
  }

  // Legal moves matching current selectedPath prefix
  const legalParsed = state.legal_moves.map(mv => ({ mv, steps: parseSteps(mv) }));
  const movableOrigins = new Set(isHumanTurn() ? legalParsed.map(x => x.steps[0]) : []);

  const matching = selectedPath.length > 0
    ? legalParsed.filter(x =>
        selectedPath.every((sq, idx) => x.steps[idx] === sq)
      )
    : [];

  // Map clickable destination squares -> { fullMove (if unique final), nextStep (if intermediate) }
  const finalTargets = new Map();
  const stepTargets = new Set();
  for (const m of matching) {
    const lastSq = m.steps[m.steps.length - 1];
    if (!finalTargets.has(lastSq)) finalTargets.set(lastSq, []);
    finalTargets.get(lastSq).push(m.mv);
    if (m.steps.length > selectedPath.length) {
      stepTargets.add(m.steps[selectedPath.length]);
    }
  }

  for (let vr = 0; vr < 8; vr++) {
    for (let vc = 0; vc < 8; vc++) {
      const r = flipped ? 7 - vr : vr;
      const c = flipped ? 7 - vc : vc;
      const pdn = rcToPdn(r, c);
      const sqEl = document.createElement("div");
      sqEl.className = "sq " + (pdn ? "dark" : "light");

      if (pdn) {
        if (lastSquares.has(pdn)) sqEl.classList.add("last-move");
        if (selectedPath.length > 0 && selectedPath[selectedPath.length - 1] === pdn) {
          sqEl.classList.add("selected");
        }
        if (selectedPath.length === 0 && movableOrigins.has(pdn)) {
          sqEl.classList.add("movable");
        }

        const numEl = document.createElement("span");
        numEl.className = "sq-num" + (showNums ? "" : " hidden");
        numEl.textContent = pdn;
        sqEl.appendChild(numEl);

        const p = state.board[String(pdn)];
        if (p && p !== ".") {
          const pieceEl = document.createElement("div");
          pieceEl.className = "piece " + (p.toLowerCase() === "b" ? "black" : "white");
          if (p === "B" || p === "W") pieceEl.textContent = "♛";
          sqEl.appendChild(pieceEl);
        }

        // Show target indicators
        const isFinal = finalTargets.has(pdn);
        const isStep = stepTargets.has(pdn) && (!isFinal || finalTargets.get(pdn).some(mv => parseSteps(mv).length > selectedPath.length + 1));
        if (isFinal || isStep) {
          if (p && p !== ".") {
            const ring = document.createElement("div");
            ring.className = "target-ring";
            sqEl.appendChild(ring);
          } else {
            const dot = document.createElement("div");
            dot.className = "target-dot" + (isStep && !isFinal ? " step" : "");
            sqEl.appendChild(dot);
          }
        }

        sqEl.onclick = () => onSquareClick(pdn, movableOrigins, finalTargets, stepTargets);
      }
      boardEl.appendChild(sqEl);
    }
  }

  // Sidebar status & telemetry
  document.getElementById("statusText").textContent = state.status_text;
  document.getElementById("clockBadge").textContent = `40-move: ${state.halfmove_clock}/80`;
  document.getElementById("thinkingTag").textContent = botBusy ? "Thinking..." : "";
  const errEl = document.getElementById("errorBanner");
  if (state.error) {
    errEl.style.display = "block";
    errEl.textContent = state.error;
  } else {
    errEl.style.display = "none";
    errEl.textContent = "";
  }

  const info = state.last_info || {};
  document.getElementById("stDepth").textContent = info.depth || "-";
  const cp = info.black_cp || 0;
  document.getElementById("stScore").textContent =
    Math.abs(cp) >= 19000 ? (cp > 0 ? "+MATE" : "-MATE") : ((cp >= 0 ? "+" : "") + (cp / 100).toFixed(2));
  document.getElementById("stNodes").textContent = formatNum(info.nodes);
  document.getElementById("stNps").textContent = info.nps ? formatNum(info.nps) + "/s" : "-";
  document.getElementById("stPv").textContent = "PV: " + (info.pv || "-");
  document.getElementById("engineNames").textContent = `${state.black_name} vs ${state.white_name}`;

  // Move list
  const movesBox = document.getElementById("movesBox");
  let html = "";
  for (let i = 0; i < state.moves.length; i += 2) {
    const m1 = state.moves[i] || "";
    const m2 = state.moves[i + 1] || "";
    html += `<div class="move-row"><span class="move-num">${i / 2 + 1}.</span><span>${m1}</span><span>${m2}</span></div>`;
  }
  movesBox.innerHTML = html || `<span style="color:#8b98a5;">No moves yet.</span>`;
  movesBox.scrollTop = movesBox.scrollHeight;

  document.getElementById("pauseBtn").style.display = mode === "bot_vs_bot" ? "block" : "none";
  document.getElementById("pauseBtn").textContent = paused ? "Resume Match" : "Pause Match";

  updateEvalBar();
}

async function onSquareClick(pdn, movableOrigins, finalTargets, stepTargets) {
  if (!isHumanTurn() || botBusy) return;

  // Clicking a step or final target?
  if (selectedPath.length > 0) {
    // If clicking an immediate step that completes a unique move
    const nextPath = [...selectedPath, pdn];
    const exactMatch = state.legal_moves.find(mv => {
      const s = parseSteps(mv);
      return s.length === nextPath.length && s.every((v, i) => v === nextPath[i]);
    });
    if (exactMatch) {
      selectedPath = [];
      await submitHumanMove(exactMatch);
      return;
    }

    // Clicking an intermediate step of a multi-jump
    if (stepTargets.has(pdn)) {
      selectedPath = nextPath;
      render();
      return;
    }

    // Clicking the final square of a unique multi-jump directly
    if (finalTargets.has(pdn) && finalTargets.get(pdn).length === 1) {
      const mv = finalTargets.get(pdn)[0];
      selectedPath = [];
      await submitHumanMove(mv);
      return;
    }
  }

  // Otherwise select/deselect a movable piece
  if (movableOrigins.has(pdn)) {
    selectedPath = (selectedPath.length === 1 && selectedPath[0] === pdn) ? [] : [pdn];
  } else {
    selectedPath = [];
  }
  render();
}

async function api(path, payload) {
  const res = await fetch(path, {
    method: payload ? "POST" : "GET",
    headers: payload ? { "Content-Type": "application/json" } : {},
    body: payload ? JSON.stringify(payload) : undefined,
  });
  return await res.json();
}

async function submitHumanMove(mv) {
  state = await api("/api/move", { move: mv });
  render();
  maybeTriggerBot();
}

async function maybeTriggerBot() {
  if (botBusy || !isBotTurn()) return;
  botBusy = true;
  render();
  try {
    state = await api("/api/bot_move", { movetime_ms: movetimeMs });
  } finally {
    botBusy = false;
  }
  if (state.error && mode === "bot_vs_bot") {
    paused = true;
  }
  render();
  if (isBotTurn()) {
    setTimeout(maybeTriggerBot, 120);
  }
}

document.getElementById("newBtn").onclick = async () => {
  selectedPath = [];
  paused = false;
  state = await api("/api/new", {});
  render();
  maybeTriggerBot();
};

document.getElementById("undoBtn").onclick = async () => {
  if (botBusy) return;
  selectedPath = [];
  const steps = (mode === "human_black" || mode === "human_white") ? 2 : 1;
  state = await api("/api/undo", { steps });
  render();
};

document.getElementById("flipBtn").onclick = () => {
  flipped = !flipped;
  render();
};

document.getElementById("pauseBtn").onclick = () => {
  paused = !paused;
  render();
  if (!paused) maybeTriggerBot();
};

document.getElementById("showNums").onchange = () => render();

document.getElementById("modeSelect").onchange = (e) => {
  mode = e.target.value;
  selectedPath = [];
  paused = false;
  if (mode === "human_white") flipped = true;
  else if (mode === "human_black") flipped = false;
  render();
  maybeTriggerBot();
};

document.querySelectorAll(".time-btn").forEach(btn => {
  btn.onclick = () => {
    document.querySelectorAll(".time-btn").forEach(b => b.classList.remove("active"));
    btn.classList.add("active");
    movetimeMs = Number(btn.dataset.ms);
  };
});

(async () => {
  state = await api("/api/state");
  render();
  maybeTriggerBot();
})();
</script>
</body>
</html>
"""


# ============================================================================
# HTTP Request Handler
# ============================================================================

class Handler(BaseHTTPRequestHandler):
    def log_message(self, fmt: str, *args) -> None:
        pass  # Keep terminal clean

    def _send_json(self, data: dict, code: int = 200) -> None:
        body = json.dumps(data).encode("utf-8")
        self.send_response(code)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def _read_json(self) -> dict:
        n = int(self.headers.get("Content-Length", "0"))
        if n <= 0:
            return {}
        return json.loads(self.rfile.read(n).decode("utf-8"))

    def do_GET(self) -> None:
        assert APP is not None
        if self.path == "/" or self.path.startswith("/?"):
            body = HTML_PAGE.encode("utf-8")
            self.send_response(200)
            self.send_header("Content-Type", "text/html; charset=utf-8")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
        elif self.path == "/api/state":
            with APP.lock:
                self._send_json(APP.snapshot_json())
        else:
            self.send_error(404)

    def do_POST(self) -> None:
        assert APP is not None
        payload = self._read_json()

        if self.path == "/api/new":
            with APP.lock:
                APP.generation += 1
                APP.game.reset()
                APP.last_error = ""
                APP.last_info = {
                    "black_cp": 0, "depth": 0, "nodes": 0, "nps": 0,
                    "pv": "", "elapsed_ms": 0, "engine": "",
                }
            APP.black_engine.new_game()
            if APP.white_engine is not APP.black_engine:
                APP.white_engine.new_game()
            with APP.lock:
                self._send_json(APP.snapshot_json())
            return

        if self.path == "/api/move":
            mv = str(payload.get("move", "")).strip()
            with APP.lock:
                APP.last_error = ""
                APP.game.apply_move(mv)
                self._send_json(APP.snapshot_json())
            return

        if self.path == "/api/undo":
            steps = int(payload.get("steps", 1))
            with APP.lock:
                APP.generation += 1
                APP.last_error = ""
                APP.game.undo(steps)
                self._send_json(APP.snapshot_json())
            return

        if self.path == "/api/bot_move":
            movetime_ms = max(20, min(10000, int(payload.get("movetime_ms", 1000))))
            with APP.lock:
                status_code, _ = APP.game.status()
                if status_code != "playing":
                    self._send_json(APP.snapshot_json())
                    return
                gen = APP.generation
                moves_copy = list(APP.game.moves)
                mover = APP.game.stm
                engine = APP.black_engine if mover == "b" else APP.white_engine

            result = engine.think(moves_copy, movetime_ms)

            with APP.lock:
                # Ignore stale think if user hit New Game / Undo mid-search
                if gen == APP.generation:
                    mv = result["move"]
                    if mv == "0000" or not APP.game.apply_move(mv):
                        side = "Black" if mover == "b" else "White"
                        APP.last_error = f"{side} ({engine.name}) returned illegal/forfeit move: '{mv}'"
                        print(f"[ERROR] {APP.last_error}", file=sys.stderr)
                    else:
                        APP.last_error = ""
                        cp = result["score_cp"]
                        black_cp = cp if mover == "b" else -cp
                        APP.last_info = {
                            "black_cp": black_cp,
                            "depth": result["depth"],
                            "nodes": result["nodes"],
                            "nps": result["nps"],
                            "pv": result["pv"],
                            "elapsed_ms": result["elapsed_ms"],
                            "engine": result["engine"],
                        }
                self._send_json(APP.snapshot_json())
            return

        self.send_error(404)


def default_engine_path() -> str:
    for p in ("./target/release/checkers", "./target/debug/checkers"):
        if os.path.exists(p):
            return p
    print(
        "ERROR: Could not find ./target/release/checkers.\n"
        "Build it first with: RUSTFLAGS='-C target-cpu=native' cargo build --release",
        file=sys.stderr,
    )
    sys.exit(1)


def main() -> None:
    global APP
    parser = argparse.ArgumentParser(description="Local Web UI for Mini-UCI Checkers bots")
    parser.add_argument("--black", default=None, help="Command for Black bot (default: ./target/release/checkers)")
    parser.add_argument("--white", default=None, help="Command for White bot (default: same as --black)")
    parser.add_argument("--port", type=int, default=8000, help="HTTP port (default: 8000)")
    args = parser.parse_args()

    black_cmd = args.black or default_engine_path()
    white_cmd = args.white or black_cmd

    APP = AppState(black_cmd, white_cmd)
    atexit.register(APP.close)

    server = ThreadingHTTPServer(("127.0.0.1", args.port), Handler)
    print(f"Checkers Arena running at:  http://127.0.0.1:{args.port}")
    print(f"  Black: {APP.black_engine.name} ({black_cmd})")
    print(f"  White: {APP.white_engine.name} ({white_cmd})")
    print("Press Ctrl+C to stop.")
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        print("\nShutting down...")
    finally:
        server.server_close()
        APP.close()


if __name__ == "__main__":
    main()
