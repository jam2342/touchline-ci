#!/usr/bin/env bash
# shard.sh K N: the K-th of N equal parts of the tests. Every ordinary test is in exactly
# one part, and so is every long one (the ignored soaks gates.sh runs; `diag_` tests only
# print). Which part a test is in depends on its place in the list alone.
set -euo pipefail
cd "$(dirname "$0")/../.."
k=$1 n=$2
chmod +x out/*
part() { awk -v k="$k" -v n="$n" 'NR % n == k'; }
names() { "$1" --list --format terse "${@:2}" 2>/dev/null | sed -n 's/: test$//p'; }
soaks() {
    names out/sim_core --ignored | grep -v diag_ | sed 's/^/core /'
    names out/sim_store --ignored | grep -v diag_ | sed 's/^/store /'
}
failed=0
# The names come by `< <(...)`, never down a pipe: the last part of a pipe runs in a shell
# of its own, and `failed` would be lost with it.
run() { # program, --ignored or nothing; the names on stdin
    local program=$1 list=(); shift
    mapfile -t list
    [ ${#list[@]} -gt 0 ] || return 0
    "$program" --exact "$@" "${list[@]}" || failed=1
}
soaks | part > /tmp/long
run out/sim_core --ignored < <(sed -n 's/^core //p' /tmp/long)
run out/sim_store --ignored < <(sed -n 's/^store //p' /tmp/long)
# The ordinary tests are the whole list less the ignored ones.
for name in sim_core sim_store; do
    run out/$name < <(comm -23 <(names out/$name | sort) <(names out/$name --ignored | sort) | part)
done
echo "part $k of $n: failed=$failed ($(wc -l < /tmp/long) long tests)"
exit $failed
