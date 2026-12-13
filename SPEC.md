# Checkers Bot Competition — Official Rules & Spec

## Game Variant & Board

- **Variant:** Standard 8×8 English Draughts (American Checkers)
- **Board:** 8×8 board, dark squares only (32 playable squares); bottom-left corner (`a1`) is dark.
- **Who Moves First:** Black/Red (top 3 rows, squares `1–12`) moves first against White (bottom 3 rows, squares `21–32`).
- **Piece Movement:**
  - Regular pieces (men) move and capture **forward only** (1 diagonal square, or jump 2).
  - Kings move and capture **1 square diagonally forward or backward** (**NO** flying kings).
- **Captures:**
  - Captures are **mandatory**.
  - Multi-jumps must be completed in one turn.
  - If multiple capture paths exist, **any valid complete capture path is legal** (you do **NOT** have to take the longest path, unlike 10×10 International Checkers).
- **Promotion:**
  - Reaching the back rank promotes a piece to a King and **immediately ends the turn** (even if another jump would be available as a King).
- **Draws:**
  - **40-move rule:** 40 moves per player (80 half-moves) with no capture and no non-King advancement = Draw.
  - **3-fold repetition** = Draw.

---

## Move Format (Standard 1–32 PDN with Explicit Multi-Jumps)

Number the 32 dark squares `1` to `32` top-to-bottom, left-to-right from White's view:
- `b8 = 1`, `h8 = 4`, `a1 = 29`, `g1 = 32`

Move syntax:
- **Quiet move:** `11-15`
- **Single jump:** `15x22`
- **Multi-jump (include every landing square):** `11x18x25` (always include intermediate squares so ambiguous double-jumps aren't confusing).

---

## Fair Play & Compute Rules

- **From-Scratch Only:**
  - No downloaded pre-trained neural nets.
  - No existing Checkers engines (e.g., Chinook, Cake, KingsRow).
  - Endgame tablebases **are allowed**.
- **Time Limit:** `2.0` seconds max per move (wall-clock time).
- **Match Format:** 10 games total, alternating Black and White. (Optional: if bots draw too much from the starting position, use 5 random 3-move openings and play both colors on each = 10 games.)

---

## Bot Interface (Mini-UCI Headless CLI Protocol)

The bot must run in headless CLI mode reading and writing simple text lines over `stdin`/`stdout` using these commands:

1. `uci` *(optional handshake)*
   - Bot replies:
     ```text
     id name <BotName>
     uciok
     ```
2. `isready` *(sent after boot / loading weights)*
   - Bot finishes loading models/memory and replies: `readyok`
3. `newgame`
   - Clears/resets hash tables for a new game.
4. `position startpos` *(or `position startpos moves <m1> <m2> ...`)*
   - Sets the board by replaying the exact move list from the starting position (automatically determining side to move, 40-move clock, and 3-fold repetitions).
5. `go movetime <ms>`
   - Bot thinks within `<ms>` wall-clock time.
   - *(Optional)* Prints live stats: `info depth <d> score cp <cp> nodes <n> pv <m1> <m2>`
   - Prints final move: `bestmove <move>` (e.g., `bestmove 11-15` or `bestmove 11x18x25`), followed by newline and flush.
6. `quit`
   - Exits cleanly.
