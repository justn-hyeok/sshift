use crate::{agents::Agent, prediction::Preview};
use std::collections::HashSet;
use std::env;
use std::ffi::OsStr;
use std::fs::{self, OpenOptions};
use std::io::{self, IsTerminal, Read};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

// Count distinct executable files. Repeated directories, symlinks and hard
// links to the same CLI should not trigger a duplicate-install warning.
fn installations(path: &OsStr) -> usize {
    env::split_paths(path)
        .filter_map(|dir| fs::metadata(dir.join("sshift")).ok())
        .filter(|m| m.is_file() && m.mode() & 0o111 != 0)
        .map(|m| (m.dev(), m.ino()))
        .collect::<HashSet<_>>()
        .len()
}

fn herdr_home() -> Option<PathBuf> {
    env::var_os("HERDR_APP_HOME")
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            env::var_os("HOME")
                .filter(|p| !p.is_empty())
                .map(|p| PathBuf::from(p).join(".config/herdr-app"))
        })
        .filter(|p| p.is_absolute())
}

fn plugin_status(root: &Path) -> &'static str {
    let dir = root.join("mods/sshift");
    // Homebrew links the mod directory. The VERSION file must be regular.
    match fs::metadata(&dir) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return "not installed (optional)",
        Ok(m) if m.is_dir() => {}
        _ => return "unknown",
    }
    match plugin_version(&dir.join("VERSION")) {
        Ok(version) if version == env!("CARGO_PKG_VERSION") => "matches CLI",
        Ok(_) => "version mismatch (update CLI and plugin together)",
        Err(_) => "unknown (missing or invalid VERSION)",
    }
}

// Never launch a discovered executable or print untrusted files or paths.
fn plugin_version(path: &Path) -> io::Result<String> {
    let invalid = || io::Error::from(io::ErrorKind::InvalidData);
    if !fs::symlink_metadata(path)?.is_file() {
        return Err(invalid());
    }
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(invalid());
    }
    let mut raw = String::new();
    file.take(65).read_to_string(&mut raw)?;
    let version = raw.trim();
    let version = version.strip_prefix('v').unwrap_or(version);
    if raw.len() > 64
        || version.split('.').count() != 3
        || version
            .split('.')
            .any(|part| part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()))
    {
        return Err(invalid());
    }
    Ok(version.to_owned())
}

fn probe(agent: Agent) -> bool {
    let prompt = match agent {
        Agent::Codex => "› Ask Codex to do anything",
        Agent::Claude => "❯\u{a0}Try \"run tests\"",
        Agent::Agy => "\x1b[94m>\x1b[m \x1b[90mAuto mode: test\x1b[m",
    };
    let frame = format!("\x1b[?2026h\x1b[2J\x1b[3;1H────────\x1b[5;1H────────\x1b[6;1H? for shortcuts\x1b[4;1H{prompt}\x1b[4;3H\x1b[?2026l");
    let mut view = Preview::new(agent, "auto", 10, 80);
    view.screen(frame.as_bytes());
    if !view.recognized()
        || !view
            .key("한".as_bytes())
            .windows(3)
            .any(|w| w == "한".as_bytes())
    {
        return false;
    }
    view.screen(b"\x1b[2;1HPassword:\x1b[4;3H");
    view.key(b"x").is_empty()
}

pub(crate) fn run() -> i32 {
    println!("sshift {} · offline diagnostics", env!("CARGO_PKG_VERSION"));
    let count = env::var_os("PATH").map_or(0, |path| installations(&path));
    let label = match count {
        0 => "no executable found",
        1 => "one executable",
        _ => "multiple executables (check shell search order)",
    };
    println!("PATH: {label} [{count}]");
    let plugin = herdr_home().as_deref().map_or("unknown", plugin_status);
    println!("Herdr plugin: {plugin}");
    let tty = io::stdin().is_terminal() && io::stdout().is_terminal();
    println!("Interactive terminal: {tty} (required for --predict)");
    println!("Synthetic checks: committed Korean preview and password suppression");
    let mut ok = true;
    for agent in [Agent::Codex, Agent::Claude, Agent::Agy] {
        let passed = probe(agent);
        ok &= passed;
        println!("{agent:?}: {}", if passed { "ok" } else { "failed" });
    }
    println!("No connection opened. Live prompts and network latency were not tested.");
    i32::from(!ok)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{symlink, PermissionsExt};

    #[test]
    fn offline_installation_checks_never_run_discovered_files() {
        let root = env::temp_dir().join(format!("sshift-doctor-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let a = root.join("a");
        let b = root.join("b");
        fs::create_dir(&a).unwrap();
        fs::create_dir(&b).unwrap();
        let path = env::join_paths([&a, &a, &b]).unwrap();
        fs::write(a.join("sshift"), "fixture").unwrap();
        fs::set_permissions(a.join("sshift"), fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(installations(&path), 0);
        fs::set_permissions(a.join("sshift"), fs::Permissions::from_mode(0o700)).unwrap();
        symlink(a.join("sshift"), b.join("sshift")).unwrap();
        assert_eq!(installations(&path), 1);
        fs::remove_file(b.join("sshift")).unwrap();
        fs::copy(a.join("sshift"), b.join("sshift")).unwrap();
        assert_eq!(installations(&path), 2);

        assert!(plugin_status(&root).starts_with("not installed"));
        let dir = root.join("mods/sshift");
        fs::create_dir(root.join("mods")).unwrap();
        symlink(&b, &dir).unwrap();
        assert!(plugin_status(&root).starts_with("unknown"));
        let file = dir.join("VERSION");
        fs::write(&file, env!("CARGO_PKG_VERSION")).unwrap();
        assert_eq!(plugin_status(&root), "matches CLI");
        fs::write(&file, "0.0.0\n").unwrap();
        assert!(plugin_status(&root).starts_with("version mismatch"));
        fs::write(&file, "invalid").unwrap();
        assert!(plugin_status(&root).starts_with("unknown"));
        fs::remove_file(&file).unwrap();
        fs::write(a.join("VERSION"), env!("CARGO_PKG_VERSION")).unwrap();
        symlink(a.join("VERSION"), &file).unwrap();
        assert!(plugin_status(&root).starts_with("unknown"));
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn synthetic_prompts() {
        assert_eq!(super::run(), 0);
    }
}
