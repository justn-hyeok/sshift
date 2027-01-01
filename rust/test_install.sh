#!/bin/sh
# Run from rust/ with a built release binary. Never write to the real HOME.
set -eu
umask 077
binary=${1:?usage: sh test_install.sh BINARY}
[ -f "$binary" ]
[ -x "$binary" ]
base=$(CDPATH= cd -P "${TMPDIR:-/tmp}" && pwd -P)
tmp=$(mktemp -d "$base/sshift-install.XXXXXX")
trap 'rm -rf "$tmp"' EXIT
trap 'exit 1' HUP INT TERM
export HOME="$tmp/home with spaces"
export HERDR_APP_HOME="$tmp/Herdr home"
mkdir "$HOME"
pkg="$tmp/release"
mkdir "$pkg"
cp install.sh "$pkg/"
cp "$binary" "$pkg/sshift"
case "$(uname -s)" in
    Darwin)
        mkdir -p "$pkg/herdr/sshift"
        for f in main.js mod.json VERSION; do cp "herdr/sshift/$f" "$pkg/herdr/sshift/"; done ;;
esac
run() { sh "$pkg/install.sh" "$@"; }
reject() {
    if run "$@" > "$tmp/rejected.log" 2>&1; then
        echo "Unexpected installer success: $*" >&2
        exit 1
    fi
}
cli=$HOME/.local/bin/sshift
mod=$HERDR_APP_HOME/mods/sshift
config=$HOME/.config/sshift
receipt=$config/install.sha256
reject --check
reject --upgrade
reject --uninstall
reject --unknown
[ ! -e "$HOME/.local" ]
[ ! -e "$config" ]
mkdir "$tmp/external"
ln -s "$tmp/external" "$HOME/.local"
reject
[ ! -e "$tmp/external/bin" ]
unlink "$HOME/.local"
mkdir -p "$HOME/.local/bin"
ln -s "$tmp/not-created" "$cli"
reject
[ -L "$cli" ]
unlink "$cli"
echo "unmanaged" > "$cli"
reject
reject --upgrade
reject --uninstall
grep -qx unmanaged "$cli"
mv "$cli" "$tmp/foreign"
run
run --check
cmp "$binary" "$cli"
reject
echo "settings" > "$config/keep"
if [ "$(uname -s)" = Darwin ]; then
    for f in main.js mod.json VERSION; do cmp "$pkg/herdr/sshift/$f" "$mod/$f"; done
    echo "custom" >> "$mod/main.js"
    reject --upgrade
    reject --uninstall
    grep -qx custom "$mod/main.js"
    cp "$pkg/herdr/sshift/main.js" "$mod/main.js"
    mv "$mod/VERSION" "$tmp/version"
    ln -s "$tmp/version" "$mod/VERSION"
    reject --check
    reject --uninstall
    unlink "$mod/VERSION"
    mv "$tmp/version" "$mod/VERSION"
    echo "user file" > "$mod/keep"
    echo "changed" > "$pkg/herdr/sshift/VERSION"
else
    [ ! -e "$HERDR_APP_HOME" ]
fi
mv "$receipt" "$tmp/receipt"
ln -s "$tmp/receipt" "$receipt"
reject --check
reject --upgrade
reject --uninstall
unlink "$receipt"
mv "$tmp/receipt" "$receipt"
mv "$cli" "$tmp/original"
ln -s "$tmp/original" "$cli"
reject --check
reject --upgrade
reject --uninstall
unlink "$cli"
mv "$tmp/original" "$cli"
printf 'local edit\n' >> "$cli"
reject --check
reject --upgrade
reject --uninstall
cmp "$binary" "$cli" >/dev/null 2>&1 && exit 1
cp "$binary" "$cli"
run --check
# The optional binary path remains relative to the installer directory.
cp "$pkg/sshift" "$pkg/next"
printf '\n' >> "$pkg/next"
run --upgrade ./next
run --check
cmp "$pkg/next" "$cli"
if [ "$(uname -s)" = Darwin ]; then grep -qx changed "$mod/VERSION"; fi
run --uninstall
[ ! -e "$cli" ]
[ ! -e "$receipt" ]
grep -qx settings "$config/keep"
if [ "$(uname -s)" = Darwin ]; then
    grep -qx "user file" "$mod/keep"
    for f in main.js mod.json VERSION; do [ ! -e "$mod/$f" ]; done
else
    [ ! -e "$HERDR_APP_HOME" ]
fi
reject --check
reject --uninstall
echo "sshift installer checks passed"
