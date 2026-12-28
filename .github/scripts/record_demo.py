#!/usr/bin/env python3
"""Record the README's images from a real Neovim, without a display.

Runs Neovim in a pseudo-terminal with a clean config on a fresh clone of this
repository, drives it with key and mouse input, then replays the recorded
output through a terminal emulator and draws the frames. Needs Neovim, git,
ffmpeg, a built engine, a colorscheme, and a monospace TTF font:

    python3 -m venv /tmp/rec && /tmp/rec/bin/pip install pyte pillow
    /tmp/rec/bin/python .github/scripts/record_demo.py \\
        --theme ~/.local/share/nvim/lazy/catppuccin \\
        --font ~/fonts/JetBrainsMonoNerdFontMono-Regular.ttf
"""

import argparse
import copy
import fcntl
import os
import pathlib
import pty
import re
import shutil
import struct
import subprocess
import tempfile
import termios
import threading
import time

import pyte
from PIL import Image, ImageDraw, ImageFont

ROOT = pathlib.Path(__file__).resolve().parents[2]
COLS, ROWS = 136, 36
CELL_W, CELL_H = 10, 21
FONT_SIZE = 16
PAD = 18
CAPTION_H = 46
BG = (30, 30, 46)
FG = (205, 214, 244)
FRAME_BG = (17, 17, 27)
ACCENT = (137, 180, 250)

INIT = """
vim.opt.rtp:prepend(vim.env.DEMO_THEME)
vim.opt.rtp:prepend(vim.env.DEMO_PLUGIN)
vim.o.termguicolors = true
vim.o.mouse = "a"
vim.o.number = true
vim.o.signcolumn = "no"
vim.o.laststatus = 3
vim.o.cmdheight = 0
vim.o.statusline = "%{&buftype ==# 'terminal' ? ' graph.nvim' : ' ' . expand('%:.')}"
vim.o.showmode = false
vim.o.ruler = false
vim.o.shortmess = vim.o.shortmess .. "IFWc"
vim.o.swapfile = false
vim.o.fillchars = "eob: "
vim.o.wrap = false
vim.cmd.colorscheme("catppuccin-mocha")
vim.api.nvim_create_autocmd("FileType", {
    callback = function() pcall(vim.treesitter.start) end,
})
require("graph").setup({
    window = { vsplit = { width = 0.6 } },
    engine = {
        physics = { seed = 11, gravity = 0.03 },
        ui = {
            show_hints = false,
            label_density = 0.1,
        },
        filters = { show_orphans = false },
        groups = {
            { query = "path:engine/", color = "#fab387", enabled = true },
            { query = "path:lua/", color = "#89b4fa", enabled = true },
            { query = "kind:doc", color = "#a6e3a1", enabled = true },
            { query = "path:tests/", color = "#f5c2e7", enabled = true },
        },
    },
})
vim.cmd.runtime("plugin/graph.lua")
"""

# Sequences the emulator does not know: DCS/APC/OSC strings, terminal
# queries, and colon-separated styles.
UNKNOWN = re.compile(
    rb"\x1b[P_^\]][^\x07\x1b]*(?:\x07|\x1b\\)"
    rb"|\x1b\[[?>=<][0-9;]*\$?[a-gi-km-zA-Z]"
    rb"|\x1b\[[0-9;]* q"
    rb"|\x1b\[[0-9;]*:[0-9;:]*m"
)


