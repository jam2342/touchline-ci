#!/bin/sh
# Replay Touchline's reference runs and report any that changed (AGENTS.md).
# A change is not always a bug: a deliberate rules change moves a hash, and then the
# expected value below and AGENTS.md must be updated together, with the reason in the
# commit. Usage: scripts/reference-check.sh [path-to-sim-cli]
set -u
cd "$(dirname "$0")/.."

# name | sim-cli new flags | expected hash
REFERENCES='default||a4cca93b93821fa906b3d63217c87bc2
no-sackings|--no-sackings|51b4891970fa74a76946e1c09344b6f2
no-morale|--no-sackings --no-morale|d7919596f746938b9fb998363529f8af
no-training|--no-sackings --no-training|fb225a8857f493d92930c37ec3f154c0
discipline only|--no-sackings --no-training --no-morale|ccd19e3b4d9d8680de538b7eb069afe2
m3 (no training, no discipline)|--no-sackings --no-training --no-discipline|3d1c59ac531ae176a5a3caef4d27fbb2'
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
