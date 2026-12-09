# Read and write speed: held frames, runs, read handles, the CRC instruction and the writer's maps

Question: the owner asked for reads and appends ten times faster. How much faster are they at the change than at `c4f6c0e`, and what limits each?

**Reads: ten times and more for a reader that pages through large groups, 1.8 to 5.6 times for the other shapes, and no change for one record of the newest segment. Appends: no.** On this Mac a group's flush is 3.9 ms, and the flushes are 69% of an append run. An acknowledgment waits for that flush (I1), so no change to the code can give ten times. The changes cut the writer's processor time for each group, which shows only where the flush costs nothing or a segment holds very many streams.

## What ran

[run.sh](run.sh) builds two commits in their own worktrees and runs the two builds in alternating pairs, five pairs of each case. [summarize.py](summarize.py) turns the output into the tables below. Each cell is the median of five runs with their range.

- **Base:** `c4f6c0e`, `main`.
- **Head:** `8cbb9bd`, the change: the held frame, runs and read handles of [ADR 0074](../../decisions/0074-reads-reuse-the-frame-the-run-and-the-handle-they-last-used.md), the CRC instruction of [ADR 0075](../../decisions/0075-crc-32c-uses-the-processors-instruction-behind-one-unsafe-call.md), and the writer's map changes. Later commits on the branch change tests, comments, the place of one lint attribute and documents, and no code that a release build compiles differently.

```sh
bash docs/evidence/read-write-speed/run.sh c4f6c0e 8cbb9bd OUTPUT_DIRECTORY
```

The cases:

- **Checksum.** Each commit's own `codec/crc.rs`, compiled into a loop over one buffer.
- **Reads.** `readers_probe run LOG 0 1 scan|random 3 BATCH`: one reader on a `SegmentLog` with no appender, for 3 s, taking `BATCH` records a call. Both builds read the same three logs, which the base build wrote. One discarded pass first puts each log in the page cache.
  - `big`: 2,000,000 records of 256 bytes over 1,000 streams, appended through a window of pending submits, so a group frame is about 1 MiB and holds about 3,400 records. 9 segments, 581 MiB.
  - `single`: 30,000 groups of one record, rolled every 1 MiB. 10 segments, 18 MiB.
  - `newest`: 30,000 groups of one record in one segment, the newest. 10 MiB.
- **Appends on the drive.** `acceptance::evidence::measured_appends_survive_reopen`, the M1 closed loop, with the default options: 1,000 callers for 1,000 rounds, 16 callers for 2,000 and 1 caller for 2,000, then 1,000 callers paced at 50,000 records/s ([ADR 0045](../../decisions/0045-latency-target-is-measured-at-a-paced-rate.md)). `SEGMENT_LOG_DEVICE_ROUNDS=200`.
- **Appends without the flush.** The Linux builds of the same commits in an `alpine` container, with the log on a fresh tmpfs for each run. A flush returns at once there, so the time left is the processor's. `readers_probe build LOG 3000000 1000` is one caller with a window of pending submits. `growth_probe LOG 200000 0 STREAMS 100 32` is one caller that waits for each group of 100 records, with zero linger. The closed loop is the test above.

## Host

2026-12-09. An Apple M4 Mac mini: 10 cores, 24 GiB, macOS 27.2.1 (Darwin 27.2.0). The logs were on APFS on the internal drive, an `APPLE SSD AP0512Z`, firmware 241.40.4. On macOS `File::sync_data` is `F_FULLFSYNC`. rustc 1.100.0. The container ran in OrbStack (Docker 29.8.2) on a Linux 7.2.12 guest with 10 processors and 11.7 GiB.

The host was not isolated. A desktop session was open, and an agent session read source files during the read cases. The 1-, 5- and 15-minute load averages were 6.21, 3.12 and 2.80 when the run began, just after a test run, and the builds took its first minutes. They were 5.53, 12.50 and 10.16 when it ended; the append cases' 1,000 caller threads raise them. The pairs alternate, so a disturbance reaches both builds.

