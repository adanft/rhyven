#!/usr/bin/env python3
"""What each step of a sweep cost, from one run of samples and one timeline.

    step-cost.py <samples.csv> <timeline.tsv> [how many to show]

The sampler runs beside the sweep for the whole session and knows nothing about
steps; the sweep appends one line per step saying when it began. A step's cost is
every reading taken between its own line and the next one — which is why the two
files share a wall clock and not a monotonic one, since a shell cannot read the
clock this process would rather have used.

Steps are ranked by processor time, because that is the number a step can be
blamed for. Memory is reported beside it but not ranked on: an overlay that opens
during one step and stays open is carried by every step after it, and calling the
last of those the expensive one would be reading the bill upside down.
"""

import os
import sys

TICKS = os.sysconf("SC_CLK_TCK")


def samples(path):
    """Every reading, grouped by the moment it was taken."""
    with open(path, encoding="utf-8") as handle:
        header = handle.readline().strip().split(",")
        moments = {}
        for line in handle:
            values = line.strip().split(",")
            if len(values) != len(header):
                continue
            row = dict(zip(header, values))
            try:
                epoch = float(row["epoch"])
                row = {
                    key: float(value) if key in ("epoch", "at") else int(value)
                    for key, value in row.items()
                }
            except ValueError:
                continue
            moments.setdefault(epoch, []).append(row)
    return moments


def timeline(path):
    """When each step began, in the order they ran."""
    steps = []
    with open(path, encoding="utf-8") as handle:
        for line in handle:
            stamp, _, label = line.strip().partition("\t")
            try:
                steps.append((float(stamp), label))
            except ValueError:
                continue
    return steps


def cost(moments, start, end):
    """One step's numbers, from the readings taken while it ran."""
    stamps = sorted(moment for moment in moments if start <= moment < end)
    if len(stamps) < 2:
        return None
    span = stamps[-1] - stamps[0]
    if span <= 0:
        return None

    def totals(stamp):
        return {row["pid"]: row for row in moments[stamp]}

    first, last = totals(stamps[0]), totals(stamps[-1])
    # Only the processes alive at both ends have a difference to take. One that
    # appeared mid-step has no earlier reading to subtract, and counting its
    # whole lifetime here would charge this step for everything that came before.
    both = set(first) & set(last)
    ticks = sum(
        (last[pid]["utime"] + last[pid]["stime"]) - (first[pid]["utime"] + first[pid]["stime"])
        for pid in both
    )
    switches = sum(
        (last[pid]["vctx"] + last[pid]["nvctx"]) - (first[pid]["vctx"] + first[pid]["nvctx"])
        for pid in both
    )
    return {
        "cpu": (ticks / TICKS) / span * 100.0,
        "switches": switches / span,
        "pss": max(sum(row["pss"] for row in moments[stamp]) for stamp in stamps) / 1024.0,
        "span": span,
    }


def main():
    if len(sys.argv) < 3:
        print(__doc__)
        return 1
    moments = samples(sys.argv[1])
    steps = timeline(sys.argv[2])
    limit = int(sys.argv[3]) if len(sys.argv) > 3 else 12
    if not moments or not steps:
        print("  nothing was sampled")
        return 0

    last_moment = max(moments) + 1.0
    measured = []
    for index, (start, label) in enumerate(steps):
        end = steps[index + 1][0] if index + 1 < len(steps) else last_moment
        summary = cost(moments, start, end)
        if summary:
            measured.append((label, summary))

    if not measured:
        print("  the sampler and the timeline did not overlap")
        return 0

    print()
    print("  %-38s %7s %9s %8s %6s" % ("step", "cpu", "ctx/s", "pss", "for"))
    print("  " + "-" * 72)
    for label, summary in sorted(measured, key=lambda item: -item[1]["cpu"])[:limit]:
        print(
            "  %-38s %6.1f%% %9.0f %7.1fM %5.1fs"
            % (label[:38], summary["cpu"], summary["switches"], summary["pss"], summary["span"])
        )
    quiet = min(measured, key=lambda item: item[1]["cpu"])
    print()
    print(
        "  %d steps measured; the quietest was %s at %.1f%%."
        % (len(measured), quiet[0], quiet[1]["cpu"])
    )
    print("  Ranked by processor time, which is the part a step is answerable for.")
    print("  Memory is what was resident while it ran, not what it added.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
