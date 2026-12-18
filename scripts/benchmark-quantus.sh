#!/bin/sh
# Alternate the order to limit temperature and clock drift between versions.
set -eu
if [ "$#" -ne 2 ]; then
    echo "Usage: $0 BASELINE_BINARY CANDIDATE_BINARY" >&2
    exit 2
fi
project=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
mkdir -p "$project/target/quantus"
logs=$(mktemp -d "$project/target/quantus/benchmark.XXXXXXXX")
echo "Logs: $logs"
run_benchmark() {
    echo "Running $1"
    env -i PATH="$PATH" HOME="$HOME" TMPDIR="${TMPDIR:-/tmp}" WGPU_BACKEND=metal \
        "$2" benchmark --duration 15 --cpu-workers 0 --gpu-devices 1 \
        --gpu-batch-size 2000000 > "$logs/$1.log" 2>&1 || {
        cat "$logs/$1.log" >&2
        exit 1
    }
    grep 'Average rate:' "$logs/$1.log"
}
run_benchmark A1 "$1"
run_benchmark B1 "$2"
run_benchmark B2 "$2"
run_benchmark A2 "$1"
LC_ALL=C awk '
    FNR == 1 { group = FILENAME ~ "/A[12].log$" ? "A" : "B" }
    /^Total hashes:/ { hashes[group] += $3; count[group]++ }
    /^Total time:/ { seconds[group] += $3 + 0 }
    END {
        for (g in hashes) {
            if (count[g] != 2 || seconds[g] <= 0) exit 1
            rate[g] = hashes[g] / seconds[g] / 1000000
        }
        if (rate["A"] <= 0 || rate["B"] <= 0) exit 1
        printf "Baseline %.3f MH/s, candidate %.3f MH/s, change %+.2f%%\n", \
            rate["A"], rate["B"], 100 * (rate["B"] / rate["A"] - 1)
    }
' "$logs"/*.log