class Terminal:
    """Neovim in a pseudo-terminal, recording output, mouse, and captions."""

    def __init__(self, workdir, env):
        self.output, self.mouse, self.captions = [], [], []
        self.pointer = (COLS * 0.3, ROWS * 0.7)
        self.start = time.time()
        self.live = Emulator(self.output)
        pid, self.fd = pty.fork()
        if pid == 0:
            os.chdir(workdir)
            os.execvpe("nvim", ["nvim", "-u", env["DEMO_INIT"]], env)
        size = struct.pack("HHHH", ROWS, COLS, 0, 0)
        fcntl.ioctl(self.fd, termios.TIOCSWINSZ, size)
        self.reader = threading.Thread(target=self._read, daemon=True)
        self.reader.start()

    def _read(self):
        while True:
            try:
                data = os.read(self.fd, 1 << 16)
            except OSError:
                return
            if not data:
                return
            self.output.append((self.now(), data))

    def now(self):
        return time.time() - self.start

    def send(self, text):
        os.write(self.fd, text.encode())

    def type(self, text, delay=0.045):
        for ch in text:
            self.send(ch)
            time.sleep(delay)

    def caption(self, keys, text):
        self.captions.append((self.now(), keys, text))

    def screen(self):
        """Returns the current screen's lines."""
        self.live.advance(float("inf"))
        return self.live.screen.display

    def wait(self, seconds):
        """Sleeps, catching up on output so that `find` causes no pause."""
        end = self.now() + seconds
        self.live.advance(float("inf"))
        time.sleep(max(0, end - self.now()))

    def find(self, *labels):
        """Returns the cell of the first of `labels` shown in the graph.

        Labels sit below their node, and which ones fit varies per take.
        """
        half = COLS * 4 // 10 + 1
        lines = self.screen()
        for label in labels:
            pattern = re.compile(rf"(?<![\w./]){re.escape(label)}(?!\w)")
            for row, line in enumerate(lines[1 : ROWS - 3], 1):
                match = pattern.search(line[half:])
                if match:
                    x = half + match.start() + len(label) / 2
                    return x, row - 0.5
        raise SystemExit(f"none of {labels} on screen")

    def _event(self, button, end="M"):
        x, y = self.pointer
        self.mouse.append((self.now(), x, y))
        self.send(f"\x1b[<{button};{int(x) + 1};{int(y) + 1}{end}")

    def move(self, to, seconds=0.7, button=35):
        """Glides the pointer to `to`; `button` 32 drags instead."""
        (x0, y0), steps = self.pointer, max(2, int(seconds * 40))
        for i in range(1, steps + 1):
            t = i / steps
            t = t * t * (3 - 2 * t)
            self.pointer = (x0 + (to[0] - x0) * t, y0 + (to[1] - y0) * t)
            self._event(button)
            time.sleep(seconds / steps)

    def drag(self, to, seconds=1.0):
        self._event(0)
        self.move(to, seconds, button=32)
        self._event(0, "m")

    def click(self):
        self._event(0)
        time.sleep(0.08)
        self._event(0, "m")

    def close(self):
        end = self.now()
        self.send("\x1c\x0e:qa!\r")
        self.reader.join(3)
        return end


class Emulator:
    """Replays recorded output up to a point in time."""

    def __init__(self, output):
        self.screen = pyte.Screen(COLS, ROWS)
        self.stream = pyte.ByteStream(self.screen)
        self.output, self.index, self.tail = output, 0, b""

    def advance(self, until):
        chunks = [self.tail]
        while self.index < len(self.output):
            at, data = self.output[self.index]
            if at > until:
                break
            chunks.append(data)
            self.index += 1
        data = b"".join(chunks)
        # Keep an unfinished sequence for the next call.
        cut = data.rfind(b"\x1b", max(0, len(data) - 64))
        done = self.index >= len(self.output)
        self.tail = b""
        if cut >= 0 and not done and not re.match(
            rb"\x1b(\[[0-9;:?>=<$ ]*[A-Za-z]|[^\[P_^\]])", data[cut:]
        ):
            data, self.tail = data[:cut], data[cut:]
        self.stream.feed(UNKNOWN.sub(b"", data))


def color(value, default):
    named = {
        "black": (69, 71, 90),
        "red": (243, 139, 168),
        "green": (166, 227, 161),
        "brown": (249, 226, 175),
        "blue": (137, 180, 250),
        "magenta": (245, 194, 231),
        "cyan": (148, 226, 213),
        "white": (186, 194, 222),
    }
    if value == "default":
        return default
    if value in named:
        return named[value]
    return tuple(int(value[i : i + 2], 16) for i in (0, 2, 4))


def fallback_font(ch):
    """Returns an installed font with `ch`, which few monospace fonts have."""
    query = [f":charset={ord(ch):x}:style=Regular", "file"]
    found = subprocess.run(["fc-list", *query], capture_output=True, text=True)
    paths = sorted(line.rstrip(": ") for line in found.stdout.splitlines())
    paths.sort(key=lambda path: "Mono" not in path)
    return ImageFont.truetype(paths[0], FONT_SIZE) if paths else None


