# Install Agent Interface

You do not need to install Rust or Zig yourself. The online installer installs
Agent Interface and then tries to install Agent Interface Core from its signed
release (`--archive` installs the app alone; see
[Connect Agent Interface Core](#connect-agent-interface-core)). Terminal sessions require
**tmux 3.4 or newer**. On macOS the app brings its own and puts it in place where you
have none.

The archives, installation and data paths use `agent-interface`; the desktop
executable is `agent-interface-desktop` (`agent-interface` is Agent Interface
Core's CLI). The desktop app is named **Agent Interface**.

## Runtime prerequisites

Builds are architecture-specific: Apple silicon and Intel on macOS, and ARM64
and x86-64 on glibc Linux. Linux packages built by the workflow target Ubuntu
24.04 or newer, with a graphical desktop. Older distributions and musl-based
systems such as Alpine are not supported by those packages.

Git diffs in Documents need Git 2.41 or later and code references Git 2.31 or
later; with older Git a pointer is shown as its author wrote it.

On Ubuntu under WSL, the installer installs missing runtime packages and registers
the Windows Start entry, asking for your Linux password through sudo when needed.
On other systems, install the prerequisites before running the installer. On Linux
it looks for the libraries the app links before it downloads anything, and names
the command that adds missing ones; it checks the packaged executable before
finishing. On macOS there is no tmux to install first: the app puts its own at
`~/.local/lib/agent-interface-tools/tmux`, and uses yours instead if it is new enough.

On Linux, the desktop must provide system fonts, fontconfig, FreeType, XCB, xkbcommon,
xkbcommon-x11, a usable Vulkan or EGL/OpenGL driver, and WebKitGTK 4.1 (with GTK 3 and libsoup 3): the app links
it to show HTML Documents and does not start without it. Wayland sessions also
need the Wayland client library and XWayland; the app uses X11 for embedded
Documents on both Wayland desktops and WSLg. **Open Library…** uses `xdg-desktop-portal` and
a portal backend for your desktop, normally installed by the distribution.
On Ubuntu 24.04, the basic runtime packages are:

```sh
sudo apt install curl git tmux fonts-dejavu-core libfontconfig1 libfreetype6 libxcb1 libxkbcommon0 \
  libxkbcommon-x11-0 libwayland-client0 libvulkan1 libegl1 libwebkit2gtk-4.1-0 xwayland \
  xdg-desktop-portal xdg-desktop-portal-gtk
```

On Arch Linux:

```sh
sudo pacman -S --needed curl git tmux ttf-dejavu fontconfig libxkbcommon-x11 mesa vulkan-icd-loader \
  webkit2gtk-4.1 xorg-xwayland xdg-desktop-portal xdg-desktop-portal-gtk
```

On Fedora:

```sh
sudo dnf install curl git tmux dejavu-sans-fonts dejavu-sans-mono-fonts fontconfig libxkbcommon-x11 \
  mesa-libEGL vulkan-loader webkit2gtk4.1 xorg-x11-server-Xwayland xdg-desktop-portal xdg-desktop-portal-gtk
```

For Chinese, Japanese or Korean text, also install a CJK font such as Noto CJK.
Without one its characters show as boxes, and a page full of them makes Code slow.

Keep your desktop's portal backend and GPU driver installed. A headless server
needs a graphical session to use the app. Each Linux package includes
`ELF-REQUIREMENTS.txt` with the binary's actual library and symbol requirements.

Use the [latest stable tmux release](https://github.com/tmux/tmux/releases/latest).
Run `tmux -V` and confirm it reports at least 3.4, the minimum required for
capture buffers that do not interfere with ordinary paste. An already-running
server must also be 3.4 or newer; upgrading the executable alone does not upgrade
existing servers. Finish or save work in old sessions before restarting them.
The app rejects an older server without terminating its sessions.

## Install a package

Check the [releases page](https://github.com/eandualem/agent-interface/releases)
for available packages. The command below needs a published release with an
archive for your platform; an empty release list or a missing archive means it
is not available yet. The installer downloads the compiled app and does not
build it on your computer.

With the runtime prerequisites installed, install the latest release with:

```sh
sh -c "$(curl -fsSL https://raw.githubusercontent.com/eandualem/agent-interface/main/install.sh || wget -nv -O- https://raw.githubusercontent.com/eandualem/agent-interface/main/install.sh)"
```

It downloads with curl, or with wget where there is no curl, as on a new Ubuntu
desktop; the shell then says first that it can't find curl.

The installer downloads the matching archive and checks its SHA-256 checksum
before extracting or running it. You can also download and inspect `install.sh`
first, then run it with `sh install.sh`. Checksums detect corrupt downloads;
they rely on the same GitHub release as the archive.

Downloads show a progress bar. Package installation steps print elapsed-time
updates every five seconds while running; these updates indicate that the step
is still active, not a percentage of work completed.

For a local build or a manually downloaded archive, download the archive and its
matching `.tar.gz.sha256` file into the same folder. Keep the archive compressed.
Choose the filename for your computer:

- Apple silicon Mac: `agent-interface-aarch64-apple-darwin.tar.gz`
- Intel Mac: `agent-interface-x86_64-apple-darwin.tar.gz`
- ARM64 Linux: `agent-interface-aarch64-unknown-linux-gnu.tar.gz`
- x86-64 Linux: `agent-interface-x86_64-unknown-linux-gnu.tar.gz`

Keep each archive and its matching `.tar.gz.sha256` file under their original
names. Download the installer, inspect it, then point it at your archive. This
example uses Apple silicon; substitute the filename you downloaded for your
computer.

```sh
curl -fsSL https://raw.githubusercontent.com/eandualem/agent-interface/main/install.sh -o install.sh ||
  wget -nv -O install.sh https://raw.githubusercontent.com/eandualem/agent-interface/main/install.sh
sh install.sh --archive "$HOME/Downloads/agent-interface-aarch64-apple-darwin.tar.gz"
```

To build a package yourself, see
[Contributing](../CONTRIBUTING.md#build-installable-packages).

## macOS

The installer places `Agent Interface.app` in `~/Applications`. Open
`~/Applications` in Finder and launch `Agent Interface.app`, or run:

```sh
open "$HOME/Applications/Agent Interface.app"
```

The app uses the normal Dock and application menu.
A tmux from Homebrew, MacPorts or Nix is found in its usual place even when Finder
has a different `PATH` from your terminal.

The app is ad-hoc signed, without an Apple Developer certificate or notarization.
If macOS blocks the first launch, try opening the app, then use **System Settings
→ Privacy & Security → Open Anyway** for this app. See
[Apple's instructions](https://support.apple.com/en-us/102445). The installer
does not remove quarantine attributes or disable Gatekeeper.

## Linux

The installer places the desktop app in `~/.local/lib/agent-interface` and
creates a desktop launcher under `${XDG_DATA_HOME:-~/.local/share}/applications`.
Launch **Agent Interface** from the applications menu (the `~/.local/bin/agent-interface`
command belongs to Agent Interface Core's CLI).

You can also launch the desktop app directly:

```sh
"$HOME/.local/lib/agent-interface/bin/agent-interface-desktop"
```

### Linux document sandbox

Documents use WebKitGTK's process sandbox. If Ubuntu's namespace restrictions
prevent Bubblewrap from starting, the installer offers sudo setup using the
Ubuntu `apparmor-profiles` package's `bwrap-userns-restrict` policy. This policy
attaches to the root-owned `/usr/bin/bwrap` helper and restricts capabilities in
its children. The installer preserves existing policy files and loaded profiles;
it does not grant permissions to user-writable app paths or change global sysctls.
If setup is declined or unavailable, installation continues with native views;
Documents explain that sandbox support needs configuration by an administrator.

Containers must allow nested user, mount, PID and network namespaces for WebKitGTK.
The app checks sandbox startup before opening Documents and reports an unavailable
sandbox without disabling native terminals. Do not set
`WEBKIT_DISABLE_SANDBOX_THIS_IS_DANGEROUS`; Documents refuse that override.

### Linux agent sandbox

Agent Interface Core starts agents in a sandbox of its own, which needs Linux 6.12
or later, unprivileged user namespaces and `pasta` (from passt). Ask it what this
computer lacks:

```sh
agent-interface sandbox check
```

It names each missing thing, says why it is needed and, on Ubuntu 24.04 and on
26.04 or later, gives one command that adds it where it knows one. It runs
nothing itself. A stock Ubuntu 24.04 can need all three: a newer kernel, an
AppArmor profile that lets `agent-interface` make user namespaces, and a newer
passt than Ubuntu's own.

AppArmor restricts user namespaces on Ubuntu 23.10 and newer, and the installer
says so when it finds this, but changes nothing. The profile gives the right to
this one program. Every program you run can then make user namespaces too, by
starting through it, as every program could before Ubuntu 23.10. The `passt`
package, which the sandbox needs too, lets them do the same. If others administer
this computer, decide that with them.

If the check asks for a restart of the computer, restart it and run the check again.
Once nothing is missing, restart the service, which looks only as it starts:

```sh
agent-interface service restart
```

## Windows 11 with WSL

Use the Linux package inside Ubuntu 24.04 or newer on **WSL 2 with WSLg**.
There is no native Windows executable. The installer runs inside your Linux
distribution and registers the app in Windows Start. Agent Interface Core is optional
for terminals and saved workspaces.

If WSL or a suitable Ubuntu distribution is missing, run this in an
**administrator PowerShell**, restart Windows if prompted, and complete Ubuntu's
username/password setup:

```powershell
wsl --install -d Ubuntu-24.04
```

This installs Ubuntu 24.04 as a separate distribution; it does not upgrade an
older Ubuntu installation. See [Microsoft's WSL commands](https://learn.microsoft.com/en-us/windows/wsl/basic-commands)
for available distributions and WSL 1 to WSL 2 conversion.

In **PowerShell**, check your existing WSL installation:

```powershell
wsl --version
wsl --list --verbose
```

The Ubuntu distribution must show version `2`, and `wsl --version` should list
WSLg. If WSL needs updating, run `wsl --update` from an administrator PowerShell.
Follow [Microsoft's WSL GUI setup](https://learn.microsoft.com/en-us/windows/wsl/tutorials/gui-apps)
for GPU drivers and restarting WSL after an update. Save your work first:
`wsl --shutdown` stops every running WSL distribution, including its tmux
sessions and processes. An ordinary app install does not require that shutdown.

Open your **Ubuntu 24.04 or newer** distribution from the Windows Start menu.
Run the installer in its Linux terminal, not PowerShell:

```sh
sh -c "$(curl -fsSL https://raw.githubusercontent.com/eandualem/agent-interface/main/install.sh || wget -nv -O- https://raw.githubusercontent.com/eandualem/agent-interface/main/install.sh)"
```

The installer installs missing runtime packages, downloads the prebuilt app,
and adds **Agent Interface** under your distribution's name in Windows Start. Enter your Linux password if sudo asks for it. No compiler
or source checkout is needed. Installation speed and GPU rendering under WSL
have not been measured.

Open **Agent Interface** from Windows Start to begin setup. Workspaces in the
app's own data folder (see [Update or remove](#update-or-remove)) are preserved;
setup appears until you finish it. You can also launch it inside
WSL with `"$HOME/.local/lib/agent-interface/bin/agent-interface-desktop"`.
Use **Interface size** at the bottom right during first run (or **Settings →
Appearance → Interface size** afterwards) if WSL draws text too small on a
high-resolution display. On the orchestrator screen, **Install** installs Claude Code or Codex inside
WSL directly. After installing a tool yourself inside WSL, choose **Check tools
again** under the tools so setup finds it; it is there while Claude Code or Codex
shows as not installed. When setup could not read the profile's tools, choose
**Check again**.

After setup, add a tab with Ctrl+Shift+T, choose **terminal**, and run
`pwd`. Quit and reopen the app to check that the saved workspace and terminal
reconnect. The terminals run inside that Ubuntu distribution. If no window
appears, check
[Microsoft's WSLg display troubleshooting](https://github.com/microsoft/wslg/wiki/Diagnosing-%22cannot-open-display%22-type-issues-with-WSLg)
and the app's [diagnostic logging](GUIDE.md#find-work-and-change-appearance).

## Connect Agent Interface Core

Once the app is installed, the online installer also tries to install Agent
Interface Core, the service that runs your agents (`--archive` skips it). On
Linux it installs the `agent-interface` CLI as `~/.local/bin/agent-interface`.
On macOS it installs the helper bundle `~/Applications/Agent Interface Core.app`,
which starts Agent Interface Core's service and keeps its Local Network
permission, puts the `agent-interface` CLI in
`${XDG_DATA_HOME:-~/.local/share}/agent-interface-core/bin` (or
`$AGENT_INTERFACE_CORE_DIR/bin` when you set `AGENT_INTERFACE_CORE_DIR`; both
are used only when they are absolute paths), and makes
`~/.local/bin/agent-interface` a symbolic link to it, so the `agent-interface`
command and the service are one program. On both platforms, it puts Agent
Interface Core's licence, `LICENSE`, and the licences of the software it
includes, `THIRD-PARTY-NOTICES`, in
`${XDG_DATA_HOME:-~/.local/share}/agent-interface-core` (or
`$AGENT_INTERFACE_CORE_DIR`). The installer downloads the latest Agent Interface
Core release's manifest and its signature, and the newly installed app checks
that signature against the release key built into the app. The installer then
downloads that version's archive, and the app checks its SHA-256 against the
signed manifest before it puts Agent Interface Core in place. If the release
manifest can't be downloaded, the installer tries once more five seconds later,
then finishes with the app installed, leaves any Agent Interface Core already
installed as it is, and says Agent Interface Core was not installed or not
updated.

If your terminal does not look for programs in `~/.local/bin`, or finds another
`agent-interface` first, the installer gives the whole path,
`~/.local/bin/agent-interface`, which works at once. It changes no shell's
settings. Ubuntu looks there from the next time you log in.

Agent Interface Core keeps its data in its own PostgreSQL server, which comes
with it and starts with its service; there is no database to install or set up.
On Linux this needs glibc 2.36 or later.

Running the installer again updates Agent Interface Core to its latest release
and restarts its service if it is running, however it was started; a stopped
service stays stopped, and your agents' sessions keep running. If the service
can't be restarted, as when it runs in a terminal, the installer says so, and why.
It never installs a version older than the one installed, also after
`agent-interface upgrade` updated it, or older than the lowest version this
Agent Interface works with. The one exception repairs a broken install: if the
installed Agent Interface Core program can't run or say its version, the
installer counts it as the version it last installed itself, so a later
`agent-interface upgrade` can be replaced by that version or any newer one. If
Agent Interface Core's release is refused or can't be downloaded, the app stays
installed and the installer says what happened; run the installer again to
retry. `--archive` installs only the app archive you give it; run the installer
without `--archive` to install Agent Interface Core.

The installer leaves unmanaged Agent Interface Core programs or bundles in place
and finishes installing the app.

With the service installed, open Agent Interface. It first asks you to accept
its Terms of Service and Privacy Policy, which also cover Agent Interface Core, then
continues with onboarding. Onboarding offers to install Git or tmux when one
is missing. On macOS the app's own tmux needs no step: only if it can't be put in
place does onboarding say why, with **Try again**, which looks again and installs
nothing. If you have Homebrew, it also offers its command to copy, unless the disk is
full. Git counts as missing there until
the command line tools are installed, and **Install Git** opens Apple's installer for
them. After you install one yourself in a terminal, choose **Check again**. On a
computer without a profile it then asks whether to set up a new one or join one
from another machine. For a new one, it asks you to name it, with your Git name and
email if you want to add them, and sets Agent Interface Core up with that profile.
On a computer that already has a profile, onboarding goes on with that one,
whatever name you type. Then it starts your orchestrator in Claude Code, Codex
or Antigravity CLI, offering to install Claude Code or Codex when it is
missing; each agent tool signs in inside its own terminal. Without
Agent Interface Core, Agent Interface works as a native workspace for tmux: first run
says **Agent Interface Core isn't installed**, **Continue with terminals** opens
a terminal, and **Check again** continues setup once it is installed. When Agent
Interface Core is installed but can't be set up, the profile step says why, with
**Try again** and **Continue with terminals**. **Continue with terminals** is
also there while setup is still working, which then finishes in the
background. If first run was interrupted
and the service doesn't start when it carries on, it says **Agents can't
start yet**, with the same two choices and the reason under **Details**.

Onboarding starts the orchestrator in Agent Interface Core's sandbox. When this
computer can't sandbox it, the Orchestrator step says what is missing and gives
one command that adds it, for you to run in a terminal. An older Agent
Interface Core can't say what is missing: **How to fix it** lists the commands
to run, and **Details** has Agent Interface Core's reason. Fix it, then choose
**Check again**. If a start was refused, the reason stands on the step: do what it
says, then choose **Try again**. A Git or GitHub CLI that agents can't use is named
there too, with what to do about it. On Linux, see
[Linux agent sandbox](#linux-agent-sandbox). When Agent Interface Core isn't running
the profile, the step shows its reason instead, and **Check again** goes on once
the profile runs.

The app finds the profiles Agent Interface Core serves through its `agent-interface` command
and connects to each over the private Unix socket the service reports. The
socket must be owned by your user with permissions 0600, in a directory owned
by your user with permissions 0700. The app does not send credentials over TCP.

## Update or remove

Quit the app and run the same install command again. The installer stages and
checks the replacement before updating its own installation. Layouts and
settings in the app's own folders, `${XDG_DATA_HOME:-~/.local/share}/agent-interface`
and `${XDG_CONFIG_HOME:-~/.config}/agent-interface` on macOS and Linux alike, are
preserved. It refuses to overwrite an installation it does not recognize; move
that installation yourself if you want to replace it.

When updating from `0.4.x` to `0.5.0`, the online installer installs Agent
Interface Core (`~/.local/bin/agent-interface` on Linux, or
`~/Applications/Agent Interface Core.app` and the CLI under its data folder on
macOS) using its new data folder
(`${XDG_DATA_HOME:-~/.local/share}/agent-interface-core` or
`$AGENT_INTERFACE_CORE_DIR`) without stopping or modifying an earlier service.
Earlier Agent Backbone profiles and agents are not migrated automatically;
they stay untouched in their existing folder.
On first launch after updating, when Agent Interface Core is installed and not
already running, Agent Interface preserves your layouts and settings and opens
setup so you can initialize Agent Interface Core's service and create or adopt a
profile (or choose **Skip for now** / **Continue with terminals** and select
**Set up Agent Interface Core** later in **New workspace** or **Settings →
Profiles**). If Agent
Interface Core is not installed (for example after an `--archive` update or if
the Core download did not complete), Agent Interface opens your existing
workspace directly.

Once you no longer need the earlier Agent Backbone installation from Agent
Interface `0.4.x`, stop its service (`backbone service uninstall`, or
`backbone down` if started with `backbone up --detach`) and remove
`~/.local/bin/backbone`, on macOS `~/Applications/Agent Backbone.app` and the
CLI target the link leads to, the installer marker
`~/.local/bin/.agent-interface-backbone`, and the licence files
`${XDG_DATA_HOME:-~/.local/share}/agent-backbone/LICENSE` and
`THIRD-PARTY-NOTICES`. Its data folder
(`${XDG_DATA_HOME:-~/.local/share}/backbone` or `$BACKBONE_DIR`) stays intact
unless you remove it yourself.

### Migrating an earlier tmux-workspaces library

If your library still lives in the earlier tmux-workspaces folder, start Agent
Interface without a library argument. When both new folders are absent, the
Terms screen shows the earlier library it found. Choose an option, then
**Accept** to apply it.

- **Move folders** moves the whole library folder and its accompanying
  tmux-workspaces settings folder to the Agent Interface locations shown below.
- **Open library in place** keeps the earlier library as your default on future
  launches. Agent Interface starts with its own settings.
- **Not now** starts a new library with the app's own settings. You can open
  the earlier library later with **Open Library…**.

The app uses `TMUX_WORKSPACES_DATA_DIR` when nonempty, otherwise
`${XDG_DATA_HOME:-~/.local/share}/tmux-workspaces`. If the custom folder also
contains unrelated files or is on another filesystem, choose **Open library
in place**. An explicit `--data-dir` or `AGENT_INTERFACE_DATA_DIR` takes
precedence over the saved choice and skips the offer.

If the app reports an interrupted move, it shows where it found the library.
Continue the move to bring over the earlier settings. **Use moved library with
fresh settings** is available when the library has moved and the destination
for settings is vacant. **Cancel remaining move and quit** clears the pending
choice. Folders already moved stay where they are. Reopen the app to use the
folders now on disk.

To move dedicated folders manually **before first launch**, quit the apps using
them. For a custom library, check that the whole folder belongs to the library.
These commands require both Agent Interface destinations to be vacant.

```sh
data=${XDG_DATA_HOME:-$HOME/.local/share} config=${XDG_CONFIG_HOME:-$HOME/.config}
old=${TMUX_WORKSPACES_DATA_DIR:-$data/tmux-workspaces}
if [ ! -e "$config/agent-interface" ] && [ ! -L "$config/agent-interface" ] &&
   [ ! -e "$data/agent-interface" ] && [ ! -L "$data/agent-interface" ] &&
   [ -f "$old/layouts.db" ]; then
    if mkdir -p "$data" && mv -n "$old" "$data/agent-interface" &&
       [ -d "$config/tmux-workspaces" ] &&
       [ ! -e "$config/agent-interface" ] && [ ! -L "$config/agent-interface" ]; then
        mv -n "$config/tmux-workspaces" "$config/agent-interface"
    fi
fi
```

**After choosing Open library in place**, the app remembers the exact earlier
path. To move that library later, quit the apps using it, move the whole
dedicated library folder to the vacant `$data/agent-interface` location, and
verify that `layouts.db` is there. Keep your existing configuration folder.
Before reopening, move `$config/agent-interface/earlier-folder-acceptance.json`
to a safe place outside that configuration folder. This clears the saved library
choice and returns default launches to the Agent Interface data folder.
The next launch asks for Terms acceptance if it was recorded only in that file.
To use a different location, set `AGENT_INTERFACE_DATA_DIR` to its absolute
path in the app's launch environment, or supply `--data-dir` on each launch.
If the configured data and settings folders coincide and the destination is
already occupied, use one of these overrides.

If shells were running before a manual move, use
`--data-dir NEW_FOLDER --reconnect-shells-from FORMER_FOLDER` to recover them.
See [Open a shell or attach a session](GUIDE.md#open-a-shell-or-attach-a-session)
for the platform-specific commands.

You can open a library in another folder with **Open Library…** (Command-O, or
Ctrl+Shift+O on Linux), **Open another** in Settings, `--data-dir` or
`AGENT_INTERFACE_DATA_DIR`. These change only the library folder; settings stay
in the configuration folder above.

The installer retains one archive in a hidden download cache so interrupted
installs and repeated attempts can reuse it. Include that cache when removing
the installation.

To remove the macOS app, quit it and move `~/Applications/Agent Interface.app` to
the Trash, then remove its download cache:

```sh
rm -rf "$HOME/Applications/.agent-interface-download"
```

The app's own tmux lies in `~/.local/lib/agent-interface-tools`. Agent Interface Core
uses that folder too, and a terminal that still runs may need it. Remove it only once
Agent Interface Core is gone as well and no terminal runs any more:

```sh
rm -rf "$HOME/.local/lib/agent-interface-tools"
```

On Linux, quit the app and remove these installation files:

```sh
rm -rf "$HOME/.local/lib/agent-interface" "$HOME/.local/lib/.agent-interface-download"
rm -f "${XDG_DATA_HOME:-$HOME/.local/share}/applications/io.github.eandualem.agent-interface.desktop"
```

The distribution Bubblewrap policy is shared system sandbox support, like the
runtime libraries. Uninstalling this app does not remove it or change other apps'
sandbox configuration.

These commands leave your data and terminal sessions intact, and leave Agent
Interface Core installed. If you remove Agent Interface Core's `~/.local/bin/agent-interface` yourself,
and on macOS its bundle `~/Applications/Agent Interface Core.app` and the program
the link leads to, also remove the
installer's marker beside the program, `~/.local/bin/.agent-interface-core`,
and the two licence files in the folder that marker recorded. Remove only those
files (removing the marker last): the folder that holds them can also hold Agent
Interface Core's data.

```sh
marker="$HOME/.local/bin/.agent-interface-core"
if [ -f "$marker" ] && [ ! -L "$marker" ]; then
  share=$(awk 'NR==1 { if ($0 != "agent-interface core 1") exit 1; next }
               NR==2 { if ($0 !~ /^version [0-9]+\.[0-9]+\.[0-9]+/) exit 1; next }
               /^share / { if (found++) exit 1; sub(/^share /, ""); s=$0 }
               END { if (found == 1) print s; else exit 1 }' "$marker")
  case "$share" in
    /*)
      if [ -d "$share" ] && [ ! -L "$share" ] && [ "$(cd "$share" && pwd -P)" = "$share" ]; then
        rm -f "$share/LICENSE" "$share/THIRD-PARTY-NOTICES" && rm -f "$marker"
      fi
      ;;
  esac
fi
```

See the
[user guide](GUIDE.md) for library and settings locations.

On WSL, also remove the Windows Start registration only if its installer marker
and recorded home directory identify your Linux user:

```sh
wsl_launcher=/usr/share/applications/io.github.eandualem.agent-interface.desktop
if [ -f "$wsl_launcher" ] && [ ! -L "$wsl_launcher" ] &&
    grep -qx 'X-AgentInterface-Installer=1' "$wsl_launcher" &&
    grep -Fqx "X-AgentInterface-Home=$HOME" "$wsl_launcher"; then
    sudo rm -f -- "$wsl_launcher"
else
    printf '%s\n' 'No installer-owned Windows launcher for this user; leaving it unchanged.'
fi
```
