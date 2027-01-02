#!/usr/bin/env bash
# Starts, stops, and checks a local standalone LEZ v0.4.1 sequencer, funded test wallet, and Logos Storage node.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
CONFIG_FILE="$SCRIPT_DIR/localnet-sequencer.json"
FUNDING_PK="2e03b2eff5a45478e7e79668d2a146cf2c5c7925bce927f2b1c67f2ab4fc0d26"
ACCT1_SECRET="10a26a9aec7d34b82364eeae45c5294dbb0a764b000b94eeb9b58511dc487c4d"
ACCT1_ID="7VDm7YRPvimbZgCzuFqCGf6RwPsTV3XY5W9DzT71oain"
ACCT2_SECRET="717940b1cc55e5d6b2066dbf1d9a3f26f212f4db08d02388177fcfedd8a9be1b"
ACCT2_ID="6AtC7ekAeMXh9QgiBoUnsb69SVEnCy9DMhCy4nmJDbkh"
STORAGE_IMAGE="logosstorage/logos-storage-nim:latest"

DIR="/tmp/lez-registry-localnet"
RPC_PORT="3040"
METRICS_PORT="9040"
STORAGE_PORT="8080"
NO_STORAGE=0
STORAGE_FALLBACK=0

usage() {
  cat <<'EOF'
Usage: localnet.sh <start|stop|status|env> [options]

Options:
  --dir <path>         State directory (default: /tmp/lez-registry-localnet)
  --rpc-port <port>    Sequencer JSON-RPC port (default: 3040)
  --metrics-port <p>   Sequencer metrics port (default: 9040)
  --storage-port <p>   Logos Storage REST port (default: 8080)
  --no-storage         Do not start Logos Storage Docker container
  --storage-fallback   Fall back to LEZ_STORAGE_DIR if Docker storage fails to start
  -h, --help           Show this help
EOF
}

if [ $# -lt 1 ]; then
  usage >&2
  exit 2
fi

CMD="$1"
shift

while [ $# -gt 0 ]; do
  case "$1" in
    --dir) DIR="$2"; shift 2 ;;
    --rpc-port) RPC_PORT="$2"; shift 2 ;;
    --metrics-port) METRICS_PORT="$2"; shift 2 ;;
    --storage-port) STORAGE_PORT="$2"; shift 2 ;;
    --no-storage) NO_STORAGE=1; shift ;;
    --storage-fallback) STORAGE_FALLBACK=1; shift ;;
    -h|--help) usage; exit 0 ;;
    *) echo "Unknown argument: $1" >&2; usage >&2; exit 2 ;;
  esac
done

stop_localnet() {
  if [ -f "$DIR/sequencer.pid" ]; then
    local pid
    pid="$(cat "$DIR/sequencer.pid" 2>/dev/null || true)"
    if [ -n "$pid" ] && kill -0 "$pid" 2>/dev/null; then
      kill "$pid" 2>/dev/null || true
      for _ in $(seq 1 20); do
        kill -0 "$pid" 2>/dev/null || break
        sleep 0.25
      done
      if kill -0 "$pid" 2>/dev/null; then
        kill -9 "$pid" 2>/dev/null || true
      fi
    fi
    rm -f "$DIR/sequencer.pid"
  fi

  if [ -f "$DIR/storage.container" ]; then
    local cname
    cname="$(cat "$DIR/storage.container" 2>/dev/null || true)"
    if [ -n "$cname" ] && command -v docker >/dev/null 2>&1; then
      docker rm -f "$cname" >/dev/null 2>&1 || true
    fi
    rm -f "$DIR/storage.container"
  fi
}

wait_for_http() {
  local url="$1"
  local timeout_secs="$2"
  local elapsed=0
  while [ "$elapsed" -lt "$timeout_secs" ]; do
    if command -v curl >/dev/null 2>&1; then
      if curl -fsS "$url" >/dev/null 2>&1; then
        return 0
      fi
    elif command -v python3 >/dev/null 2>&1; then
      if python3 -c "import urllib.request, sys; urllib.request.urlopen(sys.argv[1], timeout=2).read()" "$url" >/dev/null 2>&1; then
        return 0
      fi
    fi
    sleep 1
    elapsed=$((elapsed + 1))
  done
  return 1
}

