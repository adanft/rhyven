#!/usr/bin/env python3
"""Safely capture evidence around the resident-shutdown Hyprland freeze.

Without --signal this is a preflight only.  A signalled run may freeze the
graphical session; nested-compositor tests cannot reproduce NVIDIA/DRM/KMS
behaviour, so have a TTY or SSH session ready before using it.
"""

from __future__ import annotations

import argparse
import datetime as dt
import json
import os
import platform
import shutil
import signal
import subprocess
import sys
import threading
import time
from pathlib import Path

OUTPUT_LIMIT = 64 * 1024
COMMAND_TIMEOUT = 2.0
KILL_TIMEOUT = 1.0
EXIT_TIMEOUT = 10.0
PROBE_COUNT = 6


class ProbeError(RuntimeError):
    pass


def parse_stat(text: str) -> dict:
    tail = text[text.rfind(")") + 2 :].split()
    if len(tail) < 20:
        raise ValueError("short /proc stat record")
    return {
        "state": tail[0],
        "utime": int(tail[11]),
        "stime": int(tail[12]),
        "starttime": int(tail[19]),
    }


def read_process(pid: int, cmdline: bool = False) -> dict | None:
    try:
        stat = parse_stat(Path(f"/proc/{pid}/stat").read_text())
        record = {"pid": pid, "exe": os.readlink(f"/proc/{pid}/exe"), **stat}
        if cmdline:
            with open(f"/proc/{pid}/cmdline", "rb") as handle:
                raw = handle.read(OUTPUT_LIMIT)
            record["cmdline"] = [
                part.decode(errors="replace") for part in raw.split(b"\0") if part
            ]
            with open(f"/proc/{pid}/environ", "rb") as handle:
                environment = handle.read(OUTPUT_LIMIT).split(b"\0")
            prefix = b"HYPRLAND_INSTANCE_SIGNATURE="
            record["hyprland_instance"] = next(
                (item[len(prefix) :].decode(errors="replace") for item in environment if item.startswith(prefix)),
                None,
            )
        return record
    except (OSError, ValueError):
        return None


def is_resident(record: dict, signature: str | None = None) -> bool:
    argv = record.get("cmdline", [])
    return bool(
        record.get("state") != "Z"
        and len(argv) == 1
        and os.path.basename(argv[0]) == "rhyven"
        and os.path.basename(record.get("exe", "")).removesuffix(" (deleted)") == "rhyven"
        and (signature is None or record.get("hyprland_instance") == signature)
    )


def select_resident(records: list[dict], signature: str, requested_pid: int | None = None) -> dict:
    if requested_pid is not None:
        records = [record for record in records if record.get("pid") == requested_pid]
        if not records or not is_resident(records[0], signature):
            raise ProbeError(f"PID {requested_pid} is not this session's live bare rhyven resident")
        return records[0]
    matches = [record for record in records if is_resident(record, signature)]
    if len(matches) != 1:
        raise ProbeError(f"expected one live bare rhyven resident, found {len(matches)}")
    return matches[0]


def resident_target(requested_pid: int | None, signature: str) -> dict:
    if requested_pid is not None:
        record = read_process(requested_pid, True)
        return select_resident([record] if record else [], signature, requested_pid)
    records = []
    for name in os.listdir("/proc"):
        if name.isdigit():
            record = read_process(int(name))
            if record and os.path.basename(record["exe"]).removesuffix(" (deleted)") == "rhyven":
                record = read_process(int(name), True)
            if record and "cmdline" in record:
                records.append(record)
    return select_resident(records, signature)


def select_hyprland_instance(instances: list[dict], signature: str) -> dict:
    if not isinstance(instances, list):
        raise ProbeError("hyprctl instances -j did not return a list")
    matches = [item for item in instances if item.get("instance") == signature]
    if len(matches) != 1 or not isinstance(matches[0].get("pid"), int):
        raise ProbeError(
            f"expected one Hyprland instance for {signature!r}, found {len(matches)}"
        )
    return matches[0]


def same_identity(expected: dict, current: dict | None, resident: bool = False) -> bool:
    return bool(
        current
        and all(current.get(key) == expected.get(key) for key in ("pid", "starttime", "exe", "hyprland_instance"))
        and (not resident or is_resident(current))
    )


def classify(resident_exited: bool, hypr_matches: bool, probes: list[str]) -> str:
    if not resident_exited:
        return "resident-not-exited"
    if hypr_matches and len(probes) >= 2 and probes[-2:] == ["ok", "ok"]:
        return "compositor-responsive"
    if hypr_matches and probes and all(result == "timeout" for result in probes):
        return "compositor-unresponsive"
    return "inconclusive"


def clipped(data: bytes | None) -> str:
    data = data or b""
    suffix = b"\n[output truncated]\n" if len(data) > OUTPUT_LIMIT else b""
    return (data[:OUTPUT_LIMIT] + suffix).decode(errors="replace")


def drain_bounded(stream, destination: bytearray) -> None:
    try:
        while chunk := stream.read(8192):
            remaining = OUTPUT_LIMIT + 1 - len(destination)
            if remaining > 0:
                destination.extend(chunk[:remaining])
    except (OSError, ValueError):
        pass


