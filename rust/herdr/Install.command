#!/bin/sh
set -eu

upgrade=0
if [ "$#" -eq 1 ] && [ "$1" = --upgrade ]; then
    upgrade=1
elif [ "$#" -eq 1 ] && [ "$1" = --uninstall ]; then
    upgrade=2
elif [ "$#" -ne 0 ]; then
    echo "사용법: Install.command [--upgrade|--uninstall]" >&2
    exit 1
fi

if [ "$(/usr/bin/uname -s)" != Darwin ] || [ "$(/usr/bin/uname -m)" != arm64 ]; then
    echo "macOS Apple Silicon에서만 설치할 수 있습니다." >&2
    exit 1
fi

src=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
dest_root="${HERDR_APP_HOME:-$HOME/.config/herdr-app}"
mods="$dest_root/mods"
dest="$mods/sshift"

fail() {
    echo "$1" >&2
    exit 1
}

case "$dest_root" in
    /*) ;;
    *) fail "HERDR_APP_HOME는 절대 경로여야 합니다." ;;
esac

need() {
    [ ! -L "$1" ] && [ -f "$1" ] || fail "필요한 파일이 없습니다."
}

need "$src/VERSION"
need "$src/main.js"
need "$src/mod.json"
need "$src/Install.command"
need "$src/LICENSE"
need "$src/THIRD-PARTY-NOTICES.md"
need "$src/README.md"
[ ! -L "$src/bin" ] && [ -d "$src/bin" ] || fail "필요한 파일이 없습니다."
need "$src/bin/sshift"
[ -x "$src/bin/sshift" ] || fail "실행 파일을 확인할 수 없습니다."
"$src/bin/sshift" --version >/dev/null || fail "실행 파일을 확인할 수 없습니다."

extras=0
if [ -e "$src/Transport.command" ] || [ -L "$src/Transport.command" ] || [ -e "$src/bin/sshift-roam" ] || [ -L "$src/bin/sshift-roam" ]; then
    extras=1
    need "$src/Transport.command"
    need "$src/bin/sshift-roam"
    [ -x "$src/Transport.command" ] || fail "실행 파일을 확인할 수 없습니다."
    [ -x "$src/bin/sshift-roam" ] || fail "실행 파일을 확인할 수 없습니다."
fi

exists() {
    [ -e "$1" ] || [ -L "$1" ]
}

conflict() {
    fail "이미 다른 sshift가 있습니다. 기존 항목을 백업한 뒤 다시 시도하세요."
}

backup="$dest_root/sshift.bak"
failed="$dest_root/sshift.failed"

known_rel() {
    case "$1" in
        VERSION) [ ! -L "$dest/VERSION" ] && [ -f "$dest/VERSION" ] ;;
        main.js | mod.json | Install.command | LICENSE | THIRD-PARTY-NOTICES.md | README.md | bin | bin/sshift)
            return 0
            ;;
        jsconfig.json | gpui-kit.d.ts)
            [ ! -L "$dest/$1" ] && [ -f "$dest/$1" ]
            ;;
        Transport.command | bin/sshift-roam)
            [ "$extras" -eq 1 ]
            ;;
        *)
            return 1
            ;;
    esac
}

managed_plugin() {
    [ ! -L "$dest" ] && [ -d "$dest" ] || return 1
    [ ! -L "$dest/bin" ] && [ -d "$dest/bin" ] || return 1
    for rel in main.js mod.json Install.command LICENSE THIRD-PARTY-NOTICES.md README.md bin/sshift; do
        f="$dest/$rel"
        [ ! -L "$f" ] && [ -f "$f" ] || return 1
    done
    [ -x "$dest/bin/sshift" ] || return 1
    if [ "$extras" -eq 1 ]; then
        for rel in Transport.command bin/sshift-roam; do
            f="$dest/$rel"
            if exists "$f"; then
                [ ! -L "$f" ] && [ -f "$f" ] && [ -x "$f" ] || return 1
            fi
        done
    fi
    listing=$(CDPATH= cd -- "$dest" && /usr/bin/find -P . -mindepth 1 -print) || return 1
    while IFS= read -r p; do
        [ -n "$p" ] || continue
        rel=${p#./}
        known_rel "$rel" || return 1
    done <<EOF
$listing
EOF
}

rollback_dest() {
    if exists "$dest"; then
        if exists "$failed"; then
            fail "롤백에 실패했습니다."
        fi
        /bin/mv -n -- "$dest" "$failed" || fail "롤백에 실패했습니다."
        if exists "$dest" || [ -L "$failed" ] || [ ! -d "$failed" ]; then
            fail "롤백에 실패했습니다."
        fi
    fi
    /bin/mv -n -- "$backup" "$dest" || fail "롤백에 실패했습니다."
    if exists "$backup" || [ -L "$dest" ] || [ ! -d "$dest" ] || [ ! -f "$dest/bin/sshift" ]; then
        fail "롤백에 실패했습니다."
    fi
}

replace_managed() {
    if exists "$backup"; then
        fail "백업이 이미 있습니다. 기존 항목을 백업한 뒤 다시 시도하세요."
    fi
    if exists "$failed"; then
        fail "실패한 복사본이 이미 있습니다. 기존 항목을 정리한 뒤 다시 시도하세요."
    fi
    managed_plugin || conflict
    /bin/mv -n -- "$dest" "$backup" || fail "백업할 수 없습니다."
    if exists "$dest" || [ -L "$backup" ] || [ ! -d "$backup" ] || [ ! -f "$backup/bin/sshift" ]; then
        fail "백업할 수 없습니다."
    fi
    if ! /bin/mv -n -- "$stage" "$dest"; then
        rollback_dest
        fail "설치에 실패했습니다."
    fi
    if exists "$stage" || [ -L "$dest" ] || [ ! -d "$dest" ] || [ ! -f "$dest/bin/sshift" ] || [ ! -x "$dest/bin/sshift" ]; then
        rollback_dest
        fail "설치에 실패했습니다."
    fi
    if ! "$dest/bin/sshift" --version >/dev/null; then
        rollback_dest
        fail "설치에 실패했습니다."
    fi
}

[ ! -L "$dest_root" ] && [ ! -L "$mods" ] || conflict
if exists "$dest_root" && [ ! -d "$dest_root" ]; then
    conflict
fi
if exists "$mods" && [ ! -d "$mods" ]; then
    conflict
fi

umask 077
if [ "$upgrade" -eq 2 ]; then
    managed_plugin || conflict
    removed=$(/usr/bin/mktemp -d "$dest_root/sshift.removed.XXXXXX")
    /bin/mv -- "$dest" "$removed/sshift" || fail "플러그인을 옮기지 못했습니다."
    printf '플러그인을 해제했습니다. 백업 위치: %s\n' "$removed/sshift"
    exit 0
fi
/bin/mkdir -p "$dest_root"
tmp=$(/usr/bin/mktemp -d "$dest_root/.sshift.XXXXXX")
cleanup() {
    if [ -n "${tmp:-}" ] && [ -d "$tmp" ]; then
        /bin/rm -rf "$tmp"
    fi
}
trap cleanup EXIT INT HUP TERM

stage="$tmp/sshift"
/bin/mkdir -p "$stage/bin"
/usr/bin/install -m 644 "$src/VERSION" "$stage/VERSION"
/usr/bin/install -m 644 "$src/main.js" "$stage/main.js"
/usr/bin/install -m 644 "$src/mod.json" "$stage/mod.json"
/usr/bin/install -m 644 "$src/LICENSE" "$stage/LICENSE"
/usr/bin/install -m 644 "$src/THIRD-PARTY-NOTICES.md" "$stage/THIRD-PARTY-NOTICES.md"
/usr/bin/install -m 644 "$src/README.md" "$stage/README.md"
/usr/bin/install -m 755 "$src/Install.command" "$stage/Install.command"
/usr/bin/install -m 755 "$src/bin/sshift" "$stage/bin/sshift"
if [ "$extras" -eq 1 ]; then
    /usr/bin/install -m 755 "$src/Transport.command" "$stage/Transport.command"
    /usr/bin/install -m 755 "$src/bin/sshift-roam" "$stage/bin/sshift-roam"
fi

"$stage/bin/sshift" --version >/dev/null || fail "실행 파일을 확인할 수 없습니다."

herdr_app=$(command -v herdr-app || true)
if [ -n "$herdr_app" ]; then
    "$herdr_app" check "$stage"
fi

same=0
if exists "$dest"; then
    if [ ! -d "$dest" ] || [ -L "$dest" ]; then
        conflict
    fi
    [ -L "$dest/bin" ] && conflict
    for rel in jsconfig.json gpui-kit.d.ts; do
        d="$dest/$rel"
        if exists "$d" && { [ -L "$d" ] || [ ! -f "$d" ]; }; then
            conflict
        fi
    done
    identical=1
    for rel in VERSION main.js mod.json Install.command LICENSE THIRD-PARTY-NOTICES.md README.md bin/sshift; do
        d="$dest/$rel"
        if [ -L "$d" ] || [ ! -f "$d" ]; then
            identical=0
            break
        fi
        if ! /usr/bin/cmp -s "$stage/$rel" "$d"; then
            identical=0
            break
        fi
    done
    if [ "$identical" -eq 1 ] && [ ! -x "$dest/bin/sshift" ]; then
        identical=0
    fi
    if [ "$identical" -eq 1 ] && [ "$extras" -eq 1 ]; then
        for rel in Transport.command bin/sshift-roam; do
            d="$dest/$rel"
            if [ -L "$d" ] || [ ! -f "$d" ]; then
                identical=0
                break
            fi
            if ! /usr/bin/cmp -s "$stage/$rel" "$d"; then
                identical=0
                break
            fi
        done
        if [ "$identical" -eq 1 ]; then
            if [ ! -x "$dest/Transport.command" ] || [ ! -x "$dest/bin/sshift-roam" ]; then
                identical=0
            fi
        fi
    fi
    if [ "$identical" -eq 1 ]; then
        same=1
    elif [ "$upgrade" -eq 1 ]; then
        replace_managed
        same=1
    else
        conflict
    fi
fi

if [ "$same" -eq 0 ]; then
    /bin/mkdir -p "$mods"
    if exists "$dest"; then
        conflict
    fi
    /bin/mv -- "$stage" "$dest"
    if [ ! -f "$dest/bin/sshift" ]; then
        fail "설치에 실패했습니다."
    fi
fi

echo "설치했습니다. Herdr 명령 팔레트에서 sshift · 입력 예측 설정을 검색하세요."
