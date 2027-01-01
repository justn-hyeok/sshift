use super::*;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::sync::atomic::{AtomicU64, Ordering};

static ATTACH_SEQ: AtomicU64 = AtomicU64::new(0);

struct TestGrant(PathBuf);
impl Drop for TestGrant {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

// A group-writable grant is deliberately rejected, even when the host uses umask 002.
fn write_grant(path: impl AsRef<std::path::Path>) {
    std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
        .unwrap();
}

fn attach(link: &mut Link) -> TestGrant {
    let dir = std::env::temp_dir().join(format!(
        "sshift-test-{}-{}-{}",
        std::process::id(),
        ATTACH_SEQ.fetch_add(1, Ordering::Relaxed),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir(&dir).unwrap();
    write_grant(dir.join("t2-123.preview"));
    link.base = Some(dir.clone());
    link.frame(
        false,
        0,
        DATA,
        br#"{"method":"terminal.attach","id":1,"params":{"rows":10,"cols":80}}"#,
    );
    link.frame(
        true,
        0,
        DATA,
        br#"{"id":1,"result":{"channel":2,"terminal":{"address":"t2","created_ms":123,"status":{"app":"claude-code"}}}}"#,
    );
    link.local.clear();
    link.remote.clear();
    TestGrant(dir)
}

fn open_tab(dir: &std::path::Path, stem: &str) -> (String, PathBuf) {
    let _ = std::fs::remove_file(dir.join(stem));
    let id = std::fs::read_to_string(dir.join(format!("{stem}.open")))
        .unwrap()
        .trim()
        .to_string();
    assert_eq!(id.len(), 32);
    assert!(id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));
    let tab = dir.join(format!("{stem}.{id}.tab"));
    (id, tab)
}

#[test]
fn indistinguishable_hidden_input_is_private_without_a_current_grant() {
    let mut link = Link::default();
    let _grant = attach(&mut link);
    let path = link.views[&2].permit.clone().unwrap();
    let base = link.base.as_deref();
    for bad in [
        serde_json::json!({"address":"t2","created_ms":124}),
        serde_json::json!({"address":"t3","created_ms":123}),
        serde_json::json!({"address":"t2"}),
    ] {
        assert!(!permitted(permit_path(base, &bad).as_deref()));
    }
    let frame = "\x1b[3;1H────────\x1b[5;1H────────\x1b[6;1H? for shortcuts\x1b[4;1H❯ ";
    for state in ["expired", "missing", "symlink", "malformed"] {
        match state {
            "expired" => std::fs::File::open(&path)
                .unwrap()
                .set_modified(std::time::UNIX_EPOCH)
                .unwrap(),
            "missing" => std::fs::remove_file(&path).unwrap(),
            "symlink" => std::os::unix::fs::symlink("/dev/null", &path).unwrap(),
            _ => {
                std::fs::remove_file(&path).unwrap();
                std::fs::write(&path, b"unexpected").unwrap();
            }
        }
        link.frame(true, 2, DATA, frame.as_bytes());
        link.local.clear();
        let mut expected = Queue::new();
        for part in [
            b"Q".as_slice(),
            "한".as_bytes(),
            b"\x1b[200~hidden\x1b[201~",
        ] {
            link.frame(false, 2, DATA, part);
            send(&mut expected, 2, DATA, part);
        }
        assert_eq!(link.remote, expected);
        assert!(link.local.is_empty(), "{state}");
        link.remote.clear();
    }
}

#[test]
fn revoke_before_the_next_key_even_without_a_timer_tick() {
    let mut link = Link::default();
    let _grant = attach(&mut link);
    let frame = "\x1b[3;1H────────\x1b[5;1H────────\x1b[6;1H? for shortcuts\x1b[4;1H❯ ";
    link.frame(true, 2, DATA, frame.as_bytes());
    link.frame(false, 2, DATA, b"a");
    assert!(link.local.back() == Some(&b'a'));
    link.local.clear();
    std::fs::remove_file(link.views[&2].permit.as_ref().unwrap()).unwrap();
    link.frame(false, 2, DATA, b"Q");
    assert!(!link.local.contains(&b'Q'));
    assert!(!link.views[&2].enabled);
    assert!(link.views[&2]
        .preview
        .as_ref()
        .unwrap()
        .deadline()
        .is_none());
}

#[test]
fn immediate_attach_before_status() {
    for (exe, active) in [("/opt/homebrew/bin/codex", true), ("/bin/zsh", false)] {
        let mut l = Link::default();
        l.frame(
            false,
            0,
            DATA,
            br#"{"method":"terminal.attach","id":1,"params":{"rows":30,"cols":120}}"#,
        );
        let reply = serde_json::json!({"id":1,"result":{"channel":2,"terminal":{"argv":[exe],"status":null}}});
        l.frame(true, 0, DATA, reply.to_string().as_bytes());
        assert_eq!(l.views.contains_key(&2), active);
    }
}

#[test]
fn first_codex_paint_waits_for_the_complete_prompt() {
    let mut link = Link::default();
    let _grant = attach(&mut link);
    let view = link.views.get_mut(&2).unwrap();
    view.agent = Agent::Codex;
    view.preview = None;
    view.resize();
    let prompt = "\x1b[6;1H? for shortcuts\x1b[4;1H› Ask Codex to do anything\x1b[4;3H\x1b[?2026l";
    let snapshot = format!("{prompt}\x1b[=5;1u\x1b[?9001l\x1b[?2026h\x1b[1;1H\x1b[J");
    link.frame(true, 2, DATA, snapshot.as_bytes());
    assert!(link.local.is_empty());
    link.frame(false, 2, DATA, b"unconfirmed");
    assert!(link.local.is_empty());
    let mut expected = Queue::new();
    send(&mut expected, 2, DATA, b"unconfirmed");
    assert_eq!(link.remote, expected);
    link.frame(true, 2, DATA, prompt.as_bytes());
    expected.clear();
    send(
        &mut expected,
        2,
        DATA,
        format!("{snapshot}{prompt}").as_bytes(),
    );
    assert_eq!(link.local, expected);
    assert_eq!(link.views[&2].extra, 0);
    link.local.clear();
    link.frame(false, 2, DATA, "한abc".as_bytes());
    assert!(link.local.make_contiguous()[9..].starts_with("\x1b[3G한abc".as_bytes()));
}

#[test]
fn interrupted_snapshot_is_forwarded_once() {
    for event in [Some(CLOSE), Some(RESIZE), None] {
        let mut link = Link::default();
        let _grant = attach(&mut link);
        let view = link.views.get_mut(&2).unwrap();
        view.agent = Agent::Codex;
        view.preview = None;
        view.resize();
        let prefix = b"\x1b[?2026h\x1b[1;1H\x1b[J";
        link.frame(true, 2, DATA, prefix);
        let mut expected = Queue::new();
        send(&mut expected, 2, DATA, prefix);
        if let Some(kind) = event {
            let payload = if kind == RESIZE {
                &[80, 0, 10, 0][..]
            } else {
                &[]
            };
            link.frame(true, 2, kind, payload);
            send(&mut expected, 2, kind, payload);
        }
        let later = Instant::now() + Duration::from_secs(1);
        link.tick(later, later);
        assert_eq!(link.local, expected);
    }
}

#[test]
fn credit_and_resize() {
    let mut l = Link::default();
    let _grant = attach(&mut l);
    let view = l.views.get_mut(&2).unwrap();
    assert_eq!(view.agent, Agent::Claude);
    assert!(view.preview.is_some());
    view.display(&mut l.local, 2, b"preview", 0);
    l.frame(false, 2, CREDIT, &4u32.to_le_bytes());
    assert!(l.remote.is_empty());
    l.frame(false, 2, CREDIT, &9u32.to_le_bytes());
    l.frame(false, 2, DATA, b"\xff\x00");
    let mut expected = Queue::new();
    send(&mut expected, 2, CREDIT, &6u32.to_le_bytes());
    send(&mut expected, 2, DATA, b"\xff\x00");
    assert_eq!(l.remote, expected);
    l.frame(false, 2, RESIZE, &[255; 4]);
    assert!(l.views[&2].preview.is_none());
    l.frame(true, 2, CLOSE, b"");
    assert!(l.views.is_empty());
}

#[test]
fn timeout_and_live_disable_preserve_credit() {
    let mut l = Link::default();
    let _grant = attach(&mut l);
    let frame = "\x1b[3;1H────────\x1b[5;1H────────\x1b[6;1H? for shortcuts\x1b[4;1H❯ ";
    l.frame(true, 2, DATA, frame.as_bytes());
    l.frame(false, 2, DATA, b"x");
    let deadline = l.views[&2].preview.as_ref().unwrap().deadline().unwrap();
    let painted = l.local.len();
    let delayed = Instant::now() + Duration::from_millis(1200);
    l.tick(delayed, delayed);
    assert_eq!(l.local.len(), painted, "preview erased before echo");
    l.frame(false, 2, RESIZE, &[80, 0, 10, 0]);
    assert_eq!(
        l.views[&2].preview.as_ref().unwrap().deadline(),
        Some(deadline)
    );
    l.tick(deadline, deadline + Duration::from_secs(1));
    assert!(l.local.len() > painted);
    std::fs::remove_file(l.views[&2].permit.as_ref().unwrap()).unwrap();
    l.tick(
        deadline + Duration::from_secs(1),
        deadline + Duration::from_secs(2),
    );
    let before = l.local.len();
    l.frame(false, 2, DATA, b"y");
    assert_eq!(l.local.len(), before);
    assert_eq!(l.views[&2].extra as usize, before - frame.len() - 3 * 9);
    assert!(!l.views[&2].enabled);
}

#[test]
fn malformed_and_observer_requests_are_transparent() {
    let mut l = Link::default();
    for params in [
        r#"{"rows":10,"cols":80,"observe":true}"#,
        r#"{"rows":10,"cols":80,"observe":0}"#,
        r#"{"rows":-1,"cols":80}"#,
        "null",
    ] {
        let msg = format!(r#"{{"method":"terminal.attach","id":1,"params":{params}}}"#);
        l.frame(false, 0, DATA, msg.as_bytes());
        assert!(l.requests.is_empty());
        assert_eq!(l.remote.len(), msg.len() + 9);
        l.remote.clear();
    }
}

#[test]
#[ignore = "extended relay stress test"]
fn repeated_echo_and_reattach() {
    let mut link = Link::default();
    let frame = "\x1b[3;1H────────\x1b[5;1H────────\x1b[6;1H? for shortcuts\x1b[4;1H❯ \x1b[K";
    for _ in 0..1000 {
        let _grant = attach(&mut link);
        for _ in 0..100 {
            link.frame(true, 2, DATA, frame.as_bytes());
            link.frame(false, 2, DATA, b"x");
            assert!(link.views[&2].extra > 0);
            link.frame(true, 2, DATA, b"x");
            let extra = link.views[&2].extra as u32;
            link.frame(false, 2, CREDIT, &extra.to_le_bytes());
            assert_eq!(link.views[&2].extra, 0);
            assert_eq!(link.remote.len(), 10);
            link.local.clear();
            link.remote.clear();
        }
        link.frame(true, 2, CLOSE, b"");
        assert!(link.views.is_empty() && link.requests.is_empty());
    }
}

#[test]
fn unframed_machine_probe() {
    let mut link = Link::default();
    for incoming in [false, true] {
        let mut packet = b"{\"id\":1,\"result\":{}}\n".to_vec();
        let original = packet.clone();
        link.parse(incoming, &mut packet).unwrap();
        assert!(!link.framed[usize::from(incoming)]);
        assert_eq!(if incoming { &link.local } else { &link.remote }, &original);
    }
}

#[test]
fn fragmented_hello_and_frame() {
    let mut link = Link::default();
    let mut raw = Queue::from(b"{\"id\":1,\"result\":{\"framed\":true}}\n".to_vec());
    send(&mut raw, 7, DATA, b"\xff\x00\n");
    let mut buf = Vec::new();
    for &byte in &raw {
        buf.push(byte);
        link.parse(true, &mut buf).unwrap();
    }
    assert_eq!(link.local, raw);
    assert!(buf.is_empty());
    assert!(link.parse(true, &mut vec![255; 9]).is_err());
}

#[test]
fn same_agent_on_two_channels_requires_separate_grants() {
    let mut link = Link::default();
    let _grant = attach(&mut link);
    link.frame(
        false,
        0,
        DATA,
        br#"{"method":"terminal.attach","id":2,"params":{"rows":10,"cols":80}}"#,
    );
    link.frame(true, 0, DATA, br#"{"id":2,"result":{"channel":3,"terminal":{"address":"t3","created_ms":123,"status":{"app":"claude-code"}}}}"#);
    let frame = "\x1b[3;1H────────\x1b[5;1H────────\x1b[6;1H? for shortcuts\x1b[4;1H❯ ";
    for ch in [2, 3] {
        link.frame(true, ch, DATA, frame.as_bytes());
    }
    link.remote.clear();
    link.local.clear();
    link.frame(false, 3, DATA, b"private");
    assert!(link.local.is_empty());
    link.frame(false, 2, DATA, b"ok");
    assert!(link.local.make_contiguous().ends_with(b"ok"));
    let mut expected = Queue::new();
    send(&mut expected, 3, DATA, b"private");
    send(&mut expected, 2, DATA, b"ok");
    assert_eq!(link.remote, expected);
}

#[test]
fn idle_grant_revocation_restores_draft_by_the_next_scan() {
    let mut link = Link::default();
    let _grant = attach(&mut link);
    let now = Instant::now();
    let next = now + Duration::from_secs(1);
    let later = next + Duration::from_secs(20);
    assert_eq!(link.tick(now, later), next);
    link.frame(
        true,
        2,
        DATA,
        "\x1b[3;1H────────\x1b[5;1H────────\x1b[6;1H? for shortcuts\x1b[4;1H❯ ".as_bytes(),
    );
    link.frame(false, 2, DATA, b"x");
    link.local.clear();
    std::fs::remove_file(link.views[&2].permit.as_ref().unwrap()).unwrap();
    link.tick(next, later);
    assert!(!link.local.is_empty());
    assert!(!link.views[&2].enabled);
    assert!(link.views[&2]
        .preview
        .as_ref()
        .unwrap()
        .deadline()
        .is_none());
}

#[test]
fn label_before_grant() {
    partial_repaint(false);
}
#[test]
fn label_before_resize() {
    partial_repaint(true);
}

fn partial_repaint(resize: bool) {
    let mut link = Link::default();
    let grant = attach(&mut link);
    let path = grant.0.join("t2-123.preview");
    if !resize {
        std::fs::remove_file(&path).unwrap();
    }
    link.frame(true, 2, DATA, b"\x1b[2;1HPassword:");
    if resize {
        link.frame(false, 2, RESIZE, &[81, 0, 10, 0]);
    } else {
        write_grant(&path);
    }
    let frame = "\x1b[3;1H────────\x1b[5;1H────────\x1b[6;1H? for shortcuts\x1b[4;1H❯ ";
    link.frame(true, 2, DATA, frame.as_bytes());
    link.local.clear();
    link.frame(false, 2, DATA, b"q");
    assert!(
        link.local.is_empty(),
        "preview exposed after resize={resize}"
    );
    link.frame(true, 2, DATA, b"\x1b[2J");
    link.frame(true, 2, DATA, frame.as_bytes());
    link.local.clear();
    link.frame(false, 2, DATA, b"x");
    assert_eq!(link.local.back(), Some(&b'x'));
}

#[test]
fn rejected_hello_allows_unframed_retry() {
    let mut link = Link::default();
    let hello = b"{\"method\":\"hello\",\"id\":1,\"params\":{\"framed\":true}}\n";
    let rejected = b"{\"id\":1,\"error\":{\"message\":\"unsupported\"}}\n";
    let retry = b"{\"method\":\"hello\",\"id\":2,\"params\":{}}\n";
    link.parse(false, &mut hello.to_vec()).unwrap();
    link.parse(true, &mut rejected.to_vec()).unwrap();
    link.parse(false, &mut retry.to_vec()).unwrap();
    assert_eq!(link.remote, [hello.as_slice(), retry].concat());
    assert_eq!(link.local, rejected.as_slice());
}

#[test]
fn backed_up_viewer_forwards_each_key_once() {
    let mut link = Link::default();
    let _grant = attach(&mut link);
    let frame = "\x1b[3;1H────────\x1b[5;1H────────\x1b[6;1H? for shortcuts\x1b[4;1H❯ ";
    link.frame(true, 2, DATA, frame.as_bytes());
    link.local.clear();
    link.remote.clear();
    link.local.extend(vec![0; LOCAL_LIMIT]);
    link.frame(false, 2, DATA, b"ab");
    link.frame(false, 2, DATA, b"c");
    let mut expected = Queue::new();
    send(&mut expected, 2, DATA, b"ab");
    send(&mut expected, 2, DATA, b"c");
    assert_eq!(link.remote, expected);
    assert_eq!(link.local.len(), LOCAL_LIMIT);
    link.local.clear();
    link.frame(false, 2, DATA, b"q");
    send(&mut expected, 2, DATA, b"q");
    assert_eq!(link.remote, expected);
    assert!(
        !link.local.make_contiguous().windows(1).any(|w| w == b"q"),
        "preview after skipped input"
    );
    link.frame(true, 2, DATA, frame.as_bytes());
    link.local.clear();
    link.frame(false, 2, DATA, b"z");
    assert_eq!(link.local.back(), Some(&b'z'));
}

#[test]
fn fresh_grant_cannot_reuse_old_composer() {
    let mut link = Link::default();
    let grant = attach(&mut link);
    let path = grant.0.join("t2-123.preview");
    std::fs::remove_file(&path).unwrap();
    let frame = "\x1b[3;1H────────\x1b[5;1H────────\x1b[6;1H? for shortcuts\x1b[4;1H❯ ";
    link.frame(true, 2, DATA, frame.as_bytes());
    write_grant(path);
    link.frame(true, 2, DATA, b"\x1b[4;3H");
    link.local.clear();
    link.frame(false, 2, DATA, b"q");
    assert!(link.local.is_empty(), "stale prompt reused across grant");
    link.frame(true, 2, DATA, frame.as_bytes());
    link.local.clear();
    link.frame(false, 2, DATA, b"z");
    assert_eq!(link.local.back(), Some(&b'z'));
}

#[test]
fn active_wheel_split_synchronized_repaint_does_not_flash() {
    let transcript = |a: &str, b: &str| {
        format!(
            "\x1b[?2026h\x1b[2J\x1b[1;1H{a}\x1b[2;1H{b}\x1b[3;1H────────\x1b[5;1H────────\x1b[6;1H? for shortcuts\x1b[4;1H› \x1b[4;3H\x1b[?2026l"
        )
    };
    let mut link = Link::default();
    let _grant = attach(&mut link);
    let view = link.views.get_mut(&2).unwrap();
    view.agent = Agent::Codex;
    view.preview = None;
    view.resize();
    for (a, b) in [("A", "B"), ("B", "C"), ("C", "D"), ("D", "E")] {
        link.frame(true, 2, DATA, transcript(a, b).as_bytes());
    }
    let history = test_terminal_data(&link.local);
    let history_len = history.len();
    let mut displayed = history_len;
    let mut parser = vt100::Parser::new(10, 80, 0);
    parser.process(&history);
    link.local.clear();
    link.remote.clear();
    for _ in 0..3 {
        link.frame(false, 2, DATA, b"\x1b[<64;1;1M");
    }
    let predicted = test_terminal_data(&link.local);
    displayed += predicted.len();
    parser.process(&predicted);
    let predicted_screen = parser.screen().contents();
    assert_eq!(predicted_screen.lines().next().unwrap().trim(), "A");
    assert_eq!(predicted_screen.lines().nth(1).unwrap().trim(), "B");
    link.local.clear();
    let ack = transcript("C", "D");
    let ack_bytes = ack.as_bytes();
    for (i, byte) in ack_bytes.iter().enumerate() {
        link.frame(true, 2, DATA, &[*byte]);
        if i + 1 < ack_bytes.len() {
            assert!(link.local.is_empty(), "partial synchronized ack flashed");
        }
    }
    let acked = test_terminal_data(&link.local);
    parser.process(&acked);
    assert_eq!(parser.screen().contents(), predicted_screen);
    displayed += acked.len();
    assert_eq!(
        acked
            .windows(ack.len())
            .filter(|w| *w == ack.as_bytes())
            .count(),
        1
    );
    link.remote.clear();
    link.frame(
        false,
        2,
        CREDIT,
        &u32::try_from(displayed).unwrap().to_le_bytes(),
    );
    let mut expected = Queue::new();
    send(
        &mut expected,
        2,
        CREDIT,
        &((history_len + ack.len()) as u32).to_le_bytes(),
    );
    assert_eq!(link.remote, expected);
}

fn ready_preview(link: &mut Link) {
    let prompt = "\x1b[3;1H────────\x1b[5;1H────────\x1b[6;1H? for shortcuts\x1b[4;1H❯ ";
    link.frame(true, 2, DATA, prompt.as_bytes());
    link.local.clear();
    link.remote.clear();
}

fn assert_held_sync_ack(link: &mut Link, parts: &[&str]) {
    let ack = parts.concat();
    for part in &parts[..parts.len() - 1] {
        link.frame(true, 2, DATA, part.as_bytes());
        assert!(link.local.is_empty(), "partial synchronized ack flashed");
    }
    link.frame(true, 2, DATA, parts[parts.len() - 1].as_bytes());
    let out = test_terminal_data(&link.local);
    assert_eq!(
        out.windows(ack.len())
            .filter(|w| *w == ack.as_bytes())
            .count(),
        1
    );
}

#[test]
fn typing_then_split_synchronized_ack_does_not_flash_undo() {
    let open = "\x1b[?2026h";
    let close = "\x1b[?2026l";
    let body = "\x1b[2J\x1b[3;1H────────\x1b[5;1H────────\x1b[6;1H? for shortcuts\x1b[4;1H❯ a";
    let whole = format!("{open}{body}{close}");
    for split in [2, 3] {
        let mut link = Link::default();
        let _grant = attach(&mut link);
        ready_preview(&mut link);
        link.frame(false, 2, DATA, b"a");
        assert!(!link.local.is_empty());
        link.local.clear();
        link.remote.clear();
        if split == 2 {
            assert_held_sync_ack(&mut link, &[&whole[..whole.len() - close.len()], close]);
        } else {
            let rest = &whole[open.len()..whole.len() - close.len()];
            assert_held_sync_ack(&mut link, &[open, rest, close]);
        }
    }
}

#[test]
fn click_then_split_synchronized_ack_does_not_flash_undo() {
    let mut link = Link::default();
    let _grant = attach(&mut link);
    ready_preview(&mut link);
    link.frame(false, 2, DATA, b"\x1b[<0;3;3M");
    assert!(!link.local.is_empty());
    assert!(link.views[&2].preview.as_ref().unwrap().restoring());
    link.local.clear();
    link.remote.clear();
    let close = "\x1b[?2026l";
    let ack = format!(
        "\x1b[?2026h\x1b[2J\x1b[3;1H────────\x1b[5;1H────────\x1b[6;1H? for shortcuts\x1b[4;1H❯ {close}"
    );
    assert_held_sync_ack(&mut link, &[&ack[..ack.len() - close.len()], close]);
}

#[test]
fn ack_without_restore_and_partial_utf8_are_not_held() {
    let mut link = Link::default();
    let _grant = attach(&mut link);
    ready_preview(&mut link);
    link.frame(true, 2, DATA, b"\x1b[?2026h\x1b[2J");
    assert!(
        !link.local.is_empty(),
        "synchronized data held without a restore"
    );
    link.frame(true, 2, DATA, "\x1b[4;1H❯ \x1b[?2026l".as_bytes());
    ready_preview(&mut link);
    link.frame(false, 2, DATA, b"a");
    link.local.clear();
    link.remote.clear();
    link.frame(true, 2, DATA, b"\xe2");
    assert!(
        !link.local.is_empty(),
        "partial UTF-8 held without synchronization"
    );
}

#[test]
fn stalled_partial_ack_flushes_once_and_forwards_key() {
    let mut link = Link::default();
    let _grant = attach(&mut link);
    let view = link.views.get_mut(&2).unwrap();
    view.agent = Agent::Codex;
    view.preview = None;
    view.resize();
    let prompt = "\x1b[6;1H? for shortcuts\x1b[4;1H› Ask Codex to do anything\x1b[4;3H\x1b[?2026l";
    let stalled = format!("{prompt}\x1b[?2026h\x1b[1;1H\x1b[?25");
    link.frame(true, 2, DATA, stalled.as_bytes());
    assert!(link.local.is_empty());
    let later = Instant::now() + Duration::from_millis(150);
    link.tick(later, later);
    let mut expected = Queue::new();
    send(&mut expected, 2, DATA, stalled.as_bytes());
    assert_eq!(link.local, expected);
    let even_later = later + Duration::from_secs(1);
    link.tick(even_later, even_later);
    assert_eq!(link.local, expected);
    link.local.clear();
    link.remote.clear();
    link.frame(false, 2, DATA, b"x");
    assert!(link.local.is_empty());
    let mut expected = Queue::new();
    send(&mut expected, 2, DATA, b"x");
    assert_eq!(link.remote, expected);
}

fn test_terminal_data(q: &Queue) -> Vec<u8> {
    let raw: Vec<u8> = q.iter().copied().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i + 9 <= raw.len() {
        let ch = u32::from_le_bytes(raw[i..i + 4].try_into().unwrap());
        let kind = raw[i + 4];
        let len = u32::from_le_bytes(raw[i + 5..i + 9].try_into().unwrap()) as usize;
        if i + 9 + len > raw.len() {
            break;
        }
        if ch == 2 && kind == DATA {
            out.extend_from_slice(&raw[i + 9..i + 9 + len]);
        }
        i += 9 + len;
    }
    out
}

#[test]
fn tab_grant_is_live_at_epoch_and_revokes_before_the_next_key() {
    let mut link = Link::default();
    let grant = attach(&mut link);
    let (_, tab) = open_tab(&grant.0, "t2-123.preview");
    write_grant(&tab);
    std::fs::File::open(&tab)
        .unwrap()
        .set_modified(std::time::UNIX_EPOCH)
        .unwrap();
    let frame = "\x1b[3;1H────────\x1b[5;1H────────\x1b[6;1H? for shortcuts\x1b[4;1H❯ ";
    link.frame(true, 2, DATA, frame.as_bytes());
    link.frame(false, 2, DATA, b"a");
    assert_eq!(link.local.back(), Some(&b'a'));
    assert!(link.views[&2].enabled);
    link.local.clear();
    std::fs::remove_file(&tab).unwrap();
    link.frame(false, 2, DATA, b"Q");
    assert!(!link.local.contains(&b'Q'));
    assert!(!link.views[&2].enabled);
}

#[test]
fn tab_grant_rejects_nonempty_and_symlink() {
    let mut link = Link::default();
    let grant = attach(&mut link);
    let (_, tab) = open_tab(&grant.0, "t2-123.preview");
    let frame = "\x1b[3;1H────────\x1b[5;1H────────\x1b[6;1H? for shortcuts\x1b[4;1H❯ ";
    for state in ["malformed", "symlink"] {
        let _ = std::fs::remove_file(&tab);
        match state {
            "malformed" => std::fs::write(&tab, b"unexpected").unwrap(),
            _ => std::os::unix::fs::symlink("/dev/null", &tab).unwrap(),
        }
        link.frame(true, 2, DATA, frame.as_bytes());
        link.local.clear();
        link.frame(false, 2, DATA, b"Q");
        assert!(!link.views[&2].enabled, "{state}");
        assert!(link.local.is_empty(), "{state}");
        link.remote.clear();
    }
}

#[test]
fn tab_grant_close_cleans_up_and_reattach_cannot_reuse_the_id() {
    let stem = "t2-123.preview";
    let frame = "\x1b[3;1H────────\x1b[5;1H────────\x1b[6;1H? for shortcuts\x1b[4;1H❯ ";
    for incoming in [true, false] {
        let mut link = Link::default();
        let grant = attach(&mut link);
        let (id, tab) = open_tab(&grant.0, stem);
        write_grant(&tab);
        let open = grant.0.join(format!("{stem}.open"));
        link.frame(incoming, 2, CLOSE, b"");
        assert!(!open.exists(), "incoming={incoming}");
        assert!(!tab.exists(), "incoming={incoming}");
        link.frame(
            false,
            0,
            DATA,
            br#"{"method":"terminal.attach","id":1,"params":{"rows":10,"cols":80}}"#,
        );
        link.frame(
            true,
            0,
            DATA,
            br#"{"id":1,"result":{"channel":2,"terminal":{"address":"t2","created_ms":123,"status":{"app":"claude-code"}}}}"#,
        );
        let (new_id, new_tab) = open_tab(&grant.0, stem);
        assert_ne!(new_id, id);
        write_grant(&tab);
        link.frame(true, 2, DATA, frame.as_bytes());
        link.local.clear();
        link.frame(false, 2, DATA, b"Q");
        assert!(!link.views[&2].enabled);
        assert!(link.local.is_empty());
        write_grant(&new_tab);
        link.frame(true, 2, DATA, frame.as_bytes());
        link.local.clear();
        link.frame(false, 2, DATA, b"z");
        assert_eq!(link.local.back(), Some(&b'z'));
        assert!(link.views[&2].enabled);
    }
}

#[test]
fn tab_grant_does_not_cross_to_a_new_channel() {
    let mut link = Link::default();
    let grant = attach(&mut link);
    let (id, tab) = open_tab(&grant.0, "t2-123.preview");
    write_grant(&tab);
    link.frame(
        false,
        0,
        DATA,
        br#"{"method":"terminal.attach","id":2,"params":{"rows":10,"cols":80}}"#,
    );
    link.frame(true, 0, DATA, br#"{"id":2,"result":{"channel":3,"terminal":{"address":"t3","created_ms":123,"status":{"app":"claude-code"}}}}"#);
    let (t3, _) = open_tab(&grant.0, "t3-123.preview");
    assert_ne!(t3, id);
    let frame = "\x1b[3;1H────────\x1b[5;1H────────\x1b[6;1H? for shortcuts\x1b[4;1H❯ ";
    for ch in [2, 3] {
        link.frame(true, ch, DATA, frame.as_bytes());
    }
    link.local.clear();
    link.remote.clear();
    link.frame(false, 3, DATA, b"private");
    assert!(link.local.is_empty());
    assert!(!link.views[&3].enabled);
    link.frame(false, 2, DATA, b"ok");
    assert!(link.local.make_contiguous().ends_with(b"ok"));
    assert!(link.views[&2].enabled);
}

fn frame_bytes(ch: u32, kind: u8, data: &[u8]) -> Vec<u8> {
    let mut q = Queue::new();
    send(&mut q, ch, kind, data);
    q.into_iter().collect()
}

#[test]
fn large_preview_data_streams_across_reads_with_credit() {
    let mut link = Link::default();
    let _grant = attach(&mut link);
    link.framed[1] = true;
    let payload = vec![b'x'; STREAM + 8];
    let mut wire = frame_bytes(2, DATA, &payload);
    wire.extend(frame_bytes(2, DATA, b"tail"));
    let mut buf = wire[..9 + 32].to_vec();
    link.parse(true, &mut buf).unwrap();
    assert!(buf.is_empty());
    assert_eq!(link.continuation, Some((2, payload.len() - 32)));
    assert_eq!(test_terminal_data(&link.local), &payload[..32]);
    buf.extend_from_slice(&wire[9 + 32..]);
    link.parse(true, &mut buf).unwrap();
    assert!(buf.is_empty());
    assert!(link.continuation.is_none());
    assert_eq!(
        test_terminal_data(&link.local),
        [payload.as_slice(), b"tail"].concat()
    );
    assert_eq!(link.views[&2].extra, 0);
    link.remote.clear();
    let credit = (payload.len() + b"tail".len()) as u32;
    link.frame(false, 2, CREDIT, &credit.to_le_bytes());
    let mut expected = Queue::new();
    send(&mut expected, 2, CREDIT, &credit.to_le_bytes());
    assert_eq!(link.remote, expected);

    let payload = vec![b'y'; STREAM + 8];
    let wire = frame_bytes(2, DATA, &payload);
    let mut buf = wire[..9 + 4].to_vec();
    link.parse(true, &mut buf).unwrap();
    link.frame(false, 2, RESIZE, &[81, 0, 10, 0]);
    buf.extend_from_slice(&wire[9 + 4..]);
    link.parse(true, &mut buf).unwrap();
    assert!(buf.is_empty());
    assert!(link.continuation.is_none());

    let payload = vec![b'z'; STREAM + 8];
    let wire = frame_bytes(2, DATA, &payload);
    let mut buf = wire[..9 + 4].to_vec();
    link.parse(true, &mut buf).unwrap();
    link.frame(false, 2, CLOSE, b"");
    assert!(link.views.is_empty());
    buf.extend_from_slice(&wire[9 + 4..]);
    link.parse(true, &mut buf).unwrap();
    assert!(buf.is_empty());
    assert!(link.continuation.is_none());
}

#[test]
fn large_control_waits_while_unknown_data_streams() {
    let mut link = Link::default();
    link.parse(
        true,
        &mut b"{\"id\":1,\"result\":{\"framed\":true}}\n".to_vec(),
    )
    .unwrap();
    link.local.clear();
    let payload = vec![b'y'; STREAM + 4];
    let wire = frame_bytes(0, DATA, &payload);
    let mut buf = wire[..9 + 50].to_vec();
    link.parse(true, &mut buf).unwrap();
    assert_eq!(buf.len(), 9 + 50);
    assert!(link.local.is_empty());
    assert!(link.continuation.is_none());
    buf.extend_from_slice(&wire[9 + 50..]);
    link.parse(true, &mut buf).unwrap();
    assert!(buf.is_empty());
    let mut expected = Queue::new();
    send(&mut expected, 0, DATA, &payload);
    assert_eq!(link.local, expected);

    link.local.clear();
    let payload = vec![b'y'; STREAM + 4];
    let wire = frame_bytes(7, DATA, &payload);
    let mut buf = wire[..9 + 50].to_vec();
    link.parse(true, &mut buf).unwrap();
    assert!(buf.is_empty());
    assert_eq!(link.local.make_contiguous(), &wire[..9 + 50]);
    assert!(link.continuation.is_none());
    buf.extend_from_slice(&wire[9 + 50..]);
    link.parse(true, &mut buf).unwrap();
    assert!(buf.is_empty());
    assert_eq!(link.local.make_contiguous(), wire.as_slice());
}

#[test]
fn unknown_large_data_streams_header_then_body_around_view_input() {
    let mut link = Link::default();
    let _grant = attach(&mut link);
    link.framed[1] = true;
    let prompt = "\x1b[3;1H────────\x1b[5;1H────────\x1b[6;1H? for shortcuts\x1b[4;1H❯ ";
    link.frame(true, 2, DATA, prompt.as_bytes());
    link.local.clear();
    link.remote.clear();
    let payload = vec![b'y'; STREAM + 4];
    let mut wire = frame_bytes(7, DATA, &payload);
    let following = frame_bytes(7, DATA, b"next");
    wire.extend(&following);
    let mut buf = wire[..9].to_vec();
    link.parse(true, &mut buf).unwrap();
    assert!(buf.is_empty());
    assert_eq!(link.local.make_contiguous(), &wire[..9]);
    assert!(link.continuation.is_none());
    link.parse(true, &mut Vec::new()).unwrap();
    assert_eq!(link.local.make_contiguous(), &wire[..9]);
    link.frame(false, 2, DATA, b"ab");
    assert_eq!(link.local.make_contiguous(), &wire[..9]);
    let mut expected_remote = Queue::new();
    send(&mut expected_remote, 2, DATA, b"ab");
    assert_eq!(link.remote, expected_remote);
    link.frame(false, 7, CREDIT, &10u32.to_le_bytes());
    send(&mut expected_remote, 7, CREDIT, &10u32.to_le_bytes());
    assert_eq!(link.remote, expected_remote);
    assert_eq!(link.local.make_contiguous(), &wire[..9]);
    buf.extend_from_slice(&wire[9..]);
    link.parse(true, &mut buf).unwrap();
    assert!(buf.is_empty());
    assert_eq!(link.local.make_contiguous(), wire.as_slice());
}

#[test]
fn unknown_truncated_raw_frame_gets_no_extra_bytes() {
    let mut link = Link::default();
    let _grant = attach(&mut link);
    link.framed[1] = true;
    let payload = vec![b'y'; STREAM + 4];
    let wire = frame_bytes(7, DATA, &payload);
    let mut buf = wire[..9 + 20].to_vec();
    link.parse(true, &mut buf).unwrap();
    assert_eq!(link.local.make_contiguous(), &wire[..9 + 20]);
    link.views.get_mut(&2).unwrap().held = Some((Instant::now(), b"held-restore".to_vec(), 4));
    let later = Instant::now() + Duration::from_secs(2);
    link.tick(later, later);
    link.flush_snapshots();
    assert_eq!(link.local.make_contiguous(), &wire[..9 + 20]);
    buf.extend_from_slice(&wire[9 + 20..]);
    link.parse(true, &mut buf).unwrap();
    let local = link.local.make_contiguous();
    assert_eq!(&local[..wire.len()], wire.as_slice());
    assert!(local[wire.len()..]
        .windows(b"held-restore".len())
        .any(|w| w == b"held-restore"));
}

#[test]
fn unknown_large_data_still_rejects_oversize() {
    let mut link = Link::default();
    link.framed[1] = true;
    let mut buf = Vec::new();
    buf.extend(7u32.to_le_bytes());
    buf.push(DATA);
    buf.extend(((LIMIT + 1) as u32).to_le_bytes());
    buf.extend_from_slice(&[0; 32]);
    assert!(link.parse(true, &mut buf).is_err());
    assert!(link.local.is_empty());
}

#[test]
fn unknown_large_data_counts_in_incoming_batch() {
    let mut link = Link::default();
    link.parse(
        true,
        &mut b"{\"id\":1,\"result\":{\"framed\":true}}\n".to_vec(),
    )
    .unwrap();
    link.local.clear();
    let payload = vec![b'y'; STREAM + 4];
    let large = frame_bytes(7, DATA, &payload);
    let mut buf = Vec::new();
    for i in 0..INCOMING_BATCH {
        buf.extend(frame_bytes(7, DATA, &[i as u8]));
    }
    buf.extend(&large);
    let mut off = 0;
    link.parse_incoming(&buf, &mut off).unwrap();
    assert!(link.pending());
    assert_eq!(
        link.local.len(),
        INCOMING_BATCH * frame_bytes(7, DATA, &[0]).len()
    );
    while link.pending() {
        let before = off;
        link.parse_incoming(&buf, &mut off).unwrap();
        assert!(off > before);
    }
    assert_eq!(off, buf.len());
    let start = link.local.len() - large.len();
    assert_eq!(&link.local.make_contiguous()[start..], large.as_slice());
}

#[test]
fn unfinished_stream_blocks_keys_until_a_fresh_safe_prompt() {
    let mut link = Link::default();
    let _grant = attach(&mut link);
    link.framed[1] = true;
    let prompt = "\x1b[3;1H────────\x1b[5;1H────────\x1b[6;1H? for shortcuts\x1b[4;1H❯ ";
    link.frame(true, 2, DATA, prompt.as_bytes());
    link.local.clear();
    link.frame(false, 2, DATA, b"a");
    assert_eq!(link.local.back(), Some(&b'a'));
    let mut payload = prompt.as_bytes().to_vec();
    payload.resize(STREAM + 64, b'x');
    let wire = frame_bytes(2, DATA, &payload);
    let mut buf = wire[..9 + prompt.len()].to_vec();
    link.parse(true, &mut buf).unwrap();
    assert!(link.continuation.is_some());
    link.local.clear();
    link.remote.clear();
    link.frame(false, 2, DATA, b"z");
    assert!(link.local.is_empty(), "speculative key during stream");
    let mut expected = Queue::new();
    send(&mut expected, 2, DATA, b"z");
    assert_eq!(link.remote, expected);
    buf.extend_from_slice(&wire[9 + prompt.len()..]);
    link.parse(true, &mut buf).unwrap();
    assert!(link.continuation.is_none());
    link.local.clear();
    link.remote.clear();
    link.frame(false, 2, DATA, b"q");
    assert!(link.local.is_empty(), "stale prompt after stream");
    link.frame(true, 2, DATA, b"\x1b[2J");
    link.frame(true, 2, DATA, prompt.as_bytes());
    link.local.clear();
    link.frame(false, 2, DATA, b"x");
    assert_eq!(link.local.back(), Some(&b'x'));

    let mut secret = vec![b' '; STREAM];
    secret.extend_from_slice(b"\x1b[2;1HPassword:");
    link.parse(true, &mut frame_bytes(2, DATA, &secret))
        .unwrap();
    link.local.clear();
    link.frame(false, 2, DATA, b"s");
    assert!(link.local.is_empty(), "secret prompt after stream");
    link.frame(true, 2, DATA, b"\x1b[2J");
    link.frame(true, 2, DATA, prompt.as_bytes());
    link.local.clear();
    link.frame(false, 2, DATA, b"t");
    assert_eq!(link.local.back(), Some(&b't'));

    let path = link.views[&2].permit.clone().unwrap();
    let payload = vec![b'x'; STREAM + 8];
    let wire = frame_bytes(2, DATA, &payload);
    let mut buf = wire[..9 + 8].to_vec();
    link.parse(true, &mut buf).unwrap();
    std::fs::remove_file(&path).unwrap();
    buf.extend_from_slice(&wire[9 + 8..]);
    link.parse(true, &mut buf).unwrap();
    assert!(!link.views[&2].enabled);
    link.local.clear();
    link.frame(false, 2, DATA, b"Q");
    assert!(link.local.is_empty(), "revoked during stream");
}

#[test]
fn streamed_preview_still_rejects_oversize() {
    let mut link = Link::default();
    let _grant = attach(&mut link);
    link.framed[1] = true;
    let mut buf = Vec::new();
    buf.extend(2u32.to_le_bytes());
    buf.push(DATA);
    buf.extend(((LIMIT + 1) as u32).to_le_bytes());
    buf.extend_from_slice(&[0; 32]);
    assert!(link.parse(true, &mut buf).is_err());
}

#[test]
fn unbounded_parse_still_drains_all_complete_frames() {
    let mut link = Link::default();
    let mut buf = b"{\"id\":1,\"result\":{\"framed\":true}}\n".to_vec();
    for i in 0..40u8 {
        buf.extend(frame_bytes(7, DATA, &[i]));
    }
    link.parse(true, &mut buf).unwrap();
    assert!(buf.is_empty());
    assert!(!link.pending());
}

#[test]
fn bounded_parse_leaves_a_partial_frame() {
    let mut link = Link::default();
    link.parse(
        true,
        &mut b"{\"id\":1,\"result\":{\"framed\":true}}\n".to_vec(),
    )
    .unwrap();
    link.local.clear();
    let wire = frame_bytes(7, DATA, b"abc");
    let mut buf = wire[..wire.len() - 1].to_vec();
    let mut off = 0;
    link.parse_incoming(&buf, &mut off).unwrap();
    assert!(!link.pending());
    assert_eq!(off, 0);
    assert_eq!(buf.len(), wire.len() - 1);
    buf.push(*wire.last().unwrap());
    link.parse_incoming(&buf, &mut off).unwrap();
    assert!(!link.pending());
    assert_eq!(off, wire.len());
    let mut expected = Queue::new();
    send(&mut expected, 7, DATA, b"abc");
    assert_eq!(link.local, expected);
}

#[test]
fn bounded_parse_drains_complete_frames_on_eof() {
    let mut link = Link::default();
    let mut buf = b"{\"id\":1,\"result\":{\"framed\":true}}\n".to_vec();
    let hello = buf.len();
    for i in 0..80u8 {
        buf.extend(frame_bytes(7, DATA, &[i]));
    }
    let mut off = 0;
    link.parse_incoming(&buf, &mut off).unwrap();
    assert!(link.pending());
    let frame_len = frame_bytes(7, DATA, &[0]).len();
    assert_eq!(off, hello + INCOMING_BATCH * frame_len);
    while link.pending() {
        let before = off;
        link.parse_incoming(&buf, &mut off).unwrap();
        assert!(off > before, "eof drain must make progress");
    }
    assert_eq!(off, buf.len());
    let mut expected = Queue::from(buf[..hello].to_vec());
    for i in 0..80u8 {
        send(&mut expected, 7, DATA, &[i]);
    }
    assert_eq!(link.local, expected);
}

#[test]
fn pending_remote_frames_block_preview_including_sensitive() {
    let mut link = Link::default();
    let _grant = attach(&mut link);
    link.framed[1] = true;
    let prompt = "\x1b[3;1H────────\x1b[5;1H────────\x1b[6;1H? for shortcuts\x1b[4;1H❯ ";
    link.frame(true, 2, DATA, prompt.as_bytes());
    link.local.clear();
    link.frame(false, 2, DATA, b"a");
    assert_eq!(link.local.back(), Some(&b'a'));
    link.local.clear();
    link.remote.clear();
    let mut buf = Vec::new();
    for _ in 0..INCOMING_BATCH {
        buf.extend(frame_bytes(7, DATA, b"abc"));
    }
    buf.extend(frame_bytes(2, DATA, b"\x1b[2;1HPassword:"));
    let mut off = 0;
    link.parse_incoming(&buf, &mut off).unwrap();
    assert!(link.pending());
    link.local.clear();
    link.frame(false, 2, DATA, b"s");
    assert!(
        !link.local.make_contiguous().windows(1).any(|w| w == b"s"),
        "preview while remote frames pending"
    );
    let mut expected = Queue::new();
    send(&mut expected, 2, DATA, b"s");
    assert_eq!(link.remote, expected);
    while link.pending() {
        link.parse_incoming(&buf, &mut off).unwrap();
    }
    link.local.clear();
    link.remote.clear();
    link.frame(false, 2, DATA, b"t");
    assert!(link.local.is_empty(), "password still blocks preview");
}

#[test]
fn preview_resumes_after_pending_and_safe_prompt() {
    let mut link = Link::default();
    let _grant = attach(&mut link);
    link.framed[1] = true;
    let prompt = "\x1b[3;1H────────\x1b[5;1H────────\x1b[6;1H? for shortcuts\x1b[4;1H❯ ";
    link.frame(true, 2, DATA, prompt.as_bytes());
    link.local.clear();
    link.remote.clear();
    let mut buf = Vec::new();
    for _ in 0..INCOMING_BATCH + 8 {
        buf.extend(frame_bytes(7, DATA, b"abc"));
    }
    let mut off = 0;
    link.parse_incoming(&buf, &mut off).unwrap();
    assert!(link.pending());
    link.frame(false, 2, DATA, b"s");
    assert!(
        !link.local.make_contiguous().windows(1).any(|w| w == b"s"),
        "preview while remote frames pending"
    );
    let mut expected = Queue::new();
    send(&mut expected, 2, DATA, b"s");
    assert_eq!(link.remote, expected);
    while link.pending() {
        link.parse_incoming(&buf, &mut off).unwrap();
    }
    assert!(!link.pending());
    link.local.clear();
    link.remote.clear();
    link.frame(false, 2, DATA, b"q");
    assert!(
        !link.local.make_contiguous().windows(1).any(|w| w == b"q"),
        "preview after pending reset"
    );
    link.frame(true, 2, DATA, prompt.as_bytes());
    link.local.clear();
    link.frame(false, 2, DATA, b"z");
    assert_eq!(link.local.back(), Some(&b'z'));
}

fn attach_terminal(
    link: &mut Link,
    dir: Option<&std::path::Path>,
    terminal: &serde_json::Value,
    resumed: bool,
    req: u64,
    ch: u32,
) {
    if let Some(dir) = dir {
        link.base = Some(dir.to_path_buf());
    }
    let params = if resumed {
        serde_json::json!({"rows": 10, "cols": 80, "resumed": true})
    } else {
        serde_json::json!({"rows": 10, "cols": 80})
    };
    let req_msg = serde_json::json!({
        "method": "terminal.attach",
        "id": req,
        "params": params
    });
    link.frame(false, 0, DATA, req_msg.to_string().as_bytes());
    let reply = serde_json::json!({"id": req, "result": {"channel": ch, "terminal": terminal}});
    link.frame(true, 0, DATA, reply.to_string().as_bytes());
    link.local.clear();
    link.remote.clear();
}

fn identity_terminal(fg_pid: u64) -> serde_json::Value {
    serde_json::json!({
        "address": "t2",
        "created_ms": 123,
        "pid": 100,
        "status": null,
        "argv": ["/bin/zsh"],
        "foreground": {"name": "codex", "pid": fg_pid}
    })
}

fn attach_identity(link: &mut Link, fg_pid: u64) -> TestGrant {
    let dir = std::env::temp_dir().join(format!(
        "sshift-test-{}-{}-{}",
        std::process::id(),
        ATTACH_SEQ.fetch_add(1, Ordering::Relaxed),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir(&dir).unwrap();
    write_grant(dir.join("t2-123.preview"));
    attach_terminal(link, Some(&dir), &identity_terminal(fg_pid), false, 1, 2);
    TestGrant(dir)
}

#[test]
fn foreground_name_wins_over_status_and_shell_argv() {
    let mut link = Link::default();
    attach_terminal(&mut link, None, &identity_terminal(432), false, 1, 2);
    assert_eq!(link.views[&2].agent, Agent::Codex);
}

#[test]
fn unsupported_foreground_denies_even_with_status_app() {
    let mut link = Link::default();
    attach_terminal(
        &mut link,
        None,
        &serde_json::json!({
            "address": "t2",
            "created_ms": 123,
            "status": {"app": "claude-code"},
            "argv": ["claude"],
            "foreground": {"name": "zsh", "pid": 9}
        }),
        false,
        1,
        2,
    );
    assert!(!link.views.contains_key(&2));
}

#[test]
fn malformed_and_unknown_foreground_fail_closed() {
    let mut link = Link::default();
    for foreground in [
        serde_json::json!("codex"),
        serde_json::json!({"name": 1, "pid": 432}),
        serde_json::json!(["codex"]),
        serde_json::json!({"name": "unknown", "pid": 432}),
    ] {
        attach_terminal(
            &mut link,
            None,
            &serde_json::json!({
                "address": "t2",
                "created_ms": 123,
                "status": {"app": "claude-code"},
                "argv": ["/opt/homebrew/bin/codex"],
                "foreground": foreground
            }),
            false,
            1,
            2,
        );
        assert!(link.views.is_empty(), "{foreground}");
        link.requests.clear();
    }
}

#[test]
fn empty_foreground_name_fails_closed() {
    let mut link = Link::default();
    attach_terminal(
        &mut link,
        None,
        &serde_json::json!({
            "address": "t2",
            "created_ms": 123,
            "status": {"app": "claude-code"},
            "foreground": {"name": "", "pid": 432}
        }),
        false,
        1,
        2,
    );
    assert!(!link.views.contains_key(&2));
}

fn grant_until(dir: &std::path::Path) -> (String, std::path::PathBuf) {
    let (id, tab) = open_tab(dir, "t2-123.preview");
    write_grant(&tab);
    (id, tab)
}

fn reattach_identity(dir: &std::path::Path, fg_pid: u64) -> Link {
    let mut link = Link::new(Some(dir.to_path_buf()));
    attach_terminal(&mut link, Some(dir), &identity_terminal(fg_pid), true, 1, 2);
    link
}

#[test]
fn until_resume_keeps_id_after_clean_remote_eof() {
    let mut link = Link::default();
    let grant = attach_identity(&mut link, 432);
    let (id, tab) = grant_until(&grant.0);
    let resume = grant.0.join("t2-123.preview.resume");
    assert!(!resume.exists());
    link.park_grants();
    assert!(resume.exists());
    drop(link);
    assert!(tab.exists());
    let mut link = reattach_identity(&grant.0, 432);
    let (new_id, _) = open_tab(&grant.0, "t2-123.preview");
    assert_eq!(new_id, id);
    assert!(!resume.exists());
    assert!(tab.exists());
    link.frame(false, 2, DATA, b"a");
    assert!(
        link.local.is_empty(),
        "fresh preview painted before a safe screen"
    );
    assert!(link.views[&2].enabled);
}

#[test]
fn until_resume_rejects_changed_pid() {
    let mut link = Link::default();
    let grant = attach_identity(&mut link, 432);
    let (id, old_tab) = grant_until(&grant.0);
    link.park_grants();
    drop(link);
    let mut link = reattach_identity(&grant.0, 433);
    let (new_id, new_tab) = open_tab(&grant.0, "t2-123.preview");
    assert_ne!(new_id, id);
    assert!(!old_tab.exists());
    assert!(!grant.0.join("t2-123.preview.resume").exists());
    ready_preview(&mut link);
    link.frame(false, 2, DATA, b"Q");
    assert!(!link.views[&2].enabled);
    assert!(link.local.is_empty());
    write_grant(&new_tab);
    link.frame(true, 2, DATA, b"");
    assert!(link.views[&2].enabled);
}

#[test]
fn until_resume_requires_resumed_attach() {
    let mut link = Link::default();
    let grant = attach_identity(&mut link, 432);
    let (id, old_tab) = grant_until(&grant.0);
    link.park_grants();
    drop(link);
    let mut link = Link::new(Some(grant.0.to_path_buf()));
    attach_terminal(
        &mut link,
        Some(&grant.0),
        &identity_terminal(432),
        false,
        1,
        2,
    );
    let (new_id, new_tab) = open_tab(&grant.0, "t2-123.preview");
    assert_ne!(new_id, id);
    assert!(!old_tab.exists());
    ready_preview(&mut link);
    link.frame(false, 2, DATA, b"Q");
    assert!(!link.views[&2].enabled);
    assert!(link.local.is_empty());
    write_grant(&new_tab);
    link.frame(true, 2, DATA, b"");
    assert!(link.views[&2].enabled);
}

#[test]
fn until_resume_requires_terminal_pid() {
    let mut link = Link::default();
    let grant = attach_identity(&mut link, 432);
    let (id, old_tab) = grant_until(&grant.0);
    link.park_grants();
    drop(link);
    let mut terminal = identity_terminal(432);
    terminal.as_object_mut().unwrap().remove("pid");
    let mut link = Link::new(Some(grant.0.to_path_buf()));
    attach_terminal(&mut link, Some(&grant.0), &terminal, true, 1, 2);
    let (new_id, new_tab) = open_tab(&grant.0, "t2-123.preview");
    assert_ne!(new_id, id);
    assert!(!old_tab.exists());
    assert!(!grant.0.join("t2-123.preview.resume").exists());
    ready_preview(&mut link);
    link.frame(false, 2, DATA, b"Q");
    assert!(!link.views[&2].enabled);
    assert!(link.local.is_empty());
    write_grant(&new_tab);
    link.frame(true, 2, DATA, b"");
    assert!(link.views[&2].enabled);
}

#[test]
fn until_resume_rejects_revoked_tab() {
    let mut link = Link::default();
    let grant = attach_identity(&mut link, 432);
    let (id, tab) = grant_until(&grant.0);
    link.park_grants();
    std::fs::remove_file(&tab).unwrap();
    drop(link);
    let mut link = reattach_identity(&grant.0, 432);
    let (new_id, _) = open_tab(&grant.0, "t2-123.preview");
    assert_ne!(new_id, id);
    assert!(!grant.0.join("t2-123.preview.resume").exists());
    ready_preview(&mut link);
    link.frame(false, 2, DATA, b"Q");
    assert!(!link.views[&2].enabled);
    assert!(link.local.is_empty());
}

#[test]
fn until_resume_stays_off_after_close() {
    let stem = "t2-123.preview";
    for incoming in [true, false] {
        let mut link = Link::default();
        let grant = attach_identity(&mut link, 432);
        let (id, tab) = grant_until(&grant.0);
        let resume = grant.0.join(format!("{stem}.resume"));
        let open = grant.0.join(format!("{stem}.open"));
        link.frame(incoming, 2, CLOSE, b"");
        assert!(!resume.exists(), "incoming={incoming}");
        assert!(!open.exists(), "incoming={incoming}");
        assert!(!tab.exists(), "incoming={incoming}");
        attach_terminal(
            &mut link,
            Some(&grant.0),
            &identity_terminal(432),
            false,
            1,
            2,
        );
        let (new_id, new_tab) = open_tab(&grant.0, stem);
        assert_ne!(new_id, id);
        write_grant(&new_tab);
        link.frame(true, 2, DATA, b"");
        assert!(link.views[&2].enabled);
    }
}

#[test]
fn until_resume_rejects_expired_sidecar() {
    let mut link = Link::default();
    let grant = attach_identity(&mut link, 432);
    let (id, _) = grant_until(&grant.0);
    link.park_grants();
    let resume = grant.0.join("t2-123.preview.resume");
    let body = std::fs::read_to_string(&resume).unwrap();
    let mut parts: Vec<&str> = body.split_whitespace().collect();
    assert_eq!(parts.len(), 5);
    parts[4] = "1";
    std::fs::write(&resume, format!("{}\n", parts.join(" "))).unwrap();
    std::fs::set_permissions(&resume, std::fs::Permissions::from_mode(0o600)).unwrap();
    drop(link);
    let mut link = reattach_identity(&grant.0, 432);
    let (new_id, _) = open_tab(&grant.0, "t2-123.preview");
    assert_ne!(new_id, id);
    assert!(!resume.exists());
    ready_preview(&mut link);
    link.frame(false, 2, DATA, b"Q");
    assert!(!link.views[&2].enabled);
    assert!(link.local.is_empty());
}

#[test]
fn until_resume_requires_an_active_tab_grant() {
    let mut link = Link::default();
    let grant = attach_identity(&mut link, 432);
    ready_preview(&mut link);
    link.park_grants();
    assert!(!grant.0.join("t2-123.preview.resume").exists());
}

const WHEEL_UP: &[u8] = b"\x1b[<64;1;1M";
const WHEEL_DOWN: &[u8] = b"\x1b[<65;1;1M";

fn prime_codex_history(link: &mut Link) -> Vec<u8> {
    let transcript = |a: &str, b: &str| {
        format!(
            "\x1b[?2026h\x1b[2J\x1b[1;1H{a}\x1b[2;1H{b}\x1b[3;1H────────\x1b[5;1H────────\x1b[6;1H? for shortcuts\x1b[4;1H› \x1b[4;3H\x1b[?2026l"
        )
    };
    let view = link.views.get_mut(&2).unwrap();
    view.agent = Agent::Codex;
    view.preview = None;
    view.resize();
    for (a, b) in [("A", "B"), ("B", "C"), ("C", "D"), ("D", "E")] {
        link.frame(true, 2, DATA, transcript(a, b).as_bytes());
    }
    let history = test_terminal_data(&link.local);
    link.local.clear();
    link.remote.clear();
    history
}

fn wheel_vt(history: &[u8], local: &Queue) -> (String, (u16, u16)) {
    let mut parser = vt100::Parser::new(10, 80, 0);
    parser.process(history);
    parser.process(&test_terminal_data(local));
    (
        parser.screen().contents(),
        parser.screen().cursor_position(),
    )
}

fn expected_wheels(n: usize) -> Queue {
    let mut expected = Queue::new();
    for _ in 0..n {
        send(&mut expected, 2, DATA, WHEEL_UP);
    }
    expected
}

#[test]
fn warm_identical_wheel_burst_paints_final_offset_once() {
    let mut sequential = Link::default();
    let _g1 = attach(&mut sequential);
    let history = prime_codex_history(&mut sequential);
    for _ in 0..3 {
        sequential.frame(false, 2, DATA, WHEEL_UP);
    }
    let sequential_vt = wheel_vt(&history, &sequential.local);
    let sequential_counts = sequential.take_frames();
    let sequential_extra = sequential.views[&2].extra;
    let sequential_local = test_terminal_data(&sequential.local);
    assert_eq!(sequential.remote, expected_wheels(3));
    assert_eq!(sequential_vt.0.lines().next().unwrap().trim(), "A");
    assert_eq!(sequential_vt.0.lines().nth(1).unwrap().trim(), "B");

    let mut burst = Link::default();
    let _g2 = attach(&mut burst);
    assert_eq!(prime_codex_history(&mut burst), history);
    burst.framed[0] = true;
    let mut buf = Vec::new();
    for _ in 0..3 {
        buf.extend(frame_bytes(2, DATA, WHEEL_UP));
    }
    buf.extend(frame_bytes(7, DATA, b"other"));
    burst.parse(false, &mut buf).unwrap();
    assert!(buf.is_empty());
    assert_eq!(wheel_vt(&history, &burst.local), sequential_vt);
    assert!(test_terminal_data(&burst.local).len() < sequential_local.len());
    assert!(burst.views[&2].extra < sequential_extra);
    assert_eq!(burst.take_frames(), sequential_counts);
    let mut expected_remote = expected_wheels(3);
    send(&mut expected_remote, 7, DATA, b"other");
    assert_eq!(burst.remote, expected_remote);

    let painted = test_terminal_data(&burst.local).len() as u32;
    assert_eq!(burst.views[&2].extra, painted as u64);
    burst.frame(false, 2, CREDIT, &painted.to_le_bytes());
    assert_eq!(burst.views[&2].extra, 0);
    assert_eq!(burst.remote, expected_remote);

    let mut split = Link::default();
    let _g3 = attach(&mut split);
    prime_codex_history(&mut split);
    split.framed[0] = true;
    let mut one = Link::default();
    let _g4 = attach(&mut one);
    prime_codex_history(&mut one);
    one.frame(false, 2, DATA, WHEEL_UP);
    let mut partial = frame_bytes(2, DATA, WHEEL_UP);
    partial.extend(&frame_bytes(2, DATA, WHEEL_UP)[..5]);
    split.parse(false, &mut partial).unwrap();
    assert_eq!(&partial, &frame_bytes(2, DATA, WHEEL_UP)[..5]);
    assert_eq!(
        test_terminal_data(&split.local),
        test_terminal_data(&one.local)
    );
    assert_eq!(split.remote, expected_wheels(1));

    let mut paced = Link::default();
    let _g5 = attach(&mut paced);
    prime_codex_history(&mut paced);
    paced.framed[0] = true;
    for _ in 0..3 {
        paced
            .parse(false, &mut frame_bytes(2, DATA, WHEEL_UP))
            .unwrap();
    }
    assert_eq!(wheel_vt(&history, &paced.local), sequential_vt);
    assert_eq!(test_terminal_data(&paced.local), sequential_local);
    assert_eq!(paced.remote, expected_wheels(3));

    let mut reversed = Link::default();
    let _g6 = attach(&mut reversed);
    prime_codex_history(&mut reversed);
    reversed.frame(false, 2, DATA, WHEEL_UP);
    reversed.frame(false, 2, DATA, WHEEL_DOWN);
    let mut parsed = Link::default();
    let _g7 = attach(&mut parsed);
    prime_codex_history(&mut parsed);
    parsed.framed[0] = true;
    let mut mix = frame_bytes(2, DATA, WHEEL_UP);
    mix.extend(frame_bytes(2, DATA, WHEEL_DOWN));
    parsed.parse(false, &mut mix).unwrap();
    assert_eq!(
        wheel_vt(&history, &parsed.local),
        wheel_vt(&history, &reversed.local)
    );
    let mut expected_rev = Queue::new();
    send(&mut expected_rev, 2, DATA, WHEEL_UP);
    send(&mut expected_rev, 2, DATA, WHEEL_DOWN);
    assert_eq!(parsed.remote, expected_rev);
    assert_eq!(reversed.remote, expected_rev);
}

#[test]
fn warm_wheel_burst_preserves_denied_backpressure_and_pending() {
    let mut denied = Link::default();
    let grant = attach(&mut denied);
    prime_codex_history(&mut denied);
    std::fs::remove_file(denied.views[&2].permit.as_ref().unwrap()).unwrap();
    denied.framed[0] = true;
    let mut buf = Vec::new();
    for _ in 0..3 {
        buf.extend(frame_bytes(2, DATA, WHEEL_UP));
    }
    denied.parse(false, &mut buf).unwrap();
    assert!(buf.is_empty());
    assert!(denied.local.is_empty());
    assert!(!denied.views[&2].enabled);
    assert_eq!(denied.remote, expected_wheels(3));
    assert_eq!(denied.take_frames(), [3, 0, 0, 0, 0, 0, 0, 0, 0]);
    drop(grant);

    let mut backed = Link::default();
    let _g = attach(&mut backed);
    prime_codex_history(&mut backed);
    backed.local.extend(vec![0; LOCAL_LIMIT]);
    backed.framed[0] = true;
    let mut buf = Vec::new();
    for _ in 0..3 {
        buf.extend(frame_bytes(2, DATA, WHEEL_UP));
    }
    backed.parse(false, &mut buf).unwrap();
    assert_eq!(backed.local.len(), LOCAL_LIMIT);
    assert_eq!(backed.remote, expected_wheels(3));
    assert_eq!(backed.views[&2].extra, 0);

    let mut pending = Link::default();
    let _gp = attach(&mut pending);
    prime_codex_history(&mut pending);
    pending.frame(false, 2, DATA, b"a");
    let after_edit = test_terminal_data(&pending.local);
    assert!(!after_edit.is_empty());
    let _ = pending.take_frames();
    pending.local.clear();
    pending.remote.clear();
    pending.framed[0] = true;
    let mut buf = Vec::new();
    for _ in 0..3 {
        buf.extend(frame_bytes(2, DATA, WHEEL_UP));
    }
    pending.parse(false, &mut buf).unwrap();
    assert_eq!(pending.remote, expected_wheels(3));
    assert_eq!(pending.take_frames()[1], 3);
}

#[test]
fn local_counts_require_complete_frames_and_preserve_bytes() {
    let mut link = Link {
        framed: [true, true],
        ..Link::default()
    };
    let mut wire = Queue::new();
    send(&mut wire, 0, DATA, b"{}");
    send(&mut wire, 7, CREDIT, &[1, 0, 0, 0]);
    send(&mut wire, 7, RESIZE, &[80, 0, 24, 0]);
    send(&mut wire, 7, CLOSE, &[]);
    send(&mut wire, 9, DATA, &[]);
    send(&mut wire, 9, DATA, &[1, 2]);
    let mut buf = Vec::from(wire.clone());
    let last = buf.pop().unwrap();
    link.parse(false, &mut buf).unwrap();
    assert_eq!(link.take_local_counts(), (0, 4));
    assert_eq!(link.take_passed(), 0);
    buf.push(last);
    link.parse(false, &mut buf).unwrap();
    assert_eq!(link.take_local_counts(), (1, 0));
    assert_eq!(link.take_passed(), 1);
    assert_eq!(link.remote, wire);
    link.frame(true, 9, DATA, &[1]);
    assert_eq!(link.take_local_counts(), (0, 0));
}

#[test]
fn input_to_an_unrecognized_terminal_is_counted_and_forwarded() {
    let mut link = Link::default();
    link.frame(false, 9, DATA, b"a");
    link.frame(false, 9, RESIZE, &[80, 0, 24, 0]);
    link.frame(true, 9, DATA, b"a");
    let mut expected = Queue::new();
    send(&mut expected, 9, DATA, b"a");
    send(&mut expected, 9, RESIZE, &[80, 0, 24, 0]);
    assert_eq!(link.remote, expected);
    assert_eq!(link.take_passed(), 1);
    assert_eq!(link.take_frames(), [0; 9]);
}