def stop_command(child: subprocess.Popen) -> bool:
    try:
        os.killpg(child.pid, signal.SIGKILL)
    except ProcessLookupError:
        pass
    try:
        child.wait(timeout=KILL_TIMEOUT)
        return True
    except subprocess.TimeoutExpired:
        # Even SIGKILL cannot reap a process stuck in uninterruptible kernel sleep.
        return False


def run_command(argv: list[str], timeout: float = COMMAND_TIMEOUT) -> dict:
    started = time.monotonic()
    try:
        child = subprocess.Popen(
            argv,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            start_new_session=True,
        )
    except OSError as error:
        return {
            "argv": argv,
            "status": "error",
            "returncode": None,
            "seconds": round(time.monotonic() - started, 3),
            "stdout": "",
            "stderr": str(error),
        }
    output, errors = bytearray(), bytearray()
    readers = [
        threading.Thread(target=drain_bounded, args=(child.stdout, output), daemon=True),
        threading.Thread(target=drain_bounded, args=(child.stderr, errors), daemon=True),
    ]
    for reader in readers:
        reader.start()
    try:
        returncode = child.wait(timeout=timeout)
        status = "ok" if returncode == 0 else "error"
        reaped = True
    except subprocess.TimeoutExpired:
        reaped = stop_command(child)
        returncode, status = None, "timeout" if reaped else "unreaped"
    except BaseException:
        reaped = child.poll() is not None or stop_command(child)
        for reader in readers:
            reader.join(0.25)
        if reaped and not any(reader.is_alive() for reader in readers):
            child.stdout.close()
            child.stderr.close()
        raise
    for reader in readers:
        reader.join(0.25)
    if any(reader.is_alive() for reader in readers):
        returncode, status = None, "timeout"
    else:
        child.stdout.close()
        child.stderr.close()
    if not reaped:
        # Do not close a pipe while a reader may still be blocked on it.
        status = "unreaped"
        errors.extend(b"\n[child did not exit after SIGKILL]\n")
    return {
        "argv": argv,
        "status": status,
        "returncode": returncode,
        "seconds": round(time.monotonic() - started, 3),
        "stdout": clipped(bytes(output)),
        "stderr": clipped(bytes(errors)),
    }


def private_output_dir() -> Path:
    root = Path(__file__).resolve().parents[1] / "target" / "shutdown-freeze-probe"
    root.mkdir(parents=True, exist_ok=True)
    stamp = dt.datetime.now(dt.timezone.utc).strftime("%Y%m%dT%H%M%SZ")
    for suffix in ("", *map(str, range(1, 100))):
        path = root / (stamp + (f"-{suffix}" if suffix else ""))
        try:
            path.mkdir(mode=0o700)
            os.chmod(path, 0o700)
            return path
        except FileExistsError:
            pass
    raise ProbeError("could not allocate a unique output directory")


def write_json(path: Path, value) -> None:
    temporary = path.with_name(f".{path.name}.{os.getpid()}.tmp")
    try:
        with open(temporary, "x", encoding="utf-8") as handle:
            os.chmod(temporary, 0o600)
            handle.write(json.dumps(value, indent=2, sort_keys=True) + "\n")
            handle.flush()
            os.fsync(handle.fileno())
        os.replace(temporary, path)
    finally:
        temporary.unlink(missing_ok=True)


def signal_resident(resident: dict) -> float:
    if not hasattr(os, "pidfd_open") or not hasattr(signal, "pidfd_send_signal"):
        raise ProbeError("this Python/kernel lacks pidfd signaling; no signal sent")
    try:
        pidfd = os.pidfd_open(resident["pid"])
    except OSError as error:
        raise ProbeError(f"could not open resident pidfd; no signal sent: {error}") from error
    try:
        current = read_process(resident["pid"], True)
        if not same_identity(resident, current, resident=True):
            raise ProbeError("resident identity changed before SIGINT; no signal sent")
        observed = time.monotonic()
        signal.pidfd_send_signal(pidfd, signal.SIGINT)
        return observed
    finally:
        os.close(pidfd)


