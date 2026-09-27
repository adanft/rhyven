# MOTOR-08: measurement before optimization

**Status: closed as a bounded investigation on 2026-09-27, with no runtime
optimization retained.** The user approved one final controlled round followed
by a decision, including closure without a code change if no improvement was
justified. No renderer, sampling cadence, UI, worker policy or persistent driver
setting was changed. This is not a claim of improved performance, resolved driver
behavior or complete graphical validation.

## Closing decision

The tested active workload spends most measured CPU time inside `eglSwapBuffers`.
Host placement explained a major source of variation, and the tested NVIDIA
yield option offered no consistent benefit. The evidence does not justify
changing Rhyven's caches or reducing rendering cadence to make these numbers
smaller. Other workloads could expose different costs; they were not ruled out.

The final round used the same symbol-bearing release binary described below
(SHA-256 `d10a5e3b575dd18988434007514f96dabb29b664288d7488b5fc486983b80886`).
Its runtime source is unchanged between build revision `82d5e13` and the checkout
used for this round, `68f5357`; the intervening commits only document evidence.
Each of five fresh resident processes had ten seconds of warmup followed by 400
workspace dispatches at a requested 10 Hz. The test window stayed at 800 × 600
on the host's 60 Hz monitor. The swap probe remained identical in all five runs;
`perf` was not attached and `__GL_YIELD` was unset.

| Run | Window, seconds | CPU, % of one core | Complete swaps | Swaps/second | Process CPU accounted for inside swap |
| --- | ---: | ---: | ---: | ---: | ---: |
| 1 | 40.372 | 12.61 | 2,418 | 59.89 | 93.20% |
| 2 | 40.362 | 13.06 | 2,423 | 60.03 | 93.53% |
| 3 | 40.366 | 13.28 | 2,422 | 60.00 | 94.00% |
| 4 | 40.365 | 13.43 | 2,422 | 60.00 | 94.05% |
| 5 | 40.374 | 13.72 | 2,423 | 60.01 | 94.04% |

The predeclared diagnostic comparability checks passed: all swap rates were in
57–63/s, and `(maximum CPU - minimum CPU) / median CPU` was **8.39%**, below the
20% limit. Median CPU was 13.28% of one core. These are limited comparability
checks, not statistical confidence or a product performance budget. The earlier
5% active-workload investigation threshold is still exceeded, not "fixed".

A sixth run with the same binary, placement and workload, but **without the swap
probe**, measured 14.32% of one core over 40.356 seconds. Its swaps were not
counted. This single, later sanity check is not an A/B improvement or an estimate
of probe overhead; ordering, thermal state and background activity can matter.

All 246 placement snapshots (41 per run) confirmed the selected monitor, 800 ×
600 size, floating/not-hidden window, active host workspace and approximately
60 Hz refresh. This is a visibility proxy, not proof of pixel-level occlusion
control; background desktop activity was not eliminated. All 2,400 workload
dispatches succeeded. The five traces had no failed swaps or dropped records and
one active swap target per measured window. FDs ended at 72 in every run, with
transient samples up to 75. Threads went from 15 to 14. All six residents, the
nested compositor and private bus exited with status 0. The original resident
was not stopped.

### Separate follow-up work, not prerequisites for this agreed closure

| Follow-up | Evidence and remaining limit |
| --- | --- |
| EGL/driver cost | Swap dominates this artificial continuous-animation workload. Internal cause, driver changes and physical-session comparisons remain unverified. No `USLEEP` recommendation is retained. |
| Output hotplug/scaling | The nested headless probe failed with GBM allocation errors before one complete cycle. Repair that test environment before claiming lifecycle coverage. |
| Other performance scenarios | Panel interaction, hidden surfaces, wallpaper and long resource-retention tests are not certified by this round. Untested cache optimizations remain hypotheses, not rejected implementations. |
| Presentation and hardware reliability | No visual-latency distribution, GPU-memory accounting or proof of resolving the historical freeze was obtained. Swap timings are not presentation timings. |

These items require separately scoped work; closing MOTOR-08 does not mark them
as passed. The decision and its evidence are documentation-only and can be
reverted independently of the runtime corrections in MOTOR-01 through MOTOR-07.

## Earlier measurements

The idle pilot below did not exceed its investigation threshold of 1% of one
CPU core; that threshold was not a product performance guarantee either.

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

## Active workload: CPU profile and unprofiled repeats

At revision `82d5e13` (the same runtime source, with baseline documentation), a
separate release build used `CARGO_PROFILE_RELEASE_DEBUG=line-tables-only` and
no other profile override. `perf` 7.2.7 worked as the ordinary user with
`perf_event_paranoid=2`; no kernel permissions were changed.
The symbol-bearing binary's SHA-256 was
`d10a5e3b575dd18988434007514f96dabb29b664288d7488b5fc486983b80886`.

The workload alternated workspaces 1 and 2 inside the nested compositor, with
400 successful dispatches at a requested 10 Hz over approximately 40 seconds.
The output was 947 × 1028 at scale 1, unlike the earlier idle pilot. The
investigation threshold was 5% of one core; it is not a frame-time budget.

One diagnostic capture attached only to the resident PID using `cpu-clock:u`,
499 Hz and a 16,384-byte DWARF stack. It collected 1,860 samples with zero reported
lost samples. Process accounting showed 9.58% of one core while instrumented.
Self samples were primarily in `libnvidia-eglcore` (74.14%) and the vDSO clock
routine (18.82%); Rhyven's binary accounted for 2.63%. Call chains reaching Rust
identified `render.rs`'s `eglSwapBuffers` call as the dominant observed path.

