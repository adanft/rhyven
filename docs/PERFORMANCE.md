# MOTOR-08: measurement before optimization

**Status: exploratory baseline, not a demonstrated optimization.** No renderer,
sampling cadence, UI or worker policy was changed for this measurement. The idle
scenario below did not exceed the investigation threshold of 1% of one CPU core;
that threshold is not a product performance guarantee.

## Release identity and environment

| Item | Value |
| --- | --- |
| Revision | `302c1036eb66c86b0bd568732a0bfa405e489e7d` |
| Build | `cargo build --release`, default profile, no Rust flags or release-profile environment overrides |
| Binary SHA-256 | `e48e8fc3d43e79e558ca1fb2782fa51b6e4f725d3eff4fa83706eab6ca6b59fe` |
| Rust / Cargo | 1.98.1 / 1.98.1 |
| CPU / governor | Intel Core i7-13700K / powersave |
| GPU / driver | GeForce RTX 4060 / NVIDIA open 615.71.09 |
| Kernel | 7.2.7-1-cachyos |
| Compositor | Hyprland 0.56.2, Aquamarine runtime 0.15.1 |
| Nested output | 904 × 1388 logical pixels, scale 1, 60 Hz; same geometry at both ends |

The normal release target directory was not writable. Building with
`CARGO_TARGET_DIR=/tmp/opencode/rhyven-motor08-build` succeeded without changing
permissions. The running desktop's binary was neither replaced nor restarted.

## Scenario: nested default-bar idle pilot

Five fresh resident processes ran sequentially inside one nested compositor.
Each got ten seconds to settle, followed by twenty seconds of `/proc` samples at
one-second intervals. Configuration, runtime directory, session bus, state,
cache and data were private. Idle locking and lock-before-suspend were disabled
only in that private configuration. PipeWire remained reachable through the
parent runtime directory. No volume, brightness or radio actions were sent.

The original desktop remained active. Its activity, window occlusion and the
system's caches were not controlled. These are **not cold-start measurements**,
and the five runs must not be presented as a controlled performance benchmark.
No rules were installed in the parent compositor.

| Run | CPU, % of one core | PSS start → end, KiB | FDs start → end | Threads start → end |
| --- | ---: | ---: | ---: | ---: |
| 1 | 0.150 | 92,638 → 93,214 | 72 → 72 | 15 → 14 |
| 2 | 0.200 | 38,572 → 39,256 | 72 → 72 | 15 → 14 |
| 3 | 0.150 | 38,733 → 39,344 | 72 → 72 | 15 → 14 |
| 4 | 0.250 | 38,611 → 39,189 | 72 → 72 | 15 → 14 |
| 5 | 0.150 | 38,679 → 39,190 | 72 → 72 | 15 → 14 |

CPU is the delta of process user+system ticks divided by measured monotonic time
and `SC_CLK_TCK`, not a percentage of all cores. With 100 ticks/second and a
twenty-second window, its resolution is about 0.05 percentage points. The first
run's larger memory footprint is retained, not discarded as an inconvenient
outlier; its cause has not been established. PSS also depends on other processes
sharing pages. Short-window growth is not evidence of a leak or its absence.

All five residents exited with status 0 after TERM, each reporting that the
compositor acknowledged two surface unmaps. The nested compositor and private
bus also exited with status 0, without escalation. The logs confirmed the
compositor event connection and EGL swap bounds `0..=1`, requesting zero.
This is useful native startup/retirement evidence, **not proof that the historical
GPU freeze is fixed**, nor coverage of multiple outputs or all four runtimes.

## Separate follow-up: two-minute idle and launcher retirement

A fresh nested session ran one resident for ten seconds of warmup and then
120.255 seconds of measurement. It used 0.141% of one core; FDs stayed at 72 and
threads went from 15 to 14. PSS went from 92,824 to 93,823 KiB. At approximately
20/40/60/80/100/120 seconds it was 93,409 / 93,791 / 93,819 / 93,823 / 93,313 /
93,823 KiB: not continued linear growth in this window, but not a long-term leak
test either. Do not combine this single run with the five shorter windows.

After that measurement, ten launcher cycles each opened for one second, verified
a layer with the launcher's PID, and closed through a second `rhyven launcher`
invocation (the normal toggle path). Both processes exited with status 0 in all
ten cycles. The resident retained 72 FDs throughout; its post-cycle PSS ranged
from 93,823 to 93,891 KiB. Resident, nested compositor and private bus then exited
with status 0. This checks mapped-layer existence and retirement, not visual
correctness, input latency or an absence of driver-side resource retention.

## Measurement traps found

- The initial pilot was invalidated: nested socket paths were 110/111 bytes,
  exceeding Linux `sockaddr_un.sun_path`. `hyprctl` queries worked, but Rhyven
  logged `no compositor socket`. The corrected pilot shortened the paths,
  checked `<108` encoded bytes, connected to both sockets directly and rejected
  that degraded log before sampling. Those earlier numbers are not the table above.
- The existing `resource-sweep.sh` builds debug, changes parent window rules and
  deletes its artifacts. Do not use its unmodified output as a release baseline.
- `/proc/PID/status` context switches describe the main thread, not all workers.
  Even per-thread context-switch counts are **not wakeup counts**. Threads that
  disappear during sampling further limit whole-window accounting.

## Evidence and remaining work

Raw samples, logs, layer snapshots, binary hash, environment metadata and the
pilot script/config are retained locally; Engram's MOTOR-08 entry records their
paths. They may contain addresses and machine/session information: review before
sharing and keep them out of Git. No automatic deletion is scheduled while this
investigation is active.

There is no before/after pair and no performance improvement claim. Remaining
scenarios include sustained activity, panel interaction, hidden surfaces,
wallpaper, output churn and longer resource retention. No GPU memory, frame
latency or actual presentation metric was collected. Do not derive p95/p99
latency from these resource samples. Before modifying a candidate, establish a
reproducible scenario that exposes its cost, then repeat that same scenario after
the change and check visual behavior separately.
