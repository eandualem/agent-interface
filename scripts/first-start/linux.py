"""The installed app on a virtual X screen, for walk.py: seen whole, as a person sees it,
read with tesseract and pressed with xdotool."""
from contextlib import contextmanager
import csv
import io
from pathlib import Path
import subprocess
import sys

SCRIPTS = Path(__file__).resolve().parents[1]
sys.path[:0] = [str(SCRIPTS), str(SCRIPTS / "pictures")]
from linux_smoke import terminate_processes, wait_for
from window import READINGS, Window, window_manager


# The main button's fill in Dark, which the app opens in here: design.rs, `accent`.
FILL = bytes.fromhex("e8a85f")


def filled(pixels, width):
    """The boxes of that fill in a picture's RGB bytes: left, top, width, height."""
    boxes = []
    run, row = FILL * 40, width * 3
    for y in range(len(pixels) // row):
        line = pixels[y * row:(y + 1) * row]
        first = line.find(run)
        if first < 0:
            continue
        left, right = first // 3, (line.rfind(run) + len(run)) // 3
        if boxes and y - boxes[-1][3] <= 2:
            box = boxes[-1]
            box[:] = min(box[0], left), box[1], max(box[2], right), y
        else:
            boxes.append([left, y, right, y])
    return [(left, top, right - left, bottom - top) for left, top, right, bottom in boxes if bottom - top >= 20]


class Screen(Window):
    """The whole screen rather than one window: a password prompt is a window of its own."""

    def grab(self, path):
        self.command("import", "-window", "root", str(path))

    def look(self, path):
        """Keep the screen as `path`; its lines of words, from the top, with their places."""
        lines = []
        for reading in READINGS:
            for line in rows(self.words(reading=reading)):
                # The second reading adds only what the first missed.
                if not any(overlap(line, other) for other in lines):
                    lines.append(line)
        own = self.buttons()
        own += [line for button in own for line in self.under(button)]
        lines = [line for line in lines if not any(overlap(line, other) for other in own)] + own
        (self.out / "part.png").unlink(missing_ok=True)
        (self.out / "current.png").replace(path)
        return sorted(lines, key=lambda line: (line["y"], line["x"]))

    def buttons(self):
        """The words on a main button: dark, on a bright fill. Both readings miss them, or
        find others there that are not on the screen."""
        raw, part = self.out / "current.rgb", self.out / "part.png"
        self.command("convert", str(self.out / "current.png"), "-depth", "8", f"rgb:{raw}")
        found = []
        for x, y, width, height in filled(raw.read_bytes(), self.size[0]):
            self.command("convert", str(self.out / "current.png"), "-crop", f"{width - 8}x{height - 8}+{x + 4}+{y + 4}", "+repage",
                         "-colorspace", "Gray", "-resize", "300%", "-bordercolor", "gray70", "-border", "30", str(part))
            text = " ".join(self.command("tesseract", str(part), "stdout", "--psm", "7").split())
            found.append(dict(text=text or "(a main button, not read)", x=x, y=y, width=width, height=height))
        raw.unlink()
        return found

    def under(self, button):
        """The lines under a main button, where the app says what became of it, in red: both
        readings garble that on the dark ground. In the red channel it is as bright as white."""
        x, y, width = button["x"] - 10, button["y"] + button["height"] + 2, button["width"] + 20
        height, part = min(220, self.size[1] - y), self.out / "part.png"
        if height < 20:
            return []
        self.command("convert", str(self.out / "current.png"), "-crop", f"{width}x{height}+{x}+{y}", "+repage",
                     "-channel", "R", "-separate", "-negate", "-resize", "300%", str(part))
        lines = {}
        for word in csv.DictReader(io.StringIO(self.command("tesseract", str(part), "stdout", "--psm", "6", "tsv")),
                                   delimiter="\t", quoting=csv.QUOTE_NONE):
            if (word["text"] or "").strip():
                lines.setdefault((word["block_num"], word["par_num"], word["line_num"]), []).append(word)
        found = []
        for words in lines.values():
            left, top, right, bottom = (pick(int(word[at]) + (int(word[size]) if size else 0) for word in words) // 3 for pick, at, size in
                                        ((min, "left", None), (min, "top", None), (max, "left", "width"), (max, "top", "height")))
            found.append(dict(text=" ".join(word["text"].strip() for word in words), x=x + left, y=y + top, width=right - left, height=bottom - top))
        return found

    def clipboard(self, text=None):
        """What the clipboard holds, or make it hold `text`."""
        if text is None:
            return subprocess.run(["timeout", "10", "xclip", "-selection", "clipboard", "-o"], env=self.env, text=True, capture_output=True).stdout
        subprocess.run(["xclip", "-selection", "clipboard", "-i"], env=self.env, input=text, text=True, check=True, timeout=10,
                       stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)

    def click(self, x, y):
        self.command("xdotool", "mousemove", str(round(x)), str(round(y)), "click", "1")


def rows(words):
    """Words side by side, joined into lines: tesseract parts them where they stand far apart
    or in a field of their own, and joins none across a card."""
    lines = []
    for word in sorted(words, key=lambda word: word["left"]):
        x, y, width, height = (word[key] for key in ("left", "top", "width", "height"))
        for line in lines:
            level = abs(line["y"] + line["height"] / 2 - y - height / 2) < max(line["height"], height) / 2
            if level and x - line["x"] - line["width"] < 1.2 * max(line["height"], height):
                bottom = max(line["y"] + line["height"], y + height)
                line.update(text=f"{line['text']} {word['text'].strip()}", y=min(line["y"], y), width=x + width - line["x"])
                line["height"] = bottom - line["y"]
                break
        else:
            lines.append(dict(text=word["text"].strip(), x=x, y=y, width=width, height=height))
    return lines


def overlap(one, other):
    return (one["x"] < other["x"] + other["width"] and other["x"] < one["x"] + one["width"]
            and one["y"] < other["y"] + other["height"] and other["y"] < one["y"] + one["height"])


@contextmanager
def opened(env, out):
    app = Path(env["HOME"]) / ".local/lib/agent-interface/bin/agent-interface-desktop"
    with window_manager(env, out), (out / "app.txt").open("w") as log:
        child = subprocess.Popen([str(app)], env=env, stdout=log, stderr=subprocess.STDOUT)
        try:
            screen = Screen(env, child, "root", out)
            wait_for(lambda: screen.command("xdotool", "search", "--onlyvisible", "--pid", str(child.pid), check=False), "a window", 90)
            screen.size = tuple(map(int, screen.command("xdotool", "getdisplaygeometry").split()))
            yield screen
        finally:
            terminate_processes(child, timeout=15)
