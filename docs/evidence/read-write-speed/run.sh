#!/bin/bash
# Reads and appends of two commits on one Mac:
# usage docs/evidence/read-write-speed/run.sh BASE HEAD OUTPUT_DIRECTORY.
#
# It builds each commit in its own worktree, then runs the two builds in alternating pairs:
#   crc      the checksum alone, on a 280-byte and a 1 MiB frame
#   reads    readers_probe on three logs, scanning and at random, 1, 100 and 1,000 records a call
#   appends  the M1 closed loop on this Mac's drive, where each group waits for F_FULLFSYNC,
#            at 1,000, 16 and 1 callers, and the paced variant of ADR 0045
#   noflush  the same builds on a tmpfs in a Linux container, where a flush costs nothing,
#            so the time left is the processor's
#
# OUTPUT_DIRECTORY must be outside the repository: raw output never goes in it. The script
# needs Docker and the aarch64-unknown-linux-musl target (rustup target add).
set -euo pipefail
base="$(git rev-parse --verify "${1:?usage: run.sh BASE HEAD OUTPUT_DIRECTORY}^{commit}")"
head="$(git rev-parse --verify "${2:?missing head}^{commit}")"
out="${3:?missing output directory}"
mkdir -p "$out"
out="$(cd "$out" && pwd)"
work="$out/work"
data="$out/data"
mkdir -p "$work/linux" "$data"
trap 'git worktree remove --force "$work/base" 2>/dev/null; git worktree remove --force "$work/head" 2>/dev/null' EXIT
test=acceptance::evidence::measured_appends_survive_reopen
executable() {
    python3 -c 'import json,sys; print(next(x["executable"] for x in map(json.loads,open(sys.argv[1])) if x.get("executable")))' "$1"
}

{
    date -u
    echo "base=$base"
    echo "head=$head"
    rustc -Vv
    uname -a
    sw_vers
    sysctl -n machdep.cpu.brand_string hw.ncpu hw.memsize
    system_profiler SPNVMeDataType
    df "$data"
    docker version --format 'docker {{.Server.Version}} {{.Server.Os}}/{{.Server.Arch}}'
    docker info --format '{{.OperatingSystem}} kernel {{.KernelVersion}} cpus={{.NCPU}} memory={{.MemTotal}}'
    uptime
} > "$out/host.txt" 2>&1

