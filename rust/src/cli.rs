mod completions;

use crate::agents::Agent;
use crate::transport::{pty, ssh};
use std::io;
use std::os::unix::process::CommandExt;
use std::process::Command;
const USAGE: &str =
    "Usage: sshift [--lang auto|en|ko] [--cwd DIR] [--predict [--show-pid] [--stats] | --no-predict]
              (HOST | --local) -- COMMAND [ARG...]
       sshift HOST
       sshift --doctor
       sshift --completions bash|zsh|fish

First session:
  sshift --doctor                       Check this installation offline
  sshift devbox -- codex                Start directly, previews off
  sshift --predict devbox -- codex      Preview non-sensitive input
  sshift --predict --local -- claude    Try a supported agent locally

Host presets:
  Define Host devbox in ~/.ssh/config with HostName, User and Port.
  Use that alias as HOST. Prediction still requires --predict each time.
  Authenticate first with ssh devbox. Prediction uses SSH batch mode.

Options:
  --doctor      Check PATH, Herdr version, terminal and synthetic prompts
  --completions Print completion script to stdout without changing shell files
  --lang        Preview language: auto (default), en or ko
  --local       Run COMMAND on this machine without SSH
  --version, -V Print the CLI version
  --help, -h    Show this help
  --stats       Print aggregate edit counts to stderr after a --predict session
  --predict     Allow local previews in codex, claude or agy for this invocation.
                Do not use for secrets. Default: direct execution.
  --no-predict  Run directly without a preview or local PTY relay
  --show-pid    Print the PID and acknowledge SIGUSR1 to disable prediction
  --cwd DIR     Start in DIR on the target machine
  At line start, ~. disconnects SSH. Enter may submit your prompt.";

struct Options {
    preview: Option<Agent>,
    lang: String,

    show_pid: bool,
    stats: bool,
    command: Command,
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.to_owned())
}

fn parse(args: Vec<String>) -> io::Result<Option<Options>> {
    let mut args = args.into_iter();
    let mut lang = String::from("auto");
    let mut cwd = None;
    let (mut local, mut predict, mut no_predict, mut show_pid) = (false, false, false, false);
    let mut positional = Vec::new();
    let mut explicit = false;
    let mut stats = false;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--" => {
                explicit = true;
                positional.push(args.next().ok_or_else(|| invalid("missing agent"))?);
                break;
            }
            "--help" | "-h" => return Ok(None),
            "--local" => local = true,
            "--predict" => predict = true,
            "--no-predict" => no_predict = true,
            "--stats" => stats = true,
            "--show-pid" => show_pid = true,
            "--lang" => lang = args.next().ok_or_else(|| invalid("missing language"))?,
            "--cwd" => cwd = Some(args.next().ok_or_else(|| invalid("missing directory"))?),
            _ if arg.starts_with("--lang=") => lang = arg[7..].into(),
            _ if arg.starts_with("--cwd=") => cwd = Some(arg[6..].to_owned()),
            _ if arg.starts_with('-') => return Err(invalid("unknown option, use --help")),
            _ => positional.push(arg),
        }
    }
    if !matches!(lang.as_str(), "auto" | "ko" | "en") {
        return Err(invalid("--lang must be auto, ko or en"));
    }
    if cwd.as_deref() == Some("") {
        return Err(invalid("--cwd requires a directory"));
    }
    if stats && !predict {
        return Err(invalid("--stats requires --predict"));
    }
    if (no_predict && predict) || (show_pid && !predict) {
        return Err(invalid(
            "choose --predict for --show-pid, or --no-predict alone",
        ));
    }
    let shell = !local && !explicit && positional.len() == 1;
    let agent = if shell {
        String::new()
    } else {
        positional.pop().ok_or_else(|| invalid(USAGE))?
    };
    if !shell && (agent.is_empty() || agent.starts_with('-')) {
        return Err(invalid("invalid command"));
    }
    let kind = Agent::named(&agent);
    let known = kind.is_some();
    if !known {
        if !shell && !explicit {
            return Err(invalid("use -- before the command"));
        }
        if predict {
            return Err(invalid("--predict requires codex, claude or agy"));
        }
    }
    let command = if local {
        if !positional.is_empty() {
            return Err(invalid("--local takes no host"));
        }
        let mut cmd = Command::new(&agent);
        cmd.args(args);
        if let Some(path) = cwd {
            cmd.current_dir(path);
        }
        cmd
    } else {
        let [host] = positional.as_slice() else {
            return Err(invalid("specify an SSH host or use --local"));
        };
        if host.is_empty() || host.starts_with('-') || host.contains(char::is_whitespace) {
            return Err(invalid("invalid SSH host"));
        }
        let mut remote = if shell {
            String::new()
        } else {
            shell_words::join(std::iter::once(agent.clone()).chain(args))
        };
        if let Some(path) = cwd {
            let path = if path.starts_with('/') {
                path
            } else {
                format!("./{path}")
            };
            if shell {
                remote = r#""${SHELL:-/bin/sh}" -l"#.into();
            }
            remote = format!("cd {} && exec {remote}", shell_words::quote(&path));
        }
        ssh::interactive(host, &remote, known, predict)
    };
    Ok(Some(Options {
        preview: kind.filter(|_| predict),
        lang,
        show_pid,
        stats,
        command,
    }))
}

