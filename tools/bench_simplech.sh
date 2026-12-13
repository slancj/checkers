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
ssh -o BatchMode=yes "$REMOTE_HOST" "bash -s" <<EOF
set -euo pipefail
if [[ ! -x $SIMPLECH_BIN ]]; then
    echo "Error: $SIMPLECH_BIN not found on scrawnyboi." >&2
    exit 1
fi
cd $REMOTE_DIR
python3 -u tools/sprt.py ./target/release/checkers $SIMPLECH_BIN \
    --games $GAMES --movetime $MOVETIME --seed $SEED $SPRT_FLAG
EOF
