#!/usr/bin/env python3
"""Pixel and palette probing for control-centre-sweep.sh.

The sweep harness used to report only whether two frames differed. That cannot
tell a working control from a broken one. This helper is what lets it assert
instead: it reads the theme the shell actually resolves, decodes the frames grim
captures, and answers questions about specific pixels at derived coordinates.

Only the Python standard library is used, so the harness stays runnable by
anyone with no extra system packages. Frames are captured as binary PPM (P6),
which needs no decoder at all; this also writes the PNG the report links to, so
one capture serves both the probe and the screenshot.

Subcommands
  palette      resolve the theme the shell would use and print role=RRGGBB
  topng        convert a captured PPM to the PNG the report keeps
  sample       the representative colour of a box, as RRGGBB
  classify     the palette role a box's colour is nearest to, with its distance
  bands        run-length scan down a column, naming each run's role
  rowspan      the vertical extent of the row plate covering a point
  diff         compare two frames, discounting boxes the cursor was drawn in
  uniform      whether a frame is a single flat colour
"""

from __future__ import annotations

import argparse
import os
import re
import struct
import sys
import zlib
from collections import Counter

# ---------------------------------------------------------------------------
# Frames
# ---------------------------------------------------------------------------


class Frame:
    """A decoded P6 PPM: width, height, and one packed RGB triple per pixel."""

    __slots__ = ("width", "height", "pixels")

    def __init__(self, width: int, height: int, pixels: bytes) -> None:
        self.width = width
        self.height = height
        self.pixels = pixels

    @classmethod
    def read(cls, path: str) -> "Frame":
        with open(path, "rb") as handle:
            data = handle.read()
        if not data.startswith(b"P6"):
            raise SystemExit(f"{path}: not a binary PPM (grim -t ppm writes one)")
        # Three whitespace-separated header fields follow the magic, and a
        # comment may sit between any of them.
        fields: list[int] = []
        offset = 2
        while len(fields) < 3:
            while offset < len(data) and data[offset : offset + 1].isspace():
                offset += 1
            if data[offset : offset + 1] == b"#":
                while offset < len(data) and data[offset] != 0x0A:
                    offset += 1
                continue
            start = offset
            while offset < len(data) and not data[offset : offset + 1].isspace():
                offset += 1
            fields.append(int(data[start:offset]))
        offset += 1  # exactly one whitespace byte terminates the header
        width, height, maximum = fields
        if maximum != 255:
            raise SystemExit(f"{path}: only 8-bit PPM is handled, not maxval {maximum}")
        expected = width * height * 3
        body = data[offset : offset + expected]
        if len(body) != expected:
            raise SystemExit(f"{path}: truncated; wanted {expected} bytes, got {len(body)}")
        return cls(width, height, body)

    def at(self, x: int, y: int) -> tuple[int, int, int]:
        index = (y * self.width + x) * 3
        return self.pixels[index], self.pixels[index + 1], self.pixels[index + 2]

    def clamp_box(self, x: int, y: int, w: int, h: int) -> tuple[int, int, int, int]:
        x0 = max(0, min(x, self.width - 1))
        y0 = max(0, min(y, self.height - 1))
        x1 = max(x0 + 1, min(x + w, self.width))
        y1 = max(y0 + 1, min(y + h, self.height))
        return x0, y0, x1, y1

    def box_colours(self, x: int, y: int, w: int, h: int) -> Counter:
        """Every colour in a box, counted. The mode is what a fill reads as."""
        x0, y0, x1, y1 = self.clamp_box(x, y, w, h)
        tally: Counter = Counter()
        for row in range(y0, y1):
            base = (row * self.width + x0) * 3
            span = self.pixels[base : base + (x1 - x0) * 3]
            for index in range(0, len(span), 3):
                tally[(span[index], span[index + 1], span[index + 2])] += 1
        return tally

    def write_png(self, path: str) -> None:
        stride = self.width * 3
        raw = bytearray()
        for row in range(self.height):
            raw.append(0)  # filter type 0: no filtering
            raw += self.pixels[row * stride : (row + 1) * stride]

        def chunk(kind: bytes, payload: bytes) -> bytes:
            return (
                struct.pack(">I", len(payload))
                + kind
                + payload
                + struct.pack(">I", zlib.crc32(kind + payload) & 0xFFFFFFFF)
            )

        header = struct.pack(">IIBBBBB", self.width, self.height, 8, 2, 0, 0, 0)
        with open(path, "wb") as handle:
            handle.write(b"\x89PNG\r\n\x1a\n")
            handle.write(chunk(b"IHDR", header))
            handle.write(chunk(b"IDAT", zlib.compress(bytes(raw), 6)))
            handle.write(chunk(b"IEND", b""))


