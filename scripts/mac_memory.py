"""What an app and WebKit's processes that work for it use on macOS, in memory
as Activity Monitor counts it."""
import ctypes
import sys

# The kinds of WebKit's processes, by the end of their program's name.
KINDS = ("WebContent", "GPU", "Networking")
_PROGRAM = "com.apple.WebKit."
# struct rusage_info_v0: a UUID of 16 bytes, then seven numbers before this one.
_FOOTPRINT = 16 + 7 * 8

_system = ctypes.CDLL(None) if sys.platform == "darwin" else None


def _webkit():
    """The kind of each of WebKit's processes on this Mac, by PID."""
    pids = (ctypes.c_int * 8192)()
    count = _system.proc_listallpids(pids, ctypes.sizeof(pids))
    path = ctypes.create_string_buffer(4096)
    found = {}
    for pid in pids[:max(count, 0)]:
        if _system.proc_pidpath(pid, path, len(path)) <= 0:
            continue
        name = path.value.decode(errors="replace").rsplit("/", 1)[-1]
        if name.startswith(_PROGRAM):
            kind = next((kind for kind in KINDS if name[len(_PROGRAM):].startswith(kind)), None)
            if kind:
                found[pid] = kind
    return found


def _footprint(pid):
    """The bytes `pid` uses now, or nothing once it has ended."""
    usage = (ctypes.c_uint8 * 512)()
    if _system.proc_pid_rusage(pid, 0, ctypes.byref(usage)) != 0:
        return None
    return ctypes.c_uint64.from_buffer(usage, _FOOTPRINT).value


def _responsible(pid):
    """The process macOS holds responsible for `pid`, where it says so."""
    ask = getattr(_system, "responsibility_get_pid_responsible_for_pid", None)
    return ask(pid) if ask else None


class Watch:
    """Make it before the app starts: WebKit's processes of that moment belong
    to others."""

    def __init__(self):
        self.others = set(_webkit())
        self.seen = set()
        # Whether macOS itself said whose the processes are; else they are all
        # that came after the app started.
        self.told = True

    def sample(self, app):
        """`{pid: (kind, bytes)}` of the app and of WebKit's processes for it."""
        new = {pid: kind for pid, kind in _webkit().items() if pid not in self.others}
        # Started from a terminal, the app has the terminal as the responsible
        # one, and so have the processes that work for it.
        masters = {app, _responsible(app)} - {None}
        mine = {pid: kind for pid, kind in new.items() if _responsible(pid) in masters}
        if new and not mine:
            self.told, mine = False, new
        self.seen |= set(mine)
        used = {pid: (kind, _footprint(pid)) for pid, kind in {app: "app", **mine}.items()}
        return {pid: (kind, size) for pid, (kind, size) in used.items() if size}

    def ended(self):
        """Whether none of the app's WebKit processes runs any more."""
        return not self.seen & set(_webkit())
