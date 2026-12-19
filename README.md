# sshift

You’ve got to try sshift—it’s addictive as hell.

Under active development · [한국어 안내와 벤치마크](README.ko.md)

Preview typed characters locally while Codex, Claude Code or agy runs over
SSH. The remote CLI receives the original input. When its display catches
up, sshift reconciles the preview with the terminal output.

## Herdr plugin for Apple silicon Macs

[Download the plugin ZIP](https://github.com/justn-hyeok/sshift/releases/download/v0.2.2/sshift-0.2.2-herdr-macos-arm64.zip), unzip it and double-click **sshift/Install.command**.
The plugin bundles its own relay. Open **sshift · 입력 예측 설정** and add your SSH alias.
The remote Mac needs Herdr Core. Previews are off by default.
Grant **15분 허용** for 15 minutes or **닫을 때까지 허용** for the current attachment.
Revoke access before entering credentials. Local speed logs record timing and byte counts by default.
See [updates, privacy and removal](rust/README.md) for details.

## Standalone CLI for Apple silicon Macs

**[Download the prebuilt Rust client for macOS arm64](https://github.com/justn-hyeok/sshift/releases/tag/v0.2.2)**.
This archive includes the standalone CLI and a Herdr mod that uses it. Install only one package.
You don't need a Rust toolchain.

On Linux, use the [standalone Python prototype](#python-prototype-for-linux).
Both versions install the `sshift` command, so install only one per environment.

Save the [archive](https://github.com/justn-hyeok/sshift/releases/download/v0.2.2/sshift-0.2.2-macos-arm64.tar.gz)
and its [SHA-256 checksum](https://github.com/justn-hyeok/sshift/releases/download/v0.2.2/sshift-0.2.2-macos-arm64.tar.gz.sha256)
in the same folder. Open a terminal there and run the following commands
for a fresh installation.

```sh
shasum -a 256 -c sshift-0.2.2-macos-arm64.tar.gz.sha256 &&
  tar xzf sshift-0.2.2-macos-arm64.tar.gz &&
  cd sshift-0.2.2-macos-arm64 &&
  ./install.sh &&
  ~/.local/bin/sshift --version
```

Make sure `~/.local/bin` is on your `PATH`. The installer leaves existing
binaries and mods untouched. See [setup and removal](rust/README.md).

### Build from source (optional)

With stable Rust installed, run `./rust/install.sh` from the repository root.

### Use Herdr (optional)

Open the Herdr command palette and search for **sshift**. Add an SSH alias to
create a separate machine. After opening an agent terminal, choose
**15분 허용** to grant preview permission for 15 minutes. If you started the
agent from a shell, reattach the tab first. Use **허용 취소** to revoke access.

## Python prototype for Linux

The Python prototype is a standalone CLI for Linux and macOS. It has no
Herdr integration. It requires Python 3.11+, Git, pipx and OpenSSH.

```sh
pipx install 'git+https://github.com/justn-hyeok/sshift.git@v0.2.2'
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

## Input

- `en` predicts printable ASCII.
- `ko` predicts ASCII, committed Korean syllables and compatibility jamo.
- `auto` defaults to the same mixed alphabet as `ko`. ASCII takes the single-cell path.

Your OS handles composition and keyboard switching. The relay forwards original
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
English and Korean credential prompts. It suppresses new previews during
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
