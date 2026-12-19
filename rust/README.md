# sshift for Herdr

The Rust client runs on the Mac where you type. Herdr Core and the agent
run on the SSH host. The remote host does not need sshift. The standalone
CLI also runs without Herdr.

## Install the Herdr plugin on Apple silicon

Unzip the plugin, open the **sshift** folder and double-click
**Install.command**. The plugin includes its own relay in `bin/sshift`.
You don't need Rust, a separate CLI install or a PATH change.
Use a trusted package. macOS may ask for approval or block an unnotarized
download. Check the source before opening it.

The plugin lives in `~/.config/herdr-app/mods/sshift`. If you set
`HERDR_APP_HOME`, the installer uses that folder's `mods` directory.
You can also copy the entire **sshift** folder there yourself. Keep its
name and contents intact. Existing installations are protected. A
matching copy is left in place. Without `--upgrade`, any other copy is
left untouched: back it up and move it aside before replacing it.
Existing machines keep their original relay paths. Keep the old binary
while any machine still uses it.

`Install.command --upgrade` is explicit opt-in. It backs up a known
managed plugin to `sshift.bak` beside `mods` and replaces `mods/sshift`.
It refuses when `sshift.bak` already exists, when `mods/sshift` is a
symlink, when the folder is unmanaged, or when it contains extra files.
Generated `jsconfig.json` and `gpui-kit.d.ts` files are accepted as
regular files only; symlinks are rejected. It never overwrites the
backup. If replacement fails, the previous folder is moved back.

```sh
# From the unzipped sshift folder, after relays using the current plugin
# are idle.
./Install.command --upgrade
```

The backup is `~/.config/herdr-app/sshift.bak`, or
`$HERDR_APP_HOME/sshift.bak` when that variable is set. Rollback once
every sshift relay that used the new copy is idle. Do not overwrite an
existing `sshift.bak` or `sshift.failed`. Keep both outside `mods` so
Herdr does not load duplicate plugins.

```sh
test ! -e ~/.config/herdr-app/sshift.failed &&
  test ! -L ~/.config/herdr-app/sshift.failed &&
  mv -n ~/.config/herdr-app/mods/sshift ~/.config/herdr-app/sshift.failed &&
  mv -n ~/.config/herdr-app/sshift.bak ~/.config/herdr-app/mods/sshift
```

If `HERDR_APP_HOME` is set, use that folder in place of
`~/.config/herdr-app` in all four commands.

## Connect a machine

Use OpenSSH and Herdr App with Core 0.1.23.

1. Check that your SSH alias can connect without a password prompt and
   the remote machine already has a compatible Herdr Core.
2. Open the Herdr command palette and select **sshift · 입력 예측 설정**.
3. Enter the SSH alias, for example `devbox`, and select **머신 추가**.
4. Open a new terminal on **sshift-devbox**. Start Codex, Claude Code or agy.
   Existing tabs on **devbox** stay on their original connection. The new
   entry uses its own remote Core session named `sshift`.
5. Only remote output appears by default. If the agent started inside a shell,
   reattach the tab. Open **sshift · 입력 예측 설정** again and choose a duration
   for the intended agent terminal. Wait for the agent to repaint its input area.
   **허용 취소** revokes permission before the next input frame.

**15분 허용** lasts 15 minutes. It applies to the host, terminal ID and creation
time, including other viewers of that terminal through this local relay.

**닫을 때까지 허용** applies to one active terminal attachment. Detaching the
tab or restarting the relay ends the grant, even when the remote terminal
survives. Reopening the same terminal requires another grant. A network
recovery that preserves the same attachment keeps the grant. If this choice
is missing, check that the active relay is up to date and the agent is
attached. To change duration, revoke the existing grant first.

Use the same sshift machine for ordinary shells, editors and agent terminals.
The relay identifies the application at attach time. A shell that later
starts an agent stays in pass-through mode until a new attachment.

The relay forwards input unchanged. Only use it with trusted hosts. Without
a grant the relay never passes typed bytes to its preview renderer. The
standalone CLI runs the underlying command directly unless you specify
`--predict`. That flag enables previews for the lifetime of that invocation.

After granting permission, resizing, or losing track of the input field,
the relay waits for the agent to redraw its prompt at the input position.
If only the cursor moves, you may see remote echo alone until the next redraw.

When previews are enabled, credential detection is heuristic. A hidden
input field can look identical to a normal prompt. Turn previews off before
entering secrets. Disabling previews cannot erase previously displayed
text or prevent the remote application from echoing or recording input.

After upgrading, restart older relay processes when their terminals are
idle. Old versions use different defaults and do not read per-terminal grants.

## Current tabs and speed diagnostics

**현재 탭 전체 15분 허용** grants previews to the supported tabs listed in
settings across machines. The mod checks the host, terminal identity and
application again before granting. It skips attachments already allowed
until close. New tabs need a separate grant.

The local Herdr relay automatically records speed samples during activity.
This runs independently of input preview grants. Select
**속도 로그 끄기** in settings to stop recording for a machine. This choice
persists across reconnects until you select **속도 로그 켜기**.

