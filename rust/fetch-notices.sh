#!/bin/sh
set -eu
# Invoke from the repository root on a clean CI runner.
git show v0.2.6:rust/Cargo.lock | sed "s/^version = \"0\.2\.6\"$/version = \"$VERSION\"/" > "$RUNNER_TEMP/check.lock"
cmp "$RUNNER_TEMP/check.lock" rust/Cargo.lock
curl -fsSL --retry 3 https://github.com/justn-hyeok/sshift/releases/download/v0.2.6/sshift-0.2.6-macos-arm64.tar.gz -o old.tar.gz
echo '1fd64043fde27a3c3ae04e465c688816820ed8b836aedcf91b430b6c114d4d06  old.tar.gz' | shasum -a 256 -c -
tar -xOf old.tar.gz sshift-0.2.6-macos-arm64/THIRD-PARTY-NOTICES.md > notices.md
test -s notices.md
