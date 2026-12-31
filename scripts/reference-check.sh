#!/bin/sh
# Replay Touchline's reference runs and report any that changed (AGENTS.md).
# A change is not always a bug: a deliberate rules change moves a hash, and then the
# expected value below and AGENTS.md must be updated together, with the reason in the
# commit. Usage: scripts/reference-check.sh [path-to-sim-cli]
set -u
cd "$(dirname "$0")/.."

# name | sim-cli new flags | expected hash
REFERENCES='default||8605f5b555f2ae859d0640177d51cb42
no-sackings|--no-sackings|5125d35fa448f114c54a1e2cd8274b93
no-morale|--no-sackings --no-morale|7a48a62ec1c267697270f72bb8a2a223
no-training|--no-sackings --no-training|775524c2169ddb49812bc4cd13a2d62d
discipline only|--no-sackings --no-training --no-morale|d824b18a75042b87a3d56619cd0abaca
m3 (no training, no discipline)|--no-sackings --no-training --no-discipline|5b4c763ef5ae7c78af736f9dd61bb6ce'
V2_MATCH=33be51aaf6f37a4313f8541bfa85cd5e

cli=${1:-}
if [ -z "$cli" ] && ! command -v cargo >/dev/null 2>&1; then
    # Shells that skip the rustup profile: use the stable toolchain directly.
    for bin in "$HOME/.cargo/bin" "$HOME"/.rustup/toolchains/stable-*/bin; do
        [ -x "$bin/cargo" ] && PATH="$bin:$PATH" && break
    done
fi
if [ -z "$cli" ]; then
    cargo build --locked -q -p sim-cli || exit 2
    cli=target/debug/sim-cli
fi
if command -v md5 >/dev/null 2>&1; then digest() { md5 -q; }; else digest() { md5sum | cut -d' ' -f1; }; fi

dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
changed=0
report() { # name expected actual
    if [ "$2" = "$3" ]; then
        printf 'ok       %-34s %s\n' "$1" "$3"
    else
        printf 'CHANGED  %-34s %s (expected %s)\n' "$1" "$3" "$2"
        changed=1
    fi
}

echo "$REFERENCES" > "$dir/list"
n=0
while IFS='|' read -r name flags expected; do
    n=$((n + 1))
    save="$dir/career-$n.sqlite"
    # shellcheck disable=SC2086
    if "$cli" new --pack premier-league --club ARS --seed 1 $flags --out "$save" >/dev/null \
        && "$cli" advance "$save" >/dev/null \
        && "$cli" lineup "$save" --auto >/dev/null \
        && "$cli" advance "$save" --until full-time >/dev/null \
        && "$cli" advance "$save" >/dev/null; then
        report "career: $name" "$expected" "$("$cli" hash "$save")"
    else
        printf 'FAILED   career: %s (see the command output above)\n' "$name"
        changed=1
    fi
done < "$dir/list"
report "v2 match" "$V2_MATCH" "$("$cli" v2 match | digest)"

[ "$changed" -eq 0 ] && echo "All reference runs match." || echo "Reference runs changed: see above."
exit "$changed"
