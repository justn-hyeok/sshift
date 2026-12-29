# sshift for Herdr and the standalone CLI

The Rust client runs where you type. Linux supports the standalone CLI. Herdr integration targets Apple silicon Macs. Herdr Core and the agent
run on the SSH host. The remote host does not need sshift. The standalone
CLI also runs without Herdr.

On Apple silicon, [install with Homebrew](https://github.com/justn-hyeok/sshift#install-with-homebrew-on-apple-silicon) for the CLI and optional Herdr plugin.

## Native CLI installation

| Operating system | CLI package suffix | Herdr |
|---|---|---|
| Apple silicon macOS | macos-arm64 | Included |
| Linux x86_64 | linux-x86_64 | CLI only |
| Linux aarch64 | linux-arm64 | CLI only |

Linux builds use glibc. The build environments are Ubuntu 22.04 on x86_64 and Ubuntu 24.04 on ARM64. On WSL 2, check `uname -r` and `uname -m` inside your distribution and use its Linux package. [CI verified installation, offline checks and removal](https://github.com/justn-hyeok/sshift/actions/runs/52481628541/job/162358623081) on x86_64 Ubuntu 24.04 inside WSL 2. Remote sessions and ARM64 WSL remain unverified. There is no native Windows or Intel Mac package.

Download the matching tarball and checksum together. Verify with `sha256sum -c FILE.tar.gz.sha256` on Linux or `shasum -a 256 -c FILE.tar.gz.sha256` on macOS, substituting the actual filename. Extract the archive and run:

```sh
./install.sh
./install.sh --check
export PATH="$HOME/.local/bin:$PATH"
sshift --doctor
sshift --help
```

Keep the installer for maintenance. It verifies installed files against `~/.config/sshift/install.sha256` and refuses unknown or changed files. Use the same Herdr home for all operations. Homebrew users should use `brew upgrade sshift` and `brew uninstall sshift` instead.

To enable completions in the current session, use the command for your shell after inspecting the generated script:

| Shell | Command |
|---|---|
| Bash | `source <(sshift --completions bash)` |
| Zsh (after compinit) | `source <(sshift --completions zsh)` |
| Fish | `sshift --completions fish \| source` |

## Manual Herdr plugin installation on Apple silicon

Use these steps for the plugin ZIP. For the CLI archive, follow [Standalone examples](#standalone-examples).

Unzip the plugin, open the **sshift** folder and double-click
**Install.command**. The plugin includes its own relay in `bin/sshift`.
You don't need Rust, a separate CLI install or a PATH change.
Use a trusted package. macOS may ask for approval or block an unnotarized
download. Check the source before opening it.

The plugin lives in `~/.config/herdr-app/mods/sshift`. If you set
`HERDR_APP_HOME`, the installer uses that folder's `mods` directory.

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
tab ends the grant, even when the remote terminal survives. Reopening the
same terminal requires another grant. If the SSH connection drops, the grant
continues only when Herdr resumes the same terminal and the same agent process
within 120 seconds. If this choice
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

### Grant access to current tabs

**현재 탭 전체 15분 허용** grants previews to the supported tabs listed in
settings across machines. The mod checks the host, terminal identity and
application again before granting. It skips attachments already allowed
until close. New tabs need a separate grant.

## Speed logs

The local Herdr relay automatically records speed samples during activity.
This runs independently of input preview grants. Select
**속도 로그 끄기** in settings to stop recording for a machine. This choice
persists across reconnects until you select **속도 로그 켜기**.

The relay writes to `~/.config/sshift/<alias>.tabs/speed.log` (mode 0600).
At 1 MiB it replaces `speed.log.1` with the current file and starts a new
one. Stopping leaves both files in place. For a recent stall, check the
current file first, then the previous file if the time range crosses a rotation.

Each row covers about one second of activity. Older builds write fields 1–8.
Fields 9–12 were added in v0.2.4, 13–22 in v0.2.5 and 23–27 in v0.2.6. Divide stored durations by 1,000,000
to read them in ms.

1. Unix time in seconds
2. Longest gap between remote reads in ns
3. Bytes received from SSH
4. Longest protocol parse in ns, either direction
5. Peak bytes queued toward the local viewer
6. Peak bytes queued toward SSH
7. Longest time the local output queue stayed nonempty in ns
8. Reads paused for queue capacity at least once (1 or 0)
9. Longest relay iteration in ns, excluding the wait for I/O
10. Longest time in ns from local read readiness to an SSH write attempt in a relay iteration that completed input DATA
11. Longest time the queue toward SSH stayed nonempty in ns
12. Stall indicator (1 or 0)
13. Input frames sent to a recognized agent with previews off
14. Input frames sent to a recognized agent with previews on
15. Input frames that showed a text preview
16. Wheel frames that scrolled cached rows
17. Wheel frames that showed a scroll marker instead
18. Input frames that couldn't be previewed
19. Field 17 count where the pointer was outside the cached area
20. Field 17 count where the screen layout wasn't recognized
21. Field 17 count where no cached rows were available
22. Input frames sent to terminals without a recognized agent, such as a shell
23. Times cached rows were dropped because the screen layout or prompt height changed
24. Times cached rows were dropped because the new screen didn't line up with them
25. Times cached rows were dropped because sensitive text was detected
26. Times cached rows were dropped by a resize, a permission change, a full queue or a control key such as Ctrl+O
27. Cached rows removed at the size limit
28. Complete nonempty local DATA frames on nonzero channels, including pass-through input
29. Complete local control frames (channel zero or any non-DATA type), including locally consumed credit

Fields 28–29 count frames before preview or credit handling. Empty DATA on a
nonzero channel, unframed handshakes and remote traffic contribute to neither.
Input covers typing, pastes and mouse events. The log stores only numeric
aggregates and timestamps. It omits payloads, keys, paths and channel IDs.

To investigate a stall, start with the rows from 30 seconds before it through
10 seconds after it. Look for a 1 in field 12. The relay flags a processing
or dispatch time above 16ms, a queue held for more than 50ms in either
direction, or reads paused for queue space. These thresholds are diagnostic.
In rows with 28–29, control traffic alone cannot raise field 10. Older rows
can include control-only writes. A mixed batch contributes one timing sample
starting at the poll that reported the final input fragment. The write attempt
may still be serving earlier queued bytes. A zero can mean no qualifying sample.
This interval excludes earlier waits and cannot establish delivery or real
typing latency.

Share only those rows and the local time with time zone.
Samples reveal activity timing and volume but contain no typed text, terminal
output or tab identifiers. They cover the relay connection across tabs.
An idle application can also cause long read gaps. These gaps do not measure
network round-trip time. A busy queue can stay nonempty while bytes keep flowing. Compare its peak
size and the read pause flag with dispatch time before diagnosing a stall.
The relay cannot measure when the viewer actually paints pixels.

## Update or restore the plugin

Close the connections that use the old relay before switching versions.
Existing machines keep their original relay paths. Keep the old executable
until you know which machines use it.

| Existing installation | How to update |
|---|---|
| Plugin ZIP with `mods/sshift/bin/sshift` | Run the new ZIP installer with `--upgrade`. |
| CLI archive or source install with `~/.local/bin/sshift` | Back up the command and mod together. Install the new CLI archive. |
| Custom mod or extra files | Review the files and back them up manually before making changes. |

### Update a bundled plugin

From the new ZIP's extracted **sshift** folder, run the command below.
Without the flag, the installer leaves the existing plugin in place.

```sh
./Install.command --upgrade
```

The installer moves the previous plugin to `sshift.bak` beside `mods`.
It stops if a backup or failed copy exists. It also rejects symlinks and
unrecognized files. Herdr can generate `jsconfig.json` and `gpui-kit.d.ts`
as regular files. If replacement fails, the installer attempts to restore
the previous folder. Check the backup before retrying.

### Restore a bundled plugin

Stop any relays using the new copy. Check that the backup contains the
version you want. This command keeps the displaced copy outside `mods`.

```sh
root="${HERDR_APP_HOME:-$HOME/.config/herdr-app}"
test -d "$root/sshift.bak" &&
  test ! -L "$root/sshift.bak" &&
  test -x "$root/sshift.bak/bin/sshift" &&
  test ! -e "$root/sshift.failed" &&
  test ! -L "$root/sshift.failed" &&
  mv -n "$root/mods/sshift" "$root/sshift.failed" &&
  mv -n "$root/sshift.bak" "$root/mods/sshift"
```

### Update a CLI installation

For managed installs since 0.2.8, run `./install.sh --check` then `./install.sh --upgrade` from the new package. For older manual installations without a receipt, follow these backup steps.

1. Locate the installed command at `~/.local/bin/sshift` and the plugin in
   `~/.config/herdr-app/mods/sshift`. If you set `HERDR_APP_HOME`, use
   its `mods/sshift` directory instead.
2. Move both to an empty backup folder outside `mods`. Give the executable
   and folder distinct names, such as `sshift-cli` and `sshift-mod`.
3. Run `./install.sh` in the new CLI archive. Check `~/.local/bin/sshift --version`.
4. To roll back, move the new pair aside and restore both original paths.

## Standalone examples

For a separate CLI installation, run `./install.sh` from the standalone
macOS or Linux archive or from the source tree's `rust/` directory with a stable
Rust toolchain. This installs `~/.local/bin/sshift` and, on Apple silicon only, the mod. Installation targets must be unused. If you installed the plugin instead,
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

## How previews behave

When Codex attaches during a synchronized repaint, the relay buffers up to
64 KiB of initial output for up to 120 ms. It never queues unrecognized
input for later display. Keys still reach SSH if the local viewer is backed
up. Local previews stop once the output queue is within 16 KiB of 256 KiB
and stay off until a fresh prompt. Wide text wraps into blank or separator
rows below the prompt. Incomplete escapes, synchronized updates and a hidden
cursor keep prediction fail-closed and do not inject overlay bytes. A
completed sparse echo can restore the overlay. Granted SGR left-click reports
may flash a reversible local cue.

For simple typing and Backspace, the renderer reuses character positions
from the current prompt. A left click can reuse a freshly formatted row
to undo its highlight. Enter can reuse the separator above the prompt
(up to 16 KiB) to undo its marker. New remote output invalidates these
shortcuts, even when only the colors change. The markers acknowledge
local input. Only the remote application can confirm the action.

For tracked Herdr preview channels, sshift streams DATA
frames larger than 64 KiB as bytes arrive. Between reads, the relay can
forward keys to SSH. It clears any overlay and suspends prediction during
the frame. The terminal parser keeps tracking escape sequences and text.
A recognized, safe prompt is required before previews resume.

During a burst of small incoming frames, the relay checks for local input
after at most eight complete frames. If more frames are waiting to be
parsed, it forwards keys and suspends previews until a fresh prompt.
After 10,000 ms without I/O, the relay releases empty buffers and queues
that grew to at least 1 MiB. The allocator can keep those pages resident.

On untracked nonzero channels, the relay forwards the original DATA header
as soon as it validates the length of a frame larger than 64 KiB. It passes
the body through unchanged. Keys can still reach SSH while the body is in
flight. The relay skips new previews and queues any screen restoration
until that frame ends. Control messages still wait for the full frame.

Wheel previews reuse previously displayed rows above the composer separator.
Each preview keeps up to 4,096 rows or 2 MiB of formatted row data per
direction in memory, whichever comes first. A wheel report moves the preview
one cached row. Partial remote updates that match the movement keep the
remaining offset until the host catches up or 600 ms elapse after the last
gesture. Unseen rows require a remote response. A layout change, ambiguous
scroll or detected sensitive text invalidates the cache. Arrow keys, Tab
and a dialog that hides the prompt pause wheel previews. The cached rows
return only if most of the next recognized screen lines up with them. The speed
log contains no cached rows.

After a confirmed scroll, sshift prepares one-row moves from the current
screen in either available direction and the corresponding return moves.
It uses only rows already seen on that channel. Prepared output and restore
bytes share a 64 KiB budget per preview. New remote output invalidates them.
Longer moves and cache misses use the regular row renderer.

When a remote synchronized update starts while a typing, Backspace,
Enter or click preview is visible, the Herdr relay groups the undo and
the repaint in one viewer frame. This prevents the viewer from receiving
an intermediate frame that erases the preview before the remote echo.
The relay releases the group when synchronization ends, at 64 KiB or
after 120 ms, whichever comes first. It still forwards keys immediately.
If the opening control sequence itself is split, the first fragment can
reach the viewer before synchronization is recognized.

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
For managed CLI installations, run `./install.sh --uninstall` from the archive. Configuration stays in place. For a bundled plugin, run `./Install.command --uninstall` from the extracted ZIP to move the plugin into a new backup folder under the Herdr home. For legacy manual installs, remove only the installed `mods/sshift` folder after all
entries using it are gone. For a separate CLI installation, also remove
`~/.local/bin/sshift` if unused. Expired grants in
`~/.config/sshift/<alias>.tabs/` can be removed.

## Verification

To package the plugin from this directory on an Apple silicon Mac, provide
the project license and notices for the locked plugin dependencies.
The plugin build keeps Unicode case matching, whitespace and word boundaries
for the credential checks. It omits unused regex engines and symbol names.
The ordinary CLI release also strips symbols and retains the default regex features.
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
Claude Code 2.1.348.
