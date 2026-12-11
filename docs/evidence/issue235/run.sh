#!/usr/bin/env bash
# Issue 235: does a group flush cost more because the segment file grows with every append?
#
#   docs/evidence/issue235/run.sh OUT_DIR [LAYER...]
#
# Three fio jobs (scripts/m7/flush-jobs: append, rewrite, reserved) at 16 KiB and 256 KiB a write,
# in rotation, on each layer:
#
#   host      the host's filesystem, where a log in an application's process runs
#   sparse    the guest of ADR 0059 on a new volume image, as scripts/m7/fc-server makes it: the
#             host has no blocks for it, so a first write in the guest also allocates on the host
#   written   the same guest on an image with every block written, so only the guest's ext4 allocates
#
# The default is all three. The guest layers need root, /dev/kvm and what scripts/m7/setup.sh needs;
# scripts/m7-session.sh bootstrap installs it. fc-server refuses a host other than the one pinned
# in scripts/m7/fingerprint: pin it with `scripts/m7-session.sh pin`, or set M7_HOST_CHECK=0 for a
# rehearsal.
#
# OUT_DIR must be outside the repository. The files go under M7_WORK (default /tmp), which must be
# the filesystem under test, and need 10 GB. ISSUE235_SMALL=1 shrinks every size to check the
# tooling; its numbers are not evidence.
set -euo pipefail
out=${1:?usage: run.sh OUT_DIR [LAYER...]}
shift
[ $# -gt 0 ] || set -- host sparse written
layers=("$@")
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../../.." && pwd)
mkdir -p "$out"
out=$(cd "$out" && pwd)
guest=no
for layer in "${layers[@]}"; do
	case $layer in host) ;; sparse | written) guest=yes ;; *) echo "run.sh: unknown layer $layer" >&2; exit 64 ;; esac
done
if [ "$guest" = yes ]; then
	# shellcheck source=../../../scripts/m7/setup.sh
	source "$repo/scripts/m7/setup.sh" >"$out/setup.log"
fi
work=$(mktemp -d "${M7_WORK:-/tmp}/issue235-XXXX")
trap 'rm -rf "$work"' EXIT

if [ -n "${ISSUE235_SMALL:-}" ]; then
	reps=2 image=256M writes_16384=200 writes_262144=100
else
	reps=5 image=4G writes_16384=20000 writes_262144=4000
fi

{
	date -u
	echo "commit $(git -C "$repo" rev-parse HEAD)"
	git -C "$repo" status --porcelain
	echo "small=${ISSUE235_SMALL:-0} layers=${layers[*]} reps=$reps image=$image writes_16384=$writes_16384 writes_262144=$writes_262144 host_check=${M7_HOST_CHECK:-1}"
	uname -a
	cat /etc/os-release
	echo "virt $(systemd-detect-virt 2>/dev/null || true)"
	lscpu
	fio --version
	findmnt -T "$work"
	source=$(findmnt -no SOURCE -T "$work" | tail -n 1)
	dumpe2fs -h "$source" 2>/dev/null || true
	lsblk -o NAME,TYPE,SIZE,ROTA,MODEL,MOUNTPOINTS || true
	nvme list 2>/dev/null || true # the drive's model and firmware
	for q in /sys/block/nvme*/queue; do [ ! -e "$q" ] || echo "$q write_cache=$(cat "$q/write_cache") scheduler=$(cat "$q/scheduler")"; done
	uptime
} >"$out/host.txt" 2>&1

# mkfs leaves inode tables to a kernel thread that writes in the background.
for _ in $(seq 1 90); do pgrep ext4lazyinit >/dev/null || break; sleep 10; done
! pgrep ext4lazyinit >/dev/null || echo "ext4lazyinit still runs" | tee -a "$out/host.txt"

if [ "$guest" = yes ]; then
	# The guest's own background initialization is off, so it runs in no job.
	truncate -s "$image" "$work/template.img"
	/sbin/mkfs.ext4 -q -F -E lazy_itable_init=0,lazy_journal_init=0 "$work/template.img"
fi
blocks() { echo $(($(stat -c '%b * %B' "$1"))); }

guest_job() { # guest_job LAYER JOB BYTES WRITES: one job in a new guest on a new image
	local dir=$work/guest how=always
	[ "$1" = sparse ] || how=never
	rm -rf "$dir"
	mkdir "$dir"
	cp --sparse="$how" "$work/template.img" "$dir/log.img"
	sync
	"$repo/scripts/m7/flush-jobs" "$dir" settle # a written image is 4 GB, a sparse one almost nothing
	local before
	before=$(blocks "$dir/log.img")
	if [ "$1" = written ] && [ "$before" -lt "$(stat -c %s "$dir/log.img")" ]; then
		echo "run.sh: the written image has holes" >&2
		return 1
	fi
	# fc-server becomes the VMM, so the limit ends a guest that hangs.
	M7_VCPUS=${M7_VCPUS:-1} timeout 1800 "$repo/scripts/m7/fc-server" --dir "$dir/log" --flush-jobs "$2" "$3" "$4" || true
	sync
	grep "^m7: \(fs\|write_cache\|kernel\|drift\)" "$dir/console.log" | sort -u >>"$out/guest.txt" || true
	local line
	line=$(tr -d '\r' <"$dir/console.log" | sed -n 's/^m7: \(FLUSH .*\)/\1/p')
	if [ -z "$line" ]; then
		cp "$dir/console.log" "$out/failed-console.log"
		echo "run.sh: no FLUSH line from the guest, see $out/failed-console.log" >&2
		return 1
	fi
	echo "$line image_allocated_before=$before image_allocated_after=$(blocks "$dir/log.img")"
}

: >"$out/results.txt"
jobs=(append rewrite reserved)
for rep in $(seq "$reps"); do
	for layer in "${layers[@]}"; do
		for bytes in 16384 262144; do
			writes=writes_$bytes
			for k in 0 1 2; do
				job=${jobs[(k + rep - 1) % 3]}
				python3 "$repo/scripts/m1-quiet.py" "$out/load.txt"
				if [ "$layer" = host ]; then
					line=$("$repo/scripts/m7/flush-jobs" "$work" "$job" "$bytes" "${!writes}")
				else
					line=$(guest_job "$layer" "$job" "$bytes" "${!writes}")
				fi
				echo "layer=$layer rep=$rep $line" | tee -a "$out/results.txt"
			done
		done
	done
done
uptime >>"$out/host.txt"
[ ! -e "$out/guest.txt" ] || sort -u -o "$out/guest.txt" "$out/guest.txt"

python3 "$here/summarize.py" "$out" | tee "$out/summary.md"
