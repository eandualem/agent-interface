# Install Agent Interface

You do not need to install Rust or Zig yourself. The installer installs Agent
Interface, then Agent Backbone once it is published (see
[Connect Agent Backbone](#connect-agent-backbone)). Terminal sessions require
**tmux 3.4 or newer**.

The executable, archives, installation and data paths use `agent-interface`.
The desktop app is named **Agent Interface**.

## Runtime prerequisites

Builds are architecture-specific: Apple silicon and Intel on macOS, and ARM64
and x86-64 on glibc Linux. Linux packages built by the workflow target Ubuntu
24.04 or newer, with a graphical desktop. Older distributions and musl-based
systems such as Alpine are not supported by those packages.

Git diffs in Documents need Git 2.41 or later and code references Git 2.31 or
later; with older Git a pointer is shown as its author wrote it.

On Ubuntu under WSL, the installer installs missing runtime packages and registers
the Windows Start entry, asking for your Linux password through sudo when needed.
On other systems, install the prerequisites before running the installer, which
checks the packaged executable before finishing. On macOS, if you use Homebrew, run:

```sh
brew install tmux
```

On Linux, the desktop must provide system fonts, fontconfig, FreeType, XCB, xkbcommon,
xkbcommon-x11, and a usable Vulkan or EGL/OpenGL driver. HTML Documents need WebKitGTK 4.1. Wayland sessions also
need the Wayland client library and XWayland; the app uses X11 for embedded
Documents on both Wayland desktops and WSLg. **Open Library…** uses `xdg-desktop-portal` and
a portal backend for your desktop, normally installed by the distribution.
On Ubuntu 24.04, the basic runtime packages are:

```sh
sudo apt install curl tmux fonts-dejavu-core libfontconfig1 libfreetype6 libxcb1 libxkbcommon0 \
  libxkbcommon-x11-0 libwayland-client0 libvulkan1 libegl1 libwebkit2gtk-4.1-0 xwayland xdg-desktop-portal
```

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
curl -fsSL https://raw.githubusercontent.com/eandualem/agent-interface/main/install.sh | sh
```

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
curl -fsSL https://raw.githubusercontent.com/eandualem/agent-interface/main/install.sh -o install.sh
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
Homebrew's standard Apple silicon and Intel tmux locations are recognized even
when Finder has a different `PATH` from your terminal.

The app is ad-hoc signed, without an Apple Developer certificate or notarization.
If macOS blocks the first launch, try opening the app, then use **System Settings
→ Privacy & Security → Open Anyway** for this app. See
[Apple's instructions](https://support.apple.com/en-us/102445). The installer
does not remove quarantine attributes or disable Gatekeeper.

## Linux

The installer places the app in `~/.local/lib/agent-interface`, adds a command in
`~/.local/bin`, and creates a desktop launcher under
`${XDG_DATA_HOME:-~/.local/share}/applications`. Add `~/.local/bin` to your shell's
`PATH` if needed, or launch **Agent Interface** from the applications menu.

You can launch directly without changing `PATH`:

```sh
"$HOME/.local/bin/agent-interface"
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

## Windows 11 with WSL

Use the Linux package inside Ubuntu 24.04 or newer on **WSL 2 with WSLg**.
There is no native Windows executable. The installer runs inside your Linux
distribution and registers the app in Windows Start. Agent Backbone is optional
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
curl -fsSL https://raw.githubusercontent.com/eandualem/agent-interface/main/install.sh | sh
```

The installer installs missing runtime packages, downloads the prebuilt app,
and adds **Agent Interface** under your distribution's name in Windows Start. Enter your Linux password if sudo asks for it. No compiler
or source checkout is needed. Installation speed and GPU rendering under WSL
have not been measured.

Open **Agent Interface** from Windows Start to begin setup. Workspaces in the
app's own data folder (see [Update or remove](#update-or-remove)) are preserved;
setup appears until you finish it. You can also launch it inside
WSL with `"$HOME/.local/bin/agent-interface"`.
Use **Interface size** at the bottom of the welcome window if the text is too
small. Run agent-tool installation commands inside WSL as well. After installing
a tool, choose **Check again** in setup; you do not need
to restart the app.

After setup, add a tab with Ctrl+Shift+T, choose **Open terminal**, and run
`pwd`. Quit and reopen the app to check that the saved workspace and terminal
reconnect. The terminals run inside that Ubuntu distribution. On a
high-resolution display WSL can draw the window too small; change
**Settings → Appearance → Interface size** to suit it. If no window
appears, check
[Microsoft's WSLg display troubleshooting](https://github.com/microsoft/wslg/wiki/Diagnosing-%22cannot-open-display%22-type-issues-with-WSLg)
and the app's [diagnostic logging](GUIDE.md#find-work-and-change-appearance).

## Connect Agent Backbone

Once the app is installed, the installer also installs Agent Backbone, the
service that runs your agents. On Linux it installs the `backbone` program as
`~/.local/bin/backbone`. On macOS it installs the app bundle
`~/Applications/Agent Backbone.app`, which starts Agent Backbone's service and
keeps its Local Network permission, puts the `backbone` program in
`${XDG_DATA_HOME:-~/.local/share}/backbone/bin` (or `$BACKBONE_DIR/bin` when you set
`BACKBONE_DIR`; both are used only when they are absolute paths), and makes
`~/.local/bin/backbone` a symbolic link to it, so the `backbone` command and the
service are one program. Agent Backbone releases before 0.2.1 kept the program
inside the bundle; the installer moves it out and, if Agent Backbone's service
is set up, sets it up again so it runs through the new bundle. On both, it puts Agent Backbone's licence, `LICENSE`, and the
licences of the software it includes, `THIRD-PARTY-NOTICES`, in
`${XDG_DATA_HOME:-~/.local/share}/agent-backbone`. The installer downloads the
latest Agent Backbone release's manifest and its signature, and the newly installed
app checks that signature against the release key built into the app. The
installer then downloads that version's archive, and the app checks its SHA-256
against the signed manifest before it puts Agent Backbone in place. Until the first
Agent Backbone release is published, the installer reports that the release
manifest cannot be downloaded, tries once more five seconds later, then
finishes with only the app installed and says Agent Backbone was not
installed.

Agent Backbone keeps its data in PostgreSQL 16 or later, which it reaches over
PostgreSQL's default local socket as your user, with no password; it creates
its own databases. On Linux, when that isn't set up, the installer does it
before installing Agent Backbone: it installs the distribution's PostgreSQL
with `apt-get`, `dnf` or `zypper`, starts it at boot with
`systemctl enable --now postgresql`, and gives your user a role that can
create databases, asking for a password through sudo. This needs systemd,
which Ubuntu under WSL turns on by default. The installer leaves PostgreSQL
alone when `PGHOST` or `PGPORT` is set, and installs only a distribution
package of PostgreSQL 16 or later: Ubuntu 24.04, Debian 13, Fedora 40 or
newer. If PostgreSQL can't be set up, or on macOS it isn't usable, the
installer says so and finishes; set PostgreSQL up yourself,
then run the installer again. On Ubuntu that is:

```sh
sudo apt install postgresql
sudo systemctl enable --now postgresql
sudo -u postgres createuser --createdb "$USER"
```

If your role already exists, give it the right to create databases instead:

```sh
echo 'ALTER ROLE :"name" CREATEDB;' | sudo -u postgres psql -v name="$(id -un)"
```

On macOS, install PostgreSQL 16 or later so that it starts at login, listens
on its default local socket, and lets your user sign in there without a
password, then run the installer again.

Running the installer again updates Agent Backbone to its latest release. It never
installs a version older than the one installed, also after `backbone
upgrade` updated it. If Agent Backbone's release is refused or can't be downloaded,
the app stays installed and the installer says what happened; run the
installer again to retry. `--archive` installs only the app archive you give
it; run the installer without `--archive` to install Agent Backbone.

If `~/.local/bin/backbone` or, on macOS, `~/Applications/Agent Backbone.app`
exists and this installer didn't put it there, or the earlier Agent Backbone's
login service is defined, the installer changes none of them and doesn't
install Agent Backbone. It says an earlier Agent Backbone was found and
left in place, and finishes installing the app.

With the service installed, open Agent Interface. It first asks you to accept
its Terms of Service and Privacy Policy, which also cover Agent Backbone, then
continues with onboarding. Onboarding offers to install Git or tmux when one
is missing, then asks you to name your first profile, with your Git name and
email if you want to add them, and sets Agent Backbone up with that profile.
On a computer that already has a profile, onboarding goes on with that one,
whatever name you type. Then it starts your orchestrator in Claude Code, Codex
or Antigravity CLI, offering to install Claude Code or Codex when it is
missing; each agent tool signs in inside its own terminal. Without
Agent Backbone, Agent Interface works as a native workspace for tmux: first run
says **Agent Backbone isn't installed**, **Continue with terminals** opens the
workspace, and **Check again** continues setup once it is installed. When Agent
Backbone is installed but can't be set up, the profile step says why, with
**Try again** and **Continue with terminals**. If first run was interrupted
and the service doesn't start when it carries on, it says **Agents can't
start yet**, with the same two choices and the reason under **Details**.

The app finds the profiles Agent Backbone serves through its `backbone` command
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

### Upgrading from Agent Interface 0.3.0

Agent Interface 0.3.0 installed an earlier Agent Backbone, which this version
can't work with. The installer leaves it in place, says an earlier Agent
Backbone was found and doesn't install the current one. Remove it, then run the
install command again. Removing it stops the agents it runs:

```sh
backbone down                     # only if you started it with "backbone up --detach"
backbone service uninstall        # removes its login service
uv tool uninstall agent-backbone
```

Its data stays where it was, in `~/.local/share/agent-backbone` (or the folder
`BACKBONE_DATA_DIR` named) and `~/.local/share/agent-backbone-profiles`. The
current Agent Backbone keeps its own in `~/.local/share/backbone` and doesn't
read the earlier folders, so first run sets up your profiles again.

Agent Interface 0.3.0 also still opened a library and settings left by the
earlier tmux-workspaces tool, in `${XDG_DATA_HOME:-~/.local/share}/tmux-workspaces`
and `${XDG_CONFIG_HOME:-~/.config}/tmux-workspaces`, or named by
`TMUX_WORKSPACES_DATA_DIR`. This version reads only its own folders. If yours
are still there and the new ones don't exist yet, move them before opening the
app:

```sh
data=${XDG_DATA_HOME:-$HOME/.local/share} config=${XDG_CONFIG_HOME:-$HOME/.config}
mv "$data/tmux-workspaces" "$data/agent-interface"
mv "$config/tmux-workspaces" "$config/agent-interface"
```

Shells still running from the earlier folder don't follow the move by
themselves. To keep them, open the moved library once with
`--reconnect-shells-from` naming the earlier folder, as
[Open a shell or attach a session](GUIDE.md#open-a-shell-or-attach-a-session)
describes.

Or keep the library where it is and open it with **Open Library…**,
`--data-dir` or `AGENT_INTERFACE_DATA_DIR`.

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

On Linux, quit the app and remove these installation files:

```sh
rm -rf "$HOME/.local/lib/agent-interface" "$HOME/.local/lib/.agent-interface-download"
rm -f "$HOME/.local/bin/agent-interface"
rm -f "${XDG_DATA_HOME:-$HOME/.local/share}/applications/io.github.eandualem.agent-interface.desktop"
```

The distribution Bubblewrap policy is shared system sandbox support, like the
runtime libraries. Uninstalling this app does not remove it or change other apps'
sandbox configuration.

These commands leave your data and terminal sessions intact, and leave Agent
Backbone installed. If you remove Agent Backbone's `~/.local/bin/backbone` yourself,
and on macOS its bundle `~/Applications/Agent Backbone.app` and the program
the link leads to, also remove the
installer's marker beside the program, `~/.local/bin/.agent-interface-backbone`,
and the two licence files. Remove only those files: the folder that holds them
can also hold an earlier Agent Backbone's data.

```sh
rm -f "$HOME/.local/bin/.agent-interface-backbone"
rm -f "${XDG_DATA_HOME:-$HOME/.local/share}/agent-backbone/LICENSE" \
  "${XDG_DATA_HOME:-$HOME/.local/share}/agent-backbone/THIRD-PARTY-NOTICES"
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