A Mac and a container settle no latency bound and no PRD target. The verdict below holds on this host.

## Checksum alone

| Frame | Base, GB/s | Head, GB/s | Head against base |
|---|---|---|---|
| 280 bytes | 2.58 (2.56–2.58) | 17.59 (16.72–17.72) | 6.82× |
| 1 MiB | 7.66 (7.65–7.67) | 30.15 (29.41–30.36) | 3.94× |

## Reads

Records per second:

| Log, pattern, records a call | Base | Head | Head against base |
|---|---|---|---|
| big, scan, 1 | 5,888 (5,737–6,112) | 4,681,282 (4,518,306–4,735,692) | 795× |
| big, scan, 100 | 602,810 (601,313–608,102) | 11,798,506 (11,665,909–12,067,389) | 19.6× |
| big, scan, 1,000 | 3,699,645 (3,663,912–3,761,107) | 12,164,678 (11,759,789–12,274,538) | 3.29× |
| big, random, 1 | 5,738 (5,694–5,798) | 12,544 (12,469–12,676) | 2.19× |
| big, random, 100 | 535,626 (530,004–545,897) | 1,139,711 (1,124,830–1,160,362) | 2.13× |
| big, random, 1,000 | 3,426,605 (3,375,488–3,470,324) | 6,148,005 (6,008,136–6,165,163) | 1.79× |
| single, scan, 1 | 71,068 (70,666–72,049) | 253,713 (251,831–258,186) | 3.57× |
| single, scan, 100 | 2,166,944 (2,151,558–2,202,821) | 5,592,405 (5,479,628–5,665,293) | 2.58× |
| single, scan, 1,000 | 3,013,759 (3,008,760–3,062,131) | 7,174,985 (7,111,093–7,285,698) | 2.38× |
| single, random, 1 | 69,707 (69,343–70,922) | 184,854 (183,132–187,267) | 2.65× |
| single, random, 100 | 2,152,494 (2,140,453–2,188,653) | 5,267,100 (5,221,761–5,323,014) | 2.45× |
| single, random, 1,000 | 3,067,979 (3,056,536–3,114,845) | 7,301,137 (7,119,098–7,382,360) | 2.38× |
| newest, scan, 1 | 1,237,886 (1,219,359–1,252,077) | 1,240,233 (1,230,526–1,257,555) | 1.00× |
| newest, scan, 100 | 1,477,983 (1,469,107–1,495,936) | 7,979,760 (7,913,792–8,054,401) | 5.40× |
| newest, scan, 1,000 | 1,501,244 (1,494,948–1,529,062) | 8,360,188 (8,258,528–8,403,648) | 5.57× |
| newest, random, 1 | 1,190,285 (1,176,619–1,205,682) | 1,193,350 (1,155,435–1,198,108) | 1.00× |
| newest, random, 100 | 1,481,098 (1,471,212–1,489,160) | 8,021,108 (7,916,825–8,112,098) | 5.42× |
| newest, random, 1,000 | 1,503,363 (1,492,304–1,515,945) | 8,311,729 (8,052,925–8,414,457) | 5.53× |

Microseconds for one call, p50 and p99:

