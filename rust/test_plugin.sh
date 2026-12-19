#!/bin/sh
set -eu
[ $# -eq 1 ] || { echo "usage: sh test_plugin.sh /absolute/file.zip" >&2; exit 2; }
zip=$1
case $zip in /*) ;; *) echo "zip path must be absolute" >&2; exit 2;; esac
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT INT TERM
unset HERDR_APP_HOME
mkdir "$tmp/x"
unzip -q "$zip" -d "$tmp/x"
[ "$(ls "$tmp/x")" = sshift ] || { echo "archive root is not a single sshift/" >&2; exit 1; }
root=$tmp/x/sshift
for f in main.js mod.json bin/sshift Install.command README.md LICENSE THIRD-PARTY-NOTICES.md; do
  [ -f "$root/$f" ] || { echo "missing $f" >&2; exit 1; }
done
for f in bin/sshift Install.command; do
  [ -x "$root/$f" ] || { echo "$f not executable" >&2; exit 1; }
done
H=$tmp/home
mkdir -p "$H"
herdr_bin=$(dirname "$(command -v herdr-app)")
export PATH="$herdr_bin:/usr/bin:/bin:/usr/sbin:/sbin"
export HOME="$H"
(cd "$tmp" && "$root/Install.command")
mod="$H/.config/herdr-app/mods/sshift"
cmp -s "$root/main.js" "$mod/main.js" || { echo "main.js mismatch" >&2; exit 1; }
cmp -s "$root/bin/sshift" "$mod/bin/sshift" || { echo "binary mismatch" >&2; exit 1; }
[ -x "$mod/bin/sshift" ] || { echo "installed binary not executable" >&2; exit 1; }
[ ! -e "$H/.local/bin/sshift" ] || { echo "unexpected ~/.local/bin/sshift" >&2; exit 1; }
"$mod/bin/sshift" --version >/dev/null || { echo "--version failed" >&2; exit 1; }
HOME="$H" herdr-app check "$mod" || { echo "herdr-app check failed" >&2; exit 1; }
echo modified >> "$mod/main.js"
cp "$mod/main.js" "$tmp/modified-main.js"
if (cd "$tmp" && "$root/Install.command"); then echo "modified main.js install should fail" >&2; exit 1; fi
cmp -s "$tmp/modified-main.js" "$mod/main.js" || { echo "modified main.js not preserved" >&2; exit 1; }
alt="$tmp/herdr app home"
(cd "$tmp" && HOME="$H" HERDR_APP_HOME="$alt" "$root/Install.command")
cmp -s "$root/main.js" "$alt/mods/sshift/main.js" || { echo "alternate HERDR_APP_HOME not populated" >&2; exit 1; }
"$alt/mods/sshift/bin/sshift" --version >/dev/null || { echo "alternate --version failed" >&2; exit 1; }
H2=$tmp/home2
mkdir -p "$H2/.config/herdr-app/mods"
ln -s "$tmp/nowhere" "$H2/.config/herdr-app/mods/sshift"
m2="$H2/.config/herdr-app/mods/sshift"
if (cd "$tmp" && HOME="$H2" "$root/Install.command"); then echo "dangling symlink install should fail" >&2; exit 1; fi
[ -L "$m2" ] || { echo "dangling symlink destination replaced" >&2; exit 1; }
[ "$(readlink "$m2")" = "$tmp/nowhere" ] || { echo "dangling symlink target changed" >&2; exit 1; }
[ ! -e "$tmp/nowhere" ] || { echo "installer followed dangling symlink" >&2; exit 1; }
if (cd "$tmp" && HOME="$H2" "$root/Install.command" --upgrade); then echo "dangling symlink upgrade should fail" >&2; exit 1; fi
[ -L "$m2" ] || { echo "dangling symlink upgrade replaced destination" >&2; exit 1; }
[ "$(readlink "$m2")" = "$tmp/nowhere" ] || { echo "dangling symlink upgrade changed target" >&2; exit 1; }
[ ! -e "$tmp/nowhere" ] || { echo "upgrade followed dangling symlink" >&2; exit 1; }
H3=$tmp/home3
mkdir -p "$H3"
(cd "$tmp" && HOME="$H3" "$root/Install.command")
mod3="$H3/.config/herdr-app/mods/sshift"
bak3="$H3/.config/herdr-app/sshift.bak"
echo extra > "$mod3/extra.txt"
cp "$mod3/extra.txt" "$tmp/extra.txt"
echo changed >> "$mod3/README.md"
if (cd "$tmp" && HOME="$H3" "$root/Install.command" --upgrade); then echo "custom file upgrade should fail" >&2; exit 1; fi
cmp -s "$tmp/extra.txt" "$mod3/extra.txt" || { echo "custom extra.txt not preserved" >&2; exit 1; }
[ ! -e "$bak3" ] || { echo "custom file upgrade wrote backup" >&2; exit 1; }
grep -q changed "$mod3/README.md" || { echo "custom README not preserved" >&2; exit 1; }
rm -f "$mod3/extra.txt"
H4=$tmp/home4
mkdir -p "$H4/.config/herdr-app/mods/sshift"
echo unmanaged > "$H4/.config/herdr-app/mods/sshift/only.txt"
m4="$H4/.config/herdr-app/mods/sshift"
if (cd "$tmp" && HOME="$H4" "$root/Install.command" --upgrade); then echo "unmanaged dir upgrade should fail" >&2; exit 1; fi
[ -f "$m4/only.txt" ] || { echo "unmanaged dir replaced" >&2; exit 1; }
[ ! -e "$H4/.config/herdr-app/sshift.bak" ] || { echo "unmanaged dir upgrade wrote backup" >&2; exit 1; }
printf '\n' >> "$mod3/bin/sshift"
cp "$mod3/bin/sshift" "$tmp/pre-upgrade-sshift"
mkdir "$bak3"
echo keep > "$bak3/keep"
if (cd "$tmp" && HOME="$H3" "$root/Install.command" --upgrade); then echo "existing backup upgrade should fail" >&2; exit 1; fi
cmp -s "$tmp/pre-upgrade-sshift" "$mod3/bin/sshift" || { echo "existing backup upgrade changed dest binary" >&2; exit 1; }
[ -f "$bak3/keep" ] || { echo "existing backup overwritten" >&2; exit 1; }
grep -q keep "$bak3/keep" || { echo "existing backup contents changed" >&2; exit 1; }
rm -rf "$bak3"
(cd "$tmp" && HOME="$H3" "$root/Install.command" --upgrade)
cmp -s "$root/bin/sshift" "$mod3/bin/sshift" || { echo "upgraded binary mismatch" >&2; exit 1; }
cmp -s "$tmp/pre-upgrade-sshift" "$bak3/bin/sshift" || { echo "old binary not intact in backup" >&2; exit 1; }
[ -x "$bak3/bin/sshift" ] || { echo "backup binary not executable" >&2; exit 1; }
[ ! -L "$bak3" ] || { echo "backup is a symlink" >&2; exit 1; }
HOME="$H3" herdr-app check "$mod3" || { echo "upgrade herdr-app check failed" >&2; exit 1; }
failed3="$H3/.config/herdr-app/sshift.failed"
[ ! -e "$failed3" ] && [ ! -L "$failed3" ] || { echo "sshift.failed already exists" >&2; exit 1; }
mv -n "$mod3" "$failed3"
mv -n "$bak3" "$mod3"
cmp -s "$tmp/pre-upgrade-sshift" "$mod3/bin/sshift" || { echo "manual rollback did not restore old binary" >&2; exit 1; }
[ ! -e "$bak3" ] || { echo "manual rollback left backup" >&2; exit 1; }
H5=$tmp/home5
mkdir -p "$H5"
(cd "$tmp" && HOME="$H5" "$root/Install.command")
mod5="$H5/.config/herdr-app/mods/sshift"
bak5="$H5/.config/herdr-app/sshift.bak"
failed5="$H5/.config/herdr-app/sshift.failed"
printf '\n' >> "$mod5/bin/sshift"
cp "$mod5/bin/sshift" "$tmp/pre-rollback-sshift"
mkdir -p "$tmp/inject"
cp -R "$root" "$tmp/inject/sshift"
injected="$tmp/inject/sshift"
sed 's|if ! "\$dest/bin/sshift" --version >/dev/null; then|if ! false; then|' "$root/Install.command" > "$injected/Install.command"
chmod +x "$injected/Install.command"
if (cd "$tmp" && HOME="$H5" "$injected/Install.command" --upgrade); then echo "injected upgrade rollback should fail" >&2; exit 1; fi
cmp -s "$tmp/pre-rollback-sshift" "$mod5/bin/sshift" || { echo "rollback did not restore old binary" >&2; exit 1; }
[ -x "$mod5/bin/sshift" ] || { echo "rolled back binary not executable" >&2; exit 1; }
[ ! -e "$bak5" ] || { echo "rollback left backup in place" >&2; exit 1; }
[ ! -e "$H5/.config/herdr-app/mods/sshift.bak" ] || { echo "backup written inside mods" >&2; exit 1; }
[ -d "$failed5" ] && [ ! -L "$failed5" ] || { echo "failed copy missing or symlink" >&2; exit 1; }
[ ! -e "$H5/.config/herdr-app/mods/sshift.failed" ] || { echo "failed copy written inside mods" >&2; exit 1; }
cmp -s "$root/bin/sshift" "$failed5/bin/sshift" || { echo "failed copy did not preserve new binary" >&2; exit 1; }
H6=$tmp/home6
mkdir -p "$H6"
(cd "$tmp" && HOME="$H6" "$root/Install.command")
mod6="$H6/.config/herdr-app/mods/sshift"
bak6="$H6/.config/herdr-app/sshift.bak"
failed6="$H6/.config/herdr-app/sshift.failed"
echo changed >> "$mod6/main.js"
printf '{}\n' > "$mod6/jsconfig.json"
printf 'declare module "gpui-kit";\n' > "$mod6/gpui-kit.d.ts"
rm "$mod6/jsconfig.json"
ln -s "$tmp/nowhere" "$mod6/jsconfig.json"
if (cd "$tmp" && HOME="$H6" "$root/Install.command" --upgrade); then echo "symlink jsconfig upgrade should fail" >&2; exit 1; fi
[ -L "$mod6/jsconfig.json" ] || { echo "symlink jsconfig replaced" >&2; exit 1; }
[ ! -e "$bak6" ] || { echo "symlink jsconfig upgrade wrote backup" >&2; exit 1; }
[ ! -e "$failed6" ] || { echo "symlink jsconfig upgrade wrote failed copy" >&2; exit 1; }
grep -q changed "$mod6/main.js" || { echo "symlink jsconfig upgrade changed mod" >&2; exit 1; }
rm "$mod6/jsconfig.json"
printf '{}\n' > "$mod6/jsconfig.json"
rm "$mod6/gpui-kit.d.ts"
ln -s "$tmp/nowhere" "$mod6/gpui-kit.d.ts"
if (cd "$tmp" && HOME="$H6" "$root/Install.command" --upgrade); then echo "symlink gpui-kit upgrade should fail" >&2; exit 1; fi
[ -L "$mod6/gpui-kit.d.ts" ] || { echo "symlink gpui-kit replaced" >&2; exit 1; }
[ ! -e "$bak6" ] || { echo "symlink gpui-kit upgrade wrote backup" >&2; exit 1; }
[ ! -e "$failed6" ] || { echo "symlink gpui-kit upgrade wrote failed copy" >&2; exit 1; }
grep -q changed "$mod6/main.js" || { echo "symlink gpui-kit upgrade changed mod" >&2; exit 1; }
rm "$mod6/gpui-kit.d.ts"
printf 'declare module "gpui-kit";\n' > "$mod6/gpui-kit.d.ts"
(cd "$tmp" && HOME="$H6" "$root/Install.command" --upgrade)
cmp -s "$root/main.js" "$mod6/main.js" || { echo "generated files upgrade failed" >&2; exit 1; }
[ ! -L "$mod6/jsconfig.json" ] && [ ! -L "$mod6/gpui-kit.d.ts" ] || { echo "generated files are symlinks" >&2; exit 1; }
echo ok
