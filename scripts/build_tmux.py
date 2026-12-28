#!/usr/bin/env python3
"""Build the tmux the app brings to a Mac without one: build_tmux.py OUT (Python is build-time only).

OUT/tmux is one file that needs nothing but macOS; OUT/licenses holds the text of all that is in
it, OUT/build what it was made from. It is for the kind of Mac it is built on: no cross build.
"""

import hashlib
import http.client
import json
import os
from pathlib import Path
import platform
import re
import shutil
import subprocess
import sys
import time
import urllib.request

ROOT = Path(__file__).resolve().parent.parent
SOURCES = {each["name"]: each for each in json.loads((ROOT / "packaging/tmux/sources.json").read_text())}
MINIMUM = "11.0"  # the app's own: LSMinimumSystemVersion in scripts/package.py
IDENTIFIER = "io.github.eandualem.agent-interface.tmux"
LG_PAGE = {"arm64": 14, "x86_64": 12}  # memory pages of 16 KB and 4 KB


def output(*args):
    return subprocess.check_output([str(each) for each in args], text=True)


def need(holds, words):
    if not holds:
        raise SystemExit("tmux: " + words)


def fetched(url):
    """What `url` holds, asked for again after a while when the network fails."""
    for wait in (5, 20, 60, None):
        try:
            with urllib.request.urlopen(url, timeout=60) as response:
                return response.read()
        except (OSError, http.client.HTTPException):
            if wait is None:
                raise
            time.sleep(wait)


def unpacked(name, folder):
    """The source `name`, checked against its sum, unpacked in `folder`."""
    source = SOURCES[name]
    archive = folder / source["url"].rsplit("/", 1)[1]
    archive.write_bytes(fetched(source["url"]))
    need(hashlib.sha256(archive.read_bytes()).hexdigest() == source["sha256"], f"{archive.name} is not the file it was")
    subprocess.run(["tar", "-xf", archive, "-C", folder], check=True)
    return folder / f"{name}-{source['version']}"


def built(folder):
    """tmux linked in `folder`, with the libraries it takes in; neither stripped nor signed."""
    prefix = folder / "prefix"
    include, lib = prefix / "include", prefix / "lib"
    # Neither the PATH nor pkg-config may bring in a library of Homebrew's.
    env = {"PATH": "/usr/bin:/bin:/usr/sbin:/sbin", "HOME": str(folder), "TMPDIR": os.environ.get("TMPDIR", "/tmp"),
           "LC_ALL": "C", "PKG_CONFIG": "/usr/bin/false", "MACOSX_DEPLOYMENT_TARGET": MINIMUM,
           "CC": "clang", "CFLAGS": "-O2 -Werror=unguarded-availability-new"}

    def run(source, *args, **more):
        subprocess.run([str(each) for each in args], cwd=source, env=env | more, check=True)

    jobs = f"-j{os.cpu_count()}"
    jemalloc = unpacked("jemalloc", folder)
    run(jemalloc, "./configure", f"--prefix={prefix}", "--disable-shared", "--disable-cxx", "--disable-doc")
    page = re.search(r"^#define LG_PAGE (\d+)", (jemalloc / "include/jemalloc/internal/jemalloc_internal_defs.h").read_text(), re.M)
    need(page and int(page[1]) == LG_PAGE[platform.machine()], f"jemalloc took another page size: {page and page[0]}")
    run(jemalloc, "make", jobs, "build_lib_static")
    run(jemalloc, "make", "install_lib_static", "install_include")

    libevent = unpacked("libevent", folder)
    run(libevent, "./configure", f"--prefix={prefix}", "--disable-shared", "--disable-openssl",
        "--disable-samples", "--disable-libevent-regress",
        # configure only asks whether it links, which it does with the SDK of macOS 27, and no
        # earlier macOS has it. libevent then uses pipe and fcntl.
        "ac_cv_func_pipe2=no")
    run(libevent, "make", jobs)
    run(libevent, "make", "install")

    utf8proc = unpacked("utf8proc", folder)
    run(utf8proc, "make", "libutf8proc.a")
    shutil.copy(utf8proc / "libutf8proc.a", lib)
    shutil.copy(utf8proc / "utf8proc.h", include)

    tmux = unpacked("tmux", folder)
    run(tmux, "./configure", "--enable-jemalloc", "--enable-utf8proc",
        "--with-TERM=screen-256color",  # macOS before 14 has no terminfo entry for tmux-256color
        YACC="true",  # the archive has cmd-parse.c, so nothing calls it, but configure wants a name
        LIBEVENT_CORE_CFLAGS=f"-I{include}", LIBEVENT_CORE_LIBS=f"{lib}/libevent_core.a",
        LIBUTF8PROC_CFLAGS=f"-I{include}", LIBUTF8PROC_LIBS=f"{lib}/libutf8proc.a",
        # tmux only calls malloc. On a Mac it is jemalloc's zone.o that puts jemalloc in malloc's
        # place, and nothing refers to it: without force_load the linker leaves it out, unsaid.
        JEMALLOC_CFLAGS=f"-I{include}", JEMALLOC_LIBS=f"-Wl,-force_load,{lib}/libjemalloc.a")
    run(tmux, "make", jobs, f"LDFLAGS=-Wl,-map,{folder}/tmux.map")

    linked = (folder / "tmux.map").read_text(errors="replace").split("# Object files:")[1].split("# Sections:")[0]
    linked = [line.split("] ", 1)[1] for line in linked.strip().splitlines()]
    need(any(re.search(r"/libjemalloc\.a.*\(zone\..*o\)$", each) for each in linked), "jemalloc is in it, but not in malloc's place")
    foreign = [each for each in linked if each.startswith("/") and not each.startswith((f"{folder}/", "/usr/lib/", "/System/"))
               and not each.endswith(".tbd") and "/libclang_rt." not in each]
    need(not foreign, f"linked from elsewhere: {foreign}")
    for each in [*lib.glob("*.a"), *tmux.rglob("*.o")]:
        listing = output("otool", "-l", each)
        needs = re.findall(r"^ +minos (\S+)", listing, re.M)
        need(set(needs) == {MINIMUM} and len(needs) == listing.count("Load command 0\n"),
             f"{each.name} is not built for macOS {MINIMUM}: {sorted(set(needs))}")
    # Asked here: the finished file has not run when this is done, so its first start can be timed.
    version = output(tmux / "tmux", "-V").strip()
    need(version == f"tmux {SOURCES['tmux']['version']}", f"it says that it is {version}")
    return tmux / "tmux"