| Log, pattern, records a call | Base p50 | Head p50 | Base p99 | Head p99 |
|---|---|---|---|---|
| big, scan, 1 | 193.5 (189.0–196.1) | 0.1 (0.1–0.1) | 204.3 (202.3–209.2) | 0.2 (0.2–0.2) |
| big, scan, 100 | 182.8 (181.0–183.5) | 3.5 (3.5–3.6) | 288.8 (287.1–289.1) | 103.4 (101.5–103.7) |
| big, scan, 1,000 | 228.5 (226.8–231.0) | 36.9 (35.5–42.3) | 336.5 (333.1–337.3) | 146.2 (146.0–149.8) |
| big, random, 1 | 199.7 (196.5–200.7) | 92.0 (91.0–92.3) | 230.6 (229.6–232.6) | 109.8 (106.4–111.6) |
| big, random, 100 | 206.8 (201.8–208.8) | 95.9 (94.6–96.9) | 303.5 (298.7–306.5) | 140.9 (137.8–143.6) |
| big, random, 1,000 | 257.0 (255.8–258.9) | 141.2 (140.2–145.5) | 352.7 (350.8–355.0) | 189.5 (185.8–195.5) |
| single, scan, 1 | 14.5 (14.4–14.6) | 4.0 (3.9–4.0) | 17.0 (16.9–17.1) | 4.8 (4.5–5.0) |
| single, scan, 100 | 49.5 (49.3–49.7) | 13.8 (13.6–14.0) | 67.0 (66.3–68.1) | 30.9 (30.5–31.9) |
| single, scan, 1,000 | 297.4 (294.5–299.0) | 118.8 (118.0–119.5) | 632.6 (624.8–641.7) | 137.8 (135.7–142.3) |
| single, random, 1 | 14.8 (14.7–14.9) | 4.3 (4.3–4.4) | 17.6 (17.2–17.6) | 15.8 (15.8–16.0) |
| single, random, 100 | 49.8 (49.4–49.8) | 17.1 (16.9–17.2) | 67.6 (66.9–68.2) | 31.2 (30.9–31.4) |
| single, random, 1,000 | 298.2 (295.1–300.1) | 117.2 (116.3–119.6) | 508.0 (498.9–518.0) | 138.8 (134.7–139.3) |
| newest, scan, 1 | 0.8 (0.8–0.8) | 0.8 (0.7–0.8) | 1.0 (1.0–1.0) | 1.0 (1.0–1.0) |
| newest, scan, 100 | 66.2 (65.6–66.2) | 10.8 (10.8–10.8) | 71.2 (69.7–72.2) | 11.5 (11.3–11.6) |
| newest, scan, 1,000 | 646.9 (634.6–648.9) | 102.0 (101.3–103.0) | 673.7 (657.4–677.5) | 109.0 (108.0–110.8) |
| newest, random, 1 | 0.8 (0.8–0.8) | 0.8 (0.8–0.8) | 1.0 (1.0–1.0) | 1.0 (1.0–1.0) |
| newest, random, 100 | 66.0 (65.5–66.4) | 10.6 (10.5–10.7) | 71.5 (71.0–73.8) | 12.6 (11.7–13.6) |
| newest, random, 1,000 | 644.9 (639.7–651.4) | 102.0 (101.5–104.7) | 672.6 (667.7–719.9) | 113.2 (109.6–114.5) |

What each change does:

- **The held frame** is the whole gain of `big, scan, 1` and `big, scan, 100`. The base reads and checks 1 MiB for every call. The head does it once for a frame, so a call of 100 records still pays it once in 34 calls, which is the p99.
- **The CRC instruction and the read handles** are the gain of the `big, random` and `single` rows. A random read of a 1 MiB frame still reads, checks and decodes the frame: 92 µs.
- **Runs** are the gain of `newest` at 100 and 1,000 records: one storage read for about 200 frames, not one each.
- **One record of the newest segment** was one small read of a dense table before, and still is.

What is left. `big, scan, 1,000` runs at 12.2 million records/s, 82 ns for each record. A `Record` owns its stream id, key and payload, so each record costs three allocations and its copies. That is the floor of `read` as [api.md](../../architecture/api.md) declares it, for every row at 100 and 1,000 records. A read that lends records from the frame would remove it, as a new public signature (ADR 0074, Option D). A random read of one record is bounded by its frame's read and CRC, which only a CRC for each record, a new format version, would remove.

## Appends on the drive

`F_FULLFSYNC` on this drive takes 2.9 to 4.1 ms at the median of a run, and it differs more from run to run than the two builds do.

Closed loop, 1,000 callers, 1,000,000 records:

