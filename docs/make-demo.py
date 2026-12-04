#!/usr/bin/env python3
"""Render docs/demo.gif from the real output of the `why` binary.

Nothing here is mocked: the script runs the release binary in a checkout, captures its actual
ANSI output, and animates a terminal typing the commands and receiving those answers. Rerun it
after any change to the rendering and the README picture stays honest.

Requires ImageMagick built with the Pango delegate (`magick -list format | grep PANGO`).

    python3 docs/make-demo.py --repo /path/to/some/checkout
"""

from __future__ import annotations

import argparse
import html
import os
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

# The author's terminal palette (Material You, generated from the wallpaper).
BACKGROUND = "#1a1a1d"
FOREGROUND = "#e8d3de"
DIM = "#c4b5bf"
PROMPT = "#64dde8"
COLUMNS = 100
FONT = "JetBrainsMono Nerd Font Mono"
POINTSIZE = 15

ANSI_COLORS = {
    30: "#1a1a1d", 31: "#c166ff", 32: "#64dde8", 33: "#ffdcf3",
    34: "#85b0d1", 35: "#b89ee9", 36: "#87d4ed", 37: "#e8d3de",
    90: "#c4b5bf", 91: "#e1adff", 92: "#f5feff", 93: "#ffffff",
    94: "#c4e1f1", 95: "#e6d1ff", 96: "#f2fbff", 97: "#e0e3eb",
}

SGR = re.compile(r"\x1b\[([0-9;]*)m")


class Style:
    def __init__(self) -> None:
        self.reset()

    def reset(self) -> None:
        self.bold = False
        self.dim = False
        self.color: str | None = None

    def apply(self, codes: list[int]) -> None:
        for code in codes or [0]:
            if code == 0:
                self.reset()
            elif code == 1:
                self.bold = True
            elif code == 2:
                self.dim = True
            elif code == 22:
                self.bold = self.dim = False
            elif code == 39:
                self.color = None
            elif code in ANSI_COLORS:
                self.color = ANSI_COLORS[code]

    def wrap(self, text: str) -> str:
        if not text:
            return ""
        escaped = html.escape(text, quote=False)
        color = self.color or (DIM if self.dim else FOREGROUND)
        span = f'<span foreground="{color}">{escaped}</span>'
        return f"<b>{span}</b>" if self.bold else span


def ansi_to_pango(text: str) -> str:
    """Turns the binary's own ANSI output into Pango markup, preserving every colour."""
    out: list[str] = []
    style = Style()
    position = 0
    for match in SGR.finditer(text):
        out.append(style.wrap(text[position : match.start()]))
        codes = [int(c) for c in match.group(1).split(";") if c.isdigit()] or [0]
        style.apply(codes)
        position = match.end()
    out.append(style.wrap(text[position:]))
    return "".join(out)


def prompt_line(typed: str, cursor: bool) -> str:
    """A shell prompt with the command typed so far, and a block cursor."""
    line = f'<span foreground="{PROMPT}"><b>❯</b></span> '
    line += f'<span foreground="{FOREGROUND}">{html.escape(typed, quote=False)}</span>'
    if cursor:
        line += f'<span background="{FOREGROUND}" foreground="{BACKGROUND}"> </span>'
    return line


def render(markup: str, path: Path, size: tuple[int, int] | None) -> None:
    command = [
        "magick",
        "-background", BACKGROUND,
        "-font", FONT,
        "-pointsize", str(POINTSIZE),
        f"pango:{markup}",
    ]
    if size is not None:
        command += [
            "-background", BACKGROUND,
            "-gravity", "NorthWest",
            "-extent", f"{size[0]}x{size[1]}",
        ]
    command += ["-bordercolor", BACKGROUND, "-border", "18x14", str(path)]
    subprocess.run(command, check=True)


def measure(markup: str, tmpdir: Path) -> tuple[int, int]:
    """Natural pixel size of a rendered frame, before any padding is applied."""
    probe = tmpdir / "probe.png"
    render(markup, probe, None)
    width, height = subprocess.run(
        ["identify", "-format", "%w %h", str(probe)], capture_output=True, text=True, check=True
    ).stdout.split()
    # Undo the border that `render` adds, since it is re-added after the extent.
    return int(width) - 36, int(height) - 28


def capture(repo: Path, binary: Path, args: list[str], pipe: str | None = None) -> str:
    env = {**os.environ, "COLUMNS": str(COLUMNS), "CLICOLOR_FORCE": "1"}
    command = [str(binary), "--color=always", *args]
    if pipe:
        text = subprocess.run(
            f"{subprocess.list2cmdline(command)} {pipe}",
            cwd=repo, env=env, shell=True, capture_output=True, text=True, check=True,
        ).stdout
    else:
        text = subprocess.run(
            command, cwd=repo, env=env, capture_output=True, text=True, check=True
        ).stdout
    return text.rstrip("\n")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--repo", required=True, type=Path, help="checkout to demo against")
    parser.add_argument("--binary", type=Path, default=Path("target/release/why"))
    parser.add_argument("--out", type=Path, default=Path("docs/demo.gif"))
    parser.add_argument("--file", default="crates/core/flags/defs.rs", help="file to blame")
    parser.add_argument("--lines", default="200-260")
    args = parser.parse_args()

    if not shutil.which("magick"):
        print("error: ImageMagick (`magick`) is required", file=sys.stderr)
        return 1
    if not args.binary.exists():
        print(f"error: {args.binary} not found — run `cargo build --release`", file=sys.stderr)
        return 1

    binary = args.binary.resolve()
    target = f"{args.file}:{args.lines}"
    jq = r"""jq -r '.entries[] | "\(.commit.oid[0:8])  \(.commit.summary)"' | head -4"""

    scenes = [
        (f"why {target}", capture(args.repo, binary, [target])),
        (
            f"why {args.file} --json | jq …",
            capture(args.repo, binary, [args.file, "--json"], pipe=f"| {jq}"),
        ),
    ]

    # Frames are (markup, delay in centiseconds).
    frames: list[tuple[str, int]] = []
    screen: list[str] = []

    for command, output in scenes:
        for length in range(0, len(command) + 1, 3):
            frames.append(("\n".join(screen + [prompt_line(command[:length], True)]), 4))
        frames.append(("\n".join(screen + [prompt_line(command, True)]), 45))
        screen.append(prompt_line(command, False))
        screen.append(ansi_to_pango(output))
        screen.append("")
        frames.append(("\n".join(screen), 300))

    frames[-1] = (frames[-1][0], 420)

    # Every frame is padded to the size of the last (tallest) one so the GIF does not jump.
    with tempfile.TemporaryDirectory() as tmp:
        tmpdir = Path(tmp)
        widest = max((measure(markup, tmpdir) for markup, _ in frames), key=lambda s: s[0])[0]
        tallest = measure(frames[-1][0], tmpdir)[1]
        size = (widest, tallest)

        paths = []
        for index, (markup, _) in enumerate(frames):
            path = tmpdir / f"f{index:04d}.png"
            render(markup, path, size)
            paths.append(path)

        command = ["magick", "-loop", "0"]
        for path, (_, delay) in zip(paths, frames):
            command += ["-delay", str(delay), str(path)]
        command += ["-layers", "OptimizeTransparency", "-colors", "128", str(args.out)]
        args.out.parent.mkdir(parents=True, exist_ok=True)
        subprocess.run(command, check=True)

    size_kb = args.out.stat().st_size / 1024
    duration = sum(delay for _, delay in frames) / 100
    print(f"{args.out}: {len(frames)} frames, {duration:.1f}s, {size_kb:.0f} KiB")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