def licenses(folder, out):
    """The text of every part. tmux's COPYING leaves out what its stand-ins for missing functions say."""
    out.mkdir()
    for name, source in SOURCES.items():
        root = folder / f"{name}-{source['version']}"
        text = (root / source["text"]).read_text()
        if name == "tmux":
            notices = [comment for each in sorted((root / "compat").glob("*.[ch]"))
                       for comment in re.findall(r"/\*.*?\*/", each.read_text(errors="replace"), re.S) if "Copyright" in comment]
            text = "\n\n".join([text, *dict.fromkeys(notices)]) + "\n"
        (out / f"{name}.txt").write_text(f"{name} {source['version']}\n{source['url']}\n\n{text}")


def main(out):
    need(platform.system() == "Darwin", "only macOS so far")
    folder = out / "build"
    folder.mkdir(parents=True)
    file = out / "tmux"
    shutil.copy(built(folder), file)
    subprocess.run(["strip", file], check=True)
    subprocess.run(["codesign", "--force", "--sign", "-", "--identifier", IDENTIFIER, file], check=True)
    subprocess.run(["codesign", "--verify", "--strict", file], check=True)
    libraries = [line.split()[0] for line in output("otool", "-L", file).splitlines()[1:]]
    foreign = [each for each in libraries if not each.startswith(("/usr/lib/", "/System/"))]
    need(libraries and not foreign, f"it needs more than macOS has: {foreign}")
    need(output("lipo", "-archs", file).split() == [platform.machine()], "it is for another processor")
    need(os.fsencode(out) not in file.read_bytes(), "it names the folder it was built in")
    licenses(folder, out / "licenses")
    print(f"tmux {SOURCES['tmux']['version']} for {platform.machine()}: {file.stat().st_size} bytes, "
          f"SHA-256 {hashlib.sha256(file.read_bytes()).hexdigest()}")


if __name__ == "__main__":
    if len(sys.argv) != 2:
        raise SystemExit(__doc__)
    main(Path(sys.argv[1]).resolve())