| Measure | Base | Head | Head against base |
|---|---|---|---|
| Records/s | 88,454 (82,542–91,841) | 95,549 (84,680–121,755) | 1.08× |
| p50 ms | 11.154 (10.931–12.061) | 10.545 (8.149–11.778) | 1.06× |
| p99 ms | 15.864 (14.441–16.983) | 14.811 (13.122–15.672) | 1.07× |
| Records a group, p50 | 570 (536–649) | 513 (477–575) | |
| Group flush p50 ms | 3.868 (3.837–4.085) | 3.833 (2.900–4.129) | |
| Group flushes, % of the run | 68.9 (67.7–69.5) | 68.5 (65.7–71.2) | |

The rate follows the drive's flush from run to run. A run's records/s times its group flush p50 is 337 to 354 records for the base's five runs and 350 to 370 for the head's. The head's fastest run, 121,755 records/s, had the fastest flush, 2.900 ms. The record claims no change here.

Closed loop, 16 callers, 32,000 records:

| Measure | Base | Head | Head against base |
|---|---|---|---|
| Records/s | 3,224 (3,032–3,303) | 3,200 (3,014–3,377) | 0.99× |
| p50 ms | 5.003 (5.000–5.132) | 5.003 (4.998–5.026) | 1.00× |
| p99 ms | 6.042 (6.040–6.268) | 6.037 (6.033–6.768) | 1.00× |
| Group flush p50 ms | 3.415 (3.394–3.564) | 3.423 (3.409–3.448) | |
| Group flushes, % of the run | 67.6 (67.1–69.7) | 68.4 (66.6–69.7) | |

Closed loop, 1 caller, 2,000 records:

| Measure | Base | Head | Head against base |
|---|---|---|---|
| Records/s | 203 (188–211) | 201 (188–209) | 0.99× |
| p50 ms | 4.998 (4.995–5.060) | 4.997 (4.996–5.039) | 1.00× |
| p99 ms | 6.050 (6.025–6.918) | 6.021 (6.012–6.892) | 1.00× |
| Group flush p50 ms | 3.422 (3.419–3.496) | 3.427 (3.420–3.509) | |
| Group flushes, % of the run | 68.1 (66.9–70.2) | 68.4 (67.3–70.8) | |

1,000 callers paced at 50,000 records/s, 1,000,000 records:

| Measure | Base | Head | Head against base |
|---|---|---|---|
| Records/s | 49,970 (49,942–49,971) | 49,968 (49,967–49,971) | 1.00× |
| p50 ms | 10.944 (10.410–11.182) | 10.753 (10.662–11.144) | 1.02× |
| p99 ms | 16.632 (16.609–17.404) | 16.515 (16.008–17.938) | 1.01× |
| Records a group, p50 | 250 (220–260) | 243 (235–259) | |
| Group flush p50 ms | 3.894 (3.643–4.059) | 3.880 (3.799–4.086) | |
| Group flushes, % of the run | 75.9 (75.4–76.8) | 78.3 (77.5–78.4) | |
| Runs within the ADR 0045 bound | 1 of 5 | 2 of 5 | |

The bound is the linger plus twice the device's flush p99 of the same run, 9.5 to 18.8 ms here. A Mac does not settle it.

## Appends without the flush

| Case | Base | Head | Head against base |
|---|---|---|---|
| Pipelined build of 3,000,000 records, s | 2.21 (2.20–2.23) | 1.86 (1.83–1.97) | 1.19× |
| 2,000 groups of 100 records over 1,000 streams, ms | 86.6 (81.7–102.4) | 78.6 (71.5–88.3) | 1.10× |
| 2,000 groups of 100 records over 100,000 streams, ms | 455.3 (432.6–464.0) | 135.6 (125.8–142.2) | 3.36× |
| Closed loop, 1,000 callers, records/s | 282,968 (261,351–330,058) | 267,426 (258,647–278,285) | 0.95× |
| Closed loop, 1,000 callers, p50 ms | 3.443 (2.929–3.750) | 3.672 (3.555–3.803) | 0.94× |
| Closed loop, 1,000 callers, p99 ms | 5.669 (4.973–6.255) | 5.794 (5.623–6.233) | 0.98× |