# ---------------------------------------------------------------------------
# The theme
#
# The rule the report asserts against is stated in terms of roles — a lit badge
# wears the accent, an unlit one the panel's own floor — so the roles have to
# come from the theme in force rather than from a remembered hex. There is no
# library target to link against, so the palettes are read where they are
# written: src/theme/palette.rs, resolved through exactly the rule
# src/theme/catalogue.rs uses. A user catalogue (themes.json, the reference
# rice's own format) wins over the built-ins when one exists, as it does in the
# shell.
# ---------------------------------------------------------------------------

# Only the roles the panel actually paints with are needed, and every one of
# them is opaque. A role whose value cannot be read is reported as missing
# rather than guessed at, so a check never passes against an invented colour.
WANTED_ROLES = (
    "background",
    "surface",
    "surface_raised",
    "surface_hover",
    "border",
    "border_strong",
    "text",
    "text_muted",
    "text_subtle",
    "on_accent",
    "primary",
    "secondary",
    "info",
    "success",
    "warning",
    "danger",
)

SRGB8 = re.compile(r"Color::srgb8\(\s*([^,]+),\s*([^,]+),\s*([^)]+)\)")
FLOOR_CONST = re.compile(
    r"const\s+([A-Z0-9_]+)\s*:\s*Color\s*=\s*Color::srgb8\(([^)]*)\)\s*;"
)
PALETTE_CONST = re.compile(
    r"pub\(crate\)\s+const\s+([A-Z0-9_]+)\s*:\s*Self\s*=\s*Self\s*\{(.*?)\n    \};",
    re.S,
)
KEY_ARM = re.compile(r"Self::(\w+)\s*=>\s*\"([^\"]+)\"")
PALETTE_ARM = re.compile(r"Self::(\w+)\s*=>\s*Palette::([A-Z0-9_]+)")
ALL_LIST = re.compile(r"const\s+ALL\s*:\s*\[Self;\s*\d+\]\s*=\s*\[(.*?)\];", re.S)


def _byte(text: str) -> int:
    return int(text.strip(), 0)


def parse_built_in_palettes(repo: str) -> dict[str, dict[str, tuple[int, int, int]]]:
    source = os.path.join(repo, "src", "theme", "palette.rs")
    with open(source, encoding="utf-8") as handle:
        text = handle.read()

    floors = {
        name: tuple(_byte(part) for part in body.split(","))
        for name, body in FLOOR_CONST.findall(text)
    }

    palettes: dict[str, dict[str, tuple[int, int, int]]] = {}
    for name, body in PALETTE_CONST.findall(text):
        roles: dict[str, tuple[int, int, int]] = {}
        for line in body.splitlines():
            field, _, value = line.strip().partition(":")
            field = field.strip()
            if field not in WANTED_ROLES:
                continue
            value = value.strip().rstrip(",")
            literal = SRGB8.search(value)
            if literal:
                roles[field] = tuple(_byte(part) for part in literal.groups())
                continue
            referenced = re.fullmatch(r"Self::([A-Z0-9_]+)", value)
            if referenced and referenced.group(1) in floors:
                roles[field] = floors[referenced.group(1)]
        palettes[name] = roles
    return palettes