pub fn run(args: Vec<String>) -> io::Result<i32> {
    if matches!(args.as_slice(), [flag] if flag == "--doctor") {
        return Ok(crate::doctor::run());
    }
    if args.first().is_some_and(|flag| flag == "--completions") {
        let [_, shell] = args.as_slice() else {
            return Err(invalid("usage: sshift --completions bash|zsh|fish"));
        };
        print!("{}", completions::script(shell)?);
        return Ok(0);
    }
    let Some(mut opts) = parse(args)? else {
        println!("{USAGE}");
        return Ok(0);
    };
    let Some(agent) = opts.preview else {
        return Err(opts.command.exec());
    };
    if opts.stats {
        crate::prediction::enable_stats();
    }
    let status = pty::run(opts.command, agent, &opts.lang, opts.show_pid)?;
    if opts.stats {
        use std::io::Write;
        let _ = writeln!(
            io::stderr(),
            "sshift {}",
            crate::prediction::session_stats()
        );
    }
    Ok(status)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn options(args: &[&str]) -> io::Result<Options> {
        parse(args.iter().map(|x| x.to_string()).collect()).map(Option::unwrap)
    }

    #[test]
    fn diagnostics_do_not_capture_hosts_or_agent_arguments() {
        assert!(options(&["doctor"]).unwrap().preview.is_none());
        assert!(options(&["--doctor", "host"]).is_err());
        assert!(options(&["--stats", "host"]).is_err());
        assert!(options(&["--stats", "--no-predict", "host"]).is_err());
        let direct = options(&["--local", "--", "codex", "--stats", "--doctor"]).unwrap();
        assert!(!direct.stats);
        assert_eq!(direct.command.get_args().count(), 2);
        let opts = options(&["--predict", "--stats", "host", "--", "codex"]).unwrap();
        assert!(opts.stats);
    }

    #[test]
    fn completions_are_standalone() {
        assert!(run(vec!["--completions".into()]).is_err());
        assert!(run(vec!["--completions".into(), "bash".into(), "extra".into()]).is_err());
        let opts = options(&["devbox", "--", "codex", "--completions", "bash"]).unwrap();
        assert!(opts.preview.is_none());
        assert_eq!(
            opts.command.get_args().last().unwrap(),
            "codex --completions bash"
        );
    }

    #[test]
    fn passthrough() {
        let o = options(&[
            "--no-predict",
            "--cwd",
            "a b",
            "--local",
            "--",
            "claude",
            "--continue",
            "--lang",
            "other",
        ])
        .unwrap();
        assert!(o.preview.is_none());
        assert_eq!(
            o.command.get_current_dir().unwrap(),
            std::path::Path::new("a b")
        );
        assert_eq!(
            o.command.get_args().collect::<Vec<_>>(),
            ["--continue", "--lang", "other"]
        );
    }

    #[test]
    fn remote() {
        let o = options(&["server", "--cwd", "a'b", "--", "codex", "resume", "a b", ""]).unwrap();
        let args: Vec<_> = o.command.get_args().map(|a| a.to_str().unwrap()).collect();
        assert!(args.windows(2).any(|w| w == ["-e", "~"]));
        assert!(args.contains(&"-oServerAliveInterval=15"));
        assert_eq!(
            shell_words::split(args.last().unwrap()).unwrap(),
            ["cd", "./a'b", "&&", "exec", "codex", "resume", "a b", ""]
        );
    }

    #[test]
    fn direct_by_default() {
        for name in ["codex", "claude", "agy"] {
            assert!(options(&["host", "--", name]).unwrap().preview.is_none());
            assert!(options(&["--local", "--", name]).unwrap().preview.is_none());
            assert!(options(&["--predict", "host", "--", name])
                .unwrap()
                .preview
                .is_some());
        }
        assert!(options(&["--predict", "--no-predict", "host", "--", "codex"]).is_err());
        assert!(options(&["--predict", "host", "--", "vim"]).is_err());
    }

    #[test]
    fn direct_shell_and_editor() {
        let shell = options(&["home"]).unwrap();
        assert!(shell.preview.is_none());
        assert_eq!(shell.command.get_args().last().unwrap(), "home");
        let editor = options(&["home", "--", "vim", "a b"]).unwrap();
        assert!(editor.preview.is_none());
        assert_eq!(editor.command.get_args().last().unwrap(), "vim 'a b'");
        assert!(options(&["--local", "--", "sh"]).unwrap().preview.is_none());
    }

    #[test]
    fn reject_invalid_commands() {
        for args in [
            &["--local", "--", ""][..],
            &["--local", "host", "agy"],
            &["--local", "--show-pid", "--no-predict", "codex"],
            &["-oProxyCommand=bad", "--", "agy"],
        ] {
            assert!(options(args).is_err());
        }
    }
}
