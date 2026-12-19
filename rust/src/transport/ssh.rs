use std::env;
use std::ffi::OsString;
use std::io::{self, IsTerminal};
use std::path::Path;
use std::process::Command;

pub(crate) fn interactive(host: &str, command: &str, agent: bool, predict: bool) -> Command {
    let mut cmd = Command::new("ssh");
    if agent || (!command.is_empty() && io::stdin().is_terminal()) {
        cmd.arg("-tt");
    }
    cmd.args([
        "-e",
        "~",
        "-oServerAliveInterval=15",
        "-oServerAliveCountMax=3",
    ]);
    if predict {
        cmd.arg("-oBatchMode=yes");
    }
    cmd.args(["--", host]);
    if !command.is_empty() {
        cmd.arg(command);
    }
    cmd
}

pub(super) fn herdr(target: &str, command: &str) -> Command {
    let mut ssh = Command::new("/usr/bin/ssh");
    ssh.args([
        "-T",
        "-oBatchMode=yes",
        "-oConnectTimeout=15",
        "-oServerAliveInterval=5",
        "-oServerAliveCountMax=3",
        "--",
        target,
        command,
    ]);
    ssh
}

pub(super) fn roam(helper: &Path, mode: &str, target: &str, command: &str) -> Command {
    let mut cmd = Command::new(helper);
    cmd.args(["client", mode, target, command]);
    let mut path = OsString::from("/usr/bin:/bin");
    if let Some(existing) = env::var_os("PATH") {
        path.push(":");
        path.push(existing);
    }
    cmd.env("PATH", path);
    cmd
}