class Painter:
    """Draws terminal screens, reusing cells that did not change."""

    SCALE = 4

    def __init__(self, font_path):
        self.font = ImageFont.truetype(font_path, FONT_SIZE)
        bold = font_path.replace("-Regular", "-Bold")
        self.bold = ImageFont.truetype(
            bold if os.path.exists(bold) else font_path, FONT_SIZE
        )
        self.fallbacks = {ch: fallback_font(ch) for ch in "⤳⇢⚙⏎"}
        self.tiles, self.shown = {}, {}
        size = (COLS * CELL_W + 2 * PAD, ROWS * CELL_H + 2 * PAD + CAPTION_H)
        self.image = Image.new("RGB", size, FRAME_BG)
        draw = ImageDraw.Draw(self.image)
        area = (PAD - 8, PAD - 8, size[0] - PAD + 8, PAD + ROWS * CELL_H + 8)
        draw.rounded_rectangle(area, 10, fill=BG)

    def braille(self, bits, fg, bg):
        s = self.SCALE
        tile = Image.new("RGB", (CELL_W * s, CELL_H * s), bg)
        draw = ImageDraw.Draw(tile)
        order = [(0, 0), (0, 1), (0, 2), (1, 0), (1, 1), (1, 2), (0, 3), (1, 3)]
        r = 1.75 * s
        for bit, (col, row) in enumerate(order):
            if bits >> bit & 1:
                x = (col + 0.5) * CELL_W * s / 2
                y = (row + 0.5) * CELL_H * s / 4
                draw.ellipse((x - r, y - r, x + r, y + r), fill=fg)
        return tile.resize((CELL_W, CELL_H), Image.LANCZOS)

    def tile(self, key):
        if key not in self.tiles:
            ch, fg, bg, bold, underline = key
            if 0x2800 <= ord(ch) <= 0x28FF:
                self.tiles[key] = self.braille(ord(ch) - 0x2800, fg, bg)
            else:
                tile = Image.new("RGB", (CELL_W, CELL_H), bg)
                draw = ImageDraw.Draw(tile)
                font = self.bold if bold else self.font
                font = self.fallbacks.get(ch) or font
                draw.text((0, CELL_H * 0.76), ch, fg, font, anchor="ls")
                if underline:
                    y = CELL_H - 3
                    draw.line((0, y, CELL_W, y), fg)
                self.tiles[key] = tile
        return self.tiles[key]

    def draw(self, screen, pointer=None, caption=None, cursor=True):
        for row in range(ROWS):
            line = screen.buffer[row]
            for col in range(COLS):
                cell = line[col]
                fg, bg = color(cell.fg, FG), color(cell.bg, BG)
                at_cursor = (
                    cursor
                    and not screen.cursor.hidden
                    and (screen.cursor.y, screen.cursor.x) == (row, col)
                )
                if cell.reverse != at_cursor:
                    fg, bg = bg, fg
                ch = cell.data[:1] or " "
                key = (ch, fg, bg, cell.bold, cell.underscore)
                if self.shown.get((row, col)) != key:
                    self.shown[row, col] = key
                    spot = (PAD + col * CELL_W, PAD + row * CELL_H)
                    self.image.paste(self.tile(key), spot)
        frame = self.image.copy()
        draw = ImageDraw.Draw(frame)
        if caption:
            self.caption(draw, frame.size, *caption)
        if pointer:
            x = PAD + pointer[0] * CELL_W
            y = PAD + pointer[1] * CELL_H
            shape = [(0, 0), (0, 17), (4, 13), (7, 20), (10, 19), (7, 12), (12, 12)]
            points = [(x + dx, y + dy) for dx, dy in shape]
            draw.polygon(points, fill=(255, 255, 255), outline=(17, 17, 27))
        return frame

    def caption(self, draw, size, keys, text):
        y = size[1] - CAPTION_H / 2 - 5
        gap = 14
        key_w = draw.textlength(keys, self.bold) + 20
        total = key_w + gap + draw.textlength(text, self.font)
        x = (size[0] - total) / 2
        draw.rounded_rectangle((x, y - 15, x + key_w, y + 15), 7, fill=ACCENT)
        draw.text((x + 10, y), keys, FRAME_BG, self.bold, anchor="lm")
        draw.text((x + key_w + gap, y), text, FG, self.font, anchor="lm")


def at(events, when):
    """Returns the last of the timed `events` at or before `when`."""
    current = None
    for event in events:
        if event[0] > when:
            break
        current = event
    return current


def render_gif(term, end, begin, painter, path, fps):
    frames = pathlib.Path(tempfile.mkdtemp())
    emulator = Emulator(term.output)
    count = int((end - begin) * fps)
    for i in range(count):
        now = begin + i / fps
        emulator.advance(now)
        mouse, caption = at(term.mouse, now), at(term.captions, now)
        frame = painter.draw(
            emulator.screen, mouse and mouse[1:], caption and caption[1:]
        )
        frame.save(frames / f"{i:05}.png", compress_level=1)
    palette = (
        "split[a][b];[a]palettegen=max_colors=160:stats_mode=full[p];"
        "[b][p]paletteuse=dither=none:diff_mode=rectangle"
    )
    subprocess.run(
        ["ffmpeg", "-y", "-loglevel", "error", "-framerate", str(fps)]
        + ["-i", str(frames / "%05d.png"), "-vf", palette, str(path)],
        check=True,
    )
    shutil.rmtree(frames)
    print(f"{path}: {count / fps:.1f}s, {path.stat().st_size / 1e6:.2f} MB")