build() { # build SIDE COMMIT
    git worktree add --quiet --detach "$work/$1" "$2"
    (
        cd "$work/$1"
        export CARGO_TARGET_DIR="$work/target-$1"
        export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER=rust-lld
        examples="-p segment-log-core --example readers_probe --example growth_probe"
        cargo build --release $examples
        cargo test -p segment-log-core --lib --release --no-run --message-format=json > "$out/build-$1.jsonl"
        cargo build --release --target aarch64-unknown-linux-musl $examples
        cargo test -p segment-log-core --lib --release --no-run --message-format=json \
            --target aarch64-unknown-linux-musl > "$out/build-linux-$1.jsonl"
    ) > "$out/build-$1.log" 2>&1
    cp "$work/target-$1/release/examples/readers_probe" "$work/$1-probe"
    cp "$(executable "$out/build-$1.jsonl")" "$work/$1-appends"
    cp "$work/target-$1/aarch64-unknown-linux-musl/release/examples/readers_probe" "$work/linux/$1-probe"
    cp "$work/target-$1/aarch64-unknown-linux-musl/release/examples/growth_probe" "$work/linux/$1-growth"
    cp "$(executable "$out/build-linux-$1.jsonl")" "$work/linux/$1-appends"
    # The checksum alone: the commit's own crc.rs, compiled into a loop.
    sed "s|CRC_RS|$work/$1/segment-log-core/src/codec/crc.rs|" > "$work/$1-crc.rs" << 'RS'
#[path = "CRC_RS"]
#[allow(dead_code)]
mod crc;
fn main() {
    let data: Vec<u8> = (0..1usize << 20).map(|i| (i * 31 % 251) as u8).collect();
    for length in [280, 1 << 20] {
        let rounds = (1usize << 31) / length;
        let started = std::time::Instant::now();
        let mut sum = 0;
        for _ in 0..rounds {
            sum ^= crc::crc32c(std::hint::black_box(&data[..length]));
        }
        let rate = (rounds * length) as f64 / started.elapsed().as_secs_f64() / 1e9;
        println!("CRC bytes={length} gb_per_s={rate:.2} sum={sum:08x}");
    }
}
RS
    rustc --edition 2024 -O -o "$work/$1-crc" "$work/$1-crc.rs" 2>> "$out/build-$1.log"
}
build base "$base"
build head "$head"
shasum -a 256 "$work"/*-probe "$work"/*-appends "$work"/linux/* > "$out/binaries.sha256"

for run in 1 2 3 4 5; do
    for side in base head; do
        "$work/$side-crc" > "$out/crc-$side-$run.log"
    done
done

# Reads. Both builds read the same three logs: the format is the same.
#   big     2,000,000 records of 1,000 streams, pipelined, so its groups are about 1 MiB
#   single  30,000 groups of one record, rolled every 1 MiB into sealed segments
#   newest  30,000 groups of one record in the newest segment
"$work/base-probe" build "$data/big" 2000000 1000 > "$out/build-big.log"
"$work/base-probe" build-single "$data/single" 30000 1048576 > "$out/build-single.log"
"$work/base-probe" build-single "$data/newest" 30000 67108864 > "$out/build-newest.log"
du -sk "$data"/* > "$out/logs.txt"
for log in big single newest; do
    ls "$data/$log" | grep -c '\.seg$' | sed "s/^/$log segments=/" >> "$out/logs.txt"
    # One discarded pass, so that the page cache holds the log.
    "$work/base-probe" run "$data/$log" 0 1 scan 3 1000 > /dev/null
done
for run in 1 2 3 4 5; do
    for log in big single newest; do
        for pattern in scan random; do
            for batch in 1 100 1000; do
                for side in base head; do
                    "$work/$side-probe" run "$data/$log" 0 1 "$pattern" 3 "$batch" \
                        > "$out/read-$log-$pattern-$batch-$side-$run.log"
                done
            done
        done
    done
done

# Appends on this Mac's drive.
appends() { # appends CASE SIDE RUN CALLERS ROUNDS [INTERVAL_US]
    env SEGMENT_LOG_EVIDENCE_DIR="$data" SEGMENT_LOG_BENCH_CALLERS="$4" SEGMENT_LOG_BENCH_ROUNDS="$5" \
        SEGMENT_LOG_DEVICE_ROUNDS=200 SEGMENT_LOG_BENCH_DEADLINE_S=900 \
        ${6:+SEGMENT_LOG_BENCH_INTERVAL_US="$6"} \
        "$work/$2-appends" --exact "$test" --nocapture > "$out/append-$1-$2-$3.log" 2>&1
}
for side in base head; do
    appends warmup "$side" 0 1000 20
done
for run in 1 2 3 4 5; do
    for side in base head; do
        uptime > "$out/load-$side-$run.txt"
        appends c1000 "$side" "$run" 1000 1000
        appends c16 "$side" "$run" 16 2000
        appends c1 "$side" "$run" 1 2000
        appends paced "$side" "$run" 1000 1000 20000
    done
done

# The same builds where a flush costs nothing: a fresh tmpfs for each run.
container() {
    docker run --rm --tmpfs /data:size=3g -v "$work/linux:/x:ro" "$@"
}
for run in 1 2 3 4 5; do
    for side in base head; do
        container alpine time -f 'ELAPSED seconds=%e' "/x/$side-probe" build /data/log 3000000 1000 \
            > "$out/noflush-build-$side-$run.log" 2>&1
        for streams in 1000 100000; do
            container alpine "/x/$side-growth" /data/log 200000 0 "$streams" 100 32 \
                > "$out/noflush-streams$streams-$side-$run.log" 2>&1
        done
        container -e SEGMENT_LOG_EVIDENCE_DIR=/data -e SEGMENT_LOG_BENCH_CALLERS=1000 \
            -e SEGMENT_LOG_BENCH_ROUNDS=1000 -e SEGMENT_LOG_DEVICE_ROUNDS=8 \
            alpine "/x/$side-appends" --exact "$test" --nocapture \
            > "$out/noflush-c1000-$side-$run.log" 2>&1
    done
done
uptime >> "$out/host.txt"

python3 "$(dirname "$0")/summarize.py" "$out" > "$out/summary.md"
cat "$out/summary.md"
