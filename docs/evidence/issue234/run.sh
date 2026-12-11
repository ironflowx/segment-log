#!/usr/bin/env bash
# Issue 234: how long open takes when the newest segment holds one-record groups, and how much of
# that is its scan's reads. Linux only.
#
#   docs/evidence/issue234/run.sh OUT_DIR
#
#   open     the open-time target's conditions (docs/prd.md): 100 sealed 64 MiB segments and a
#            4 MiB active segment, warm. One log has 1,000-record groups in the active segment, as
#            the M4 gate builds it, and the other has one-record groups. Cold too, with root.
#   split    one caller's log in one segment of 4, 16 and 60 MiB: each open as it ships, then with
#            every storage call timed.
#
# OUT_DIR must be outside the repository. The logs go under SEGMENT_LOG_EVIDENCE_DIR (default
# /tmp), which must be on the drive under test and needs 16 GB. ISSUE234_SMALL=1 shrinks every size
# to check the tooling; its numbers are not evidence.
set -euo pipefail
out=${1:?usage: run.sh OUT_DIR}
cd "$(dirname "$0")/../../.."
[ "$(uname -s)" = Linux ] || { echo "run.sh: Linux only" >&2; exit 1; }
[ ! -f "$HOME/.cargo/env" ] || . "$HOME/.cargo/env"
mkdir -p "$out"
out=$(cd "$out" && pwd)
data=$(mktemp -d "${SEGMENT_LOG_EVIDENCE_DIR:-/tmp}/issue234-XXXX")
trap 'rm -rf "$data"' EXIT
unset SEGMENT_LOG_BENCH_INTERVAL_US SEGMENT_LOG_BENCH_STORAGE SEGMENT_LOG_BENCH_CPU \
	SEGMENT_LOG_TEST_ROLL_BYTES SEGMENT_LOG_TEST_READ_WINDOW SEGMENT_LOG_PIPELINE_OUT SEGMENT_LOG_GROUPS_OUT

if [ -n "${ISSUE234_SMALL:-}" ]; then
	sealed=2 roll=1048576 active=262144 sizes=(262144 524288) reps=2 opens=3 device=20
else
	sealed=100 roll=67108864 active=4194304 sizes=(4194304 16777216 62914560) reps=5 opens=5 device=1000
fi

{
	date -u
	echo "commit $(git rev-parse HEAD)"
	git status --porcelain
	echo "small=${ISSUE234_SMALL:-0} sealed=$sealed roll=$roll active=$active sizes=${sizes[*]} reps=$reps opens=$opens"
	rustc -Vv
	uname -a
	cat /etc/os-release
	echo "virt $(systemd-detect-virt 2>/dev/null || true)"
	lscpu
	free -b
	findmnt -T "$data"
	lsblk -o NAME,TYPE,SIZE,ROTA,MODEL,MOUNTPOINTS || true
	nvme list 2>/dev/null || true # the drive's model and firmware
	uptime
} >"$out/host.txt" 2>&1

cargo build --release -p segment-log-core --example sealed_probe --message-format=json >"$out/probe.jsonl"
cargo test -p segment-log-core --lib --release --no-run --message-format=json >"$out/harness.jsonl"
executable() { python3 -c 'import json,sys; print(next(x["executable"] for x in map(json.loads,open(sys.argv[1])) if x.get("executable")))' "$1"; }
probe=$(executable "$out/probe.jsonl")
harness=$(executable "$out/harness.jsonl")
sha256sum "$probe" "$harness" | tee "$out/binaries.sha256"

cold=no
[ ! -w /proc/sys/vm/drop_caches ] || cold=yes
echo "cold_opens=$cold" >>"$out/host.txt"

echo "== open: $sealed sealed segments and a $active-byte active segment"
for group in 1000 1; do
	"$probe" build "$data/group-$group" keyed "$sealed" "$roll" "$active" "$group" | tee "$out/build-$group.log"
	"$probe" open "$data/group-$group" warm 1 >/dev/null # not reported: it fills the page cache
done
for rep in $(seq "$reps"); do
	for group in 1000 1; do
		python3 scripts/m1-quiet.py "$out/load.txt"
		"$probe" open "$data/group-$group" warm "$opens" >"$out/open-$group-warm-$rep.log"
	done
done
# Cold runs go last, because dropping the page cache ends the warm state of both logs.
if [ "$cold" = yes ]; then
	for rep in $(seq "$reps"); do
		for group in 1000 1; do
			python3 scripts/m1-quiet.py "$out/load.txt"
			"$probe" open "$data/group-$group" cold "$opens" >"$out/open-$group-cold-$rep.log"
		done
	done
fi
rm -rf "$data"/group-*

# One caller's group frame is 336 bytes after a 64-byte header, so the rounds give the size. The
# summary checks that the log is one segment, whose frames are then its records.
echo "== split: one segment of ${sizes[*]} bytes"
for size in "${sizes[@]}"; do
	python3 scripts/m1-quiet.py "$out/load.txt"
	SEGMENT_LOG_EVIDENCE_DIR=$data SEGMENT_LOG_BENCH_CALLERS=1 \
		SEGMENT_LOG_BENCH_ROUNDS=$(((size - 64 + 335) / 336)) SEGMENT_LOG_DEVICE_ROUNDS=$device \
		SEGMENT_LOG_BENCH_REOPENS=$((reps * opens)) SEGMENT_LOG_BENCH_DEADLINE_S=7200 \
		"$harness" --exact acceptance::evidence::measured_appends_survive_reopen --nocapture \
		>"$out/split-$size.log"
done
uptime >>"$out/host.txt"

python3 docs/evidence/issue234/summarize.py "$out" | tee "$out/summary.md"
