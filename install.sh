#!/bin/sh
# Install the native desktop app for the current user. No build tools.
set -eu

# Wait for the complete script before changing anything when piped from curl.
main() {

fail() { printf 'Agent Interface: %s\n' "$*" >&2; exit 1; }
progress_pid=
stop_progress() {
    if [ -n "$progress_pid" ]; then
        kill "$progress_pid" 2>/dev/null || true
        wait "$progress_pid" 2>/dev/null || true
        progress_pid=
    fi
}
run_step() {
    step_title=$1
    shift
    printf '%s...\n' "$step_title" >&2
    (
        tick=
        trap '[ -z "$tick" ] || { kill "$tick" 2>/dev/null || :; wait "$tick" 2>/dev/null || :; }; exit 0' HUP INT TERM
        elapsed=0
        while :; do
            sleep 5 &
            tick=$!
            wait "$tick" || exit 0
            elapsed=$((elapsed + 5))
            printf '  %s: still running (%ss elapsed)\n' "$step_title" "$elapsed" >&2
        done
    ) &
    progress_pid=$!
    if "$@"; then step_status=0; else step_status=$?; fi
    stop_progress
    if [ "$step_status" -eq 0 ]; then
        printf '%s: done.\n' "$step_title" >&2
    else
        printf '%s: failed.\n' "$step_title" >&2
    fi
    return "$step_status"
}
# Downloads use curl, or wget where there is no curl, as on a new Ubuntu
# desktop. Both take only https, also behind a redirect, with TLS 1.2 or newer.
has() { command -v "$1" >/dev/null 2>&1; }
curl_https() {
    curl --fail --location --show-error --proto '=https' --tlsv1.2 --connect-timeout 15 "$@"
}
wget_https() {
    LC_ALL=C wget --max-redirect=0 --secure-protocol=TLSv1_2 --connect-timeout=15 --read-timeout=60 "$@"
}
wget_https_again() {
    wget_https --tries=5 --waitretry=2 --retry-connrefused --retry-on-http-error=408,429,500,502,503,504 "$@"
}
# Why wget failed, from what it said, without its advice to leave https unchecked.
wget_reason() {
    sed -e '/insecurely/d' -e '/^Giving up/d' -e '/^Retrying/d' -e 's/^ *//' -e '/^$/d' | tail -n 1 >&2
}
# Where $1 leads. wget would follow a redirect to any address, so each one is
# asked for on its own. What the last one answers shows when it is fetched.
wget_leads_to() {
    address=$1
    for _ in 1 2 3 4 5 6 7 8 9 10; do
        # wget ends with 8 at a redirect it may not follow, and at a refusal.
        answer=$(wget_https_again --spider --server-response "$address" 2>&1) || [ "$?" -eq 8 ] || {
            printf '%s\n' "$answer" | wget_reason
            return 1
        }
        next=$(printf '%s\n' "$answer" | tr -d '\r' | sed -n 's/^  [Ll]ocation: //p' | sed -n 1p)
        case $next in
            '') printf '%s' "$address"; return 0 ;;
            https://*) address=$next ;;
            *) return 1 ;;
        esac
    done
    return 1
}
# The address the page $1 leads to.
resolve() {
    if has curl; then
        curl_https --head --silent --max-time 60 --retry 4 --retry-delay 2 --retry-connrefused \
            --write-out '%{url_effective}' "$1" -o /dev/null
    else
        wget_leads_to "$1"
    fi
}
# Fetch $1 into $2, trying again when the network fails. A third argument
# shows a progress bar, for a large file.
fetch() {
    if has curl; then
        if [ -n "${3:-}" ]; then
            curl_https --progress-bar --speed-limit 1 --speed-time 60 \
                --retry 4 --retry-delay 2 --retry-connrefused "$1" -o "$2"
        else
            curl_https --silent --max-time 60 --retry 4 --retry-delay 2 --retry-connrefused "$1" -o "$2"
        fi
        return
    fi
    leads_to=$(wget_leads_to "$1") || return 1
    wget_https_again --no-verbose --output-file "$staging/wget.log" ${3:+--show-progress --progress=bar:force} \
        --output-document "$2" "$leads_to" && return
    wget_reason < "$staging/wget.log"
    # Unlike curl, wget leaves an empty file.
    rm -f "$2"
    return 1
}
# Fetch the rest of $1 into $2 once, with a progress bar, and print the HTTP
# status. Ends as curl does, with wget too.
fetch_rest() {
    if has curl; then
        # A slow but active transfer has no total deadline; only stalls time out.
        curl_https --progress-bar --speed-limit 1 --speed-time 60 --continue-at - \
            --write-out '%{http_code}' "$1" -o "$2"
        return
    fi
    leads_to=$(wget_leads_to "$1") || return 7
    fetched=0
    wget_https --tries=1 --continue --server-response --output-file "$staging/wget.log" \
        --show-progress --progress=bar:force --output-document "$2" "$leads_to" || fetched=$?
    [ "$fetched" -eq 0 ] || wget_reason < "$staging/wget.log"
    sed -n 's/^  HTTP[^ ]* \([0-9]*\).*/\1/p' "$staging/wget.log" | tail -n 1 | tr -d '\n'
    case $fetched in
        0) return 0 ;;
        4) return 56 ;;
        5) return 35 ;;
        8) return 22 ;;
        *) return 1 ;;
    esac
}
usage() {
    printf '%s\n' 'Usage: sh install.sh [--archive PATH]' \
        'Installs the latest published build and Agent Interface Core, or only the app from' \
        'a local archive with its .sha256 file.' \
        'Quit the app before updating. Layouts and settings in the agent-interface folders are preserved.'
}
archive=
case $# in
    0) ;;
    1) case $1 in --help|-h) usage; exit 0;; *) usage; exit 1;; esac ;;
    2) [ "$1" = --archive ] || { usage; exit 1; }; archive=$2 ;;
    *) usage; exit 1 ;;
