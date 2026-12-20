#!/usr/bin/env python3
"""How many Windows x86-64 copies went out, per release, quarter and year (ADR 0190).

Counts the downloads GitHub reports for the Windows x86-64 installers of every
release: the NSIS `*_x64-setup.exe` and the `*_x64_en-US.msi`. The updater
downloads those same files, so an automatic update is counted with a manual
download. Signature files (`.sig`) and the manifests are left out.

GitHub keeps one running total per file and no dates, so a quarter cannot be
read from it directly. This script therefore does two things:

1. It saves a snapshot of every total into a folder (`--snapshots`, by default
   `docs/release-readiness/downloads/`) each time it runs. Keep those files:
   the downloads of a quarter are the difference between the last snapshot
   before it began and the last one before it ended, and they are exact only
   when snapshots were taken at the quarter's edges. Run it on the first day
   of each quarter.
2. Until there are such snapshots it also shows each release's total under
   the quarter it was published in. That is an estimate only: a release keeps
   being downloaded after its quarter ends.

The pool figures it prints beside the counts are what ADR 0190 read on
2026-12-20: Access Advance's yearly credit of $25,000, given as $6,250 a
quarter, about 6,250 copies at $1 in its region 1; Via LA's first 100,000
units a year at $0. They are thresholds for a licensee. Lumepeer holds no
licence, so they say how far the volume is from them, not that anything is
covered.

  python tools/windows-downloads.py [--repo owner/name] [--snapshots DIR] [--no-save]

`GITHUB_TOKEN` or `GH_TOKEN` in the environment raises GitHub's rate limit; the
releases are public and no token is needed. Only api.github.com is asked.
"""
import argparse
import datetime as dt
import json
import os
import re
import subprocess
import sys
import urllib.request

WINDOWS_X64 = re.compile(r"_x64-setup\.exe$|_x64_en-US\.msi$")
ACCESS_ADVANCE_QUARTER = 6_250
VIA_LA_YEAR = 100_000
DEFAULT_SNAPSHOTS = os.path.join("docs", "release-readiness", "downloads")


def default_repo():
    try:
        url = subprocess.run(
            ["git", "remote", "get-url", "origin"], capture_output=True, text=True, check=True
        ).stdout.strip()
    except (OSError, subprocess.CalledProcessError):
        return None
    found = re.search(r"github\.com[:/]([^/]+/[^/.]+)", url)
    return found.group(1) if found else None


def get(url):
    request = urllib.request.Request(url, headers={"Accept": "application/vnd.github+json"})
    token = os.environ.get("GITHUB_TOKEN") or os.environ.get("GH_TOKEN")
    if token:
        request.add_header("Authorization", f"Bearer {token}")
    with urllib.request.urlopen(request, timeout=30) as response:
        return json.load(response)


def releases(repo):
    page = 1
    while True:
        batch = get(f"https://api.github.com/repos/{repo}/releases?per_page=100&page={page}")
        if not batch:
            return
        yield from batch
        page += 1


def snapshot(repo):
    taken = dt.datetime.now(dt.timezone.utc).replace(microsecond=0)
    rows = {}
    for release in releases(repo):
        assets = {
            asset["name"]: asset["download_count"]
            for asset in release.get("assets", [])
            if WINDOWS_X64.search(asset["name"])
        }
        if assets:
            rows[release["tag_name"]] = {
                "published_at": release.get("published_at"),
                "assets": assets,
            }
    return {"repo": repo, "taken_at": taken.isoformat(), "releases": rows}


def total(snap):
    return sum(sum(row["assets"].values()) for row in snap["releases"].values())


def quarter_of(when):
    return when.year, (when.month - 1) // 3 + 1


def quarter_start(year, quarter):
    return dt.datetime(year, 3 * (quarter - 1) + 1, 1, tzinfo=dt.timezone.utc)


def parse(text):
    return dt.datetime.fromisoformat(text.replace("Z", "+00:00"))