def parse_catalogue_order(repo: str) -> list[tuple[str, str]]:
    """Every built-in theme as (stored key, palette const), in catalogue order."""
    source = os.path.join(repo, "src", "theme", "mod.rs")
    with open(source, encoding="utf-8") as handle:
        text = handle.read()
    keys = dict(KEY_ARM.findall(text))
    constants = dict(PALETTE_ARM.findall(text))
    listed = ALL_LIST.search(text)
    if not listed:
        return [(keys[name], constants[name]) for name in keys if name in constants]
    order = re.findall(r"Self::(\w+)", listed.group(1))
    return [
        (keys[name], constants[name])
        for name in order
        if name in keys and name in constants
    ]


def parse_user_catalogue(path: str) -> list[tuple[str, dict[str, tuple[int, int, int]]]]:
    """themes.json in the reference rice's format, if the machine has one.

    Only the roles this harness probes with are taken, and only where the file
    states them outright. The shell derives a few roles it does not state; those
    are left missing here so a check against one says so instead of passing
    against a value this never computed.
    """
    try:
        import json

        with open(path, encoding="utf-8") as handle:
            document = json.load(handle)
    except (OSError, ValueError):
        return []
    if not isinstance(document, dict):
        return []
    themes = []
    for key, fields in document.items():
        if not isinstance(fields, dict):
            continue
        roles: dict[str, tuple[int, int, int]] = {}
        for role in WANTED_ROLES:
            value = fields.get(role)
            if isinstance(value, str):
                colour = _hex(value)
                if colour:
                    roles[role] = colour
        themes.append((key, roles))
    return themes


def _hex(value: str) -> tuple[int, int, int] | None:
    text = value.strip().lstrip("#")
    if len(text) != 6:
        return None
    try:
        return int(text[0:2], 16), int(text[2:4], 16), int(text[4:6], 16)
    except ValueError:
        return None


def resolve_palette(repo: str, config_home: str) -> tuple[str, str, dict]:
    """(stored key, where the palette came from, roles) for the theme in force.

    The resolution rule is the shell's own (src/theme/catalogue.rs): the stored
    key is looked up in the catalogue, and a key that names nothing falls to the
    catalogue's first entry rather than to an error.
    """
    stored = ""
    try:
        with open(os.path.join(config_home, "wayface", "theme"), encoding="utf-8") as handle:
            stored = handle.read().strip()
    except OSError:
        pass

    user = parse_user_catalogue(os.path.join(config_home, "wayface", "themes.json"))
    if user:
        for key, roles in user:
            if key == stored:
                return stored, f"themes.json:{key}", roles
        key, roles = user[0]
        return stored, f"themes.json:{key} (fallback: the stored name is not in it)", roles

    palettes = parse_built_in_palettes(repo)
    catalogue = parse_catalogue_order(repo)
    if not catalogue:
        raise SystemExit("no built-in themes could be read from src/theme/")
    for key, constant in catalogue:
        if key == stored and constant in palettes:
            return stored, f"built-in:{constant}", palettes[constant]
    key, constant = catalogue[0]
    return (
        stored,
        f"built-in:{constant} (fallback: the stored name is not in the catalogue)",
        palettes.get(constant, {}),
    )


# The panel names its colours by job, not by palette role. This is the mapping
# Colors::resolve makes in src/features/controlcenter/scene.rs, kept here so the
# report can say "accent" where the drawing code says "accent".
PANEL_ROLES = {
    "panel": "background",
    "panel_border": "border",
    "row": "surface",
    "row_hover": "secondary",
    "text": "text",
    "text_muted": "text_muted",
    "accent": "primary",
    "track": "surface_raised",
    "slider_track": "border",
    "on_accent": "on_accent",
    "danger": "danger",
}


def panel_colours(roles: dict) -> dict[str, tuple[int, int, int]]:
    return {
        name: roles[role] for name, role in PANEL_ROLES.items() if role in roles
    }


# ---------------------------------------------------------------------------
# Comparing a probe to the palette
# ---------------------------------------------------------------------------


def parse_palette_argument(text: str) -> dict[str, tuple[int, int, int]]:
    table: dict[str, tuple[int, int, int]] = {}
    for item in text.split(","):
        name, _, value = item.partition("=")
        colour = _hex(value)
        if name.strip() and colour:
            table[name.strip()] = colour
    return table