start_localnet() {
  command -v sequencer_service >/dev/null 2>&1 || { echo "ERROR: sequencer_service not found in PATH" >&2; exit 1; }
  command -v wallet >/dev/null 2>&1 || { echo "ERROR: wallet not found in PATH" >&2; exit 1; }
  [ -f "$CONFIG_FILE" ] || { echo "ERROR: missing $CONFIG_FILE" >&2; exit 1; }

  stop_localnet
  mkdir -p "$DIR"
  rm -rf "$DIR/sequencer_home" "$DIR/wallet_home" "$DIR/storage_dir" "$DIR/sequencer.log" "$DIR/env.sh"

  trap 'stop_localnet' ERR INT TERM

  echo "Setting up standalone sequencer in $DIR/sequencer_home..."
  sequencer_service setup "$DIR/sequencer_home" \
    --config "$CONFIG_FILE" \
    --funding-public-key "$FUNDING_PK" \
    --create-channel

  echo "Starting standalone sequencer on 127.0.0.1:$RPC_PORT (metrics 127.0.0.1:$METRICS_PORT)..."
  sequencer_service start "$DIR/sequencer_home" \
    --rpc-listen-address "127.0.0.1:$RPC_PORT" \
    --metrics-listen-address "127.0.0.1:$METRICS_PORT" \
    >"$DIR/sequencer.log" 2>&1 &
  local seq_pid=$!
  echo "$seq_pid" > "$DIR/sequencer.pid"

  mkdir -p "$DIR/wallet_home"
  cat > "$DIR/wallet_home/wallet_config.json" <<EOF
{
  "sequencer": {
    "sequencer_addr": "http://127.0.0.1:$RPC_PORT"
  },
  "seq_poll_timeout": "30s",
  "seq_tx_poll_max_blocks": 15,
  "seq_poll_max_retries": 10,
  "seq_block_poll_max_amount": 100
}
EOF

  export LEE_WALLET_HOME_DIR="$DIR/wallet_home"
  export LEE_WALLET_PASSWORD=""

  echo "Waiting for sequencer health check..."
  local ready=0
  for _ in $(seq 1 30); do
    if ! kill -0 "$seq_pid" 2>/dev/null; then
      echo "ERROR: sequencer_service exited early. Log tail:" >&2
      tail -n 40 "$DIR/sequencer.log" >&2 || true
      exit 1
    fi
    if wallet check-health >/dev/null 2>&1; then
      ready=1
      break
    fi
    sleep 1
  done
  if [ "$ready" -ne 1 ]; then
    echo "ERROR: sequencer_service did not become ready within 30s. Log tail:" >&2
    tail -n 40 "$DIR/sequencer.log" >&2 || true
    stop_localnet
    exit 1
  fi

  echo "Importing funded genesis accounts (acct1, acct2)..."
  wallet account import public --secret "$ACCT1_SECRET" >/dev/null
  wallet account label --account-id "Public/$ACCT1_ID" --label acct1 >/dev/null
  wallet account import public --secret "$ACCT2_SECRET" >/dev/null
  wallet account label --account-id "Public/$ACCT2_ID" --label acct2 >/dev/null

  local storage_env_line=""
  if [ "$NO_STORAGE" -eq 0 ]; then
    local cname="lez-reg-storage-$$-$STORAGE_PORT"
    local docker_err=""
    if command -v docker >/dev/null 2>&1; then
      if docker_err="$(docker run -d --rm \
        --name "$cname" \
        -p "127.0.0.1:$STORAGE_PORT:8080" \
        "$STORAGE_IMAGE" \
        storage --api-bindaddr=0.0.0.0 --api-port=8080 --nat=extip:127.0.0.1 2>&1 >/dev/null)"; then
        echo "$cname" > "$DIR/storage.container"
        echo "Waiting for Logos Storage REST API on 127.0.0.1:$STORAGE_PORT..."
        if wait_for_http "http://127.0.0.1:$STORAGE_PORT/api/storage/v1/data" 30; then
          storage_env_line=$'export LOGOS_STORAGE_URL="http://127.0.0.1:'"$STORAGE_PORT"$'"\nunset LEZ_STORAGE_DIR'
        else
          echo "WARNING: Logos Storage container did not answer within 30s." >&2
          docker rm -f "$cname" >/dev/null 2>&1 || true
          rm -f "$DIR/storage.container"
          if [ "$STORAGE_FALLBACK" -eq 1 ]; then
            mkdir -p "$DIR/storage_dir"
            storage_env_line=$'export LEZ_STORAGE_DIR="'"$DIR"$'/storage_dir"\nunset LOGOS_STORAGE_URL'
            echo "Falling back to local directory storage: $DIR/storage_dir" >&2
          else
            stop_localnet
            exit 1
          fi
        fi
      elif [ "$STORAGE_FALLBACK" -eq 1 ]; then
        echo "WARNING: docker run failed: $docker_err" >&2
        mkdir -p "$DIR/storage_dir"
        storage_env_line=$'export LEZ_STORAGE_DIR="'"$DIR"$'/storage_dir"\nunset LOGOS_STORAGE_URL'
        echo "Docker storage unavailable; falling back to local directory storage: $DIR/storage_dir" >&2
      else
        echo "ERROR: failed to start Docker container $STORAGE_IMAGE: $docker_err (pass --no-storage or --storage-fallback)" >&2
        stop_localnet
        exit 1
      fi
    elif [ "$STORAGE_FALLBACK" -eq 1 ]; then
      mkdir -p "$DIR/storage_dir"
      storage_env_line=$'export LEZ_STORAGE_DIR="'"$DIR"$'/storage_dir"\nunset LOGOS_STORAGE_URL'
      echo "Docker unavailable; falling back to local directory storage: $DIR/storage_dir" >&2
    else
      echo "ERROR: docker not found for $STORAGE_IMAGE (pass --no-storage or --storage-fallback)" >&2
      stop_localnet
      exit 1
    fi
  else
    mkdir -p "$DIR/storage_dir"
    storage_env_line=$'export LEZ_STORAGE_DIR="'"$DIR"$'/storage_dir"\nunset LOGOS_STORAGE_URL'
  fi

  cat > "$DIR/env.sh" <<EOF
export LEZ_SEQUENCER_URL="http://127.0.0.1:$RPC_PORT"
export LEE_WALLET_HOME_DIR="$DIR/wallet_home"
export LEE_WALLET_PASSWORD=""
export LEZ_FEE_PAYER="$ACCT1_ID"
export LEZ_THIRD_PARTY_AUTHOR="$ACCT2_ID"
$storage_env_line
EOF

  trap - ERR INT TERM

  echo "Localnet ready. Source env with:"
  echo "  source $DIR/env.sh"
}

