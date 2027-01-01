#!/bin/sh
set -eu

if [ "$#" -eq 4 ]; then
    roam=
elif [ "$#" -eq 5 ]; then
    roam=$5
else
    echo "usage: package-plugin.sh BINARY LICENSE NOTICES OUTPUT.zip [ROAM]" >&2
    exit 1
fi

binary=$1
license=$2
notices=$3
output=$4

here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)

absfile() {
    if [ ! -f "$1" ]; then
        echo "not found: $1" >&2
        exit 1
    fi
    d=$(CDPATH= cd -- "$(dirname -- "$1")" && pwd)
    printf '%s/%s\n' "$d" "$(basename -- "$1")"
}

binary=$(absfile "$binary")
license=$(absfile "$license")
notices=$(absfile "$notices")

if [ ! -x "$binary" ]; then
    echo "binary is not executable: $binary" >&2
    exit 1
fi
if ! /usr/bin/lipo "$binary" -verify_arch arm64; then
    echo "binary is not a macOS arm64 Mach-O: $binary" >&2
    exit 1
fi

if [ -n "$roam" ]; then
    roam=$(absfile "$roam")
    if [ -L "$roam" ]; then
        echo "refusing symlink: $roam" >&2
        exit 1
    fi
    if [ "$(basename -- "$roam")" != "sshift-roam" ]; then
        echo "binary is not sshift-roam: $roam" >&2
        exit 1
    fi
    if [ ! -x "$roam" ]; then
        echo "binary is not executable: $roam" >&2
        exit 1
    fi
    if ! /usr/bin/lipo "$roam" -verify_arch arm64; then
        echo "binary is not a macOS arm64 Mach-O: $roam" >&2
        exit 1
    fi
fi

for req in "$here/herdr/sshift/main.js" "$here/herdr/sshift/mod.json" "$here/herdr/sshift/VERSION" "$here/herdr/Install.command" "$here/README.md"; do
    if [ ! -f "$req" ]; then
        echo "not found: $req" >&2
        exit 1
    fi
done
if [ -n "$roam" ]; then
    if [ ! -f "$here/herdr/Transport.command" ] || [ -L "$here/herdr/Transport.command" ]; then
        echo "not found: $here/herdr/Transport.command" >&2
        exit 1
    fi
    if [ ! -x "$here/herdr/Transport.command" ]; then
        echo "Transport.command is not executable: $here/herdr/Transport.command" >&2
        exit 1
    fi
fi

case "$output" in
    /*) output_abs=$output ;;
    *) output_abs=$(pwd)/$output ;;
esac

if [ -e "$output_abs" ] || [ -L "$output_abs" ]; then
    echo "refusing to overwrite $output" >&2
    exit 1
fi

outdir=$(dirname -- "$output_abs")
if [ ! -d "$outdir" ]; then
    echo "output directory does not exist: $outdir" >&2
    exit 1
fi

umask 077
tmp=$(/usr/bin/mktemp -d "${TMPDIR:-/tmp}/sshift-pkg.XXXXXX")
cleanup() {
    if [ -n "${tmp:-}" ] && [ -d "$tmp" ]; then
        /bin/rm -rf "$tmp"
    fi
}
trap cleanup EXIT INT HUP TERM

root="$tmp/sshift"
/bin/mkdir -p "$root/bin"
/usr/bin/install -m 755 "$binary" "$root/bin/sshift"
/usr/bin/install -m 644 "$here/herdr/sshift/main.js" "$root/main.js"
/usr/bin/install -m 644 "$here/herdr/sshift/mod.json" "$root/mod.json"
/usr/bin/install -m 755 "$here/herdr/Install.command" "$root/Install.command"
/usr/bin/install -m 644 "$here/herdr/sshift/VERSION" "$root/VERSION"
/usr/bin/install -m 644 "$license" "$root/LICENSE"
/usr/bin/install -m 644 "$notices" "$root/THIRD-PARTY-NOTICES.md"
/usr/bin/install -m 644 "$here/README.md" "$root/README.md"
if [ -n "$roam" ]; then
    /usr/bin/install -m 755 "$roam" "$root/bin/sshift-roam"
    /usr/bin/install -m 755 "$here/herdr/Transport.command" "$root/Transport.command"
fi

if ! /usr/bin/lipo "$root/bin/sshift" -verify_arch arm64; then
    echo "staged binary is not a macOS arm64 Mach-O" >&2
    exit 1
fi
if [ -n "$roam" ]; then
    if [ -L "$root/bin/sshift-roam" ] || [ ! -f "$root/bin/sshift-roam" ] || [ ! -x "$root/bin/sshift-roam" ]; then
        echo "staged roam binary is not a regular executable" >&2
        exit 1
    fi
    if ! /usr/bin/lipo "$root/bin/sshift-roam" -verify_arch arm64; then
        echo "staged roam binary is not a macOS arm64 Mach-O" >&2
        exit 1
    fi
    if [ -L "$root/Transport.command" ] || [ ! -f "$root/Transport.command" ] || [ ! -x "$root/Transport.command" ]; then
        echo "staged Transport.command is not a regular executable" >&2
        exit 1
    fi
fi

zip="$tmp/sshift.zip"
(
    CDPATH= cd -- "$tmp"
    set -- \
        sshift/main.js \
        sshift/VERSION \
        sshift/mod.json \
        sshift/bin/sshift \
        sshift/Install.command \
        sshift/LICENSE \
        sshift/THIRD-PARTY-NOTICES.md \
        sshift/README.md
    if [ -n "$roam" ]; then
        set -- "$@" sshift/bin/sshift-roam sshift/Transport.command
    fi
    /usr/bin/zip -q -X -9 -r "$zip" "$@"
)

if [ -e "$output_abs" ] || [ -L "$output_abs" ]; then
    echo "refusing to overwrite $output" >&2
    exit 1
fi
/bin/mv -- "$zip" "$output_abs"
/bin/chmod 644 "$output_abs"

hash=$(/usr/bin/shasum -a 256 "$output_abs")
hash=${hash%% *}
printf '%s  %s\n' "$hash" "$(basename -- "$output_abs")"