def distance(a: tuple[int, int, int], b: tuple[int, int, int]) -> int:
    """The largest per-channel difference.

    A maximum rather than a sum: two colours a theme means to be different
    differ hugely on at least one channel, and a fill that has been composited
    or rounded moves a little on all three. The maximum separates those two
    without needing a curve.
    """
    return max(abs(a[0] - b[0]), abs(a[1] - b[1]), abs(a[2] - b[2]))


def nearest(colour: tuple[int, int, int], table: dict) -> tuple[str, int]:
    best_name, best = "", 1 << 30
    for name, value in table.items():
        gap = distance(colour, value)
        if gap < best:
            best_name, best = name, gap
    return best_name, best


def as_hex(colour: tuple[int, int, int]) -> str:
    return "%02x%02x%02x" % colour


# ---------------------------------------------------------------------------
# Subcommands
# ---------------------------------------------------------------------------


def command_palette(args: argparse.Namespace) -> int:
    stored, source, roles = resolve_palette(args.repo, args.config_home)
    print(f"theme_key={stored}")
    print(f"theme_source={source}")
    for name, colour in sorted(panel_colours(roles).items()):
        print(f"{name}={as_hex(colour)}")
    return 0


def command_topng(args: argparse.Namespace) -> int:
    Frame.read(args.ppm).write_png(args.png)
    return 0


def command_sample(args: argparse.Namespace) -> int:
    frame = Frame.read(args.ppm)
    tally = frame.box_colours(args.x, args.y, args.w, args.h)
    colour, count = tally.most_common(1)[0]
    total = sum(tally.values())
    print(f"{as_hex(colour)} {count}/{total}")
    return 0


def command_classify(args: argparse.Namespace) -> int:
    """Name the role a box is painted in, and how far off it is.

    The box's most common colour is what a fill reads as: a badge holds a glyph
    and a row holds text, so the mean would be a colour neither the theme nor
    the screen ever contained. Prints the expected role's own verdict as well,
    so a caller has EXPECTED and ACTUAL without a second call.
    """
    frame = Frame.read(args.ppm)
    table = parse_palette_argument(args.palette)
    tally = frame.box_colours(args.x, args.y, args.w, args.h)
    colour, count = tally.most_common(1)[0]
    total = sum(tally.values())
    name, gap = nearest(colour, table)
    share = count * 100 // max(total, 1)
    print(f"actual={as_hex(colour)} nearest={name} delta={gap} coverage={share}")
    if args.expect:
        wanted = table.get(args.expect)
        if wanted is None:
            print(f"verdict=unknown-role expected={args.expect}")
            return 3
        wanted_gap = distance(colour, wanted)
        print(f"expected={args.expect}:{as_hex(wanted)} expected_delta={wanted_gap}")
        print("verdict=" + ("match" if wanted_gap <= args.tolerance else "mismatch"))
        return 0 if wanted_gap <= args.tolerance else 1
    return 0


def command_bands(args: argparse.Namespace) -> int:
    """Every run of one colour down a column, named by role.

    This is how the harness derives geometry from content rather than from a
    formula: a row plate is painted in `row` on the panel's own floor, so the
    runs down a column inside the content area ARE the rows that exist on the
    screen for this run — however many the machine's networks, devices and
    audio streams happened to produce.
    """
    frame = Frame.read(args.ppm)
    table = parse_palette_argument(args.palette)
    runs: list[tuple[int, int, str, str]] = []
    current_role = None
    current_hex = ""
    start = args.y0
    for y in range(args.y0, min(args.y1, frame.height)):
        tally = frame.box_colours(args.x, y, args.width, 1)
        colour = tally.most_common(1)[0][0]
        role, gap = nearest(colour, table)
        if gap > args.tolerance:
            role = "other"
        if role != current_role:
            if current_role is not None and y - start >= args.minimum:
                runs.append((start, y - 1, current_role, current_hex))
            current_role, current_hex, start = role, as_hex(colour), y
    if current_role is not None and min(args.y1, frame.height) - start >= args.minimum:
        runs.append((start, min(args.y1, frame.height) - 1, current_role, current_hex))
    for top, bottom, role, value in runs:
        print(f"{top} {bottom} {bottom - top + 1} {role} {value}")
    return 0


