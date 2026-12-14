#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"

REMOTE_HOST="${SCRAWNYBOI_HOST:-scrawnyboi@192.168.10.67}"
REMOTE_DIR="${SCRAWNYBOI_DIR:-~/checkers}"

RUN_TESTS=1
RUN_BENCH=0
REMOTE_CMD=""

usage() {
    cat <<EOF
Usage: $(basename "$0") [OPTIONS]

Deploy the checkers project to scrawnyboi and build natively.

Options:
  --no-test        Skip 'cargo test' on remote
  --bench          Run a 2.0s UCI startpos benchmark after building
  --cmd "<args>"   Run './target/release/checkers <args>' after building
  --host <target>  Override SSH target (default: $REMOTE_HOST; alternative: beefyboi@192.168.10.69)
  --dir <path>     Override remote directory (default: $REMOTE_DIR)
  -h, --help       Show this help
EOF
}

while [[ $# -gt 0 ]]; do
    case "$1" in
        --no-test)
            RUN_TESTS=0
            shift
            ;;
        --bench)
            RUN_BENCH=1
            shift
            ;;
        --cmd)
            REMOTE_CMD="$2"
            shift 2
            ;;
        --host)
            REMOTE_HOST="$2"
            shift 2
            ;;
        --dir)
            REMOTE_DIR="$2"
            shift 2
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

echo "==> Syncing $REPO_ROOT -> $REMOTE_HOST:$REMOTE_DIR"
ssh -o BatchMode=yes "$REMOTE_HOST" "mkdir -p $REMOTE_DIR"
rsync -az --delete \
    --exclude 'target/' \
    --exclude '.git/' \
    --exclude '__pycache__/' \
    --exclude '*.pyc' \
    --exclude 'data/' \
    --include 'nets/' \
    --include 'nets/nnue.bin' \
    --exclude 'nets/*' \
    --exclude 'tb/' \
    "$REPO_ROOT/" "$REMOTE_HOST:$REMOTE_DIR/"

REMOTE_SCRIPT="set -euo pipefail
export PATH=\"\$HOME/.cargo/bin:\$PATH\"
cd $REMOTE_DIR
"

if [[ "$RUN_TESTS" -eq 1 ]]; then
    REMOTE_SCRIPT+="echo '==> [scrawnyboi] Running cargo test...'
cargo test
"
fi

REMOTE_SCRIPT+="echo '==> [scrawnyboi] Building release binary (target-cpu=native)...'
# rsync -a preserves nnue.bin's old mtime, which can predate the remote's
# last build fingerprint and make cargo skip the embed rebuild. Touch it
# (when present) so build.rs reruns and the committed net gets embedded.
if [ -f nets/nnue.bin ]; then touch nets/nnue.bin; fi
RUSTFLAGS='-C target-cpu=native' cargo build --release
"

if [[ "$RUN_BENCH" -eq 1 ]]; then
    REMOTE_SCRIPT+="echo '==> [scrawnyboi] Running 2.0s UCI benchmark...'
printf 'uci\nisready\nposition startpos\ngo movetime 2000\nquit\n' | ./target/release/checkers
"
fi

if [[ -n "$REMOTE_CMD" ]]; then
    REMOTE_SCRIPT+="echo '==> [scrawnyboi] Running: ./target/release/checkers $REMOTE_CMD'
./target/release/checkers $REMOTE_CMD
"
fi

ssh -o BatchMode=yes "$REMOTE_HOST" "$REMOTE_SCRIPT"
echo "==> Done."