The relay writes to `~/.config/sshift/<alias>.tabs/speed.log` (mode 0600).
At 1 MiB it replaces `speed.log.1` with the current file and starts a new
one. Stopping leaves both files in place. For a recent stall, check the
current file first, then the previous file if the time range crosses a rotation.

Each active window (about one second) has eight space-separated fields in order.

1. Unix time in seconds
2. Longest gap between remote reads in ns
3. Bytes received from SSH
4. Longest protocol parse in ns, either direction
5. Peak bytes queued toward the local viewer
6. Peak bytes queued toward SSH
7. Longest time the local output queue stayed nonempty in ns
8. Reads paused for queue capacity at least once (1 or 0)

Share only the rows around the stall and its local time with time zone.
Samples reveal activity timing and volume but contain no typed text, terminal
output or tab identifiers. They cover the relay connection across tabs.
An idle application can also cause long read gaps. These gaps do not measure
network round-trip time. A persistent local queue suggests slow delivery to
the viewer. The relay cannot measure when the viewer actually paints pixels.

## Standalone examples

For a separate CLI installation, run `./install.sh` from the standalone
macOS archive or from the source tree's `rust/` directory with a stable
Rust toolchain. This installs both `~/.local/bin/sshift` and the mod and
requires both paths to be unused. If you installed the plugin instead,
use its `bin/sshift` path in place of `sshift` in the examples.

```sh
sshift devbox
sshift devbox -- vim notes.md
sshift --predict devbox -- codex resume
sshift --predict --cwd Dev devbox -- claude --continue
sshift --predict --local --lang ko -- agy
sshift --no-predict devbox -- codex
```

Remote commands use the noninteractive SSH PATH and a POSIX-compatible
shell. An initial tilde is an SSH escape. Type `~~` for a literal tilde
or `~.` at the start of a line to disconnect. Enter can submit a draft.
With `--predict --show-pid`, send SIGUSR1 to that local PID to disable previews
for the rest of the session.

## Verification

To package the plugin from this directory on an Apple silicon Mac, provide
the project license and notices for the locked plugin dependencies.
The plugin build keeps Unicode case matching, whitespace and word boundaries
for the credential checks. It omits unused regex engines and symbol names.
The ordinary CLI build retains the default regex features.
Use a new output filename. The packaging script prints the ZIP's SHA-256.

```sh
export RUSTFLAGS="--remap-path-prefix=$HOME/.cargo=registry --remap-path-prefix=$PWD=sshift"
cargo build --profile plugin --no-default-features --locked
cargo test --profile plugin --no-default-features --locked -- --include-ignored
./package-plugin.sh target/plugin/sshift ../LICENSE THIRD-PARTY-NOTICES.md sshift-herdr.zip
sh test_plugin.sh "$PWD/sshift-herdr.zip"
```

Run the full client checks from the source tree.

```sh
cargo fmt --check
cargo test --locked -- --include-ignored
cargo clippy --locked --all-targets -- -D warnings
cargo build --release --locked
python3 test_pty.py target/release/sshift
node test_mod.mjs
herdr-app check "$PWD/herdr/sshift"
```

The Python PTY test uses a temporary peer for each agent and needs no
login. The Rust tests include sparse updates from Codex 0.177.4 and
Claude Code 2.1.348. When Codex attaches during a synchronized repaint, the relay buffers up to
64 KiB of initial output for up to 120 ms. It never queues unrecognized
input for later display. Keys still reach SSH if the local viewer is backed
up; local previews stop once the output queue is within 16 KiB of 256 KiB
and stay off until a fresh prompt. Wide text wraps into blank or separator
rows below the prompt. Incomplete escapes, synchronized updates and a hidden
cursor keep prediction fail-closed and do not inject overlay bytes. A
completed sparse echo can restore the overlay. Granted SGR left-click reports
may flash a reversible local cue.

Wheel previews reuse previously displayed rows above the composer separator.
Each preview keeps up to 4,096 rows or 2 MiB of formatted row data per
direction in memory, whichever comes first. A wheel report moves the preview
one cached row. Partial remote updates that match the movement keep the
remaining offset until the host catches up or 600 ms elapse after the last
gesture. Unseen rows require a remote response. A layout change, ambiguous
scroll or detected sensitive text invalidates the cache. The speed log
contains no cached rows.

While a wheel preview is visible, the Herdr relay parses incoming output
immediately. If a synchronized repaint, control sequence or UTF-8 character
spans messages, the relay groups the restore and repaint for the viewer.
It releases buffered output at 64 KiB or 120 ms from the first fragment,
whichever comes first. Input continues to SSH during that interval.

Typing previews stop before overwriting other text or
scrolling the terminal. The initial timeout is six seconds. After a matching
echo the next timeout uses twice the observed delay, decays gradually and
stays between five and fifteen seconds. Unknown layouts, incomplete
repaints and more than 256 pending characters can fall back to remote echo.

## Remove

Close your sshift connections first. Forget only the added machine
(for example, `hc machine rm sshift-devbox`). Its remote terminals remain.
For the plugin, remove only the installed `mods/sshift` folder after all
entries using it are gone. For a separate CLI installation, also remove
`~/.local/bin/sshift` if unused. Expired grants in
`~/.config/sshift/<alias>.tabs/` can be removed.
