"""Writes the clip the page plays: Main10, BT.2020, PQ, fields of known nits.

Top half, left to right: 100, 203, 400, 1000 and 0 nits, still. Bottom half
swaps between 100 and 600 nits on every picture. Every picture is a key frame,
so any one of them can be shown alone.

    py -3 clip.py <out dir>      needs ffmpeg with libx265
"""

import array
import json
import pathlib
import subprocess
import sys

WIDTH, HEIGHT, PICTURES, FPS = 1920, 1080, 40, 10
STILL = [100, 203, 400, 1000, 0]
SWAPPING = [100, 600]


def luma(nits: float) -> int:
    """SMPTE ST 2084 into a 10-bit limited-range code."""
    y = (nits / 10000) ** 0.1593017578125
    pq = ((0.8359375 + 18.8515625 * y) / (1 + 18.6875 * y)) ** 78.84375
    return round(64 + 876 * pq)


def picture(swapping: int) -> bytes:
    fifth = WIDTH // 5
    top = array.array("H", [luma(n) for n in STILL for _ in range(fifth)])
    bottom = array.array("H", [luma(swapping)] * WIDTH)
    grey = array.array("H", [512]) * (WIDTH * HEIGHT // 2)
    return top.tobytes() * (HEIGHT // 2) + bottom.tobytes() * (HEIGHT // 2) + grey.tobytes()


def access_units(stream: bytes) -> list[int]:
    """Lengths of the pictures: each begins at its access unit delimiter."""
    starts = []
    at = stream.find(b"\0\0\1")
    while at >= 0:
        if stream[at + 3] >> 1 & 0x3F == 35:
            starts.append(at - 1 if at and stream[at - 1] == 0 else at)
        at = stream.find(b"\0\0\1", at + 3)
    return [b - a for a, b in zip(starts, starts[1:] + [len(stream)])]


def main() -> None:
    out = pathlib.Path(sys.argv[1])
    out.mkdir(parents=True, exist_ok=True)
    colour = "colorprim=bt2020:transfer=smpte2084:colormatrix=bt2020nc:range=limited"
    params = f"keyint=1:bframes=0:repeat-headers=1:aud=1:log-level=error:{colour}"
    clip = out / "clip.hevc"
    encoder = subprocess.Popen(
        ["ffmpeg", "-hide_banner", "-loglevel", "error", "-y", "-f", "rawvideo",
         "-pix_fmt", "yuv420p10le", "-s", f"{WIDTH}x{HEIGHT}", "-r", str(FPS), "-i", "-",
         "-c:v", "libx265", "-preset", "ultrafast", "-crf", "8", "-profile:v", "main10",
         "-x265-params", params, str(clip)],
        stdin=subprocess.PIPE,
    )
    pictures = [picture(n) for n in SWAPPING]
    for i in range(PICTURES):
        encoder.stdin.write(pictures[i % 2])
    encoder.stdin.close()
    if encoder.wait():
        sys.exit("ffmpeg failed")
    subprocess.run(
        ["ffmpeg", "-hide_banner", "-loglevel", "error", "-y", "-r", str(FPS), "-i", str(clip),
         "-c", "copy", "-tag:v", "hvc1", "-color_primaries", "bt2020", "-color_trc", "smpte2084",
         "-colorspace", "bt2020nc", "-movflags", "+faststart", str(out / "clip.mp4")],
        check=True,
    )
    sizes = access_units(clip.read_bytes())
    assert len(sizes) == PICTURES, sizes
    (out / "clip.json").write_text(json.dumps({"sizes": sizes, "fps": FPS}))
    print(f"{len(sizes)} pictures, {clip.stat().st_size} bytes")


main()