def save_still(term, painter, path):
    emulator = Emulator(copy.copy(term.output))
    emulator.advance(float("inf"))
    frame = painter.draw(emulator.screen, cursor=False)
    frame = frame.crop((0, 0, frame.width, frame.height - CAPTION_H))
    frame.quantize(200, dither=Image.Dither.NONE).save(path, optimize=True)
    print(f"{path}: {path.stat().st_size / 1e3:.0f} kB")


def settle(term, seconds):
    """Waits while the graph settles, keeping all of it in view."""
    end = term.now() + seconds
    while term.now() < end:
        term.send("f")
        term.wait(0.05)


def record_hero(term, painter, out):
    term.type(":e lua/graph/session.lua\r", 0)
    time.sleep(1.2)
    begin = term.now()
    term.caption(":GraphSidebar", "your project as a live graph")
    time.sleep(0.2)
    term.type(":GraphSidebar", 0.03)
    time.sleep(0.15)
    term.send("\r")
    term.wait(0.4)
    settle(term, 1.5)

    term.caption("hover", "see what each file is connected to")
    term.move(term.find("render.rs", "app.rs", "lib.rs"), 0.5)
    term.wait(0.7)
    term.move(term.find("session.lua"), 0.5)
    term.wait(0.6)

    term.caption("drag", "pull it apart, and it springs back")
    x, y = term.pointer
    term.drag((x - 14, y - 7), 0.7)
    term.wait(0.1)
    x, y = term.find("render.rs", "app.rs", "lib.rs")
    term.move((x, y), 0.45)
    term.wait(0.1)
    term.drag((x + 10, y + 6), 0.7)
    settle(term, 0.6)

    term.caption("click", "open the file")
    term.move(term.find("lib.rs", "physics.rs", "app.rs"), 0.5)
    term.wait(0.3)
    term.click()
    time.sleep(1.5)
    render_gif(term, term.close(), begin, painter, out / "hero.gif", 20)


def record_drawer(term, painter, out):
    term.type(":e engine/src/app.rs\r", 0)
    time.sleep(0.5)
    term.type(":Graph\r", 0)
    time.sleep(1)
    settle(term, 5)
    term.send("c")
    time.sleep(0.3)
    term.send("f")
    time.sleep(0.4)
    term.send("e")
    term.type("degree:>4 kind:", 0.05)
    time.sleep(1.0)
    save_still(term, painter, out / "drawer.png")
    term.close()


def record_impact(term, painter, out):
    term.type(":e lua/graph/layout.lua\r", 0)
    time.sleep(0.5)
    term.type(":GraphSidebar\r", 0)
    time.sleep(1)
    settle(term, 5)
    term.send("\x1c\x0e:GraphImpact plugin/graph.lua\r")
    time.sleep(1.5)
    term.send("i")
    time.sleep(0.3)
    term.send("f")
    time.sleep(0.8)
    save_still(term, painter, out / "impact.png")
    term.close()


SCENES = {
    "hero": record_hero,
    "drawer": record_drawer,
    "impact": record_impact,
}


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--theme", required=True, help="catppuccin checkout")
    parser.add_argument("--font", required=True, help="monospace .ttf")
    parser.add_argument("--out", default=str(ROOT / "assets"))
    parser.add_argument("scenes", nargs="*", default=list(SCENES))
    args = parser.parse_args()
    out = pathlib.Path(args.out)
    out.mkdir(parents=True, exist_ok=True)

    for name in args.scenes:
        with tempfile.TemporaryDirectory() as tmp:
            tmp = pathlib.Path(tmp)
            work = tmp / "graph.nvim"
            subprocess.run(["git", "clone", "-q", ROOT, work], check=True)
            changed = work / "lua/graph/layout.lua"
            changed.write_text(changed.read_text() + "-- edited\n")
            (tmp / "init.lua").write_text(INIT)
            env = {
                **os.environ,
                "TERM": "xterm-256color",
                "COLORTERM": "truecolor",
                "DEMO_PLUGIN": str(ROOT),
                "DEMO_THEME": os.path.expanduser(args.theme),
                "DEMO_INIT": str(tmp / "init.lua"),
                "XDG_STATE_HOME": str(tmp / "state"),
                "XDG_CONFIG_HOME": str(tmp / "config"),
                "XDG_CACHE_HOME": str(tmp / "cache"),
            }
            for var in ("NVIM", "TMUX", "TERM_PROGRAM", "VIMRUNTIME"):
                env.pop(var, None)
            painter = Painter(os.path.expanduser(args.font))
            SCENES[name](Terminal(work, env), painter, out)


if __name__ == "__main__":
    main()