- **The pipelined build** is the writer alone: 1.36 million records/s at the base and 1.61 million at the head. The CRC instruction and the writer's fewer lookups and copies are the difference.
- **100,000 streams.** The base merged each group's stream tails into the segment's with `BTreeMap::append`, which rebuilds the whole map, so a group cost time in proportion to the streams the segment held. At 1,000 streams the ranges overlap.
- **The closed loop** is not faster. The head's medians lie within the base's ranges. Its limit here is waking 1,000 caller threads, which this change does not touch.

## The hosted Linux capture

The `m1-compare` capture of `.github/workflows/evidence.yml` ran on the pull request on 2026-12-09 (run 48397020469): `scripts/m1-compare-refs.sh`, five alternating pairs of the closed loop and five of the paced variant.

- **Base:** `013e524`. It adds documents to `c4f6c0e` and has the same code.
- **Head:** `b2d4a22`. Against `8cbb9bd` it changes tests, comments and the place of one lint attribute.
- **Host:** a GitHub-hosted `ubuntu-26.04` runner, a virtual machine on Azure. 4 processors of an AMD EPYC 7763, 15.6 GiB, Linux 7.0.0-1020-azure, x86-64, rustc 1.100.0. The logs were on ext4, mounted `nobarrier,data=writeback`, on a 150 GiB `Virtual Disk` that names no model and no firmware.

| Measure | Base | Head | Head against base |
|---|---|---|---|
| Closed loop, records/s | 228,016 (216,020–233,598) | 234,969 (225,682–239,955) | 1.03× |
| Closed loop, p50 ms | 4.156 (4.073–4.391) | 4.030 (3.922–4.208) | 1.03× |
| Closed loop, p99 ms | 9.036 (8.267–9.328) | 8.740 (8.241–9.005) | 1.03× |
| Reopen of the 1,000,000 records, ms | 46.056 (45.527–49.227) | 37.619 (36.758–38.303) | 1.22× |
| Paced, p50 ms | 1.208 (1.199–1.219) | 1.180 (1.158–1.208) | 1.02× |
| Paced, p99 ms | 5.623 (5.331–6.190) | 5.658 (5.573–5.832) | 0.99× |
| Paced, group flush p50 ms | 0.336 (0.330–0.348) | 0.320 (0.311–0.339) | |
| Paced, runs within the ADR 0045 bound | 0 of 5 | 0 of 5 | |

- **A group's flush takes about a tenth of the Mac's:** p50 0.34 ms in the paced runs against 3.89 ms. The base's closed loop runs at 2.6 times the Mac's rate. The next section says why the flush sets the rate.
- **The reopen** is the one measure outside the base's range by more than a few percent. This record did not split it; open checks a CRC for each frame it reads.
- **The bound** was 2.3 to 4.0 ms, and every paced p99 was 5.3 to 6.2 ms. Both builds miss it alike. A hosted runner settles no latency bound.

## Why appends are not ten times faster

An acknowledgment waits for its group's flush (I1). The numbers above give four bounds:

1. **The flush is 69% of the run.** In the 1,000-caller loop on this drive, the group flushes take 68.9% of the base's run. If everything else cost nothing, the run would be 1 / 0.689 = 1.45 times faster.
2. **A closed-loop caller sends its next record after its acknowledgment.** With 1,000 callers and a 3.87 ms flush, no writer acknowledges more than 1,000 / 3.87 ms = 258,000 records/s, 2.9 times the base. Ten times is 884,540.
3. **The loop settles into two groups a round.** Every run wrote 1,991 to 1,998 groups in its 1,000 rounds. The callers of one group submit again while the next group, which queued during the flush, is already being written. [ADR 0046](../../decisions/0046-linger-runs-from-the-first-submits-admission.md) chose that rule for the latency bound. It is why p50 is 11 ms, two group cycles.
4. **Few callers wait for the linger and one flush.** With 16 callers and with 1 caller, p50 is 5.0 ms: the 1 ms linger, one 3.4 ms flush and 0.6 ms of everything else. One caller with no linger and no code at all would get 1 / 3.42 ms = 292 records/s against 203.

