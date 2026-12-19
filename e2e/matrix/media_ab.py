"""The picture's two transports compared on one pair, with one build (ADR 0189).

    python e2e/matrix/media_ab.py --guest win --host beta --seconds 90 --rounds 2

Every round connects the guest to the host twice: once with
LUMEPEER_MEDIA_STREAM_ONLY=1 on the guest, which keeps the picture on its
reliable ordered stream, and once without, which moves it to datagrams with
forward error correction. Both times the host's desktop shows the agent's
`motion` animation, so the encoder has the same work. After a warm-up the run
reads what each end logged over `--seconds`: the guest's "picture cadence"
(pictures a second, the longest gap between two, gaps over 100 ms, frames
never shown) and the host's encode report (frames encoded, frames held back
for the link) and "datagram picture" (parity, measured loss, keyframes the
guest asked for).

Writes target/e2e/matrix/media_ab.txt.
"""

import argparse
import os
import re
import statistics
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from harness import OUT, Host, connect, disconnect, load_config  # noqa: E402

CADENCE = "picture cadence"
ENCODE = "the last period of the encode loop"
DATAGRAM = "datagram picture"
FIELD = re.compile(r'(\w+)=("[^"]*"|\S+)')
WARM_UP = 10


def fields(line):
    """`key=value` pairs of one log line, with `Some(..)` and quotes taken off."""
    out = {}
    for key, value in FIELD.findall(line):
        value = value.strip('"')
        if value.startswith("Some(") and value.endswith(")"):
            value = value[5:-1]
        out[key] = value
    return out


def per_second(rows, key, seconds):
    """How much a cumulative counter grew a second, over the run."""
    counts = values(rows, key)
    return (counts[-1] - counts[0]) / seconds if len(counts) > 1 else None


def values(rows, key):
    out = []
    for row in rows:
        try:
            out.append(float(row[key]))
        except (KeyError, ValueError):
            pass
    return out


def log_size(machine):
    return machine.agent.call("log", grep=["\x00"], limit=1)["size"]


def describe(numbers, digits=1):
    if not numbers:
        return "-"
    spread = statistics.pstdev(numbers) if len(numbers) > 1 else 0.0
    return (f"mean {statistics.mean(numbers):.{digits}f} min {min(numbers):.{digits}f} "
            f"max {max(numbers):.{digits}f} sd {spread:.{digits}f}")


def one_run(cfg, guest_name, host_name, label, env, seconds, rust_log):
    guest_cfg = dict(cfg["hosts"][guest_name])
    guest_cfg["env"] = {**guest_cfg.get("env", {}), **env}
    guest, host = Host(guest_name, guest_cfg), Host(host_name, cfg["hosts"][host_name])
    guest.start(rust_log)
    host.start(rust_log)
    try:
        s = connect(guest, host, cfg["matrix"]["picture_timeout"])
        if s.connect_error or s.picture_error:
            return [f"{label}: no session ({s.connect_error or s.picture_error})"]
        host.agent.call("motion", timeout=60, secs=seconds + WARM_UP + 15)
        time.sleep(WARM_UP)
        guest_from, host_from = log_size(guest), log_size(host)
        time.sleep(seconds)
        cadence = [fields(line) for line in guest.log_lines(since=guest_from, grep=[CADENCE], limit=100000)]
        host_lines = host.log_lines(since=host_from, grep=[ENCODE, DATAGRAM], limit=100000)
        encode = [fields(line) for line in host_lines if ENCODE in line]
        datagram = [fields(line) for line in host_lines if DATAGRAM in line]
        transports = sorted({row.get("transport", "?") for row in cadence})
        lines = [
            f"{label}: path {s.path}, guest transport {transports}, {len(cadence)} guest windows, "
            f"{len(encode)} host windows",
            f"  guest pictures/s       {describe(values(cadence, 'fps'))}",
            f"  guest longest gap ms   {describe(values(cadence, 'longest_gap_ms'), 0)}",
            f"  guest gaps over 100 ms total {sum(values(cadence, 'gaps_over_100ms')):.0f}, "
            f"frames never shown {sum(values(cadence, 'unshown')):.0f}, "
            f"FEC-rebuilt shards {sum(values(cadence, 'recovered')):.0f}, "
            f"frames lost {sum(values(cadence, 'lost')):.0f}",
            f"  host encoded fps       {describe(values(encode, 'fps'))}",
            f"  host frames held       total {sum(values(encode, 'held')):.0f} "
            f"(per window {describe(values(encode, 'held'), 0)})",
            f"  host target fps/kbps   {sorted(set(values(encode, 'target_fps')))} / "
            f"{sorted(set(values(encode, 'target_kbps')))}, sent kbps {describe(values(encode, 'kbps'), 0)}",
            f"  host keyframes {sum(values(encode, 'keyframes')):.0f}, rtt ms {describe(values(encode, 'rtt_ms'), 0)}, "
            f"QUIC lost packets/s {per_second(encode, 'lost_packets', seconds)}",
        ]
        if datagram:
            lines.append(
                f"  host parity ‰ {describe(values(datagram, 'parity_permille'), 0)}, "
                f"path loss ‰ {describe(values(datagram, 'loss_permille'), 0)}, "
                f"keyframe requests since connect {max(values(datagram, 'recoveries') or [0]):.0f}")
        disconnect(s)
        return lines
    finally:
        guest.stop()
        host.stop()


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--guest", default="win")
    parser.add_argument("--host", default="beta")
    parser.add_argument("--seconds", type=float, default=90)
    parser.add_argument("--rounds", type=int, default=1)
    args = parser.parse_args()

    cfg = load_config()
    rust_log = cfg["matrix"].get("rust_log", "info")
    report = [f"media A/B {args.guest}->{args.host}, {args.seconds:.0f} s a run after {WARM_UP} s of warm-up, "
              f"{time.strftime('%Y-%m-%d %H:%M')}"]
    print(report[0], flush=True)
    for round_ in range(1, args.rounds + 1):
        for label, env in (("stream", {"LUMEPEER_MEDIA_STREAM_ONLY": "1"}), ("datagrams", {})):
            lines = one_run(cfg, args.guest, args.host, f"round {round_} {label}", env, args.seconds, rust_log)
            print("\n".join(lines), flush=True)
            report += lines
    OUT.mkdir(parents=True, exist_ok=True)
    (OUT / "media_ab.txt").write_text("\n".join(report) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
