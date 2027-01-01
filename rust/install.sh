#!/bin/sh
set -eu
umask 077

fail() { echo "sshift: $*" >&2; exit 1; }
usage() {
    echo "Usage: ./install.sh [--check|--upgrade|--uninstall] [BINARY]"
    echo "Linux installs the CLI. macOS also manages the Herdr mod."
    echo "Only unchanged files owned by this installer can be upgraded or removed."
}

action=install
case ${1:-} in
    --check|--upgrade|--uninstall) action=${1#--}; shift ;;
    --help|-h) usage; exit 0 ;;
    -*) usage >&2; exit 2 ;;
esac
if [ "$#" -gt 1 ]; then usage >&2; exit 2; fi
case ${1:-} in -*) usage >&2; exit 2 ;; esac
case "$(uname -s):$(uname -m)" in
    Darwin:arm64) with_mod=yes ;;
    Linux:x86_64|Linux:aarch64) with_mod=no ;;
    *) fail "Unsupported platform." ;;
esac
CDPATH= cd -P "$(dirname "$0")"
case ${HOME:-} in /*) ;; *) fail "HOME must be absolute." ;; esac
dst=$HOME/.local/bin/sshift
config=$HOME/.config/sshift
receipt=$config/install.sha256
lock=$config/.install.lock
mod=
if [ "$with_mod" = yes ]; then
    mod=${HERDR_APP_HOME:-$HOME/.config/herdr-app}/mods/sshift
fi
assets="main.js mod.json VERSION"

exists() { [ -e "$1" ] || [ -L "$1" ]; }
regular() { [ ! -L "$1" ] && [ -f "$1" ]; }
# Check every existing directory component, including dangling links.
safe_dir() {
    case "$1" in /*) ;; *) fail "Use absolute installation paths." ;; esac
    case "$1/" in *"/../"*|*"/./"*) fail "Use normalized installation paths." ;; esac
    component=$1
    while [ -n "$component" ] && [ "$component" != / ]; do
        if exists "$component"; then
            [ ! -L "$component" ] && [ -d "$component" ] ||
                fail "Refusing a linked or non-directory installation path."
        fi
        component=${component%/*}
    done
}

safe_dir "${dst%/*}"
safe_dir "$config"
if [ -n "$mod" ]; then safe_dir "$mod"; fi
if command -v sha256sum >/dev/null 2>&1; then
    hash() { sha256sum; }
else
    hash() { shasum -a 256; }
fi
# The receipt contains only checksums, never paths or shell instructions.
digest() {
    regular "$1" || return 1
    hash < "$1"
}
fingerprint() {
    digest "$1" || return 1
    if [ -n "$mod" ]; then
        printf '%s' "$mod" | hash || return 1
        for asset in $assets; do digest "$2/$asset" || return 1; done
    fi
}
verify() {
    regular "$receipt" || fail "No managed installation. Back up any previous install manually."
    [ -x "$dst" ] || fail "Installed CLI is missing or not executable."
    expected=$(fingerprint "$dst" "$mod") || fail "Missing or linked installation files."
    printf '%s\n' "$expected" | cmp -s - "$receipt" ||
        fail "Files or Herdr path changed. Nothing replaced. Back up the installation manually."
}

case "$action" in
    check)
        exists "$lock" && fail "An installation is in progress."
        verify
        echo "sshift: managed installation verified."
        exit 0 ;;
    install)
        if exists "$dst" || exists "$receipt" || { [ -n "$mod" ] && exists "$mod"; }; then
            fail "Existing installation found. Use --check before --upgrade."
        fi ;;
    *) verify ;;
esac

if [ "$action" != uninstall ]; then
    if [ "$#" -eq 1 ]; then
        bin=$1
    elif [ -f Cargo.toml ]; then
        cargo build --release --locked
        bin=target/release/sshift
    else
        bin=./sshift
    fi
    regular "$bin" && [ -x "$bin" ] || fail "Missing or linked CLI binary."
    if [ -n "$mod" ]; then
        safe_dir "$PWD/herdr/sshift"
        for asset in $assets; do
            regular "herdr/sshift/$asset" || fail "Missing or linked Herdr asset."
        done
    fi
fi

# Stage beside each target so a rename cannot cross filesystems. Keep the
# originals until the entire CLI, mod and receipt transaction has succeeded.
mkdir -p "$config"
mkdir "$lock" || fail "Another installation is active or left a lock."
cli_tmp=
mod_tmp=
done_ok=no
created_mod=no
finish_file() {
    if [ "$done_ok" = no ]; then
        if [ -f "$2" ] && [ "$2" -ef "$1" ]; then rm "$1"; fi
        if [ -f "$2.old" ]; then
            if exists "$1"; then
                echo "sshift: conflict during rollback. Preserved backup at $2.old" >&2
            else
                mv "$2.old" "$1"
            fi
        fi
    elif [ -f "$2.old" ]; then
        rm "$2.old"
    fi
    if [ -f "$2" ]; then rm "$2"; fi
}
cleanup() {
    set +e
    if [ -n "$cli_tmp" ]; then
        finish_file "$dst" "$cli_tmp/sshift"
        rmdir "$cli_tmp"
    fi
    if [ -n "$mod_tmp" ]; then
        for asset in $assets; do finish_file "$mod/$asset" "$mod_tmp/$asset"; done
        rmdir "$mod_tmp"
    fi
    finish_file "$receipt" "$lock/receipt"
    rmdir "$lock"
    if [ "$created_mod" = yes ] && [ "$done_ok" = no ]; then rmdir "$mod"; fi
}
trap cleanup EXIT
trap 'exit 1' INT HUP TERM
if [ "$action" = install ]; then
    mkdir -p "${dst%/*}"
    if [ -n "$mod" ]; then
        mkdir -p "${mod%/*}"
        mkdir "$mod"
        created_mod=yes
    fi
else
    verify
fi
cli_tmp=$(mktemp -d "${dst%/*}/.sshift.XXXXXX")
if [ -n "$mod" ]; then mod_tmp=$(mktemp -d "${mod%/*}/.sshift.XXXXXX"); fi
if [ "$action" != uninstall ]; then
    install -m 755 "$bin" "$cli_tmp/sshift"
    if [ -n "$mod" ]; then
        for asset in $assets; do install -m 644 "herdr/sshift/$asset" "$mod_tmp/$asset"; done
    fi
    fingerprint "$cli_tmp/sshift" "$mod_tmp" > "$lock/receipt"
fi
apply_file() {
    if [ "$action" != install ]; then mv "$1" "$2.old"; fi
    if [ "$action" != uninstall ]; then
        ! exists "$1" || fail "Destination already exists."
        ln "$2" "$1"
    fi
}
apply_file "$dst" "$cli_tmp/sshift"
if [ -n "$mod" ]; then
    for asset in $assets; do apply_file "$mod/$asset" "$mod_tmp/$asset"; done
fi
apply_file "$receipt" "$lock/receipt"
if [ "$action" != uninstall ]; then verify; fi
done_ok=yes
if [ "$action" = uninstall ]; then
    if [ -n "$mod" ]; then rmdir "$mod" 2>/dev/null || echo "Kept extra files in the Herdr mod folder."; fi
    echo "Removed managed sshift files. Kept your configuration."
else
    echo "Installed $dst. Run ./install.sh --check to verify."
    if [ -n "$mod" ]; then echo "Open the Herdr command palette and search for sshift."; fi
fi