def monitor_result(command: dict) -> str:
    if command["status"] != "ok":
        return command["status"]
    try:
        return "ok" if isinstance(json.loads(command["stdout"]), list) else "error"
    except json.JSONDecodeError:
        return "error"


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--signal",
        action="store_true",
        help="send SIGINT after capturing baseline evidence",
    )
    parser.add_argument(
        "--resident-pid",
        type=int,
        help="validate and target this exact bare resident PID",
    )
    args = parser.parse_args()

    hyprctl = shutil.which("hyprctl")
    signature = os.environ.get("HYPRLAND_INSTANCE_SIGNATURE", "")
    if not hyprctl or not signature or not Path("/proc/self/stat").is_file():
        raise ProbeError("requires readable /proc, hyprctl, and HYPRLAND_INSTANCE_SIGNATURE")

    commands = [run_command([hyprctl, "instances", "-j"])]
    if commands[0]["status"] != "ok":
        raise ProbeError("hyprctl instances -j failed or timed out")
    try:
        instances = json.loads(commands[0]["stdout"])
    except json.JSONDecodeError as error:
        raise ProbeError("hyprctl instances -j did not return JSON") from error
    resident = resident_target(args.resident_pid, signature)
    hypr_instance = select_hyprland_instance(instances, signature)
    hypr = read_process(hypr_instance["pid"])
    if not hypr or hypr["state"] == "Z":
        raise ProbeError("the current Hyprland instance is not live")

    output = private_output_dir()
    grim, nvidia_smi = shutil.which("grim"), shutil.which("nvidia-smi")
    summary = {
        "mode": "signal" if args.signal else "preflight",
        "signal_sent": False,
        "output": str(output),
        "captured_utc": dt.datetime.now(dt.timezone.utc).isoformat(),
        "resident": resident,
        "hyprland": {**hypr, "instance": signature},
        "prerequisites": {
            "proc": True,
            "pidfd": hasattr(os, "pidfd_open")
            and hasattr(signal, "pidfd_send_signal"),
            "hyprctl": hyprctl,
            "grim": grim,
            "nvidia_smi": nvidia_smi,
        },
        "system": {"kernel": platform.release(), "python": platform.python_version()},
    }
    print(
        f"Resident target: PID {resident['pid']} starttime "
        f"{resident['starttime']} exe {resident['exe']}"
    )
    print(
        f"Hyprland target: PID {hypr['pid']} starttime "
        f"{hypr['starttime']} exe {hypr['exe']}"
    )
    print(f"Output: {output}")
    pidfd_available = summary["prerequisites"]["pidfd"]
    print(
        f"Prerequisites: /proc=yes pidfd={'yes' if pidfd_available else 'no'} "
        f"hyprctl={hyprctl} grim={grim or 'absent (optional)'}"
    )
    print("Nested tests do not cover NVIDIA/DRM/KMS behaviour.")
    if not args.signal:
        summary["classification"] = "preflight"
        write_json(output / "summary.json", summary)
        write_json(output / "commands.json", commands)
        print(
            "SAFE PREFLIGHT ONLY: no signal was sent. Re-run with --signal only "
            "from a session with TTY/SSH recovery access."
        )
        return 0

    print(
        "WARNING: SIGINT may freeze the graphical session. Keep a TTY or SSH "
        "session available; this probe will not restart or kill Hyprland.",
        file=sys.stderr,
    )
    commands += [
        run_command([hyprctl, "version"]),
        run_command([hyprctl, "-j", "monitors"]),
    ]
    if nvidia_smi:
        commands.append(
            run_command(
                [
                    nvidia_smi,
                    "--query-gpu=name,driver_version",
                    "--format=csv,noheader",
                ]
            )
        )
    if grim:
        commands.append(run_command([grim, str(output / "before.png")], 4.0))
    samples = [{"at": 0.0, **hypr}]
    write_json(output / "samples.json", samples)
    write_json(output / "commands.json", commands)
    write_json(output / "summary.json", summary)
    observed = signal_resident(resident)
    summary["signal_sent"] = True
    write_json(output / "summary.json", summary)
    deadline = observed + EXIT_TIMEOUT
    while time.monotonic() < deadline and same_identity(
        resident, read_process(resident["pid"], True), resident=True
    ):
        time.sleep(0.1)
    resident_exited = not same_identity(resident, read_process(resident["pid"], True), resident=True)
    summary["resident_exit_seconds"] = round(time.monotonic() - observed, 3)

    probe_states = []
    if resident_exited:
        for index in range(PROBE_COUNT):
            sample = read_process(hypr["pid"])
            if sample:
                samples.append({"at": round(time.monotonic() - observed, 3), **sample})
            command = run_command([hyprctl, "-j", "monitors"])
            command["kind"] = "post-exit-monitor"
            commands.append(command)
            probe_states.append(monitor_result(command))
            if index + 1 < PROBE_COUNT:
                time.sleep(0.25)
        if grim:
            commands.append(run_command([grim, str(output / "after.png")], 4.0))

    hypr_matches = same_identity(hypr, read_process(hypr["pid"]))
    outcome = classify(resident_exited, hypr_matches, probe_states)
    summary.update(
        {
            "classification": outcome,
            "monitor_probes": probe_states,
            "hyprland_identity_matches": hypr_matches,
        }
    )
    if len(samples) > 1:
        summary["hyprland_cpu_tick_delta"] = (
            samples[-1]["utime"]
            + samples[-1]["stime"]
            - samples[0]["utime"]
            - samples[0]["stime"]
        )

    write_json(output / "samples.json", samples)
    write_json(output / "commands.json", commands)
    write_json(output / "summary.json", summary)
    print(f"Classification: {outcome}; evidence: {output}")
    print(
        "Recovery: if the desktop is frozen, use the prepared TTY/SSH session "
        "to inspect or copy the artifacts and recover the session manually."
    )
    if outcome in ("resident-not-exited", "compositor-unresponsive"):
        return 1
    return 2 if outcome == "inconclusive" else 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except ProbeError as error:
        print(f"shutdown-freeze-probe: {error}", file=sys.stderr)
        raise SystemExit(2)
