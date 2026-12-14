#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"

REMOTE_HOST="${SCRAWNYBOI_HOST:-scrawnyboi@192.168.10.67}"
REMOTE_DIR="${SCRAWNYBOI_DIR:-~/checkers}"
SIMPLECH_BIN="~/opponents/simplech_uci/simplech_uci"

GAMES=100
MOVETIME=100
SEED=42
CONCURRENCY=1
SKIP_DEPLOY=0
SKIP_TEST=0
USE_SPRT=0

usage() {
    cat <<EOF
Usage: $(basename "$0") [OPTIONS]

Deploy the latest engine to scrawnyboi and run a paired match against SimpleCheckers 1.15.

Options:
  --games <N>       Total games to play (default: $GAMES)
  --movetime <ms>   Milliseconds per move (default: $MOVETIME)
  --seed <N>        RNG seed for 3-move openings (default: $SEED)
  --concurrency <N> Parallel engine pairs in sprt.py (default: $CONCURRENCY)
  Env: SCRAWNYBOI_HOST / SCRAWNYBOI_DIR override the remote (e.g. beefyboi@192.168.10.69)
  --skip-deploy     Skip syncing/building on scrawnyboi
  --no-test         Skip cargo test during deploy
  --sprt            Enable early SPRT stopping (default: play all games)
  -h, --help        Show this help
EOF
}

while [[ $# -gt 0 ]]; do
    case "$1" in
        --games)
            GAMES="$2"
            shift 2
            ;;
        --movetime)
            MOVETIME="$2"
            shift 2
            ;;
        --seed)
            SEED="$2"
            shift 2
            ;;
        --concurrency)
            CONCURRENCY="$2"
            shift 2
            ;;
        --skip-deploy)
            SKIP_DEPLOY=1
            shift
            ;;
        --no-test)
            SKIP_TEST=1
            shift
            ;;
        --sprt)
            USE_SPRT=1
            shift
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        *)
            echo "Unknown option: $1" >&2
            usage >&2
            exit 1
            ;;
    esac
done

if [[ "$SKIP_DEPLOY" -eq 0 ]]; then
    DEPLOY_ARGS=(--host "$REMOTE_HOST" --dir "$REMOTE_DIR")
    if [[ "$SKIP_TEST" -eq 1 ]]; then
        DEPLOY_ARGS+=(--no-test)
    fi
    "$SCRIPT_DIR/deploy_scrawnyboi.sh" "${DEPLOY_ARGS[@]}"
fi

SPRT_FLAG="--no-sprt"
if [[ "$USE_SPRT" -eq 1 ]]; then
    SPRT_FLAG=""
fi

echo "==> [scrawnyboi] Running $GAMES-game match vs SimpleCheckers 1.15 @ ${MOVETIME}ms/move (seed=$SEED)..."
MATCH_LOG="$(mktemp)"
trap 'rm -f "$MATCH_LOG"' EXIT
ssh -o BatchMode=yes "$REMOTE_HOST" "bash -s" <<EOF | tee "$MATCH_LOG"
set -euo pipefail
if [[ ! -x $SIMPLECH_BIN ]]; then
    echo "Error: $SIMPLECH_BIN not found on scrawnyboi." >&2
    exit 1
fi
cd $REMOTE_DIR
python3 -u tools/sprt.py ./target/release/checkers $SIMPLECH_BIN \
    --games $GAMES --movetime $MOVETIME --seed $SEED --concurrency $CONCURRENCY $SPRT_FLAG
EOF

# Append the result to BENCHMARKS.md (auto-appended table at end of file)
BENCH_FILE="$REPO_ROOT/BENCHMARKS.md"
FINAL_LINE="$(grep -E '^\[[[:space:]]*[0-9]+/[0-9]+\]' "$MATCH_LOG" | tail -n 1 || true)"
if [[ -n "$FINAL_LINE" && -f "$BENCH_FILE" ]]; then
    PLAYED="$(echo "$FINAL_LINE" | grep -oE '\[[[:space:]]*[0-9]+' | grep -oE '[0-9]+' || true)"
    WINS="$(echo "$FINAL_LINE" | grep -oE 'W:[[:space:]]*[0-9]+' | grep -oE '[0-9]+' || true)"
    DRAWS="$(echo "$FINAL_LINE" | grep -oE 'D:[[:space:]]*[0-9]+' | grep -oE '[0-9]+' || true)"
    LOSSES="$(echo "$FINAL_LINE" | grep -oE 'L:[[:space:]]*[0-9]+' | grep -oE '[0-9]+' || true)"
    ELO="$(echo "$FINAL_LINE" | grep -oE 'Elo:[[:space:]]*[+-][0-9]+\.[0-9]' | grep -oE '[+-][0-9]+\.[0-9]' || true)"
    LLR="$(echo "$FINAL_LINE" | grep -oE 'LLR:[[:space:]]*[+-][0-9]+\.[0-9]+' | grep -oE '[+-][0-9]+\.[0-9]+' || true)"
    if [[ -n "$PLAYED" && -n "$WINS" && -n "$DRAWS" && -n "$LOSSES" ]]; then
        SCORE_PCT="$(awk -v w="$WINS" -v d="$DRAWS" -v n="$PLAYED" 'BEGIN { printf "%.1f", (w + d/2) * 100 / n }')"
        COMMIT="$(git -C "$REPO_ROOT" rev-parse --short HEAD 2>/dev/null || echo "-")"
        ROW="| $(date +%F) | $COMMIT | vs SimpleCheckers 1.15 | $PLAYED | ${MOVETIME}ms | $SEED | $WINS | $DRAWS | $LOSSES | ${SCORE_PCT}% | ${ELO:-—} | ${LLR:-—} | auto (bench_simplech.sh) |"
        echo "$ROW" >> "$BENCH_FILE"
        echo "==> Appended result to BENCHMARKS.md: $ROW"
    else
        echo "==> Warning: could not parse final scoreboard line, BENCHMARKS.md not updated." >&2
    fi
else
    echo "==> Warning: no final scoreboard line found, BENCHMARKS.md not updated." >&2
fi
