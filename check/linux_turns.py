"""How long GTK keeps the app's thread when a Document without a video opens: one, another, the
first again. The app itself tells its turns, for this check alone; here they become a table."""
import re
import time

from steps import finish, step
from linux_window import LONG, TABLE, app, open_document, told

with app() as window:
    for name, document in (("the first", LONG), ("another", TABLE), ("the first again", LONG)):
        with step(f"{name} Document opens and closes"):
            open_document(window, document)
            # What a page does late is to be seen too.
            time.sleep(6)
            window.shot(name.replace(" ", "-"))
            window.key("Escape")
            assert window.wait("Harbour", tries=15, min_x=540), "no list"
    lines = told()

MADE = re.compile(r"check: page (\d+) made in ([\d.]+) ms, build_as_child ([\d.]+) ms")
TURN = re.compile(r"check: page (\d+) turn ([\d.]+) ms, longest of its (\d+) steps ([\d.]+) ms, (-?[\d.]+) ms late, ended (\d+) ms")
turns = {}
for found in filter(None, map(TURN.match, lines)):
    page, *numbers = found.groups()
    turns.setdefault(page, []).append([float(number) for number in numbers])
print(f"\n{'page':<6}{'made in':>9}{'longest turn':>14}{'its longest step':>18}{'at':>8}{'turns of 20 ms or more':>24}{'latest after the first':>24}")
for found in filter(None, map(MADE.match, lines)):
    page, made, _ = found.groups()
    own = turns.get(page, [])
    turn, _, one, _, at = max(own, default=[0] * 5)
    print(f"{page:<6}{made:>9}{turn:>14.1f}{one:>18.1f}{at:>8.0f}{sum(each[0] >= 20 for each in own):>24}"
          f"{max((each[3] for each in own[1:]), default=0):>24.1f}")
print("In ms. A turn comes late when something else has the thread. All that the app said:", *lines, sep="\n  ")
finish()
