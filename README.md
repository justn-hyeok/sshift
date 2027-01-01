[![sshift — See your input before the round trip.](showcase/banner.svg)](https://justn-hyeok.github.io/sshift/tour/)

# sshift

**Compare local previews with the remote echo.** · [Interactive tour](https://justn-hyeok.github.io/sshift/tour/)

You’ve got to try sshift—it’s addictive as hell.

[한국어](README.ko.md) · [Benchmarks](BENCHMARKS.md) · [Setup and troubleshooting](rust/README.md) · [v0.2.8](https://github.com/justn-hyeok/sshift/releases/tag/v0.2.8)

[![Linux PTY English p50](https://justn-hyeok.github.io/sshift/badge.svg)](https://justn-hyeok.github.io/sshift/) · [Run benchmarks](https://github.com/justn-hyeok/sshift/actions/workflows/benchmarks.yml)

sshift previews typing, clicks, and recently viewed rows while you use Codex, Claude Code, or agy over SSH.
The remote app receives your original input. Its next screen update replaces the local preview.

In a [pre-release benchmark](BENCHMARKS.md), the median time to preview a Korean syllable was **0.147ms**. The remote acknowledgement took **373.233ms** on the same connection setup.

[CJK benchmarks](BENCHMARKS.md#cjk-benchmarks) · The v0.2.4 Rust client previews committed Korean, Japanese and Chinese text locally. Your OS handles IME composition and candidate selection.

**Previews are off by default.** Keep them off for passwords, tokens, and verification codes. Prompt detection is still under active development.

## Install with Homebrew on Apple silicon

```sh
brew install justn-hyeok/tap/sshift
sshift --version
```

Upgrade with `brew update && brew upgrade sshift`. Check `type -a sshift` if an older manual install still runs. Back up an existing plugin before switching.

For Herdr, link the included plugin once. This leaves an existing plugin in place.

```sh
mods="${HERDR_APP_HOME:-$HOME/.config/herdr-app}/mods"
mkdir -p "$mods" && ln -s "$(brew --prefix sshift)/libexec/sshift" "$mods/"
```

Continue at [Herdr step 3](#start-in-herdr) or [start a CLI session](#first-cli-session). To remove the package, unlink only the plugin symlink you created, then run `brew uninstall sshift`.

## Native CLI from source

Linux x86_64 and ARM64 packages are [listed below](#manual-downloads). To build from source instead, install OpenSSH and stable Rust. Run these from a checkout on the machine where you type.

```sh
./rust/install.sh
./rust/install.sh --check
~/.local/bin/sshift --doctor
```

Linux installs the CLI only. Apple silicon also installs a Herdr mod. To update a managed installation, run `./rust/install.sh --upgrade` from the new checkout. Use `--uninstall` to remove unchanged managed files and keep settings. Back up older installations without a receipt manually.

`sshift --doctor` checks for duplicate executables and a Herdr version mismatch. Set host defaults in an OpenSSH `Host` entry. Previews require an explicit `--predict` each session. Use `sshift --completions bash`, `zsh` or `fish` to print a completion script. See [platform and installation details](rust/README.md#native-cli-installation).

## Manual downloads

| Where you work | Package | What you get |
|---|---|---|
| Herdr on Apple silicon | [Plugin ZIP](https://github.com/justn-hyeok/sshift/releases/download/v0.2.8/sshift-0.2.8-herdr-macos-arm64.zip) · [SHA-256](https://github.com/justn-hyeok/sshift/releases/download/v0.2.8/sshift-0.2.8-herdr-macos-arm64.zip.sha256) | Herdr plugin with its own relay |
| Terminal on Apple silicon | [CLI archive](https://github.com/justn-hyeok/sshift/releases/download/v0.2.8/sshift-0.2.8-macos-arm64.tar.gz) · [SHA-256](https://github.com/justn-hyeok/sshift/releases/download/v0.2.8/sshift-0.2.8-macos-arm64.tar.gz.sha256) | `sshift` command and a Herdr plugin that uses it |
| Terminal on Linux (x86_64) | [CLI archive](https://github.com/justn-hyeok/sshift/releases/download/v0.2.8/sshift-0.2.8-linux-x86_64.tar.gz) · [SHA-256](https://github.com/justn-hyeok/sshift/releases/download/v0.2.8/sshift-0.2.8-linux-x86_64.tar.gz.sha256) | `sshift` command only |
| Terminal on Linux (ARM64) | [CLI archive](https://github.com/justn-hyeok/sshift/releases/download/v0.2.8/sshift-0.2.8-linux-arm64.tar.gz) · [SHA-256](https://github.com/justn-hyeok/sshift/releases/download/v0.2.8/sshift-0.2.8-linux-arm64.tar.gz.sha256) | `sshift` command only |
| Linux or macOS with Python | [Python prototype](#python-prototype-for-linux) | Standalone command for typing previews |

Both Mac installers use the same Herdr plugin folder. The Rust and Python CLIs share the command name `sshift`. For an existing installation, read the [upgrade guide](rust/README.md#update-or-restore-the-plugin) first.

## Start in Herdr

Install sshift on the local Mac. The remote host needs Herdr Core and your agent.
Replace `devbox` with an SSH alias that works with `ssh -oBatchMode=yes devbox true`.

1. Save the ZIP and its checksum in one folder. Run `shasum -a 256 -c sshift-0.2.8-herdr-macos-arm64.zip.sha256` there. Continue only if it prints `OK`.
2. Unzip the file and double-click **sshift/Install.command**. macOS may block an unnotarized download.
3. In the Herdr command palette, open **sshift · 입력 예측 설정**. Enter `devbox` and choose **머신 추가**.
4. Start your agent on **sshift-devbox**. If you launched it from a shell, reattach the tab.
5. Return to settings. Choose **15분 허용** for 15 minutes or **닫을 때까지 허용** for this attachment. Choose **허용 취소** to revoke access.

The relay records [local timing and byte counts](rust/README.md#speed-logs) by default. Select **속도 로그 끄기** to stop recording.

## Manual CLI installation on Apple silicon

Save the CLI archive and checksum in one folder. Run these commands there.

```sh
shasum -a 256 -c sshift-0.2.8-macos-arm64.tar.gz.sha256 &&
  tar xzf sshift-0.2.8-macos-arm64.tar.gz &&
  cd sshift-0.2.8-macos-arm64 &&
  ./install.sh &&
  ~/.local/bin/sshift --version
```

Add `~/.local/bin` to your `PATH` and [start a session](#first-cli-session).
To build from source with stable Rust, run `./rust/install.sh` from the repository root.
See [removal instructions](rust/README.md#remove).

## Python prototype for Linux

The Python prototype is a standalone CLI for Linux and macOS. It has no
Herdr integration. It requires Python 3.11+, Git, pipx and OpenSSH.

```sh
pipx install 'git+https://github.com/justn-hyeok/sshift.git@v0.2.8'
sshift --help
```

To remove the Python prototype, run `pipx uninstall sshift`.

## First CLI session

**Previews are off by default.** Prompt recognition is experimental and
under active development. Use `--predict` only for
non-sensitive input. Keep previews off for authentication.

Replace `my-host` with an SSH host you can reach without a password prompt.
The remote machine needs the selected CLI on its non-interactive `PATH`.
You only install sshift locally. Each invocation starts a new CLI process.
If the SSH connection drops, sshift does not reconnect automatically.

```sh
sshift --predict my-host -- codex
sshift --predict --lang ko my-host -- claude
sshift --predict --lang en my-host -- agy
```

To try a locally installed CLI without SSH, run `sshift --predict --local -- codex`.

## Offline checks and session counts (Rust v0.2.7)

Use the standalone CLI installed above.

```sh
sshift --doctor
sshift --predict --stats devbox -- codex
```

`--doctor` checks terminal availability and runs synthetic Korean input and password suppression checks for Codex, Claude Code and agy. It makes no connection. A failed synthetic check exits with 1. A non-interactive terminal is informational. Bare `sshift doctor` still connects to an SSH host named doctor.

Use `--stats` only with non-sensitive prompts. At session end the standalone relay prints one line to stderr. The counters contain no input text or screen contents.

- `confirmed_edits` counts pending edits consistent with the remote redraw.
- `unmatched_edits` counts edits discarded when a redraw could not be matched.
- `expired_overlays` counts timeouts. An expired preview can still match a later echo.

Edits count Unicode scalar values, including Backspace. Submission, cancellation and sensitive prompt transitions can leave edits uncounted. These counters measure echo reconciliation. They cannot establish visual accuracy or network RTT.

## Input

- `en` predicts printable ASCII.
- `ko` predicts ASCII, committed Korean syllables and compatibility jamo.
- `auto` is the default. In the Rust client, it adds hiragana, katakana, common Han characters and selected punctuation to `ko`. Herdr uses this mode.

**Rust v0.2.4** · In `auto` mode, the [input preview](BENCHMARKS.md#multilingual-input) also covers French, German, Spanish, Portuguese, Russian, Ukrainian, Greek, Vietnamese and Thai.

For example, the preview keeps the marks in `กิ้` with their base letter when wrapping a line. It skips a mark with no matching base or more than three combining marks on one letter. A remote editor can handle Backspace differently, so its next update may correct the preview.

Your OS handles composition and candidate selection. Precomposed `が` can appear locally. A decomposed sequence such as `か` plus U+3099 waits for remote echo. The relay forwards original
input bytes even when a preview is unavailable. Prediction depends on the CLI
version, terminal layout and prompt wording. It can fall back to remote echo,
particularly during partial repaints, edits inside a line or unsupported text.
It does not reduce network round-trip time.

## Sensitive input

Use `--no-predict` for sessions that may involve passwords, access tokens or
verification codes. This runs SSH or the local CLI directly without a preview
relay.

```sh
sshift --no-predict my-host -- codex
```

With prediction enabled, sshift checks visible terminal text for common
English and Korean credential prompts. The Rust client also checks for common
Japanese and Chinese prompts and selected credential
labels in the nine additional languages listed above. It suppresses new previews during
incomplete screen updates. A matching label in ordinary conversation can
also suppress previews.

These checks are heuristic. A remote app can start accepting hidden input
before it sends any new screen content. A normal-looking input field can also
accept secrets. The remote app still controls its own display, history and
logging. Avoid entering secrets in a chat prompt.

### Turn off prediction during a session

Start with `sshift --predict --show-pid my-host -- claude`. From a second **local**
terminal, send `kill -USR1 PID` using the numeric sshift PID printed at launch.
Confirm the process is still the same running wrapper. Wait for
`sshift prediction off` on standard error before typing sensitive input.
If the message is obscured by a redraw, use a new session with
`--no-predict` instead. Prediction stays off until the wrapper exits.