**Attribution limit:** the stacks are incomplete. Only 1,083 samples reached
`Renderer::render`; none reached `__libc_start_main`, and NVIDIA's internal
symbols were unavailable. These data localize an investigation to the EGL swap
path; they do not establish the reason for that cost, a driver defect, a specific
wait mechanism, or a connection to the historical freeze. A deeper or otherwise
validated stack capture is required before trusting full call-path attribution.

Three unprofiled repetitions used the same symbol-bearing release binary and
workload. CPU consumption was **7.98%, 11.47% and 14.67% of one core**. Geometry
matched the profiled run at the session's endpoints. All residents and the nested
compositor/bus exited with status 0. FDs repeatedly returned to 72, with transient
readings up to 75; the first run ended at 75, so endpoint subtraction alone would
have misrepresented the observed pattern.

The wide variation prevents a reliable performance comparison or an estimate of
profiler overhead. Parent activity/occlusion and driver state were not controlled.
No frame latencies or presentation timestamps were collected. Do not change
shader caches, rendering cadence or driver settings based on these percentages
alone: this experiment has not established a beneficial runtime change.

## Direct swap timing and rejected yield-policy experiment

A deeper 64,000-byte DWARF capture collected 3,070 samples without reported loss;
2,705 reached `Renderer::render`, but none reached `__libc_start_main`. Increasing
stack depth improved attribution without making the stacks complete.

To measure the call directly, a temporary, resident-only `LD_PRELOAD` probe
wrapped `eglSwapBuffers`. It forwarded arguments/results, measured monotonic and
thread-CPU time around the call, stored at most 8,192 records, and wrote its CSV
only at teardown. It added no worker or per-frame file I/O. A fake-EGL fixture
checked handle forwarding, return-value preservation and wall/CPU clock accounting
without using a GPU. This diagnostic is not shipped or enabled in Rhyven.

One 40.083-second active window contained 2,400 complete swaps. Inside those
calls, thread CPU totalled **3.995 seconds**, versus **4.019 seconds elapsed** and
**4.38 seconds of process CPU** from `/proc`: approximately 91% of measured process
CPU was spent inside swap. The complete trace had 2,412 calls, zero failed swaps
and zero dropped probe records. These are call timings, not presentation latency.
Near-equal CPU/wall time indicates on-CPU work in the call, not merely sleeping;
it does not identify the driver's internal reason for that work.

NVIDIA's installed README documents `__GL_YIELD=USLEEP` as an alternative to its
default yield behavior. A process-local ABBA experiment tested unset / USLEEP /
USLEEP / unset with identical probes and workload, without changing the host
environment or system configuration:

| Condition | Process CPU, % of one core | Complete swaps | CPU seconds inside swap |
| --- | ---: | ---: | ---: |
| unset | 21.49 | 4,801 | 7.905 |
| USLEEP | 20.75 | 4,812 | 7.640 |
| USLEEP | 19.03 | 4,797 | 7.107 |
| unset | 19.07 | 4,815 | 6.764 |

All calls succeeded and all test processes exited normally. **Do not adopt this
option based on these results:** there was no consistent advantage over the
normal configuration, and its effect on this EGL path was not established.

This experiment's nested geometry was 911 × 1388, not 947 × 1028 as in the previous
capture. Its swap rate was also roughly twice as high, despite the nested output
still advertising 60 Hz. A subsequent 12-second trace with per-surface IDs found
1,432 swaps on one surface (119.05/s; median inter-call spacing 8.265 ms), ruling
out multiple surfaces as the explanation for that trace. Host outputs at 60, 75
and 120 Hz are a potential confounder: nested output metadata alone is not enough
to establish actual callback cadence. Do not infer a Rhyven pacing defect or
compare CPU totals across these runs without controlling host placement.

### Host-placement check

A follow-up fixed the test window at 800 × 600 and placed only that owned window
on the host's 60 Hz and 119.998 Hz monitors in turn. Each resident received ten
seconds of warmup and 120 workspace dispatches over twelve seconds. Both nested
output snapshots still reported 800 × 600, scale 1 and **60 Hz**.

| Host refresh | Complete swaps | Swaps/second | Process CPU seconds | CPU seconds inside swap |
| --- | ---: | ---: | ---: | ---: |
| 60 Hz | 718 | 59.69 | 1.47 | 1.371 |
| 119.998 Hz | 1,445 | 120.15 | 2.53 | 2.367 |

Both traces involved one EGL surface, with no failed calls or dropped records.
All test children exited with status 0 and the original resident stayed running.
The host was controlled through its Lua API, targeting the nested compositor's
PID/address only; no global rules, monitor modes or refresh settings were changed.
Earlier attempts using legacy dispatcher syntax aborted before measurement.

This paired diagnostic exposes a concrete confounder: the effective nested swap
cadence followed host placement, not the advertised nested refresh. It is not
evidence that Rhyven requested duplicate frames, and it does not justify capping
its rendering at 60 Hz. About 93% of process CPU remained inside swap in both
runs. These two short windows still are not a reproducible optimization benchmark
or a latency result. Future before/after runs must fix and record host placement,
window geometry, visibility and **observed** swap count as well as build identity.

## Virtual output probe: blocked, not passed

A separate probe attempted five nested headless-output add/scale/remove cycles.
The first cycle reached the layer-existence check, but requesting 1280 × 720 at
scale 2 did not produce the expected monitor state within the 15-second deadline.
Aquamarine logged repeated GBM allocation failures for that size/format. The
harness aborted; no full cycle completed. Resident, nested compositor and private
bus all then exited with status 0, without stopping the user's desktop.

This is a failed test-environment path, **not validated output scaling or hotplug**
and not proof of a Rhyven defect. Resolve that environment limitation before
repeating output-lifecycle measurements; do not treat layer existence alone as
successful pixel presentation.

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
