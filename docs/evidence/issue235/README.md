# Flush cost on a growing file

Question ([issue 235](https://github.com/ironflowx/segment-log/issues/235)): does a group flush cost more because the segment file grows with every append?

**Yes. On both deployments a flush of rewritten blocks takes 0.25 to 0.57 of the time of a flush that grows the file. Reserving space does not help. The rule says to write an ADR for segments that are written before use.**

**Growing the file by 64 KiB steps ([ADR 0080](../../decisions/0080-a-flush-that-grows-the-segment-grows-it-by-a-step.md)) fails the ADR's rule 7:** the mean flush falls to 0.28–0.58 of append's, but the p99 rises by up to 55%, over the limit of 10%. Smaller steps do no better in process. [The run](#growing-in-steps-the-run-of-rule-7).

## Host

Hetzner auction #3131653, 2026-12-11, cancelled the same day: EPYC 7502P (32 cores, 64 threads), 128 GB, Debian 12 (6.1.0-56-amd64), with the kernel's default CPU mitigations. `/tmp` is ext4 (`rw,noatime`) on a Samsung PM983 `MZQLB960HAJR-00007`, firmware `EDA5502Q`, with no volatile write cache. `scripts/m7-session.sh bootstrap` set it up, changed to put Debian on the second drive, a PM963. Commit `4faf645`, rustc 1.100.1.

The guest is the ADR 0059 stack: Firecracker v1.18.0, kernel 6.1.155, ext4 `rw,relatime,errors=remount-ro`. `fio` is 3.33 on the host.

## Results

![The median flush after a write, for a growing file and for blocks written before. In process: 114 against 29 µs at 16 KiB, and 330 against 187 µs at 256 KiB. In the guest on a new volume image: 489 against 136 µs, and 1,499 against 750 µs. In the guest on an image written before: 375 against 134 µs, and 717 against 815 µs.](../../images/flush-growing-file.svg)

[chart.py](chart.py) draws it from the table below. Medians of the runs, with the range.

| Layer | Write | Job | Runs | Flush p50 µs | Flush p99 µs | p50 against append | Image grew MiB |
| --- | --- | --- | --- | --- | --- | --- | --- |
| host | 16 KiB | append | 5 | 114 (107–119) | 151 (138–155) | 1.00 | – |
| host | 16 KiB | rewrite | 5 | 29 (28–29) | 36 (35–36) | 0.25 | – |
| host | 16 KiB | reserved | 5 | 108 (108–109) | 127 (126–134) | 0.95 | – |
| host | 256 KiB | append | 5 | 330 (313–334) | 375 (350–383) | 1.00 | – |
| host | 256 KiB | rewrite | 5 | 187 (177–189) | 200 (187–226) | 0.57 | – |
| host | 256 KiB | reserved | 5 | 322 (317–322) | 362 (354–375) | 0.98 | – |
| sparse | 16 KiB | append | 5 | 489 (481–498) | 635 (627–643) | 1.00 | 377 |
| sparse | 16 KiB | rewrite | 5 | 136 (134–138) | 257 (253–264) | 0.28 | 313 |
| sparse | 16 KiB | reserved | 5 | 469 (461–477) | 627 (618–635) | 0.96 | 377 |
| sparse | 256 KiB | append | 5 | 1499 (1466–1499) | 1892 (1778–1958) | 1.00 | 1064 |
| sparse | 256 KiB | rewrite | 5 | 750 (494–831) | 995 (709–1090) | 0.50 | 1000 |
| sparse | 256 KiB | reserved | 5 | 1499 (1483–1516) | 1876 (1843–1958) | 1.00 | 1063 |
| written | 16 KiB | append | 5 | 375 (371–375) | 537 (489–537) | 1.00 | 0 |
| written | 16 KiB | rewrite | 5 | 134 (134–138) | 257 (218–261) | 0.36 | 0 |
| written | 16 KiB | reserved | 5 | 350 (350–354) | 498 (494–506) | 0.93 | 0 |
| written | 256 KiB | append | 5 | 717 (709–741) | 922 (897–1139) | 1.00 | 0 |
| written | 256 KiB | rewrite | 5 | 815 (709–848) | 1090 (963–1106) | 1.14 | 0 |
| written | 256 KiB | reserved | 5 | 733 (709–799) | 1171 (1028–1401) | 1.02 | 0 |

- **Host and sparse, the layers that decide:** rewrite is faster in every repetition, at both sizes. Reserved space is within 5% of append.
- **Written, 256 KiB:** rewrite gains nothing (0.98 to 1.17 of append in each repetition). Writing the image before use already brings append from 1,499 to 717 µs there. At 16 KiB it brings append from 489 to 375 µs, and rewrite is still at 134 µs. So the guest pays twice, once on each file system, and the exception in the rule does not apply.

## What the numbers do not say

- **The gain for an append.** A flush is one part of it. With the default linger of 1 ms, the 85 µs saved on a 16 KiB flush on the host is a small share. With zero linger and one caller, each append waits for one flush, and the share is large.
- **The cost of writing a segment before use.** These jobs do not count that time or that wear. Every byte of the log would be written twice.
- **Other drives.** This one has no volatile write cache, so a flush costs it little.

## Growing in steps: a first look

These checks came before the run of rule 7 [below](#growing-in-steps-the-run-of-rule-7), which supersedes them.

[ADR 0080](../../decisions/0080-a-flush-that-grows-the-segment-grows-it-by-a-step.md) proposes that a flush which grows the file grows it by a step: the group, then zeros up to the next multiple of the step, in one write. The groups after it go over the zeros. Two checks on a Mac show the direction. **They are not a verdict.** The ADR asks for a run on a named Linux host.

**The flush.** [fill-steps.py](fill-steps.py), 4,000 writes a job, 5 runs, medians. 2026-12-11, in Docker Desktop 4.102.0 on an M1 Max with macOS 27.2.1: ext4 on the Docker virtual machine's disk, kernel 7.0.14. Nobody checked what a flush reaches below that disk. The host was not isolated.

```sh
python3 docs/evidence/issue235/fill-steps.py DIRECTORY 4000 5
```

| Group bytes | Job | Mean µs | p50 µs | p99 µs | Mean against append |
| --- | --- | --- | --- | --- | --- |
| 400 | append | 270 | 266 | 444 | 1.00 |
| 400 | rewrite | 71 | 65 | 134 | 0.26 |
| 400 | step-64 | 75 | 71 | 156 | 0.28 |
| 400 | step-128 | 72 | 67 | 148 | 0.27 |
| 400 | step-256 | 73 | 72 | 139 | 0.27 |
| 400 | step-1024 | 73 | 70 | 137 | 0.27 |
| 4,096 | append | 323 | 322 | 465 | 1.00 |
| 4,096 | rewrite | 73 | 71 | 136 | 0.23 |
| 4,096 | step-64 | 90 | 73 | 416 | 0.28 |
| 4,096 | step-128 | 84 | 73 | 434 | 0.26 |
| 4,096 | step-256 | 79 | 72 | 392 | 0.25 |
| 4,096 | step-1024 | 78 | 69 | 147 | 0.24 |
| 16,384 | append | 326 | 324 | 459 | 1.00 |
| 16,384 | rewrite | 77 | 77 | 141 | 0.24 |
| 16,384 | step-64 | 143 | 82 | 446 | 0.44 |
| 16,384 | step-128 | 109 | 83 | 431 | 0.33 |
| 16,384 | step-256 | 92 | 75 | 429 | 0.28 |
| 16,384 | step-1024 | 83 | 74 | 521 | 0.25 |
| 32,768 | append | 314 | 316 | 443 | 1.00 |
| 32,768 | rewrite | 78 | 79 | 141 | 0.25 |
| 32,768 | step-64 | 207 | 176 | 454 | 0.66 |
| 32,768 | step-128 | 143 | 84 | 456 | 0.45 |
| 32,768 | step-256 | 113 | 86 | 437 | 0.36 |
| 32,768 | step-1024 | 90 | 80 | 520 | 0.29 |
| 65,536 | append | 327 | 330 | 452 | 1.00 |
| 65,536 | rewrite | 82 | 83 | 143 | 0.25 |
| 65,536 | step-64 | 330 | 328 | 447 | 1.01 |
| 65,536 | step-128 | 211 | 189 | 451 | 0.64 |
| 65,536 | step-256 | 150 | 88 | 456 | 0.46 |
| 65,536 | step-1024 | 104 | 79 | 552 | 0.32 |
| 131,072 | append | 357 | 350 | 484 | 1.00 |
| 131,072 | rewrite | 96 | 98 | 159 | 0.27 |
| 131,072 | step-64 | 351 | 348 | 479 | 0.98 |
| 131,072 | step-128 | 357 | 350 | 476 | 1.00 |
| 131,072 | step-256 | 230 | 192 | 477 | 0.64 |
| 131,072 | step-1024 | 137 | 91 | 583 | 0.38 |
| 262,144 | append | 386 | 378 | 500 | 1.00 |
| 262,144 | rewrite | 121 | 113 | 182 | 0.31 |
| 262,144 | step-64 | 381 | 375 | 496 | 0.99 |
| 262,144 | step-128 | 383 | 375 | 493 | 0.99 |
| 262,144 | step-256 | 377 | 374 | 511 | 0.98 |
| 262,144 | step-1024 | 198 | 99 | 624 | 0.51 |

- **Small groups:** with 64 KiB steps the mean falls to 0.28 of append's at 400 bytes and 4 KiB, and 0.44 at 16 KiB. At 4 KiB and above the p99 is 0.89 to 1.02 of append's, because the flushes that grow the file are the slow ones.
- **Groups as large as the step or larger** gain nothing: each one grows the file.
- **A 1 MiB step** has the lowest mean, and at 16 KiB and above a p99 14 to 25% over append's.

**Open.** A crash leaves the zeros at the end of the newest segment. `sealed_probe` on the same Mac, on APFS, commit `3ffe29e`: one sealed segment and a 4 MiB active one of one-record groups, with zeros added after its last group before each of 9 warm opens.

| Zeros after the last group | Open ms |
| --- | --- |
| none | 16.3 (14.6–17.6) |
| 128 KiB | 16.0 (15.6–16.5) |
| 1 MiB | 20.2 (19.0–33.8) |
| 64 MiB | 148.9 (143.7–153.7) |

Every open gave the same watermark and cut the file back to its last group.

## Growing in steps: the run of rule 7

**Rule 7 of ADR 0080 fails on its first half.** With 64 KiB steps the mean flush falls to 0.28–0.58 of append's, under the limit of 0.75. The p99 rises to 1.55 times append's at 4 KiB and 1.24 at 16 KiB in process, and 1.16 at 16 KiB in the guest, over the limit of 1.1. Only the guest at 4 KiB stays within it, at 1.01. By the ADR's own rule, it is rejected and appending stays.

Hetzner auction #3131427, 2026-12-11, cancelled the same day: EPYC 7502P, 128 GB, Debian 12 (6.1.0-56-amd64). The files are on ext4 (`rw,noatime`) on a Samsung PM983 `MZQLB1T9HAJR-00007` (1.92 TB), firmware `EDA5502Q`, with no volatile write cache: the same model and firmware as the run above, at twice the size. The guest is the ADR 0059 stack, as above, with 1 vCPU and a new sparse 1 GiB image for each job. `fc-server` checked the host's pinned fingerprint before every guest. `main` at `907d0ac`, with the run scripts of this pull request.

```sh
ISSUE235_JOBS=steps docs/evidence/issue235/run.sh OUT_DIR host sparse
```

4,000 writes a job, 5 runs in rotation, medians with the range. Each job waits until the drive is idle.

| Layer | Group bytes | Job | Runs | Mean µs | p50 µs | p99 µs | Mean against append | p99 against append |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| host | 4,096 | append | 5 | 115 (107–125) | 113 (107–133) | 144 (126–160) | 1.00 | 1.00 |
| host | 4,096 | rewrite | 5 | 21 (21–21) | 20 (20–21) | 30 (28–33) | 0.18 | 0.21 |
| host | 4,096 | step-64 | 5 | 32 (32–32) | 20 (20–21) | 223 (211–228) | 0.28 | 1.55 |
| host | 4,096 | step-128 | 5 | 29 (29–29) | 20 (20–20) | 300 (284–310) | 0.25 | 2.09 |
| host | 16,384 | append | 5 | 125 (110–148) | 118 (108–149) | 161 (137–187) | 1.00 | 1.00 |
| host | 16,384 | rewrite | 5 | 30 (29–30) | 28 (28–29) | 40 (35–45) | 0.24 | 0.25 |
| host | 16,384 | step-64 | 5 | 64 (59–65) | 31 (30–31) | 199 (182–210) | 0.51 | 1.24 |
| host | 16,384 | step-128 | 5 | 55 (54–57) | 29 (28–29) | 274 (241–281) | 0.44 | 1.70 |
| host | 400 | append | 5 | 78 (74–82) | 71 (66–74) | 152 (148–165) | 1.00 | 1.00 |
| host | 400 | rewrite | 5 | 21 (20–21) | 19 (19–20) | 29 (29–31) | 0.26 | 0.19 |
| host | 400 | step-64 | 5 | 23 (22–23) | 20 (20–20) | 38 (36–39) | 0.29 | 0.25 |
| host | 400 | step-128 | 5 | 22 (21–23) | 20 (19–20) | 32 (28–33) | 0.28 | 0.21 |
| host | 32,768 | append | 5 | 132 (121–136) | 130 (119–135) | 166 (154–172) | 1.00 | 1.00 |
| host | 32,768 | rewrite | 5 | 39 (38–41) | 38 (38–40) | 49 (48–52) | 0.29 | 0.30 |
| host | 32,768 | step-64 | 5 | 104 (101–106) | 150 (143–154) | 203 (195–209) | 0.79 | 1.22 |
| host | 32,768 | step-128 | 5 | 88 (80–90) | 42 (41–43) | 274 (227–281) | 0.66 | 1.65 |
| sparse | 4,096 | append | 5 | 518 (514–527) | 464 (464–491) | 975 (966–998) | 1.00 | 1.00 |
| sparse | 4,096 | rewrite | 5 | 136 (135–138) | 124 (123–126) | 265 (261–267) | 0.26 | 0.27 |
| sparse | 4,096 | step-64 | 5 | 185 (182–187) | 125 (123–126) | 988 (921–1007) | 0.36 | 1.01 |
| sparse | 4,096 | step-128 | 5 | 156 (150–159) | 113 (112–114) | 1042 (1011–1056) | 0.30 | 1.07 |
| sparse | 16,384 | append | 5 | 540 (530–548) | 491 (487–496) | 972 (851–1019) | 1.00 | 1.00 |
| sparse | 16,384 | rewrite | 5 | 149 (145–151) | 138 (137–139) | 277 (264–284) | 0.28 | 0.29 |
| sparse | 16,384 | step-64 | 5 | 311 (304–382) | 150 (147–207) | 1131 (978–1137) | 0.58 | 1.16 |
| sparse | 16,384 | step-128 | 5 | 249 (246–299) | 137 (136–178) | 1248 (1228–1260) | 0.46 | 1.28 |
| sparse | 400 | append | 5 | 473 (461–482) | 517 (506–544) | 834 (674–896) | 1.00 | 1.00 |
| sparse | 400 | rewrite | 5 | 134 (133–138) | 122 (121–125) | 260 (252–274) | 0.28 | 0.31 |
| sparse | 400 | step-64 | 5 | 141 (138–142) | 122 (116–123) | 344 (338–349) | 0.30 | 0.41 |
| sparse | 400 | step-128 | 5 | 138 (137–139) | 123 (123–124) | 284 (257–290) | 0.29 | 0.34 |
| sparse | 32,768 | append | 5 | 576 (573–587) | 541 (528–551) | 1034 (1025–1056) | 1.00 | 1.00 |
| sparse | 32,768 | rewrite | 5 | 169 (168–171) | 158 (155–158) | 311 (285–313) | 0.29 | 0.30 |
| sparse | 32,768 | step-64 | 5 | 507 (459–528) | 533 (530–538) | 1132 (946–1184) | 0.88 | 1.10 |
| sparse | 32,768 | step-128 | 5 | 336 (316–342) | 160 (156–162) | 1077 (942–1123) | 0.58 | 1.04 |

- **Why the tail grows:** a flush that grows the file now writes 64 KiB, and it is slower than an append's flush of one group: 199–223 µs at the p99 in process, where the ADR estimated 157 µs. At 4 KiB one flush in 16 grows the file, and at 16 KiB one in 4. Both are more than 1% of the flushes, so the p99 is a growing flush. At 400 bytes one flush in 164 grows the file, so the p99 misses them and falls to 0.25 of append's.
- **Why the mean falls:** every other flush costs what a rewrite costs.
- **The write before the flush** takes about as long with the step as with append, at the median of the runs: 7.3 against 9.4 µs at 4 KiB and 24.4 against 23.7 µs at 16 KiB in process, 7.9 against 10.7 and 18.7 against 17.9 µs in the guest. `results.txt` holds it as `write_mean_ns`. So the zeros do not take back the time saved on the flush.
- **32 KiB groups** gain less: the mean is 0.79 of append's in process and 0.88 in the guest.
- **128 KiB steps** make the mean a little lower than 64 KiB steps, and the p99 higher: 1.70 and 2.09 times append's in process.

### Smaller steps, after the rule's run

This run is not part of rule 7. It ran on the same server after the rule's result was known, to see whether a smaller step keeps the gain and the tail. It repeats the 64 KiB step as a check on the run above.

```sh
ISSUE235_JOBS=steps ISSUE235_STEP_JOBS="append step-16 step-32 step-64" ISSUE235_STEP_SIZES="4096 16384" \
  docs/evidence/issue235/run.sh OUT_DIR host sparse
```

| Layer | Group bytes | Job | Runs | Mean µs | p50 µs | p99 µs | Mean against append | p99 against append |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| host | 4,096 | append | 5 | 107 (99–122) | 105 (97–124) | 131 (120–152) | 1.00 | 1.00 |
| host | 4,096 | step-16 | 5 | 47 (46–50) | 22 (22–23) | 152 (142–160) | 0.44 | 1.16 |
| host | 4,096 | step-32 | 5 | 37 (36–39) | 20 (20–21) | 176 (163–183) | 0.34 | 1.34 |
| host | 4,096 | step-64 | 5 | 32 (31–33) | 21 (20–21) | 219 (204–226) | 0.30 | 1.67 |
| host | 16,384 | append | 5 | 111 (103–135) | 109 (102–136) | 148 (124–179) | 1.00 | 1.00 |
| host | 16,384 | step-16 | 5 | 115 (110–120) | 113 (108–117) | 153 (129–157) | 1.04 | 1.04 |
| host | 16,384 | step-32 | 5 | 84 (76–85) | 126 (115–128) | 169 (138–172) | 0.76 | 1.14 |
| host | 16,384 | step-64 | 5 | 64 (60–65) | 31 (29–32) | 198 (195–201) | 0.58 | 1.34 |
| sparse | 4,096 | append | 5 | 514 (492–522) | 466 (454–480) | 939 (881–949) | 1.00 | 1.00 |
| sparse | 4,096 | step-16 | 5 | 268 (265–274) | 129 (127–130) | 1023 (978–1051) | 0.52 | 1.09 |
| sparse | 4,096 | step-32 | 5 | 217 (214–276) | 126 (125–180) | 1044 (1012–1066) | 0.42 | 1.11 |
| sparse | 4,096 | step-64 | 5 | 186 (177–188) | 125 (125–126) | 961 (927–983) | 0.36 | 1.02 |
| sparse | 16,384 | append | 5 | 531 (523–540) | 495 (479–500) | 962 (848–992) | 1.00 | 1.00 |
| sparse | 16,384 | step-16 | 5 | 542 (509–552) | 492 (476–508) | 983 (695–1013) | 1.02 | 1.02 |
| sparse | 16,384 | step-32 | 5 | 392 (379–394) | 466 (461–473) | 1034 (838–1037) | 0.74 | 1.07 |
| sparse | 16,384 | step-64 | 5 | 314 (309–317) | 150 (149–151) | 1152 (1115–1173) | 0.59 | 1.20 |

- **No step keeps the tail in process at 4 KiB:** the p99 is 1.16 times append's with 16 KiB steps, 1.34 with 32 and 1.67 with 64. The smaller the step, the smaller the gain: the mean is 0.44 of append's with 16 KiB steps and 0.30 with 64.
- **A step no larger than the group gains nothing:** 16 KiB steps with 16 KiB groups grow the file at every flush, and give 1.04 of append's.
- **The repeat agrees with the first run:** 64 KiB steps give a mean of 0.30 and 0.58 of append's in process, against 0.28 and 0.51, and fail the p99 limit in the same three places.

## Method

[run.sh](run.sh) runs three `fio` jobs at 16 KiB and at 256 KiB a write, and [summarize.py](summarize.py) writes the table. Each job writes, then calls `fdatasync`, 20,000 times at 16 KiB and 4,000 times at 256 KiB. Five runs of each, in rotation.

| Job | What it writes to |
| --- | --- |
| append | The end of a file, which grows, as it does for the writer's group frames |
| rewrite | Blocks that were written and flushed before |
| reserved | Space that `fallocate` reserved and nothing wrote |

[`scripts/m7/flush-jobs`](../../../scripts/m7/flush-jobs) runs one job and reports the latency of the `fdatasync` calls alone. It checks the file's size and its unwritten extents before and after, because `fio` can reserve or lay out a file on its own, and then two jobs would be the same one.

The log is a library, so this record covers both ways to deploy it: in an application's process, on the host's file system, and behind the server in the Firecracker guest that [ADR 0059](../../decisions/0059-m7-qualifies-firecracker-on-a-dedicated-nvme-host.md) qualifies. That guest has ext4 on a raw volume image on the host's ext4. The image starts sparse, so the first write to a block in the guest also makes the host allocate one. The jobs run on three layers:

| Layer | What allocates on a first write |
| --- | --- |
| host | The host's file system. A log in process runs here. |
| sparse | The guest's ext4 and the host's. This is the ADR 0059 stack. |
| written | The guest's ext4 only: every block of the image was written before |

Each job waits until the drive is idle after its preparation. Each guest job gets a new guest and a new image. The guest's filesystem is made with its background initialization off, so that it runs in no job. Everything else is as `scripts/m7/fc-server` makes it.

## Rule set before the run

For each layer and size, on the p50 of the flush:

- **The three jobs within 10% of each other:** the growing file costs nothing that matters. If every layer says so, close the issue.
- **Rewrite clearly faster:** it is more than 10% below append in every repetition. A repetition runs the three jobs in a row, so a drive that slows down later slows all three. Write an ADR for segments that are written before use. Reserving is enough if its median is within 10% of rewrite's.
- **Anything else is not clear.** Look at the runs before a decision.

The host and sparse layers both decide, because the log runs on either (owner, 2026-12-11). A clear gain on one of them is enough for the ADR, which then says what the other gains. The exception is a gain on the sparse layer alone, with none on the written one: then the cost is the host's allocation, and writing the image once before use removes it without a change to the log.

## To run it

As root, on a host from `scripts/m7-session.sh bootstrap`. The small run comes first: it is the first time that these jobs run under Firecracker.

```sh
ISSUE235_SMALL=1 docs/evidence/issue235/run.sh OUT_DIR-small
docs/evidence/issue235/run.sh OUT_DIR
```

For rule 7 of ADR 0080, the same script runs the jobs of [fill-steps.py](fill-steps.py) on the same layers. It judges the medians of five runs:

```sh
ISSUE235_JOBS=steps docs/evidence/issue235/run.sh OUT_DIR host sparse
```

It needs 10 GB under `M7_WORK` (default `/tmp`), and `OUT_DIR` outside the repository. `run.sh OUT_DIR host` runs the first layer alone, on any Linux host with `fio`, on ext4 or XFS. A small run checks the tooling and gives no verdict.

## Rehearsal

2026-12-11, in Docker on an M1 Max Mac. The small run passes on all three layers with the x86 guest kernel and root filesystem under QEMU without KVM. Firecracker itself did not run, because that Mac has no nested virtualization. The host layer also ran at full size on a loop device: there the rewrite p50 was 0.11 of append's at 16 KiB and 0.26 at 256 KiB, and reserving gave 0.82 and 0.98. A container on a Mac does not settle the question.

The step jobs: the small run with `ISSUE235_JOBS=steps` passes on all three layers in the same setup, 2026-12-11. It found two faults in the tooling before the server was rented.