def load_snapshots(folder):
    found = []
    if os.path.isdir(folder):
        for name in sorted(os.listdir(folder)):
            if name.endswith(".json"):
                with open(os.path.join(folder, name), encoding="utf-8") as handle:
                    found.append(json.load(handle))
    return sorted(found, key=lambda snap: snap["taken_at"])


def last_before(snaps, moment):
    earlier = [snap for snap in snaps if parse(snap["taken_at"]) <= moment]
    return earlier[-1] if earlier else None


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--repo", default=default_repo())
    parser.add_argument("--snapshots", default=DEFAULT_SNAPSHOTS)
    parser.add_argument("--no-save", action="store_true")
    args = parser.parse_args()
    if not args.repo:
        parser.error("no --repo, and the origin remote names no GitHub repository")

    now = snapshot(args.repo)
    if not args.no_save:
        os.makedirs(args.snapshots, exist_ok=True)
        name = now["taken_at"].replace(":", "").replace("+0000", "Z") + ".json"
        with open(os.path.join(args.snapshots, name), "w", encoding="utf-8") as handle:
            json.dump(now, handle, indent=1, sort_keys=True)
        print(f"snapshot saved: {os.path.join(args.snapshots, name)}")

    print(f"\nWindows x86-64 installer downloads, {args.repo}, as of {now['taken_at']}")
    print("(manual downloads and automatic updates together; GitHub gives totals only)\n")
    by_release = sorted(
        now["releases"].items(), key=lambda item: item[1]["published_at"] or "", reverse=True
    )
    for tag, row in by_release:
        print(f"  {tag:<14} {(row['published_at'] or '')[:10]}  {sum(row['assets'].values()):>8}")
    print(f"  {'all releases':<26}  {total(now):>8}\n")

    print("Per quarter, from the snapshots kept:")
    snaps = load_snapshots(args.snapshots) if not args.no_save else load_snapshots(args.snapshots) + [now]
    snaps = sorted({snap["taken_at"]: snap for snap in snaps}.values(), key=lambda s: s["taken_at"])
    first = parse(snaps[0]["taken_at"]) if snaps else parse(now["taken_at"])
    year, quarter = quarter_of(first)
    current = quarter_of(parse(now["taken_at"]))
    exact_any = False
    while (year, quarter) <= current:
        start = quarter_start(year, quarter)
        end = quarter_start(year + quarter // 4, quarter % 4 + 1)
        before = last_before(snaps, start)
        upto = last_before(snaps, end - dt.timedelta(seconds=1))
        if before and upto:
            exact = (start - parse(before["taken_at"])).days < 7
            exact_any |= exact
            count = total(upto) - total(before)
            note = "" if exact else " (the snapshot before it is over a week early: includes earlier downloads)"
            open_note = " so far" if (year, quarter) == current else ""
            print(f"  {year} Q{quarter}: {count}{open_note}  (Access Advance reference {ACCESS_ADVANCE_QUARTER}){note}")
        else:
            print(f"  {year} Q{quarter}: unknown: no snapshot from before it began")
        year, quarter = (year + 1, 1) if quarter == 4 else (year, quarter + 1)
    if not exact_any:
        print("  No quarter is exact yet: run this on the first day of each quarter and keep the files.")

    print("\nEstimate only: each release's total under the quarter and year it was published in:")
    per_quarter, per_year = {}, {}
    for row in now["releases"].values():
        if not row["published_at"]:
            continue
        when = parse(row["published_at"])
        count = sum(row["assets"].values())
        per_quarter[quarter_of(when)] = per_quarter.get(quarter_of(when), 0) + count
        per_year[when.year] = per_year.get(when.year, 0) + count
    for (y, q), count in sorted(per_quarter.items()):
        print(f"  {y} Q{q}: {count}  (Access Advance reference {ACCESS_ADVANCE_QUARTER} a quarter)")
    for y, count in sorted(per_year.items()):
        print(f"  {y}: {count}  (Via LA reference {VIA_LA_YEAR} a year)")
    print(
        "\nThe references are free volumes for a licensee. Lumepeer holds no licence (ADR 0190)."
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