def command_rowspan(args: argparse.Namespace) -> int:
    """How far the fill under a point extends up and down.

    Used to tell a row that is fully drawn from one the shell left clipped at
    the edge of a scrolling region: a half-drawn row is a run that stops at the
    clip rather than at its own height.
    """
    frame = Frame.read(args.ppm)
    target = frame.box_colours(args.x, args.y, args.width, 1).most_common(1)[0][0]
    top = args.y
    while top > 0:
        colour = frame.box_colours(args.x, top - 1, args.width, 1).most_common(1)[0][0]
        if distance(colour, target) > args.tolerance:
            break
        top -= 1
    bottom = args.y
    while bottom < frame.height - 1:
        colour = frame.box_colours(args.x, bottom + 1, args.width, 1).most_common(1)[0][0]
        if distance(colour, target) > args.tolerance:
            break
        bottom += 1
    print(f"{top} {bottom} {bottom - top + 1} {as_hex(target)}")
    return 0


def command_contains(args: argparse.Namespace) -> int:
    """How many pixels in a box wear one role.

    `classify` answers what a box is FILLED with, which is the wrong question
    for ink: a mark is drawn over a surface far larger than itself, so the
    surface always wins the count. A muted stream's glyph turns `danger` on a
    row that stays `row`, and the only way to see it is to ask how much danger
    is in there at all.
    """
    frame = Frame.read(args.ppm)
    wanted = _hex(args.colour)
    if wanted is None:
        raise SystemExit(f"--colour {args.colour} is not a six-digit hex colour")
    tally = frame.box_colours(args.x, args.y, args.w, args.h)
    matched = sum(
        count for colour, count in tally.items() if distance(colour, wanted) <= args.tolerance
    )
    total = sum(tally.values())
    print(f"{matched} {total}")
    return 0 if matched >= args.at_least else 1


def command_signature(args: argparse.Namespace) -> int:
    """A stable digest of one box, so two moments can be compared exactly.

    What a turning mark does is change where its ink is inside a circle that
    keeps its size, its place and its colours. No sampled colour moves, so
    nothing a classifier looks at moves either — but every pixel does. Two
    digests that differ are the mark having turned; two that match are a busy
    indicator that is not actually indicating anything.
    """
    frame = Frame.read(args.ppm)
    x0, y0, x1, y1 = frame.clamp_box(args.x, args.y, args.w, args.h)
    digest = zlib.crc32(b"")
    for row in range(y0, y1):
        base = (row * frame.width + x0) * 3
        digest = zlib.crc32(frame.pixels[base : base + (x1 - x0) * 3], digest)
    print("%08x" % (digest & 0xFFFFFFFF))
    return 0


def command_diff(args: argparse.Namespace) -> int:
    """What changed between two frames, discounting where the cursor was drawn.

    The nested compositor draws its cursor into the framebuffer, so every
    pointer move changes the captured frame whether or not the shell reacted.
    Boxes given with --mask are excluded, and what is left is reported with the
    rectangle it covers, so a report can say where something repainted rather
    than only that something did.
    """
    a = Frame.read(args.before)
    b = Frame.read(args.after)
    if a.width != b.width or a.height != b.height:
        print("changed 0 0 0 0 0 [the two frames are different sizes]")
        return 0
    if a.pixels == b.pixels:
        print("identical 0 0 0 0 0")
        return 0

    masks = []
    for item in args.mask or []:
        x, y, w, h = (int(part) for part in item.split(","))
        masks.append((x, y, x + w, y + h))

    def masked(x: int, y: int) -> bool:
        return any(x0 <= x < x1 and y0 <= y < y1 for x0, y0, x1, y1 in masks)

    count = 0
    left, top, right, bottom = a.width, a.height, -1, -1
    stride = a.width * 3
    # Whole rows, then blocks within a row, are compared as byte strings before
    # any pixel is looked at individually. Two frames of a panel that repainted
    # one badge are identical almost everywhere, and letting the interpreter
    # walk two million pixels to discover that costs seconds per step.
    block = 64  # pixels
    span = block * 3
    for y in range(a.height):
        base = y * stride
        row_a = a.pixels[base : base + stride]
        row_b = b.pixels[base : base + stride]
        if row_a == row_b:
            continue
        for chunk in range(0, stride, span):
            if row_a[chunk : chunk + span] == row_b[chunk : chunk + span]:
                continue
            for index in range(chunk, min(chunk + span, stride), 3):
                if row_a[index : index + 3] == row_b[index : index + 3]:
                    continue
                x = index // 3
                if masked(x, y):
                    continue
                count += 1
                left = min(left, x)
                right = max(right, x)
                top = min(top, y)
                bottom = max(bottom, y)
    if count == 0:
        print("cursor-only 0 0 0 0 0")
        return 0
    print(f"changed {count} {left} {top} {right} {bottom}")
    return 0