Where the flush costs nothing, the same loop runs at 283,000 records/s on this processor, 3.2 times the drive's rate, and the writer alone runs at 1.36 million. So the writer is not what limits a caller that waits for each acknowledgment. A caller that submits ahead of its acknowledgments already gets more: the base build wrote the `big` log on this drive at 364,000 records/s, 2,000,000 records in 5.5 s through a window of pending submits, with every acknowledgment still after its flush.

Ten times on a drive needs a flush ten times shorter, or an acknowledgment before the flush. The first is the drive's to give. The second breaks I1, and this change does not propose it.

## The checks the ADRs set

- **ADR 0074, check 1:** a scan of the 1 MiB groups with 1 and with 100 records a call returns at least 10 times the base's records per second. **Pass:** 795 and 19.6 times.
- **ADR 0074, check 2:** no case's p50 is more than 10% slower than the base. **Pass:** the two unchanged cases are equal at 0.8 µs, and every other case is faster.
- **ADR 0075:** the tables and the instruction on one host for a small and a large frame are in the table above. CI's two architectures run both instruction paths. On this Mac the x86-64 path was also built for `x86_64-unknown-linux-musl`, and its `codec::` tests, the comparison with the tables among them, pass in an emulated `linux/amd64` container.
- **The hot-path rule of [ADR 0072](../../decisions/0072-a-simulator-drives-the-log-through-public-storage-a-clock-and-steps.md):** for closed-loop records/s and paced p50 and p99, the head's median lies within the range of the base's five runs, and the head has no fewer paced runs within the ADR 0045 bound. On this Mac no measure is slower than the base's range. The closed-loop median, 95,549 records/s, is above the base's range (82,542–91,841). The paced p50, 10.753 ms, is within it (10.410–11.182). The paced p99, 16.515 ms, is below it (16.609–17.404). The head has 2 paced runs within the bound and the base 1. Without the flush, the closed-loop median, 267,426 records/s, is within the base's range (261,351–330,058). The `m1-compare` capture on Linux that the rule names is in the section above. No measure is slower than the base's range there either. The closed-loop median, 234,969 records/s, is above the base's range (216,020–233,598). The paced p50, 1.180 ms, is below it (1.199–1.219). The paced p99, 5.658 ms, is within it (5.331–6.190). Neither build has a paced run within the bound, so the head has no fewer.

## Verdict

On the M4 Mac, with each log in the page cache:

- **Reads.** A reader that pages through 1 MiB groups is 19.6 times faster at 100 records a call and 795 times at 1 record a call. Scans of 1,000 records a call, random reads, and reads of one-record groups gain 1.8 to 5.6 times. One record of the newest segment costs what it did. Ten times is met for the paged scans only. What remains is `read`'s owned records, 82 ns each, and one CRC for each frame; neither moves without a new signature or a new format version.
- **Appends.** No measured change on this drive at 1, 16 or 1,000 callers, closed loop or paced. Ten times is not met, and no change to the code can meet it here under I1: the flush is 69% of the run.
- **The writer's processor time.** Without the flush, a pipelined build is 1.19 times faster, and groups over 100,000 streams are 3.36 times faster.

Both checks of ADR 0074 pass. No measure of the hot-path rule is slower than the base's range, on this Mac and in the hosted Linux `m1-compare` capture. On the hosted runner neither build has a paced run within the ADR 0045 bound; that runner settles no latency bound, and the owner decides whether the miss is accepted.
