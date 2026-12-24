"""Asks the terminal it runs in for its colours, and prints every answer.

    python3 ask.py SECONDS      after the questions, listen for SECONDS
"""
import os, re, select, sys, termios, time, tty

QUESTIONS = [("OSC 10", "\033]10;?\033\\"), ("OSC 11", "\033]11;?\033\\"), ("OSC 12", "\033]12;?\033\\"),
             ("OSC 4;1", "\033]4;1;?\033\\"), ("2031?", "\033[?2031$p"), ("996n", "\033[?996n")]

def read(fd, seconds):
    out, end = b"", time.time() + seconds
    while (left := end - time.time()) > 0:
        if select.select([fd], [], [], left)[0]:
            out += os.read(fd, 4096)
    return out

fd, listen = sys.stdin.fileno(), float(sys.argv[1])
old = termios.tcgetattr(fd)
lines = [f"TERM={os.environ.get('TERM')} COLORTERM={os.environ.get('COLORTERM')} COLORFGBG={os.environ.get('COLORFGBG')}"]
try:
    tty.setraw(fd)
    for name, question in QUESTIONS:
        os.write(1, question.encode())
        lines.append(f"{name}: {read(fd, 0.4)!r}")
    os.write(1, b"\033[?2031h")
    lines.append(f"on 2031h: {read(fd, 0.4)!r}")
    print("\r\nLISTENING\r", flush=True)
    lines.append(f"told while listening: {read(fd, listen)!r}")
    os.write(1, b"\033]11;?\033\\")
    lines.append(f"OSC 11 asked again: {read(fd, 0.4)!r}")
    os.write(1, b"\033[?2031l")
finally:
    termios.tcsetattr(fd, termios.TCSADRAIN, old)
print("\n".join(lines) + "\nDONE", flush=True)
time.sleep(60)