status_localnet() {
  if [ -f "$DIR/sequencer.pid" ]; then
    local pid
    pid="$(cat "$DIR/sequencer.pid" 2>/dev/null || true)"
    if [ -n "$pid" ] && kill -0 "$pid" 2>/dev/null; then
      echo "sequencer: running (pid $pid)"
      if [ -f "$DIR/wallet_home/wallet_config.json" ]; then
        if LEE_WALLET_HOME_DIR="$DIR/wallet_home" LEE_WALLET_PASSWORD="" wallet check-health >/dev/null 2>&1; then
          echo "sequencer health: ok"
        else
          echo "sequencer health: unreachable"
        fi
      fi
    else
      echo "sequencer: not running (stale pid $pid)"
    fi
  else
    echo "sequencer: stopped"
  fi

  if [ -f "$DIR/storage.container" ]; then
    local cname
    cname="$(cat "$DIR/storage.container" 2>/dev/null || true)"
    if [ -n "$cname" ] && command -v docker >/dev/null 2>&1 && docker inspect "$cname" >/dev/null 2>&1; then
      echo "storage: running (container $cname)"
    else
      echo "storage: not running (stale container $cname)"
    fi
  else
    echo "storage: not managed"
  fi
}

case "$CMD" in
  start) start_localnet ;;
  stop) stop_localnet; echo "Localnet stopped ($DIR)" ;;
  status) status_localnet ;;
  env)
    [ -f "$DIR/env.sh" ] || { echo "ERROR: $DIR/env.sh not found (run start first)" >&2; exit 1; }
    cat "$DIR/env.sh"
    ;;
  *) echo "Unknown command: $CMD" >&2; usage >&2; exit 2 ;;
esac