esac

case $(uname -s) in
    Darwin) platform=apple-darwin ;;
    Linux) platform=unknown-linux-gnu ;;
    *) fail 'Only macOS and Linux are supported.' ;;
esac
case $(uname -m) in
    arm64|aarch64) arch=aarch64 ;;
    x86_64|amd64) arch=x86_64 ;;
    *) fail 'No build is available for this CPU architecture.' ;;
esac
target=$arch-$platform
case ${HOME:-} in /*) ;; *) fail 'HOME must be an absolute path.';; esac
# Desktop files cannot represent paths with line breaks or tabs.
case $HOME${XDG_DATA_HOME:-} in
    *'
'*) fail 'Installation paths must not contain line breaks.' ;;
esac
if printf '%s' "$HOME${XDG_DATA_HOME:-}" | LC_ALL=C grep -q '[[:cntrl:]]'; then
    fail 'Installation paths must not contain control characters.'
fi
wsl_launcher=
wsl_launcher_backup=
new_wsl_launcher=false
if [ "$platform" = apple-darwin ]; then
    parent=$HOME/Applications
    destination="$parent/Agent Interface.app"
    payload='Agent Interface.app'
    executable=Contents/MacOS/agent-interface-desktop
    legacy_executable=Contents/MacOS/agent-interface
    marker=Contents/Resources/INSTALLER
else
    getconf GNU_LIBC_VERSION >/dev/null 2>&1 || fail 'This build requires glibc Linux (not musl).'
    parent=$HOME/.local/lib
    destination=$parent/agent-interface
    payload=agent-interface
    executable=bin/agent-interface-desktop
    legacy_executable=bin/agent-interface
    marker=INSTALLER
    data=${XDG_DATA_HOME:-$HOME/.local/share}
    case $data in /*) ;; *) fail 'XDG_DATA_HOME must be an absolute path.';; esac
    launcher=$data/applications/io.github.eandualem.agent-interface.desktop
    if [ -n "${WSL_DISTRO_NAME:-}" ]; then
        # WSLg scans system application directories, not XDG_DATA_HOME.
        # Keep the desktop ID aligned with the window ID for taskbar grouping.
        wsl_launcher=/usr/share/applications/io.github.eandualem.agent-interface.desktop
        if [ -e "$wsl_launcher" ] || [ -L "$wsl_launcher" ]; then
            [ ! -L "$wsl_launcher" ] && [ -f "$wsl_launcher" ] &&
                grep -qx 'X-AgentInterface-Installer=1' "$wsl_launcher" &&
                grep -Fqx "X-AgentInterface-Home=$HOME" "$wsl_launcher" ||
                fail "Refusing to replace $wsl_launcher."
        fi
    fi
    if [ -e "$launcher" ] || [ -L "$launcher" ]; then
        [ -f "$launcher" ] && grep -qx 'X-AgentInterface-Installer=1' "$launcher" || fail "Refusing to replace $launcher."
    fi
fi
if [ -e "$destination" ] || [ -L "$destination" ]; then
    [ ! -L "$destination" ] && [ -f "$destination/$marker" ] &&
        [ "$(cat "$destination/$marker")" = io.github.eandualem.agent-interface ] ||
        fail "Refusing to replace an installation not owned by this installer: $destination"
fi
# Name the libraries the app links that are missing, before anything is
# downloaded or changed, and the guide's command that adds them. WebKitGTK's
# package brings GTK and the others. Where the loader's cache can't be read or
# isn't all it uses, starting the app below shows whether it can run.
check_libraries() {
    [ "$platform" = unknown-linux-gnu ] && [ -z "${LD_LIBRARY_PATH:-}" ] || return 0
    # The installer adds the packages itself under WSL.
    [ -z "$wsl_launcher" ] || return 0
    known=$(PATH=${PATH:-}:/usr/sbin:/sbin ldconfig -p 2>/dev/null) || return 0
    case $arch in aarch64) abi=AArch64 ;; *) abi=x86-64 ;; esac
    missing=
    for library in libxcb.so.1 libxkbcommon.so.0 libxkbcommon-x11.so.0 libwebkit2gtk-4.1.so.0; do
        printf '%s\n' "$known" | grep "$library (.*$abi" >/dev/null || missing="$missing $library"
    done
    [ -n "$missing" ] || return 0
    if has apt-get; then
        add='sudo apt update && sudo apt install curl git tmux fonts-dejavu-core libfontconfig1 libfreetype6 libxcb1 libxkbcommon0 libxkbcommon-x11-0 libwayland-client0 libvulkan1 libegl1 libwebkit2gtk-4.1-0 xwayland xdg-desktop-portal xdg-desktop-portal-gtk'
    elif has dnf; then
        add='sudo dnf install curl git tmux dejavu-sans-fonts dejavu-sans-mono-fonts fontconfig libxkbcommon-x11 mesa-libEGL vulkan-loader webkit2gtk4.1 xorg-x11-server-Xwayland xdg-desktop-portal xdg-desktop-portal-gtk'
    elif has pacman; then
        add='sudo pacman -S --needed curl git tmux ttf-dejavu fontconfig libxkbcommon-x11 mesa vulkan-icd-loader webkit2gtk-4.1 xorg-xwayland xdg-desktop-portal xdg-desktop-portal-gtk'
    else
        add='https://github.com/eandualem/agent-interface/blob/main/docs/INSTALL.md#runtime-prerequisites'
    fi
    printf 'Agent Interface: This computer lacks libraries the app needs:%s\n' "$missing" >&2
    printf 'Nothing was downloaded or changed. Add them first, then run the installer again:\n\n  %s\n' "$add" >&2
    exit 1
}
check_libraries
# Make folders no other account can change, as Core's installer requires
# of ~/Applications and ~/.local/bin, keeping what a stricter umask withholds.
make_folder() {
    # A leading 0 reads the umask as octal whether or not the shell prints one.
    mkdir -p -m "$(printf '%03o' "$(( 0755 & ~0$(umask) ))")" "$1"
}
make_folder "$parent"
lock=$parent/.agent-interface-install.lock
mkdir "$lock" 2>/dev/null || fail "Another install is active. If it was interrupted, remove $lock and retry."
staging=
backup=
launcher_stage=
launcher_backup=
installed=false
new_launcher=false
# Set once the app is in place: an interrupt after that keeps it.
app_kept=false
cleanup() {
    status=$?
    trap - EXIT HUP INT TERM
    set +e
    stop_progress
    rollback_ok=true
    if [ "$status" -ne 0 ] && [ "$app_kept" = false ]; then
        if [ "$new_wsl_launcher" = true ]; then
            if [ -n "$wsl_launcher_backup" ]; then
                if ! sudo install -m 644 -- "$wsl_launcher_backup" "$wsl_launcher"; then
                    printf 'Previous Windows launcher retained at %s\n' "$wsl_launcher_backup" >&2
                    rollback_ok=false
                fi
            elif ! sudo rm -f -- "$wsl_launcher"; then
                printf 'Could not remove Windows launcher %s\n' "$wsl_launcher" >&2
                rollback_ok=false
            fi
        fi
        if [ "$installed" = true ]; then rm -rf "$destination"; fi
        if [ -n "$backup" ] && [ -e "$backup" ]; then
            if ! mv "$backup" "$destination"; then
                printf 'Previous app retained at %s\n' "$backup" >&2
                rollback_ok=false
            fi
        fi
        if [ "$new_launcher" = true ]; then
            if [ -n "$launcher_backup" ]; then
                if ! mv -f "$launcher_backup" "$launcher"; then
                    printf 'Previous launcher retained at %s\n' "$launcher_backup" >&2
                    rollback_ok=false
                fi
            else
                rm -f "$launcher"
            fi
        fi
    fi
    if [ "$rollback_ok" = true ]; then
        [ -z "$staging" ] || rm -rf "$staging"
        [ -z "$launcher_backup" ] || rm -f "$launcher_backup"
    fi
    [ -z "$launcher_stage" ] || rm -f "$launcher_stage"
    rmdir "$lock"
    exit "$status"
}
trap cleanup EXIT
trap 'exit 1' HUP INT TERM
staging=$(mktemp -d "$parent/.agent-interface-stage.XXXXXX")
if [ -n "$wsl_launcher" ]; then
    [ -n "${WAYLAND_DISPLAY:-}${DISPLAY:-}" ] ||
        fail 'This installation needs WSL 2 with GUI support (WSLg). See the Windows installation guide.'
    command -v apt-get >/dev/null 2>&1 && command -v dpkg-query >/dev/null 2>&1 ||
        fail 'Automatic WSL setup requires Ubuntu 24.04 or newer.'
    command -v sudo >/dev/null 2>&1 || fail 'WSL setup requires sudo for runtime packages and the Windows launcher.'
fi
if [ -n "$archive" ]; then
    [ -f "$archive" ] && [ -f "$archive.sha256" ] || fail 'The archive and its adjacent .sha256 file are required.'
    cp "$archive" "$staging/download.tar.gz"
    cp "$archive.sha256" "$staging/checksum"
else
    has curl || has wget || fail 'Install curl or wget and retry.'
    repository=https://github.com/eandualem/agent-interface
    printf 'Finding the latest release...\n'
    release=$(resolve "$repository/releases/latest") ||
        fail 'Could not find the latest release. Check your connection and retry.'
    case $release in
        "$repository/releases/tag/"?*) base=$repository/releases/download/${release#"$repository/releases/tag/"} ;;
        *) fail 'The latest release did not resolve to a release tag.' ;;
    esac
    name=agent-interface-$target.tar.gz
    # Fetch the small checksum first so a cached partial belongs to exactly
    # these bytes, even if the latest release changes between installer runs.
    printf 'Checking the release checksum...\n'
    fetch "$base/$name.sha256" "$staging/checksum" ||
        fail 'Could not fetch the release checksum. Check your connection and retry.'
    expected=$(awk 'NR == 1 {print $1}' "$staging/checksum")
    [ ${#expected} -eq 64 ] || fail 'Invalid SHA-256 checksum.'
    case $expected in *[!0-9a-f]*) fail 'Invalid SHA-256 checksum.';; esac
    # The existing install lock also serializes this private, persistent cache.
    cache=$parent/.agent-interface-download
    [ ! -L "$cache" ] || fail 'Refusing a symlink download cache.'
    (umask 077; mkdir -p "$cache")
    chmod 700 "$cache"
    for file in "$cache/checksum" "$cache/archive.part"; do
        [ ! -L "$file" ] && { [ ! -e "$file" ] || [ -f "$file" ]; } ||
            fail 'Refusing a non-regular download cache file.'
    done
    if [ "$(cat "$cache/checksum" 2>/dev/null || true)" != "$expected" ]; then
        rm -f "$cache/archive.part"
        printf '%s\n' "$expected" > "$cache/checksum"
    fi
    download=$cache/archive.part
    download_matches() {
        [ -f "$download" ] || return 1
        if command -v sha256sum >/dev/null 2>&1; then
            digest=$(sha256sum "$download" | awk '{print $1}')
        else
            digest=$(shasum -a 256 "$download" | awk '{print $1}')
        fi
        [ "$digest" = "$expected" ]
    }
    attempt=1
    delay=2
    while ! download_matches; do
        bytes=0
        if [ -f "$download" ]; then bytes=$(wc -c < "$download" | tr -d ' '); fi
        printf 'Downloading %s (attempt %s/5; %s bytes saved)...\n' "$name" "$attempt" "$bytes" >&2
        # Each attempt resumes the bytes from the last one.
        if status=$(fetch_rest "$base/$name" "$download"); then
            transfer_status=0
        else
            transfer_status=$?
        fi
        download_matches && break
        if [ "$transfer_status" -eq 33 ] || [ "$status" = 416 ]; then
            # Success may be reported for 416, assuming the local file is
            # complete. We already checked its hash, so restart if it differs.
            printf '%s\n' 'Server could not resume this file; retrying from the beginning.' >&2
            rm -f "$download"
        elif [ "$transfer_status" -eq 0 ]; then
            printf '%s\n' 'Checksum mismatch; retrying with a fresh archive.' >&2
            rm -f "$download"
        else
            case $transfer_status:$status in
                22:408|22:429|22:5??|5:*|6:*|7:*|16:*|18:*|28:*|35:*|52:*|55:*|56:*|92:*) ;;
                *) fail "Download failed (error $transfer_status, HTTP $status); rerun the installer to resume any saved bytes in $cache." ;;
            esac
        fi
        [ "$attempt" -lt 5 ] || fail "Download could not finish after 5 attempts; rerun the installer to resume any saved bytes in $cache."
        printf 'Retrying in %ss; downloaded bytes are kept unless the server cannot resume or verification fails.\n' "$delay" >&2
        sleep "$delay"
        attempt=$((attempt + 1))
        delay=$((delay * 2))
    done
    cp "$download" "$staging/download.tar.gz"
fi
printf '%s\n' 'Verifying and unpacking the app...'
expected=$(awk 'NR == 1 {print $1}' "$staging/checksum")
[ ${#expected} -eq 64 ] || fail 'Invalid SHA-256 checksum.'
case $expected in *[!0-9a-f]*) fail 'Invalid SHA-256 checksum.';; esac
if command -v sha256sum >/dev/null 2>&1; then
    actual=$(sha256sum "$staging/download.tar.gz" | awk '{print $1}')
else
    actual=$(shasum -a 256 "$staging/download.tar.gz" | awk '{print $1}')
fi
[ "$actual" = "$expected" ] || fail 'Archive checksum mismatch; nothing was installed.'
# Packages contain only regular files/directories inside a single known root.
tar -tzf "$staging/download.tar.gz" > "$staging/members"
awk -v root="$payload" '
    $0 != root && index($0, root "/") != 1 {exit 1}
    /(^|\/)\.\.(\/|$)/ {exit 1}
' "$staging/members" || fail 'Unsafe archive path.'
tar -tvzf "$staging/download.tar.gz" > "$staging/types"
awk 'substr($0,1,1) != "-" && substr($0,1,1) != "d" {exit 1}' "$staging/types" || fail 'Archive links or special files are not supported.'
tar -xzf "$staging/download.tar.gz" -C "$staging"
prepared=$staging/$payload
[ -f "$prepared/$marker" ] && [ "$(cat "$prepared/$marker")" = io.github.eandualem.agent-interface ] ||
    fail 'Invalid installation marker.'
[ "$(cat "$prepared/$(dirname "$marker")/TARGET")" = "$target" ] || fail 'The archive is for a different platform.'
if [ "$platform" = apple-darwin ]; then
    codesign --verify --strict "$prepared" || fail 'App signature verification failed.'
fi
# Recognize pre-0.5.0 archives (which shipped `agent-interface` instead of
# `agent-interface-desktop`) so installing a previous release stays working
# without invoking 0.5.0 Core installer commands against it.
legacy_desktop=false
if [ ! -e "$prepared/$executable" ] && [ -f "$prepared/$legacy_executable" ]; then
    executable=$legacy_executable
    legacy_desktop=true
fi
if [ -n "$wsl_launcher" ]; then
    printf '%s\n' 'Preparing WSL runtime packages and Windows Start menu entry. sudo may ask for your Linux password.'
    sudo -v || fail 'Could not authorize WSL runtime and launcher installation.'
    missing=
    for package in tmux git fonts-dejavu-core libfontconfig1 libfreetype6 libxcb1 libxkbcommon0 \
        libxkbcommon-x11-0 libwayland-client0 libvulkan1 libegl1 libgl1-mesa-dri \
        mesa-vulkan-drivers libwebkit2gtk-4.1-0 xwayland xdg-desktop-portal xdg-desktop-portal-gtk; do
        if [ "$(dpkg-query -W -f='${Status}' "$package" 2>/dev/null || true)" != 'install ok installed' ]; then
            missing="$missing $package"
        fi
    done
    if [ -n "$missing" ]; then
        run_step 'Refreshing Ubuntu package information' sudo apt-get update || fail 'Could not refresh Ubuntu package information.'
        # The list contains only the fixed package names above.
        # shellcheck disable=SC2086
        run_step 'Installing WSL runtime packages' sudo apt-get install -y $missing || fail 'Could not install the WSL runtime packages.'
    fi
    if [ -f "$wsl_launcher" ]; then
        wsl_launcher_backup=$staging/previous-wsl-launcher
        cp "$wsl_launcher" "$wsl_launcher_backup"
    fi
fi
"$prepared/$executable" --version || fail 'The binary cannot run on this system. Check the documented runtime requirements.'
# Use the distribution's root-owned Bubblewrap policy when its sandbox cannot
# start. Never grant userns to writable app paths or replace an existing policy.
configure_linux_sandbox() {
    [ "$platform" = unknown-linux-gnu ] || return 0
    [ "$(cat /proc/sys/kernel/apparmor_restrict_unprivileged_userns 2>/dev/null || true)" = 1 ] || return 0
    [ -d /sys/kernel/security/apparmor ] || return 0
    if timeout 5 /usr/bin/bwrap --ro-bind / / --proc /proc --dev /dev --unshare-all -- /bin/true >/dev/null 2>&1; then return 0; fi
    sandbox_warning='Documents need Linux sandbox support; native terminals and other views remain available. See the Linux installation guide.'
    sandbox_source=/usr/share/apparmor/extra-profiles/bwrap-userns-restrict
    sandbox_profile=/etc/apparmor.d/bwrap-userns-restrict
    if [ -e "$sandbox_profile" ] || [ -L "$sandbox_profile" ]; then
        printf 'Agent Interface: Existing Bubblewrap policy preserved. %s\n' "$sandbox_warning" >&2
        return 0
    fi
    printf '%s\n' 'Preparing distribution Bubblewrap sandbox support. sudo may ask for your Linux password.'
    if ! sudo -v; then printf 'Agent Interface: %s\n' "$sandbox_warning" >&2; return 0; fi
    if ! sudo test -r /sys/kernel/security/apparmor/profiles ||
        sudo grep -Eq '^(bwrap|unpriv_bwrap) \(' /sys/kernel/security/apparmor/profiles; then
        printf 'Agent Interface: Existing or unreadable sandbox policy preserved. %s\n' "$sandbox_warning" >&2
        return 0
    fi
    if [ ! -f "$sandbox_source" ]; then
        if ! command -v apt-get >/dev/null 2>&1 ||
            ! run_step 'Refreshing sandbox package information' sudo apt-get update ||
            ! run_step 'Installing distribution sandbox policy' sudo apt-get install -y apparmor-profiles; then
            printf 'Agent Interface: %s\n' "$sandbox_warning" >&2
            return 0
        fi
    fi
    if [ ! -f "$sandbox_source" ] || [ ! -x /usr/sbin/apparmor_parser ] ||
        ! run_step 'Loading distribution sandbox policy' sudo /usr/sbin/apparmor_parser -r "$sandbox_source"; then
        printf 'Agent Interface: Could not load the distribution sandbox policy. %s\n' "$sandbox_warning" >&2
        return 0
    fi
    if ! sudo install -m 644 -- "$sandbox_source" "$sandbox_profile"; then
        printf 'Agent Interface: Sandbox policy is active but could not be saved for restart.\n' >&2
    fi
}
configure_linux_sandbox
printf '%s\n' 'Installing the app and its launcher...'
if [ "$platform" = unknown-linux-gnu ]; then
    mkdir -p "$data/applications"
    make_folder "$HOME/.local/bin"
    # Stage beside the launcher so replacement stays atomic with a separate XDG volume.
    launcher_stage=$(mktemp "$data/applications/.agent-interface-launcher.XXXXXX")
    if [ -f "$launcher" ]; then
        launcher_backup=$(mktemp "$data/applications/.agent-interface-previous.XXXXXX")
        cp "$launcher" "$launcher_backup"
    fi
    # Exec has both desktop-string and command-argument escaping layers.
    escaped=$(printf '%s' "$destination/$executable" | sed 's/\\/\\\\\\\\/g; s/"/\\\\"/g; s/`/\\\\`/g; s/\$/\\\\$/g; s/%/%%/g')
    icon=$(printf '%s' "$destination/agent-interface.png" | sed 's/\\/\\\\/g')
    cat > "$launcher_stage" <<EOF
[Desktop Entry]
Type=Application
Name=Agent Interface
Comment=Organize tmux sessions into native workspaces
Exec="$escaped"
Icon=$icon
Terminal=false
Categories=Development;System;TerminalEmulator;
Keywords=tmux;terminal;workspace;
StartupWMClass=$(cat "$prepared/$marker")
X-AgentInterface-Installer=1
X-AgentInterface-Home=$HOME
EOF
fi
if [ -e "$destination" ]; then
    backup=$staging/previous
    mv "$destination" "$backup"
fi
mv "$prepared" "$destination"
installed=true
if [ "$platform" = unknown-linux-gnu ]; then
    new_launcher=true
    mv -f "$launcher_stage" "$launcher"
    chmod 644 "$launcher"
    if [ -n "$wsl_launcher" ]; then
        new_wsl_launcher=true
        sudo install -m 644 -- "$launcher" "$wsl_launcher" ||
            fail 'Could not register Agent Interface in Windows Start. The app update will be rolled back.'
    fi
    if command -v update-desktop-database >/dev/null 2>&1; then
        update-desktop-database "$data/applications" >/dev/null 2>&1 || true
    fi
fi
printf '\nInstalled %s\n' "$destination"
if [ "$platform" = apple-darwin ]; then
    printf '%s\n' 'Open ~/Applications in Finder and launch Agent Interface.app.' \
        'Or run: open "$HOME/Applications/Agent Interface.app"' \
        'This app is ad-hoc signed, not notarized. If macOS blocks the first launch,' \
        'use System Settings > Privacy & Security > Open Anyway for this app.'
else
    if [ -n "$wsl_launcher" ]; then
        printf '%s\n' "Open Agent Interface under $WSL_DISTRO_NAME in Windows Start."
    else
        printf '%s\n' 'Open Agent Interface from your applications menu.'
    fi
    printf 'Or run: "%s/%s"\n' "$destination" "$executable"
fi
# An app that brings its own tmux puts it in place itself.
if ! command -v tmux >/dev/null 2>&1 && [ ! -x /opt/homebrew/bin/tmux ] && [ ! -x /usr/local/bin/tmux ] &&
    [ ! -x "$destination/Contents/Helpers/tmux" ]; then
    printf '%s\n' 'Install tmux 3.4 or newer before opening terminal panes (see the installation guide).'
fi

# How this terminal finds Core's command: by its name, or else by its whole path,
# also where the name finds another program first.
core_command() {
    if [ "$(command -v agent-interface)" = "$HOME/.local/bin/agent-interface" ]; then
        printf agent-interface
    else
        printf "'%s'" "$(printf '%s' "$HOME/.local/bin/agent-interface" | sed "s/'/'\\\\''/g")"
    fi
}

# Say why agents may not start here. Only a note: it changes nothing.
note_agent_sandbox() {
    [ "$platform" = unknown-linux-gnu ] || return 0
    [ -d /sys/kernel/security/apparmor ] || return 0
    [ "$(cat /proc/sys/kernel/apparmor_restrict_unprivileged_userns 2>/dev/null || true)" = 1 ] || return 0
    printf '\n%s' 'AppArmor restricts unprivileged user namespaces here, which the sandbox agents start in needs. See Linux agent sandbox in the installation guide' >&2
    # Core brings the check, and it is not here after --archive or a failed download.
    # Its installer leaves a marker beside a regular file. Anything else there is
    # the person's own, maybe the app.
    placed_core=$HOME/.local/bin/agent-interface
    if [ -f "$HOME/.local/bin/.agent-interface-core" ] && [ ! -L "$placed_core" ] && [ -f "$placed_core" ] && [ -x "$placed_core" ]; then
        printf ', and check with:\n  %s sandbox check\n' "$(core_command)" >&2
    else
        printf '.\n' >&2
    fi
}

# Drop only an earlier GUI symlink owned by this installer so Core owns ~/.local/bin/agent-interface.
drop_owned_gui_link() {
    [ "$platform" = unknown-linux-gnu ] || return 0
    old_link=$HOME/.local/bin/agent-interface
    if [ -L "$old_link" ]; then
        link_target=$(readlink "$old_link" 2>/dev/null || true)
        if [ "$link_target" = "$destination/bin/agent-interface" ]; then
            rm -f "$old_link"
        fi
    fi
}

# The app stays installed whatever happens to the signed Core release.
install_core() {
    app=$destination/$executable
    outcome='was not installed'
    # On macOS, Core has a login helper bundle and ~/.local/bin/agent-interface links to its CLI.
    placed=$HOME/.local/bin/agent-interface
    case $target in *-apple-darwin) placed="$HOME/Applications/Agent Interface Core.app" ;; esac
    for found in "$HOME/.local/bin/agent-interface" "$placed"; do
        if [ -e "$found" ] || [ -L "$found" ]; then outcome='was not updated'; fi
    done
    retry="Agent Interface is installed; Agent Interface Core $outcome. Rerun the installer to try again."
    printf '\n%s\n' 'Installing Agent Interface Core...'
    if [ -n "$archive" ]; then
        printf '%s\n' 'Agent Interface Core is installed only from its published release: run the installer without --archive.'
        return 0
    fi
    # Exit statuses of the app's core-install commands: 3, not published
    # (no release key in this build); 4, an existing unowned installation left in place;
    # 5, a manifest or signature missing or not holding.
    if check_message=$("$app" core-install check --target "$target" 2>&1); then :; else
        core_status=$?
        printf '%s\n' "$check_message" >&2
        if [ "$core_status" -ne 3 ] && [ "$core_status" -ne 4 ]; then
            printf '%s\n' "$retry" >&2
        fi
        return 0
    fi
    downloads=https://github.com/eandualem/agent-interface/releases/download
    core=$staging/core
    mkdir "$core" || { printf '%s\n' "$retry" >&2; return 0; }
    manifest=$core/agent-interface-core-release-manifest
    # The latest release's two files are replaced one after the other, so a
    # signature that does not hold, or a file missing, gets one more try.
    attempt=1
    while :; do
        rm -f "$manifest" "$manifest.minisig"
        for file in "$manifest" "$manifest.minisig"; do
            fetch "$downloads/core-latest/${file##*/}" "$file" || :
        done
        if offer=$("$app" core-install verify-manifest --target "$target" "$manifest" "$manifest.minisig"); then
            break
        else
            core_status=$?
        fi
        if [ "$core_status" -eq 4 ]; then
            return 0
        fi
        if [ "$core_status" -ne 5 ] || [ "$attempt" -eq 2 ]; then
            printf '%s\n' "$retry" >&2
            return 0
        fi
        printf '%s\n' 'Downloading the release manifest again in 5 seconds...' >&2
        sleep 5
        attempt=2
    done
    version=$(printf '%s\n' "$offer" | sed -n 1p)
    name=$(printf '%s\n' "$offer" | sed -n 2p)
    printf 'Downloading Agent Interface Core %s...\n' "$version"
    if ! fetch "$downloads/core-v$version/$name" "$core/$name" progress; then
        printf 'Agent Interface Core %s could not be downloaded.\n%s\n' "$version" "$retry" >&2
        return 0
    fi
    if version=$("$app" core-install install --target "$target" "$manifest" "$manifest.minisig" "$core/$name"); then
        printf 'Installed Agent Interface Core %s in %s\n' "$version" "$placed"
        [ "$(core_command)" = agent-interface ] ||
            printf 'Your terminal does not find this agent-interface by its name; this works at once: %s doctor\n' "$(core_command)"
    else
        printf '%s\n' "$retry" >&2
    fi
}
app_kept=true
if [ "$legacy_desktop" = false ]; then
    drop_owned_gui_link
    install_core || :
    note_agent_sandbox
else
    printf '\n%s\n' 'Installed a pre-0.5.0 Agent Interface release; skipping Agent Interface Core installation.'
fi

}
main "$@"