def command_uniform(args: argparse.Namespace) -> int:
    frame = Frame.read(args.ppm)
    first = frame.pixels[0:3]
    flat = all(
        frame.pixels[index : index + 3] == first
        for index in range(0, len(frame.pixels), 3 * 977)  # a coprime stride, so
        # the sample is spread across every row rather than down one column
    )
    print("flat" if flat else "painted")
    return 0


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="command", required=True)

    it = sub.add_parser("palette")
    it.add_argument("repo")
    it.add_argument("config_home")
    it.set_defaults(run=command_palette)

    it = sub.add_parser("topng")
    it.add_argument("ppm")
    it.add_argument("png")
    it.set_defaults(run=command_topng)

    it = sub.add_parser("sample")
    it.add_argument("ppm")
    it.add_argument("x", type=int)
    it.add_argument("y", type=int)
    it.add_argument("w", type=int, nargs="?", default=1)
    it.add_argument("h", type=int, nargs="?", default=1)
    it.set_defaults(run=command_sample)

    it = sub.add_parser("classify")
    it.add_argument("ppm")
    it.add_argument("x", type=int)
    it.add_argument("y", type=int)
    it.add_argument("w", type=int)
    it.add_argument("h", type=int)
    it.add_argument("--palette", required=True)
    it.add_argument("--expect", default="")
    it.add_argument("--tolerance", type=int, default=6)
    it.set_defaults(run=command_classify)

    it = sub.add_parser("bands")
    it.add_argument("ppm")
    it.add_argument("x", type=int)
    it.add_argument("y0", type=int)
    it.add_argument("y1", type=int)
    it.add_argument("--width", type=int, default=8)
    it.add_argument("--minimum", type=int, default=3)
    it.add_argument("--palette", required=True)
    it.add_argument("--tolerance", type=int, default=6)
    it.set_defaults(run=command_bands)

    it = sub.add_parser("rowspan")
    it.add_argument("ppm")
    it.add_argument("x", type=int)
    it.add_argument("y", type=int)
    it.add_argument("--width", type=int, default=8)
    it.add_argument("--tolerance", type=int, default=6)
    it.set_defaults(run=command_rowspan)

    it = sub.add_parser("contains")
    it.add_argument("ppm")
    it.add_argument("x", type=int)
    it.add_argument("y", type=int)
    it.add_argument("w", type=int)
    it.add_argument("h", type=int)
    it.add_argument("--colour", required=True)
    it.add_argument("--tolerance", type=int, default=24)
    it.add_argument("--at-least", type=int, default=1)
    it.set_defaults(run=command_contains)

    it = sub.add_parser("signature")
    it.add_argument("ppm")
    it.add_argument("x", type=int)
    it.add_argument("y", type=int)
    it.add_argument("w", type=int)
    it.add_argument("h", type=int)
    it.set_defaults(run=command_signature)

    it = sub.add_parser("diff")
    it.add_argument("before")
    it.add_argument("after")
    it.add_argument("--mask", action="append")
    it.set_defaults(run=command_diff)

    it = sub.add_parser("uniform")
    it.add_argument("ppm")
    it.set_defaults(run=command_uniform)

    args = parser.parse_args(argv)
    return args.run(args)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
