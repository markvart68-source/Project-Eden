#!/usr/bin/env bash
# Spouštěč Project Eden (Rust) pro Ubuntu / Linux.
# Použití:  chmod +x start-ubuntu.sh && ./start-ubuntu.sh
# Volitelně: LISTEN_PORT=4242 ./start-ubuntu.sh
set -euo pipefail

cd "$(dirname "$0")"

# Rust nainstalovaný přes rustup není vždy v PATH pro neinteraktivní shell.
if [ -f "$HOME/.cargo/env" ]; then
    # shellcheck disable=SC1091
    . "$HOME/.cargo/env"
fi

BIN=""
if [ -x "./project-eden-server" ]; then
    BIN="./project-eden-server"
elif [ -x "./target/release/project-eden-server" ]; then
    BIN="./target/release/project-eden-server"
elif [ -x "./project-eden" ]; then
    # Starý název binárky serveru.
    BIN="./project-eden"
elif [ -x "./target/release/project-eden" ]; then
    BIN="./target/release/project-eden"
elif [ -x "./gameserver-reborn" ]; then
    # Starý název binárky před přejmenováním na Project Eden.
    BIN="./gameserver-reborn"
else
    if ! command -v cargo >/dev/null 2>&1; then
        echo "Chybí Rust toolchain (cargo). Nainstaluj ho příkazem:" >&2
        echo "  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh" >&2
        echo "a pak skript spusť znovu. Případně použij ./setup-ubuntu.sh" >&2
        exit 1
    fi
    echo "Sestavuji release verzi (první build může chvíli trvat)…"
    cargo build --release
    BIN="./target/release/project-eden-server"
fi

echo "Spouštím Project Eden…"
echo "Dashboard: http://localhost:${LISTEN_PORT:-4242}/dashboard"
echo "Ukončení: Ctrl+C"

# Watchdog autorestart po pádu (config auto_restart_*):
# čisté ukončení (0) zastaví, úmyslný restart (75) restartuje
# hned a nepočítá se jako pád, pád restartuje s rostoucí
# prodlevou do stropu pokusů. CLI příkaz běží jednou.
config_value() {
    grep -E "^[[:space:]]*$1[[:space:]]*=" config.toml 2>/dev/null | head -1 | cut -d= -f2- | cut -d'#' -f1 | tr -d ' "'
}
case "${1:-}" in
    status|doctor|config|backup|user|town|dlc|update|logs|crash|event|db|help|completions|--help|-h|--version|-V)
        exec "$BIN" "$@"
        ;;
esac
export PROJECT_EDEN_SUPERVISED=1
enabled="${GSR_AUTO_RESTART_ENABLED:-$(config_value auto_restart_enabled)}"
max_attempts="${GSR_AUTO_RESTART_MAX_ATTEMPTS:-$(config_value auto_restart_max_attempts)}"
delay="${GSR_AUTO_RESTART_INITIAL_DELAY_SECS:-$(config_value auto_restart_initial_delay_secs)}"
max_delay="${GSR_AUTO_RESTART_MAX_DELAY_SECS:-$(config_value auto_restart_max_delay_secs)}"
stable="${GSR_AUTO_RESTART_STABLE_SECS:-$(config_value auto_restart_stable_secs)}"
[ -n "$max_attempts" ] || max_attempts=5
[ -n "$delay" ] || delay=2
[ -n "$max_delay" ] || max_delay=60
[ -n "$stable" ] || stable=60
attempts=0
while true; do
    started=$(date +%s)
    set +e
    "$BIN" "$@"
    code=$?
    set -e
    runtime=$(( $(date +%s) - started ))
    if [ "$code" -eq 0 ]; then
        exit 0
    fi
    if [ "$code" -eq 75 ]; then
        echo "Úmyslný restart serveru, spouštím znovu…"
        attempts=0
        continue
    fi
    if [ "$enabled" = "false" ] || [ "$max_attempts" -eq 0 ]; then
        exit "$code"
    fi
    if [ "$runtime" -ge "$stable" ]; then
        attempts=0
        delay="${GSR_AUTO_RESTART_INITIAL_DELAY_SECS:-$(config_value auto_restart_initial_delay_secs)}"
        [ -n "$delay" ] || delay=2
    fi
    attempts=$((attempts + 1))
    if [ "$attempts" -gt "$max_attempts" ]; then
        echo "Server opakovaně padá ($max_attempts pokusů), autorestart vzdávám. Zkontroluj crash logy." >&2
        exit "$code"
    fi
    echo "Server spadl (exit $code), restart $attempts/$max_attempts za ${delay} s…" >&2
    sleep "$delay"
    delay=$((delay * 2))
    if [ "$delay" -gt "$max_delay" ]; then
        delay="$max_delay"
    fi
done
