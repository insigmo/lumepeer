#!/usr/bin/env python3
"""Do the files a release ships carry an H.265 codec of their own? (ADR 0190)

Lumepeer encodes and decodes H.265 only through what the machine already has:
Media Foundation and the GPU's encoder on the host, the WebView's decoder on
the guest. It must never carry an H.265 implementation of its own, and
`deny.toml` bans the crates that would bring one. This is the check on the
files themselves: no library of x265, Kvazaar, libde265, OpenHEVC, libheif or
FFmpeg's libavcodec, by file name or by the strings each leaves in its code.

  python ci/check-no-hevc-codec.py <file or directory or glob> [...]

Directories are walked. Compressed containers (an NSIS installer, an MSI, a
.deb) are not unpacked: point it at what goes into them, the executables and
libraries the build left in `target/<triple>/release`. Exits non-zero naming
every hit.
"""
import glob
import os
import re
import sys

# Names a codec's own library file would have.
NAMES = re.compile(r"(x265|kvazaar|libde265|openhevc|libheif|avcodec)", re.IGNORECASE)

# What each codec writes into the code it is linked into: its log prefixes,
# its version banners, its exported entry points.
MARKERS = [
    (b"x265_encoder_open", "x265"),
    (b"x265 [%s]", "x265"),
    (b"x265 - H.265/HEVC codec", "x265"),
    (b"Kvazaar HEVC", "Kvazaar"),
    (b"kvz_api_get", "Kvazaar"),
    (b"de265_new_decoder", "libde265"),
    (b"libde265", "libde265"),
    (b"OpenHEVC", "OpenHEVC"),
    (b"heif_context_alloc", "libheif"),
    (b"avcodec_send_packet", "libavcodec"),
    (b"avcodec_find_decoder", "libavcodec"),
]
LAVC = re.compile(rb"Lavc\d{2}\.\d{1,3}\.\d{3}")

# Executables and libraries; anything else is not code that runs.
CODE = (".exe", ".dll", ".so", ".dylib", "")


def files(arguments):
    for argument in arguments:
        for path in glob.glob(argument) or [argument]:
            if os.path.isdir(path):
                for root, _, names in os.walk(path):
                    for name in names:
                        yield os.path.join(root, name)
            elif os.path.isfile(path):
                yield path


def is_code(path):
    name = os.path.basename(path).lower()
    extension = os.path.splitext(name)[1]
    return extension in CODE or ".so." in name


def hits_in(path):
    hits = []
    if NAMES.search(os.path.basename(path)):
        hits.append("its file name")
    if not is_code(path):
        return hits
    with open(path, "rb") as handle:
        data = handle.read()
    for marker, codec in MARKERS:
        if marker in data:
            hits.append(f"{codec} ({marker.decode()!r})")
    if LAVC.search(data):
        hits.append("libavcodec (a Lavc version string)")
    return hits


def main():
    if len(sys.argv) < 2:
        print(__doc__, file=sys.stderr)
        return 2
    seen = 0
    bad = 0
    for path in files(sys.argv[1:]):
        seen += 1
        hits = hits_in(path)
        if hits:
            bad += 1
            print(f"::error::{path} carries an H.265 codec of its own: {', '.join(hits)}")
    if seen == 0:
        print("::error::nothing to check: no file matched", file=sys.stderr)
        return 1
    print(f"checked {seen} files: {'no' if bad == 0 else bad} H.265 codec libraries")
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main())
