use super::*;
use std::time::{Duration, Instant};
use unicode_width::UnicodeWidthStr;

fn prompt(agent: &str, text: &str) -> Vec<u8> {
    let head = match agent {
        "codex" => "› ",
        "claude" => "❯\u{a0}",
        _ => "\x1b[94m>\x1b[m ",
    };
    let hint = match agent {
        "codex" => "Ask Codex to do anything",
        "claude" => "Try \"run tests\"",
        _ => "\x1b[90mAuto mode: test\x1b[m",
    };
    let body = if text.is_empty() { hint } else { text };
    let col = 3 + text.width();
    format!("\x1b[?2026h\x1b[2J\x1b[3;1H────────\x1b[5;1H────────\x1b[6;1H? for shortcuts\x1b[4;1H{head}{body}\x1b[4;{col}H\x1b[?2026l").into_bytes()
}

#[test]
fn startup_answers_do_not_cancel_prediction() {
    let mut p = Preview::new(Agent::named("codex").unwrap(), "auto", 10, 80);
    p.screen(&prompt("codex", ""));
    assert!(p
        .key(b"\x1b]11;rgb:0000/1111/aaaa\x1b\\\x1b[28;3R")
        .is_empty());
    assert!(!p.key(b"\x1b[?1;2ca").is_empty());
    assert_eq!(p.key(b"\x1b[?1ub"), b"b");
}

#[test]
fn delayed_echo_after_cancellation() {
    for agent in ["codex", "claude", "agy"] {
        let mut p = Preview::new(Agent::named(agent).unwrap(), "auto", 10, 80);
        p.screen(&prompt(agent, ""));
        assert!(p.recognized(), "{agent}");
        assert!(!p.key(b"hello").is_empty());
        assert!(p.deadline().is_some());
        assert!(!p.clear().is_empty());
        assert!(p.deadline().is_none());
        p.screen(&prompt(agent, "h"));
        assert!(p.key(b"X").is_empty());
        p.screen(&prompt(agent, "hello"));
        assert!(p.key(b"Y").is_empty());
        p.screen(&prompt(agent, "helloXY"));
        assert!(!p.key(b"z").is_empty());
    }
}

#[test]
fn split_mouse_keeps_the_next_preview() {
    for report in [b"\x1b[<35;3;4M".as_slice(), b"\x1b[<0;3;4m", b"\x1b[MABC"] {
        for split in 1..report.len() {
            let mut p = Preview::new(Agent::named("codex").unwrap(), "auto", 10, 80);
            p.screen(&prompt("codex", ""));
            assert!(!p.key(b"x").is_empty());
            assert!(p.key(&report[..split]).is_empty(), "split {split}");
            assert_eq!(p.key(&[&report[split..], b"Z"].concat()), b"Z");
        }
    }
}

#[test]
fn motion_enter_and_split_frames() {
    for agent in ["codex", "claude", "agy"] {
        let mut p = Preview::new(Agent::named(agent).unwrap(), "auto", 10, 80);
        let mut terminal = Parser::new(10, 80, 0);
        terminal.process(&p.screen(&prompt(agent, "")));
        for b in "한".as_bytes() {
            terminal.process(&p.key(&[*b]));
        }
        assert!(p.key(b"\x1b[<35;4;5M").is_empty());
        terminal.process(&p.key(b"a\x1b[<35;5;5Mb\r"));
        assert!(terminal.screen().contents().contains("한ab"));
        for b in prompt(agent, "한") {
            let output = p.screen(&[b]);
            assert!(output.contains(&b));
            terminal.process(&output);
        }
        assert!(terminal.screen().contents().contains("한ab"));
        terminal.process(&p.screen(&prompt(agent, "")));
        assert!(!terminal.screen().contents().contains("한ab"));
        assert!(!p.key(b"x").is_empty());
    }
}

#[test]
fn labels_block_until_prompt_repaint() {
    let cases: serde_json::Value =
        serde_json::from_str(include_str!("../../credential_cases.json")).unwrap();
    for code in cases["allow"].as_array().unwrap() {
        let mut p = Preview::new(Agent::Codex, "auto", 10, 80);
        p.screen(&prompt("codex", code.as_str().unwrap()));
        assert!(!p.key(b"x").is_empty(), "{code}");
    }
    for label in cases["block"].as_array().unwrap() {
        let label = label.as_str().unwrap();
        let mut p = Preview::new(Agent::named("codex").unwrap(), "auto", 10, 80);
        let frame = prompt("codex", "refresh token logic");
        p.screen(&frame);
        assert!(!p.key(b"x").is_empty());
        p.screen(format!("\x1b[1;1H{label}\x1b[4;22H").as_bytes());
        assert!(p.key(b"y").is_empty(), "{label}");
        assert!(p.pending.keys.is_empty());
        p.screen(b"\x1b[1;1H\x1b[K\x1b[4;22H");
        assert!(p.key(b"z").is_empty());
        p.screen(&frame);
        assert!(!p.key(b"p").is_empty());
    }
}

#[test]
fn append_and_sparse_submit() {
    let mut p = Preview::new(Agent::named("codex").unwrap(), "auto", 10, 80);
    p.screen(&prompt("codex", "a"));
    p.key(b"b");
    assert_eq!(p.key(b"c"), b"c");
    let submit = p.key(b"\r");
    assert!(submit.windows("↵".len()).any(|w| w == "↵".as_bytes()));
    p.screen(b"\x1b[4;3H\x1b[K");
    assert!(!p.key(b"d").is_empty());
}

#[test]
fn plain_agy_requires_shortcuts_below_the_composer() {
    let raw = "\x1b[21;1H────────\r\n> Auto mode: edits & safe commands auto-approved\r\n────────\r\n? for shortcuts\x1b[22;3H";
    let mut p = Preview::new(Agent::named("agy").unwrap(), "auto", 30, 120);
    p.screen(raw.replace("? for shortcuts", "").as_bytes());
    assert!(p.key(b"x").is_empty());
    p.screen(raw.as_bytes());
    assert!(p.recognized());
    let mut display = Parser::new(30, 120, 0);
    display.process(raw.as_bytes());
    display.process(&p.key("한abc".as_bytes()));
    assert!(display.screen().contents().contains("> 한abc"));
    display.process(&p.screen(b"\x1b[?25l\x1b[?7l\x1b[K\xed\x95\x9c\x1b[?7h\x1b[5G\x1b[?25h"));
    assert!(display.screen().contents().contains("> 한abc"));
}

#[test]
fn wrapped_line_and_language() {
    let mut p = Preview::new(Agent::named("claude").unwrap(), "en", 10, 80);
    p.screen(
        "\x1b[2;1H────────\x1b[3;1H❯ first\x1b[5;1H────────\x1b[6;1H? for shortcuts\x1b[4;1H  next"
            .as_bytes(),
    );
    assert!(p.recognized());
    assert!(!p.key(b"a").is_empty());
    p.screen(&prompt("claude", "other"));
    assert!(p.key("한".as_bytes()).is_empty());
}

#[test]
fn combining_marks_cancel_wrap_and_delete() {
    for (base, marks) in [("ก", "\u{0e34}\u{0e49}"), ("e", "\u{0302}\u{0301}")] {
        let mut p = Preview::new(Agent::named("codex").unwrap(), "auto", 10, 80);
        let mut display = Parser::new(10, 80, 0);
        display.process(&p.screen(&prompt("codex", "")));
        display.process(&p.key(base.as_bytes()));
        display.process(&p.screen(&prompt("codex", base)));
        let before = display.screen().contents();
        let cursor = display.screen().cursor_position();
        display.process(&p.key(marks.as_bytes()));
        assert!(display.screen().contents().contains(base), "{base}");
        display.process(&p.clear());
        assert_eq!(display.screen().contents(), before);
        assert_eq!(display.screen().cursor_position(), cursor);
    }

    let mut p = Preview::new(Agent::named("codex").unwrap(), "auto", 10, 40);
    let mut display = Parser::new(10, 40, 0);
    let start = "a".repeat(36);
    display.process(&p.screen(&prompt("codex", &start)));
    let before = display.screen().contents();
    let cursor = display.screen().cursor_position();
    display.process(&p.key("กิ้".as_bytes()));
    let shown = display.screen().contents();
    assert!(
        shown.contains("  กิ้") || !(shown.contains('\u{0e34}') || shown.contains('\u{0e49}')),
        "{shown}"
    );
    display.process(&p.clear());
    assert_eq!(display.screen().contents(), before);
    assert_eq!(display.screen().cursor_position(), cursor);

    for cluster in ["กิ้", "e\u{0302}\u{0301}"] {
        let mut p = Preview::new(Agent::named("codex").unwrap(), "auto", 10, 80);
        let mut display = Parser::new(10, 80, 0);
        display.process(&p.screen(&prompt("codex", "")));
        display.process(&p.key(cluster.as_bytes()));
        display.process(&p.key(b"\x7f"));
        let chars: Vec<char> = display.screen().contents().chars().collect();
        for (i, &c) in chars.iter().enumerate() {
            if matches!(c, '\u{0e34}' | '\u{0e49}' | '\u{0302}' | '\u{0301}') {
                assert!(i > 0 && !chars[i - 1].is_whitespace(), "{cluster}");
            }
        }
    }
}

#[test]
fn wrap_restore_and_partial_echo() {
    for agent in ["codex", "claude", "agy"] {
        let mut p = Preview::new(Agent::named(agent).unwrap(), "auto", 10, 40);
        let mut display = Parser::new(10, 40, 0);
        let start = "a".repeat(35);
        display.process(&p.screen(&prompt(agent, &start)));
        let before = display.screen().contents();
        display.process(&p.key("한".as_bytes()));
        display.process(&p.key(b"bc"));
        assert!(display.screen().contents().contains("  한bc"), "{agent}");
        display.process(&p.clear());
        assert_eq!(display.screen().contents(), before);
        assert_eq!(display.screen().cursor_position(), (3, 37));

        display.process(&p.screen(&prompt(agent, "reset")));
        display.process(&p.screen(&prompt(agent, &start)));
        display.process(&p.key(b"XYZ"));
        let echo = format!(
            "\x1b[3;1H{}{start}X\x1b[4;1H\x1b[K  Y",
            match agent {
                "codex" => "› ",
                "claude" => "❯ ",
                _ => "> ",
            }
        );
        let frame = format!("\x1b[2;1H────────{echo}");
        display.process(&p.screen(frame.as_bytes()));
        assert!(display.screen().contents().contains("  YZ"), "{agent}");
    }
}

#[test]
fn slow_echo_extends_deadline_but_never_indefinitely() {
    let mut p = Preview::new(Agent::named("codex").unwrap(), "auto", 10, 80);
    p.screen(&prompt("codex", ""));
    let sent = Instant::now() - Duration::from_secs(5);
    assert!(p.pending.push("x", false, sent));
    assert!(p.deadline().unwrap() > sent + Duration::from_secs(3));
    p.screen(&prompt("codex", "x"));
    p.key(b"y");
    let remaining = p
        .deadline()
        .unwrap()
        .saturating_duration_since(Instant::now());
    assert!(remaining > Duration::from_secs(9) && remaining <= Duration::from_secs(15));
}

#[test]
fn no_preview_without_footer_or_after_credential_label() {
    for agent in ["claude", "agy", "codex"] {
        let mut p = Preview::new(Agent::named(agent).unwrap(), "auto", 10, 80);
        let missing = String::from_utf8(prompt(agent, ""))
            .unwrap()
            .replace("? for shortcuts", "");
        p.screen(missing.as_bytes());
        assert!(p.key(b"x").is_empty());
        p.screen(&prompt(agent, ""));
        assert!(p.key(b"password: example").is_empty());
        assert!(p.key(b"more").is_empty());
        p.screen(&prompt(agent, "refresh token logic"));
        assert!(!p.key(b"x").is_empty());
    }
}

#[test]
fn delayed_sparse_cli_echo() {
    // 120x30 PTY recordings. Keep only the composer changes, omitting titles.
    for (agent, ack) in [
        (
            "codex",
            b"\x1b[?2026h\x1b[?25l\x1b[27;4Hi\x1b[0m\x1b[27;5H\x1b[?25h\x1b[?2026l".as_slice(),
        ),
        (
            "claude",
            b"\x1b[?2026h\x1b[?25l\x1b[H\r\x1b[3C\x1b[26Bi\x1b[30;1H\x1b[27;5H\x1b[?25h\x1b[?2026l"
                .as_slice(),
        ),
    ] {
        let mut p = Preview::new(Agent::named(agent).unwrap(), "auto", 30, 120);
        let mut display = Parser::new(30, 120, 0);
        let marker = if agent == "codex" {
            "› "
        } else {
            "❯\u{a0}"
        };
        let initial = format!(
            "\x1b[26;1H────────\x1b[28;1H────────\x1b[30;3H? for shortcuts\x1b[27;1H{marker}h"
        );
        display.process(&p.screen(initial.as_bytes()));
        for key in ["i", "\x1b[<35;5;6M", "한"] {
            display.process(&p.key(key.as_bytes()));
        }
        assert!(display.screen().contents().contains("hi한"));
        for part in ack.chunks(3) {
            display.process(&p.screen(part));
        }
        assert!(display.screen().contents().contains("hi한"));
        display.process(&p.clear());
        assert_eq!(display.screen().cursor_position(), (26, 4));
        assert_eq!(display.screen().contents(), p.parser.screen().contents());
    }
}

#[test]
fn empty_enter_without_echo_keeps_preview() {
    for agent in ["codex", "claude", "agy"] {
        let mut p = Preview::new(Agent::named(agent).unwrap(), "auto", 10, 80);
        p.screen(&prompt(agent, ""));
        assert!(p.key(b"\r").is_empty());
        assert!(
            !p.key(b"a").is_empty(),
            "{agent}: no preview after empty Enter"
        );
        p.key(b"\r");
        assert!(p.key(b"b").is_empty());
    }
}

#[test]
fn typing_continues_during_safe_partial_redraw() {
    let mut p = Preview::new(Agent::named("codex").unwrap(), "auto", 10, 80);
    let mut display = Parser::new(10, 80, 0);
    display.process(&p.screen(&prompt("codex", "")));
    display.process(&p.key(b"ab"));
    display.process(&p.screen(b"\x1b[?2026h"));
    assert!(p.key(b"c").is_empty(), "preview during synchronized update");
    display.process(&p.screen(b"\x1b["));
    assert!(p.key(b"d").is_empty(), "preview during unfinished escape");
    display.process(&p.screen(b"?25l"));
    assert!(p.key(b"x").is_empty(), "preview while cursor hidden");
    display.process(&p.screen(b"\x1b[?25h"));
    display.process(&p.screen(&prompt("codex", "")));
    let painted = p.key(b"z");
    assert!(!painted.is_empty());
    display.process(&painted);
    assert!(display.screen().contents().contains("z"));
    assert!(!display.screen().contents().contains("abcdx"));
    assert!(!display.screen().contents().contains("cz"));
}

#[test]
fn sgr_click_and_wheel_restore_without_faking_history() {
    let mut p = Preview::new(Agent::named("codex").unwrap(), "auto", 10, 80);
    let mut display = Parser::new(10, 80, 0);
    display.process(&p.screen(&prompt("codex", "")));
    let before = display.screen().contents();
    let cursor = display.screen().cursor_position();
    let click = p.key(b"\x1b[<0;3;4M");
    assert!(!click.is_empty());
    assert!(click.windows(4).any(|w| w == b"\x1b[7m"));
    display.process(&click);
    display.process(&p.expire(Instant::now() + Duration::from_secs(1)));
    assert_eq!(display.screen().contents(), before);
    assert_eq!(display.screen().cursor_position(), cursor);

    let wheel = p.key(b"\x1b[<64;2;2M");
    assert!(!wheel.is_empty());
    assert!(
        wheel.windows("▲".len()).any(|w| w == "▲".as_bytes())
            || wheel.windows("▼".len()).any(|w| w == "▼".as_bytes())
            || std::str::from_utf8(&wheel).unwrap_or("").contains("▲")
    );
    display.process(&wheel);
    let restored = p.expire(Instant::now() + Duration::from_secs(1));
    display.process(&restored);
    assert_eq!(display.screen().contents(), before);
    assert_eq!(display.screen().cursor_position(), cursor);
    assert!(p.key(b"\x1b[<35;4;5M").is_empty());
    display.process(&p.key(b"ab"));
    assert!(p.key(b"\x1b[<0;3;4M").is_empty());
    assert!(p.key(b"\x1b[<64;1;1M").is_empty());
    display.process(&p.expire(Instant::now() + Duration::from_secs(1)));
    assert!(display.screen().contents().contains("ab"));
}

#[test]
fn click_then_typing_survives_gesture_expiry() {
    let mut p = Preview::new(Agent::named("codex").unwrap(), "auto", 10, 80);
    let mut display = Parser::new(10, 80, 0);
    display.process(&p.screen(&prompt("codex", "")));
    display.process(&p.key(b"\x1b[<0;3;4M"));
    let typed = p.key(b"ab");
    assert!(typed.windows(2).any(|w| w == b"ab") || typed.ends_with(b"b"));
    display.process(&typed);
    display.process(&p.expire(Instant::now() + Duration::from_secs(1)));
    assert!(display.screen().contents().contains("ab"));
}

#[test]
fn trusted_scroll_uses_history_and_does_not_leak_after_block() {
    let mut p = Preview::new(Agent::named("codex").unwrap(), "auto", 10, 80);
    let mut display = Parser::new(10, 80, 0);
    let frame = |a: &str, b: &str| {
        format!(
            "\x1b[?2026h\x1b[2J\x1b[1;1H{a}\x1b[2;1H{b}\x1b[3;1H────────\x1b[5;1H────────\x1b[6;1H? for shortcuts\x1b[4;1H› \x1b[4;3H\x1b[?2026l"
        )
        .into_bytes()
    };
    display.process(&p.screen(&frame("AAAA", "BBBB")));
    display.process(&p.screen(&frame("BBBB", "CCCC")));
    let before = display.screen().contents();
    assert!(before.contains("────────"));
    let painted = p.key(b"\x1b[<64;1;1M");
    display.process(&painted);
    let shown = display.screen().contents();
    assert!(shown.contains("AAAA"), "{}", shown);
    assert!(shown.contains("────────"));
    assert!(!shown.contains("› AAAA"));
    display.process(&p.expire(Instant::now() + Duration::from_secs(1)));
    assert_eq!(display.screen().contents(), before);
    p.screen(b"\x1b[2;1HPIN:\x1b[4;3H");
    assert!(p.key(b"\x1b[<64;1;1M").is_empty());
    assert!(p.key(b"\x1b[<0;3;4M").is_empty());
}

#[test]
fn stale_composer_cannot_rearm_preview() {
    for (agent, marker) in [("codex", "›"), ("claude", "❯"), ("agy", ">")] {
        for change in ["\x1b[2;1HPIN:\x1b[4;3H", "\x1b[8;1Hdialog", "\x1b[?25l"] {
            if agent == "claude" && change == "\x1b[?25l" {
                continue; // Claude Code always hides the cursor.
            }
            let mut p = Preview::new(Agent::named(agent).unwrap(), "auto", 10, 80);
            p.screen(&prompt(agent, ""));
            p.screen(change.as_bytes());
            assert!(p.key(b"x").is_empty());
            p.screen(format!("\x1b[?25h\x1b[2;1H\x1b[K\x1b[8;1H{marker}\x1b[4;3H").as_bytes());
            assert!(
                p.key(b"q").is_empty(),
                "{agent}: unrelated marker rearmed preview"
            );
            p.screen(&prompt(agent, ""));
            assert!(!p.key(b"y").is_empty(), "{agent}: did not recover");
        }
    }
}

fn transcript_frame(a: &str, b: &str) -> Vec<u8> {
    format!(
        "\x1b[?2026h\x1b[2J\x1b[1;1H{a}\x1b[2;1H{b}\x1b[3;1H────────\x1b[5;1H────────\x1b[6;1H? for shortcuts\x1b[4;1H› \x1b[4;3H\x1b[?2026l"
    )
    .into_bytes()
}

#[test]
fn scroll_preview_handles_split_ack_precedence_and_resize() {
    let mut p = Preview::new(Agent::named("codex").unwrap(), "auto", 10, 80);
    let mut display = Parser::new(10, 80, 0);
    for (a, b) in [("AB", "BC"), ("BC", "CD"), ("CD", "DE"), ("DE", "EF")] {
        display.process(&p.screen(&transcript_frame(a, b)));
    }
    let cursor = display.screen().cursor_position();
    for _ in 0..3 {
        display.process(&p.key(b"\x1b[<64;1;1M"));
    }
    assert_eq!(cells(display.screen(), 0, 0, 80).trim(), "AB");
    let frame = transcript_frame("CD", "DE");
    for part in frame.chunks(10) {
        display.process(&p.screen(part));
    }
    assert_eq!(cells(display.screen(), 0, 0, 80).trim(), "AB");
    display.process(&p.screen(&frame));
    assert_eq!(cells(display.screen(), 0, 0, 80).trim(), "AB");
    display.process(&p.expire(Instant::now() + Duration::from_secs(1)));
    assert_eq!(cells(display.screen(), 0, 0, 80).trim(), "CD");
    assert_eq!(display.screen().cursor_position(), cursor);

    display.process(&p.screen(&transcript_frame("BC", "CD")));
    for _ in 0..2 {
        display.process(&p.key(b"\x1b[<65;1;1M"));
    }
    assert_eq!(cells(display.screen(), 0, 0, 80).trim(), "DE");
    for part in frame.chunks(10) {
        display.process(&p.screen(part));
    }
    assert_eq!(cells(display.screen(), 0, 0, 80).trim(), "DE");
    display.process(&p.screen(&transcript_frame("BC", "CD")));
    assert_eq!(cells(display.screen(), 0, 0, 80).trim(), "BC");

    for _ in 0..2 {
        display.process(&p.key(b"\x1b[<65;1;1M"));
    }
    assert_eq!(cells(display.screen(), 0, 0, 80).trim(), "DE");
    p.resize(10, 40);
    assert!(p.expire(Instant::now() + Duration::from_secs(1)).is_empty());
}

#[test]
fn scroll_preview_keeps_origin_across_reversed_late_ack() {
    let mut p = Preview::new(Agent::named("codex").unwrap(), "auto", 10, 80);
    let mut display = Parser::new(10, 80, 0);
    for (a, b) in [("AB", "BC"), ("BC", "CD"), ("CD", "DE"), ("DE", "EF")] {
        display.process(&p.screen(&transcript_frame(a, b)));
    }
    assert_eq!(cells(display.screen(), 0, 0, 80).trim(), "DE");
    display.process(&p.key(b"\x1b[<64;1;1M"));
    display.process(&p.key(b"\x1b[<64;1;1M"));
    display.process(&p.key(b"\x1b[<65;1;1M"));
    display.process(&p.key(b"\x1b[<65;1;1M"));
    assert_eq!(cells(display.screen(), 0, 0, 80).trim(), "DE");
    assert_eq!(cells(display.screen(), 1, 0, 80).trim(), "EF");

    let first = transcript_frame("CD", "DE");
    for part in first.chunks(10) {
        display.process(&p.screen(part));
    }
    assert_eq!(cells(display.screen(), 0, 0, 80).trim(), "DE");
    assert_eq!(cells(display.screen(), 1, 0, 80).trim(), "EF");
    display.process(&p.screen(&transcript_frame("BC", "CD")));
    assert_eq!(cells(display.screen(), 0, 0, 80).trim(), "DE");
    assert_eq!(cells(display.screen(), 1, 0, 80).trim(), "EF");
    display.process(&p.screen(&transcript_frame("DE", "EF")));
    assert_eq!(cells(display.screen(), 0, 0, 80).trim(), "DE");
    assert_eq!(cells(display.screen(), 1, 0, 80).trim(), "EF");
    assert!(!p.painted_wheel());
    assert_eq!(p.scroll, 0);
    assert_eq!(p.outstanding, 0);
}

fn prime_cached_scroll() -> Preview {
    let mut p = Preview::new(Agent::named("codex").unwrap(), "auto", 10, 80);
    for (a, b) in [("AB", "BC"), ("BC", "CD"), ("CD", "DE"), ("DE", "EF")] {
        p.screen(&transcript_frame(a, b));
    }
    p
}

#[test]
fn painted_wheel_full_sync_skips_stale_restore_and_keeps_residual() {
    let later = Instant::now() + Duration::from_secs(1);
    let mut p = prime_cached_scroll();
    let mut display = Parser::new(10, 80, 0);
    display.process(&transcript_frame("DE", "EF"));
    for _ in 0..3 {
        display.process(&p.key(WHEEL_UP));
    }
    assert_eq!(cells(display.screen(), 0, 0, 80).trim(), "AB");
    let frame = transcript_frame("CD", "DE");
    let out = p.screen(&frame);
    assert!(
        out.starts_with(b"\x1b[?2026h\x1b[2J\x1b[1;1H"),
        "{}",
        String::from_utf8_lossy(&out[..out.len().min(48)])
    );
    assert_eq!(&out[..frame.len()], frame.as_slice());
    display.process(&out);
    assert_eq!(cells(display.screen(), 0, 0, 80).trim(), "AB");
    display.process(&p.expire(later));
    assert_eq!(cells(display.screen(), 0, 0, 80).trim(), "CD");

    let mut p = prime_cached_scroll();
    assert!(!p.key(WHEEL_UP).is_empty());
    let inc = b"\x1b[4;3H";
    let out = p.screen(inc);
    assert!(out.ends_with(inc));
    assert!(out.len() > inc.len());
    assert!(!out.starts_with(inc));
}

fn row_clears(bytes: &[u8]) -> usize {
    bytes.windows(4).filter(|w| w == b"\x1b[2K").count()
}

#[test]
fn nonempty_enter_hint_keeps_korean_pending_and_restores() {
    let mut p = Preview::new(Agent::named("codex").unwrap(), "auto", 10, 80);
    let mut display = Parser::new(10, 80, 0);
    display.process(&p.screen(&prompt("codex", "")));
    display.process(&p.key("한".as_bytes()));
    let typed = display.screen().cursor_position();
    let enter = p.key(b"\r");
    assert!(enter.windows("↵".len()).any(|w| w == "↵".as_bytes()));
    display.process(&enter);
    assert!(display.screen().contents().contains("한"));
    assert_eq!(display.screen().cursor_position(), typed);
    display.process(&p.expire(Instant::now() + Duration::from_millis(700)));
    let mut p = Preview::new(Agent::named("codex").unwrap(), "auto", 10, 80);
    let mut display = Parser::new(10, 80, 0);
    display.process(&p.screen(&prompt("codex", "")));
    display.process(&p.key("한".as_bytes()));
    let together = p.key("가\r".as_bytes());
    assert!(together.windows("↵".len()).any(|w| w == "↵".as_bytes()));
    display.process(&together);
    let shown = display.screen().contents();
    assert!(shown.contains("한가"), "{shown}");
    assert!(shown.contains("↵"), "{shown}");
    assert!(!shown.contains("✓"));
    let cursor = display.screen().cursor_position();
    display.process(&p.expire(Instant::now() + Duration::from_millis(700)));
    let after = display.screen().contents();
    assert!(after.contains("한가"), "{after}");
    assert!(!after.contains("↵"), "{after}");
    assert_eq!(display.screen().cursor_position(), cursor);
}

#[test]
fn wrapped_korean_enter_keeps_preview_and_cursor() {
    let mut p = Preview::new(Agent::named("codex").unwrap(), "auto", 10, 40);
    let mut display = Parser::new(10, 40, 0);
    display.process(&p.screen(&prompt("codex", &"a".repeat(35))));
    display.process(&p.key("한".as_bytes()));
    let text = display.screen().contents();
    let cursor = display.screen().cursor_position();
    assert!(text.contains("  한"), "{text}");
    let enter = p.key(b"\r");
    assert!(
        !enter.windows("↵".len()).any(|w| w == "↵".as_bytes()),
        "{}",
        String::from_utf8_lossy(&enter)
    );
    display.process(&enter);
    assert_eq!(display.screen().contents(), text);
    assert_eq!(display.screen().cursor_position(), cursor);
    assert!(p.key(b"z").is_empty());
}

#[test]
fn enter_hint_restores_before_remote_and_keeps_empty_or_hidden_silent() {
    let mut p = Preview::new(Agent::named("codex").unwrap(), "auto", 10, 80);
    let mut display = Parser::new(10, 80, 0);
    display.process(&p.screen(&prompt("codex", "")));
    assert!(p.key(b"\r").is_empty());
    display.process(&p.key(b"ab"));
    let hint = p.key(b"\r");
    assert!(hint.windows("↵".len()).any(|w| w == "↵".as_bytes()));
    display.process(&hint);
    let before_remote = display.screen().contents();
    assert!(before_remote.contains("ab"));
    let restored = p.screen(&prompt("codex", ""));
    display.process(&restored);
    assert!(!display.screen().contents().contains("↵"));

    p.screen(&prompt("codex", ""));
    p.key(b"x");
    p.screen(b"\x1b[?25l");
    assert!(!p.key(b"\r").windows("↵".len()).any(|w| w == "↵".as_bytes()));
    p.screen(&prompt("codex", ""));
    p.screen(b"\x1b[1;1HPIN:\x1b[4;3H");
    assert!(p.key(b"\r").is_empty());
    p.screen(&prompt("codex", ""));
    display.process(&p.key(b"z"));
    display.process(&p.key(b"\r"));
    display.process(&p.clear());
    assert!(!display.screen().contents().contains("↵"));
}

#[test]
fn wheel_repeats_emit_changed_rows_and_restore_exactly() {
    let mut p = Preview::new(Agent::named("codex").unwrap(), "auto", 10, 80);
    let mut display = Parser::new(10, 80, 0);
    display.process(&p.screen(&transcript_frame("AAAA", "BBBB")));
    display.process(&p.screen(&transcript_frame("BBBB", "CCCC")));
    display.process(&p.screen(&transcript_frame("CCCC", "DDDD")));
    display.process(&p.screen(&transcript_frame("CCCC", "DDDD")));
    let before = display.screen().contents();
    let cursor = display.screen().cursor_position();
    let first = p.key(b"\x1b[<64;1;1M");
    display.process(&first);
    assert!(display.screen().contents().contains("BBBB"));
    let second = p.key(b"\x1b[<64;1;1M");
    display.process(&second);
    assert!(display.screen().contents().contains("AAAA"));
    let limited = p.key(b"\x1b[<64;1;1M");
    let reverse = p.key(b"\x1b[<65;1;1M");
    display.process(&reverse);
    assert!(row_clears(&second) > 0);
    assert!(row_clears(&limited) < row_clears(&first));
    assert!(limited.len() < first.len());
    assert!(row_clears(&reverse) <= row_clears(&first));
    display.process(&p.expire(Instant::now() + Duration::from_secs(1)));
    assert_eq!(display.screen().contents(), before);
    assert_eq!(display.screen().cursor_position(), cursor);
}

fn styled_transcript_frame(a: &str, b: &str, style: &str) -> Vec<u8> {
    format!(
        "\x1b[?2026h\x1b[2J\x1b[1;1H{style}{a}\x1b[m\x1b[2;1H{style}{b}\x1b[m\x1b[3;1H────────\x1b[5;1H────────\x1b[6;1H? for shortcuts\x1b[4;1H› \x1b[4;3H\x1b[?2026l"
    )
    .into_bytes()
}

const WHEEL_UP: &[u8] = b"\x1b[<64;1;1M";
const WHEEL_DOWN: &[u8] = b"\x1b[<65;1;1M";

fn prime_styled(style_a: &str, style_b: &str) -> Preview {
    let mut p = Preview::new(Agent::named("codex").unwrap(), "auto", 10, 80);
    p.screen(&styled_transcript_frame("AAAA", "BBBB", style_a));
    p.screen(&styled_transcript_frame("BBBB", "CCCC", style_b));
    p
}

fn primed_cached_and_uncached() -> (Preview, Preview) {
    let cached = prime_styled("\x1b[31m", "\x1b[1;32m");
    let mut uncached = prime_styled("\x1b[31m", "\x1b[1;32m");
    uncached.drop_wheel_preview();
    (cached, uncached)
}

fn screen_rows(screen: &vt100::Screen, cols: u16) -> Vec<Vec<u8>> {
    screen.rows_formatted(0, cols).collect()
}

#[test]
fn first_wheel_restores_fresh_styled_transcript_exactly() {
    let mut p = Preview::new(Agent::named("codex").unwrap(), "auto", 10, 80);
    let mut display = Parser::new(10, 80, 0);
    display.process(&p.screen(&styled_transcript_frame("AAAA", "BBBB", "\x1b[31m")));
    display.process(&p.screen(&styled_transcript_frame("BBBB", "CCCC", "\x1b[1;32m")));
    assert!(p.transcript_fresh);
    let before = screen_rows(display.screen(), 80);
    let cursor = display.screen().cursor_position();
    let attrs = display.screen().attributes_formatted();
    let wheel = p.key(b"\x1b[<64;1;1M");
    assert!(!wheel.is_empty());
    display.process(&wheel);
    assert!(display.screen().contents().contains("AAAA"));
    display.process(&p.expire(Instant::now() + Duration::from_secs(1)));
    assert_eq!(screen_rows(display.screen(), 80), before);
    assert_eq!(display.screen().cursor_position(), cursor);
    assert_eq!(display.screen().attributes_formatted(), attrs);
}

#[test]
fn paint_row_prefixes_match_format_at_boundaries() {
    let payload = b"\x1b[1;32mok\x1b[m";
    for n in [1u32, 9, 10, 99, 100, 512, 65535, 65536] {
        let row = (n - 1) as u16;
        let mut got = Vec::new();
        Preview::paint_row(&mut got, row, payload);
        let mut expected = format!("\x1b[{n};1H\x1b[m\x1b[2K").into_bytes();
        expected.extend_from_slice(payload);
        assert_eq!(got, expected, "row {row}");
    }
}

#[test]
fn style_change_invalidates_cached_wheel_restore() {
    let mut p = Preview::new(Agent::named("codex").unwrap(), "auto", 10, 80);
    let mut display = Parser::new(10, 80, 0);
    display.process(&p.screen(&styled_transcript_frame("AAAA", "BBBB", "\x1b[31m")));
    display.process(&p.screen(&styled_transcript_frame("BBBB", "CCCC", "\x1b[32m")));
    assert!(p.transcript_fresh);
    let old = screen_rows(display.screen(), 80);
    display.process(&p.screen(&styled_transcript_frame("BBBB", "CCCC", "\x1b[34m")));
    assert!(!p.transcript_fresh);
    let before = screen_rows(display.screen(), 80);
    assert_ne!(before, old);
    let cursor = display.screen().cursor_position();
    let wheel = p.key(b"\x1b[<64;1;1M");
    display.process(&wheel);
    assert!(display.screen().contents().contains("AAAA"));
    display.process(&p.expire(Instant::now() + Duration::from_secs(1)));
    assert_eq!(screen_rows(display.screen(), 80), before);
    assert_ne!(screen_rows(display.screen(), 80), old);
    assert_eq!(display.screen().cursor_position(), cursor);
}

#[test]
fn resize_invalidates_cached_wheel_restore() {
    let mut p = Preview::new(Agent::named("codex").unwrap(), "auto", 10, 80);
    let mut display = Parser::new(10, 80, 0);
    display.process(&p.screen(&styled_transcript_frame("AAAA", "BBBB", "\x1b[31m")));
    display.process(&p.screen(&styled_transcript_frame("BBBB", "CCCC", "\x1b[31m")));
    assert!(p.transcript_fresh);
    p.resize(10, 40);
    assert!(!p.transcript_fresh);
    let mut display = Parser::new(10, 40, 0);
    display.process(&p.screen(&styled_transcript_frame("AAAA", "BBBB", "\x1b[35m")));
    display.process(&p.screen(&styled_transcript_frame("BBBB", "CCCC", "\x1b[35m")));
    assert!(p.transcript_fresh);
    let before = screen_rows(display.screen(), 40);
    let cursor = display.screen().cursor_position();
    let wheel = p.key(b"\x1b[<64;1;1M");
    display.process(&wheel);
    assert!(display.screen().contents().contains("AAAA"));
    display.process(&p.expire(Instant::now() + Duration::from_secs(1)));
    assert_eq!(screen_rows(display.screen(), 40), before);
    assert_eq!(display.screen().cursor_position(), cursor);
}

#[test]
fn sensitive_text_cr_does_not_paint_enter_hint() {
    let mut p = Preview::new(Agent::named("codex").unwrap(), "auto", 10, 80);
    p.screen(&prompt("codex", ""));
    let out = p.key(b"password: x\r");
    assert!(
        !out.windows("↵".len()).any(|w| w == "↵".as_bytes()),
        "{}",
        String::from_utf8_lossy(&out)
    );
    assert!(p.key(b"a").is_empty());
}

#[test]
fn click_then_wheel_and_wheel_then_click_restore_outside_transcript() {
    let mut p = Preview::new(Agent::named("codex").unwrap(), "auto", 10, 80);
    let mut display = Parser::new(10, 80, 0);
    display.process(&p.screen(&transcript_frame("AAAA", "BBBB")));
    display.process(&p.screen(&transcript_frame("BBBB", "CCCC")));
    display.process(&p.screen(&transcript_frame("CCCC", "DDDD")));
    let before = display.screen().contents();
    let cursor = display.screen().cursor_position();

    let click = p.key(b"\x1b[<0;3;6M");
    assert!(click.windows(4).any(|w| w == b"\x1b[7m"));
    display.process(&click);
    let wheel = p.key(b"\x1b[<64;1;1M");
    display.process(&wheel);
    assert!(display.screen().contents().contains("BBBB"));
    display.process(&p.expire(Instant::now() + Duration::from_secs(1)));
    assert_eq!(display.screen().contents(), before);
    assert_eq!(display.screen().cursor_position(), cursor);

    let wheel = p.key(b"\x1b[<64;1;1M");
    display.process(&wheel);
    let click = p.key(b"\x1b[<0;2;3M");
    assert!(click.windows(4).any(|w| w == b"\x1b[7m"));
    display.process(&click);
    let moved = p.key(b"\x1b[<0;3;6M");
    display.process(&moved);
    display.process(&p.expire(Instant::now() + Duration::from_secs(1)));
    assert_eq!(display.screen().contents(), before);
    assert_eq!(display.screen().cursor_position(), cursor);
}

fn test_cached_row_label(i: usize) -> String {
    format!("ROW{i:04}")
}

fn test_cached_rows_frame(i: usize) -> Vec<u8> {
    transcript_frame(&test_cached_row_label(i), &test_cached_row_label(i + 1))
}

fn test_cached_has_row(shown: &str, i: usize) -> bool {
    shown.contains(test_cached_row_label(i).as_str())
}

#[test]
fn wheel_scrolls_one_row_per_event_past_burst_and_back() {
    let mut p = Preview::new(Agent::named("codex").unwrap(), "auto", 10, 80);
    let mut display = Parser::new(10, 80, 0);
    let latest = 150usize;
    for i in 0..=latest {
        display.process(&p.screen(&test_cached_rows_frame(i)));
    }
    let real_contents = display.screen().contents();
    let real_cursor = display.screen().cursor_position();
    let mut burst = Vec::new();
    for _ in 0..70 {
        burst.extend_from_slice(b"\x1b[<64;1;1M");
    }
    display.process(&p.key(&burst));
    let shown = display.screen().contents();
    assert!(test_cached_has_row(&shown, latest - 70), "{shown}");
    assert!(test_cached_has_row(&shown, latest - 70 + 1), "{shown}");
    assert!(!test_cached_has_row(&shown, latest - 71), "{shown}");
    assert!(!test_cached_has_row(&shown, latest - 70 + 2), "{shown}");
    for k in (0..70).rev() {
        display.process(&p.key(b"\x1b[<65;1;1M"));
        let top = latest - k;
        let shown = display.screen().contents();
        assert!(test_cached_has_row(&shown, top), "down {k}: {shown}");
        assert!(test_cached_has_row(&shown, top + 1), "down {k}: {shown}");
        assert!(!test_cached_has_row(&shown, top - 1), "down {k}: {shown}");
    }
    display.process(&p.expire(Instant::now() + Duration::from_secs(1)));
    assert_eq!(display.screen().contents(), real_contents);
    assert_eq!(display.screen().cursor_position(), real_cursor);
}

#[derive(Clone, Copy, Debug)]
enum EdgeCase {
    Header,
    Status,
    Both,
}

const TALL_ROWS: u16 = 32;
const TALL_COLS: u16 = 80;

fn tall_lines(origin: usize, frame: usize, case: EdgeCase) -> Vec<String> {
    let (header, status) = match case {
        EdgeCase::Header => (true, false),
        EdgeCase::Status => (false, true),
        EdgeCase::Both => (true, true),
    };
    let mut lines = Vec::with_capacity(26);
    if header {
        lines.push("HEADER".into());
    }
    let moving = 26 - header as usize - status as usize;
    lines.extend((origin..origin + moving).map(|i| format!("LINE{i:02}")));
    if status {
        lines.push(format!("STAT{frame:02}"));
    }
    lines
}

fn tall_frame_from(lines: &[String]) -> Vec<u8> {
    let mut out = String::from("\x1b[?2026h\x1b[2J");
    for (i, line) in lines.iter().enumerate() {
        out.push_str(&format!("\x1b[{};1H{line}", i + 1));
    }
    out.push_str(
        "\x1b[27;1H────────\x1b[29;1H────────\x1b[30;1H? for shortcuts\x1b[28;1H› \x1b[28;3H\x1b[?2026l",
    );
    out.into_bytes()
}

fn tall_frame(origin: usize, frame: usize, case: EdgeCase) -> Vec<u8> {
    tall_frame_from(&tall_lines(origin, frame, case))
}

fn tall_band(origin: usize, frame: usize) -> Vec<String> {
    let mut lines = vec!["HEADER0".into(), "HEADER1".into()];
    lines.extend((origin..origin + 21).map(|i| format!("LINE{i:02}")));
    lines.extend((0..3).map(|s| format!("STAT{s}_{frame:02}")));
    lines
}

fn assert_tall(screen: &vt100::Screen, lines: &[String]) {
    for (i, want) in lines.iter().enumerate() {
        assert_eq!(
            cells(screen, i as u16, 0, TALL_COLS).trim(),
            want.trim(),
            "row {i}"
        );
    }
}

fn assert_tall_rows(screen: &vt100::Screen, origin: usize, frame: usize, case: EdgeCase) {
    for (i, want) in tall_lines(origin, frame, case).iter().enumerate() {
        let got = cells(screen, i as u16, 0, TALL_COLS);
        assert_eq!(got.trim(), want.trim(), "row {i} origin={origin} {case:?}");
    }
}

fn prime_tall(case: EdgeCase) -> Preview {
    let mut p = Preview::new(Agent::named("codex").unwrap(), "auto", TALL_ROWS, TALL_COLS);
    for k in 0..=10 {
        p.screen(&tall_frame(k, k, case));
    }
    p
}

#[test]
fn wheel_back_keeps_fixed_header_status_and_paints_prior() {
    let later = Instant::now() + Duration::from_secs(1);
    for case in [EdgeCase::Header, EdgeCase::Status, EdgeCase::Both] {
        let mut cached = prime_tall(case);
        let mut uncached = prime_tall(case);
        uncached.drop_wheel_preview();
        assert_eq!(cached.history.len(), 10, "{case:?}");
        let mut display = Parser::new(TALL_ROWS, TALL_COLS, 0);
        display.process(&tall_frame(10, 10, case));
        assert_tall_rows(display.screen(), 10, 10, case);

        let first = cached.key(WHEEL_UP);
        assert_eq!(first, uncached.key(WHEEL_UP), "{case:?}");
        assert!(!first.is_empty(), "{case:?}");
        display.process(&first);
        assert_tall_rows(display.screen(), 9, 10, case);

        for _ in 0..4 {
            let step = cached.key(WHEEL_UP);
            assert_eq!(step, uncached.key(WHEEL_UP), "{case:?}");
            display.process(&step);
        }
        assert_tall_rows(display.screen(), 5, 10, case);

        let back = cached.key(WHEEL_DOWN);
        assert_eq!(back, uncached.key(WHEEL_DOWN), "{case:?}");
        display.process(&back);
        assert_tall_rows(display.screen(), 6, 10, case);

        let restored = cached.expire(later);
        assert_eq!(restored, uncached.expire(later), "{case:?}");
        display.process(&restored);
        assert_tall_rows(display.screen(), 10, 10, case);

        display.process(&cached.screen(&tall_frame(9, 11, case)));
        uncached.screen(&tall_frame(9, 11, case));
        uncached.drop_wheel_preview();
        assert_tall_rows(display.screen(), 9, 11, case);
        let down = cached.key(WHEEL_DOWN);
        assert_eq!(down, uncached.key(WHEEL_DOWN), "{case:?}");
        assert!(!down.is_empty(), "{case:?}");
        display.process(&down);
        assert_tall_rows(display.screen(), 10, 11, case);
    }
}

#[test]
fn scroll_preview_tracks_original_extreme_across_reversed_ack() {
    let case = EdgeCase::Both;

    let mut p = prime_tall(case);
    let mut display = Parser::new(TALL_ROWS, TALL_COLS, 0);
    display.process(&tall_frame(10, 10, case));
    for _ in 0..3 {
        display.process(&p.key(WHEEL_UP));
    }
    display.process(&p.key(WHEEL_DOWN));
    assert_tall_rows(display.screen(), 8, 10, case);
    assert_eq!(p.scroll, 2);
    assert_eq!(p.outstanding, 3);

    display.process(&p.screen(&tall_frame(7, 11, case)));
    assert_tall_rows(display.screen(), 8, 11, case);
    assert_eq!(p.scroll, -1);
    assert_eq!(p.outstanding, 0);
    assert!(p.painted_wheel());

    display.process(&p.screen(&tall_frame(8, 12, case)));
    assert_tall_rows(display.screen(), 8, 12, case);
    assert!(!p.painted_wheel());
    assert_eq!(p.scroll, 0);
    assert_eq!(p.outstanding, 0);
    display.process(&p.key(WHEEL_UP));
    assert_tall_rows(display.screen(), 7, 12, case);

    let mut p = prime_tall(case);
    let mut display = Parser::new(TALL_ROWS, TALL_COLS, 0);
    display.process(&tall_frame(10, 10, case));
    for _ in 0..3 {
        display.process(&p.key(WHEEL_UP));
    }
    display.process(&p.key(WHEEL_DOWN));
    display.process(&p.screen(&tall_frame(8, 11, case)));
    assert_tall_rows(display.screen(), 8, 11, case);
    assert_eq!(p.scroll, 0);
    assert_eq!(p.outstanding, 1);
    assert_eq!(p.painted_scroll, None);
    assert!(p.painted_wheel());

    display.process(&p.screen(&tall_frame(7, 12, case)));
    assert_tall_rows(display.screen(), 8, 12, case);
    assert_eq!(p.scroll, -1);

    display.process(&p.screen(&tall_frame(8, 13, case)));
    assert_tall_rows(display.screen(), 8, 13, case);
    assert!(!p.painted_wheel());
    assert_eq!(p.scroll, 0);
    assert_eq!(p.outstanding, 0);
    display.process(&p.key(WHEEL_UP));
    assert_tall_rows(display.screen(), 7, 13, case);

    let mut p = prime_tall(case);
    let mut display = Parser::new(TALL_ROWS, TALL_COLS, 0);
    display.process(&tall_frame(10, 10, case));
    for _ in 0..3 {
        display.process(&p.key(WHEEL_UP));
    }
    display.process(&p.key(WHEEL_DOWN));
    display.process(&p.screen(&tall_frame(8, 11, case)));
    assert_eq!(p.painted_scroll, None);
    assert_eq!(p.outstanding, 1);
    display.process(&p.key(WHEEL_UP));
    assert_tall_rows(display.screen(), 7, 11, case);
}

#[test]
fn in_place_last_three_keeps_history_wheel_restore_and_clears() {
    let later = Instant::now() + Duration::from_secs(1);
    let mut p = prime_tall(EdgeCase::Both);
    assert_eq!(p.history.len(), 10);
    let mut edited = tall_lines(10, 10, EdgeCase::Both);
    let n = edited.len();
    edited[n - 3] = "EDIT0".into();
    edited[n - 2] = "EDIT1".into();
    edited[n - 1] = "EDIT2".into();
    let mut display = Parser::new(TALL_ROWS, TALL_COLS, 0);
    display.process(&p.screen(&tall_frame_from(&edited)));
    assert_eq!(p.history.len(), 10);
    assert_tall(display.screen(), &edited);
    for _ in 0..5 {
        display.process(&p.key(WHEEL_UP));
    }
    assert_eq!(cells(display.screen(), 0, 0, TALL_COLS).trim(), "HEADER");
    assert_eq!(cells(display.screen(), 1, 0, TALL_COLS).trim(), "LINE05");
    assert_eq!(cells(display.screen(), 2, 0, TALL_COLS).trim(), "LINE06");
    display.process(&p.expire(later));
    assert_tall(display.screen(), &edited);
    let unrelated: Vec<String> = (0..26).map(|i| format!("OTHER{i:02}")).collect();
    display.process(&p.screen(&tall_frame_from(&unrelated)));
    assert_eq!(p.history.len(), 0);
    display.process(&p.key(WHEEL_UP));
    let shown = display.screen().contents();
    assert!(shown.contains("OTHER00"), "{shown}");
    assert!(!shown.contains("LINE05"), "{shown}");
    assert!(!shown.contains("EDIT0"), "{shown}");
}

#[test]
fn dual_header_triple_status_wheel_reverse_and_status_keeps_future() {
    let later = Instant::now() + Duration::from_secs(1);
    let mut p = Preview::new(Agent::named("codex").unwrap(), "auto", TALL_ROWS, TALL_COLS);
    for k in 0..=10 {
        p.screen(&tall_frame_from(&tall_band(k, k)));
    }
    assert_eq!(p.history.len(), 10);
    let mut display = Parser::new(TALL_ROWS, TALL_COLS, 0);
    display.process(&tall_frame_from(&tall_band(10, 10)));
    display.process(&p.key(WHEEL_UP));
    assert_tall(display.screen(), &tall_band(9, 10));
    display.process(&p.key(WHEEL_DOWN));
    assert_tall(display.screen(), &tall_band(10, 10));
    display.process(&p.expire(later));
    assert_tall(display.screen(), &tall_band(10, 10));
    display.process(&p.screen(&tall_frame_from(&tall_band(9, 11))));
    assert_eq!(p.future.len(), 1);
    assert_tall(display.screen(), &tall_band(9, 11));
    display.process(&p.screen(&tall_frame_from(&tall_band(9, 12))));
    assert_eq!(p.future.len(), 1);
    assert_tall(display.screen(), &tall_band(9, 12));
    display.process(&p.key(WHEEL_DOWN));
    assert_tall(display.screen(), &tall_band(10, 12));
}

#[test]
fn mismatched_and_blocked_remote_never_show_stale_or_secret() {
    let mut p = Preview::new(Agent::named("codex").unwrap(), "auto", 10, 80);
    let mut display = Parser::new(10, 80, 0);
    for i in 0..=5 {
        display.process(&p.screen(&test_cached_rows_frame(i)));
    }
    display.process(&p.key(b"\x1b[<64;1;1M"));
    assert!(test_cached_has_row(&display.screen().contents(), 4));
    let fresh = transcript_frame("FRESH-TOP", "FRESH-BOT");
    display.process(&p.screen(&fresh));
    let shown = display.screen().contents();
    assert!(
        shown.contains("FRESH-TOP") && shown.contains("FRESH-BOT"),
        "{shown}"
    );
    assert!(
        !test_cached_has_row(&shown, 4) && !test_cached_has_row(&shown, 5),
        "{shown}"
    );
    display.process(&p.key(b"\x1b[<64;1;1M"));
    let after = display.screen().contents();
    assert!(
        after.contains("FRESH-TOP") && after.contains("FRESH-BOT"),
        "{after}"
    );
    assert!(!test_cached_has_row(&after, 4), "{after}");

    let mut p = Preview::new(Agent::named("codex").unwrap(), "auto", 10, 80);
    let mut display = Parser::new(10, 80, 0);
    for i in 0..=5 {
        display.process(&p.screen(&test_cached_rows_frame(i)));
    }
    display.process(&p.key(b"\x1b[<64;1;1M"));
    let blocked = transcript_frame("password: example", "TOP-SECRET-TOKEN");
    display.process(&p.screen(&blocked));
    let before = display.screen().contents();
    assert!(before.contains("password: example"), "{before}");
    let out = p.key(b"\x1b[<64;1;1M");
    assert!(out.is_empty(), "{}", String::from_utf8_lossy(&out));
    display.process(&out);
    assert_eq!(display.screen().contents(), before);
    assert!(
        !before.contains("ROW0004") && !before.contains("ROW0005"),
        "{before}"
    );
}

#[test]
fn auto_previews_extended_scripts_and_rejects_marks_and_bidi() {
    let samples = [
        "français",
        "Straße",
        "¿Qué?",
        "ação",
        "Привет",
        "Україна",
        "κόσμος",
        "tiếng Việt",
        "สวัสดี",
        "กิ้",
        "e\u{0302}\u{0301}",
    ];
    for agent in ["codex", "claude", "agy"] {
        for sample in samples {
            let mut p = Preview::new(Agent::named(agent).unwrap(), "auto", 10, 80);
            let mut display = Parser::new(10, 80, 0);
            display.process(&p.screen(&prompt(agent, "")));
            for b in sample.as_bytes() {
                display.process(&p.key(&[*b]));
            }
            let end = 2 + sample.width() as u16;
            assert_eq!(
                cells(display.screen(), 3, 2, end),
                sample,
                "{agent} {sample}"
            );
            assert_eq!(
                display.screen().cursor_position(),
                (3, end),
                "{agent} {sample}"
            );
            let echo = prompt(agent, sample);
            display.process(&p.screen(&echo[..echo.len() / 2]));
            assert!(
                display.screen().contents().matches(sample).count() <= 1,
                "{agent} {sample}"
            );
            display.process(&p.screen(&echo[echo.len() / 2..]));
            assert_eq!(
                cells(display.screen(), 3, 2, end),
                sample,
                "{agent} {sample}"
            );
            assert_eq!(
                display.screen().contents().matches(sample).count(),
                1,
                "{agent} {sample}"
            );
            assert_eq!(
                display.screen().cursor_position(),
                (3, end),
                "{agent} {sample}"
            );
        }
    }
    for bad in [
        "\u{0e48}",
        "\u{0301}",
        "\u{202e}",
        "a\u{200e}b",
        "a\u{2066}b",
    ] {
        let mut p = Preview::new(Agent::named("codex").unwrap(), "auto", 10, 80);
        p.screen(&prompt("codex", ""));
        assert!(p.key(bad.as_bytes()).is_empty(), "{bad:?}");
    }
    for lang in ["en", "ko"] {
        let mut p = Preview::new(Agent::named("codex").unwrap(), lang, 10, 80);
        p.screen(&prompt("codex", ""));
        assert!(p.key("Привет".as_bytes()).is_empty(), "{lang}");
    }
}

#[test]
fn fragmented_cjk_preview_echo_and_language() {
    let mixed = "あア漢你體。ｶが";
    let end = 2 + mixed.width() as u16;
    for agent in ["codex", "claude", "agy"] {
        let mut p = Preview::new(Agent::named(agent).unwrap(), "auto", 10, 80);
        let mut display = Parser::new(10, 80, 0);
        display.process(&p.screen(&prompt(agent, "")));
        for b in mixed.as_bytes() {
            display.process(&p.key(&[*b]));
        }
        assert_eq!(cells(display.screen(), 3, 2, end), mixed, "{agent}");
        assert_eq!(display.screen().cursor_position(), (3, end), "{agent}");
        let echo = prompt(agent, mixed);
        display.process(&p.screen(&echo[..echo.len() / 2]));
        assert!(
            display.screen().contents().matches(mixed).count() <= 1,
            "{agent}"
        );
        display.process(&p.screen(&echo[echo.len() / 2..]));
        assert_eq!(cells(display.screen(), 3, 2, end), mixed, "{agent}");
        assert_eq!(
            display.screen().contents().matches(mixed).count(),
            1,
            "{agent}"
        );
        assert_eq!(display.screen().cursor_position(), (3, end), "{agent}");
    }
    for lang in ["en", "ko"] {
        let mut p = Preview::new(Agent::named("codex").unwrap(), lang, 10, 80);
        p.screen(&prompt("codex", ""));
        assert!(p.key("你".as_bytes()).is_empty(), "{lang}");
    }
    let mut p = Preview::new(Agent::named("codex").unwrap(), "auto", 10, 80);
    p.screen(&prompt("codex", ""));
    assert!(p.key("\u{3099}".as_bytes()).is_empty());
    p.screen(&prompt("codex", ""));
    assert!(p.key("か\u{3099}".as_bytes()).is_empty());
}

#[test]
fn wheel_preview_matches_uncached_styled_reverse_and_repeat() {
    let later = Instant::now() + Duration::from_secs(1);
    let (mut cached, mut uncached) = primed_cached_and_uncached();
    assert!(cached.wheel_preview.retained() > 0);
    assert!(cached.wheel_preview.retained() <= WHEEL_PREVIEW_LIMIT);
    assert_eq!(uncached.wheel_preview.retained(), 0);

    let mut display = Parser::new(10, 80, 0);
    display.process(&styled_transcript_frame("AAAA", "BBBB", "\x1b[31m"));
    display.process(&styled_transcript_frame("BBBB", "CCCC", "\x1b[1;32m"));
    let origin = screen_rows(display.screen(), 80);
    let cursor = display.screen().cursor_position();
    let attrs = display.screen().attributes_formatted();

    let first = cached.key(WHEEL_UP);
    assert_eq!(first, uncached.key(WHEEL_UP));
    assert!(!first.is_empty());
    display.process(&first);
    assert!(display.screen().contents().contains("AAAA"));
    let back = cached.key(WHEEL_DOWN);
    assert_eq!(back, uncached.key(WHEEL_DOWN));
    assert!(!back.is_empty());
    display.process(&back);
    let repeat = cached.key(WHEEL_UP);
    assert_eq!(repeat, uncached.key(WHEEL_UP));
    assert_eq!(repeat, first);
    display.process(&repeat);
    let restored = cached.expire(later);
    assert_eq!(restored, uncached.expire(later));
    display.process(&restored);
    assert_eq!(screen_rows(display.screen(), 80), origin);
    assert_eq!(display.screen().cursor_position(), cursor);
    assert_eq!(display.screen().attributes_formatted(), attrs);
}

#[test]
fn wheel_preview_matches_uncached_future_scroll() {
    let later = Instant::now() + Duration::from_secs(1);
    let mut cached = prime_styled("\x1b[31m", "\x1b[1;32m");
    cached.screen(&styled_transcript_frame("AAAA", "BBBB", "\x1b[31m"));
    let mut uncached = prime_styled("\x1b[31m", "\x1b[1;32m");
    uncached.screen(&styled_transcript_frame("AAAA", "BBBB", "\x1b[31m"));
    assert!(cached.wheel_preview.retained() > 0);
    uncached.drop_wheel_preview();
    let down = cached.key(WHEEL_DOWN);
    assert_eq!(down, uncached.key(WHEEL_DOWN));
    assert!(!down.is_empty());
    let mut display = Parser::new(10, 80, 0);
    display.process(&styled_transcript_frame("AAAA", "BBBB", "\x1b[31m"));
    let origin = screen_rows(display.screen(), 80);
    display.process(&down);
    assert!(display.screen().contents().contains("CCCC"));
    display.process(&cached.expire(later));
    assert_eq!(screen_rows(display.screen(), 80), origin);
}

#[test]
fn wheel_preview_clears_on_reset_and_block() {
    let mut p = prime_styled("\x1b[31m", "\x1b[1;32m");
    p.reset_input();
    assert_eq!(p.wheel_preview.retained(), 0);
    assert!(p.key(WHEEL_UP).is_empty());
    let mut p = prime_styled("\x1b[31m", "\x1b[1;32m");
    p.screen(b"\x1b[1;1HPIN:\x1b[4;3H");
    assert_eq!(p.wheel_preview.retained(), 0);
    assert!(p.key(WHEEL_UP).is_empty());
}

#[test]
fn wheel_preview_style_change_invalidates_and_restores() {
    let later = Instant::now() + Duration::from_secs(1);
    let mut p = prime_styled("\x1b[31m", "\x1b[1;32m");
    let mut display = Parser::new(10, 80, 0);
    display.process(&styled_transcript_frame("AAAA", "BBBB", "\x1b[31m"));
    display.process(&styled_transcript_frame("BBBB", "CCCC", "\x1b[1;32m"));
    let old = screen_rows(display.screen(), 80);
    display.process(&p.screen(&styled_transcript_frame("BBBB", "CCCC", "\x1b[34m")));
    assert_eq!(p.wheel_preview.retained(), 0);
    let before = screen_rows(display.screen(), 80);
    assert_ne!(before, old);
    display.process(&p.key(WHEEL_UP));
    display.process(&p.expire(later));
    assert_eq!(screen_rows(display.screen(), 80), before);
    assert_ne!(screen_rows(display.screen(), 80), old);
}

#[test]
fn wheel_preview_skips_no_motion_and_typing() {
    let mut p = prime_styled("\x1b[31m", "\x1b[1;32m");
    p.screen(&styled_transcript_frame("BBBB", "CCCC", "\x1b[1;32m"));
    assert_eq!(p.wheel_preview.retained(), 0);

    let mut p = Preview::new(Agent::named("codex").unwrap(), "auto", 10, 80);
    p.screen(&prompt("codex", ""));
    p.screen(&prompt("codex", "a"));
    assert_eq!(p.wheel_preview.retained(), 0);
    assert!(!p.key(b"x").is_empty());
    assert_eq!(p.wheel_preview.retained(), 0);
}

#[test]
fn wheel_preview_empty_first_diff_falls_back_for_restore() {
    let later = Instant::now() + Duration::from_secs(1);
    let setup = |p: &mut Preview| {
        p.screen(&transcript_frame("AAAA", "AAAA"));
        let row = p.transcript[0].clone();
        p.push_history(row);
        p.push_future_front(b"FUTURE-ROW".to_vec());
    };
    let mut cached = Preview::new(Agent::named("codex").unwrap(), "auto", 10, 80);
    setup(&mut cached);
    cached.prepare_wheel_preview();
    let mut uncached = Preview::new(Agent::named("codex").unwrap(), "auto", 10, 80);
    setup(&mut uncached);
    assert!(cached.wheel_preview.up.as_ref().is_some_and(Vec::is_empty));
    assert!(cached
        .wheel_preview
        .down
        .as_ref()
        .is_some_and(|b| !b.is_empty()));

    let mut display = Parser::new(10, 80, 0);
    display.process(&transcript_frame("AAAA", "AAAA"));
    let origin = screen_rows(display.screen(), 80);
    let cursor = display.screen().cursor_position();

    let first = cached.key(WHEEL_UP);
    assert_eq!(first, uncached.key(WHEEL_UP));
    assert!(cached.restore.is_empty());
    assert!(uncached.restore.is_empty());
    let back = cached.key(WHEEL_DOWN);
    assert_eq!(back, uncached.key(WHEEL_DOWN));
    let down = cached.key(WHEEL_DOWN);
    assert_eq!(down, uncached.key(WHEEL_DOWN));
    assert!(!down.is_empty());
    assert_eq!(cached.restore, uncached.restore);
    assert!(!cached.restore.is_empty());
    display.process(&down);
    let restored = cached.expire(later);
    assert_eq!(restored, uncached.expire(later));
    display.process(&restored);
    assert_eq!(screen_rows(display.screen(), 80), origin);
    assert_eq!(display.screen().cursor_position(), cursor);
}

fn primed_local() -> (Preview, Preview) {
    let mut cached = Preview::new(Agent::named("codex").unwrap(), "auto", 10, 80);
    cached.screen(&prompt("codex", "ab"));
    let mut uncached = Preview::new(Agent::named("codex").unwrap(), "auto", 10, 80);
    uncached.screen(&prompt("codex", "ab"));
    uncached.drop_local_preview();
    (cached, uncached)
}

#[test]
fn local_preview_matches_uncached_click_enter_type_backspace() {
    let later = Instant::now() + Duration::from_secs(1);
    let (mut cached, mut uncached) = primed_local();
    let click = cached.key(b"\x1b[<0;1;1M");
    assert_eq!(click, uncached.key(b"\x1b[<0;1;1M"));
    assert!(click.windows(4).any(|w| w == b"\x1b[7m"));
    assert_eq!(cached.restore, uncached.restore);
    assert_eq!(cached.expire(later), uncached.expire(later));

    let (mut cached, mut uncached) = primed_local();
    let typed = cached.key(b"x");
    assert_eq!(typed, uncached.key(b"x"));
    assert!(!typed.is_empty());
    assert_eq!(cached.restore, uncached.restore);

    let (mut cached, mut uncached) = primed_local();
    let back = cached.key(b"\x7f");
    assert_eq!(back, uncached.key(b"\x7f"));
    assert!(!back.is_empty());
    assert_eq!(cached.restore, uncached.restore);

    let (mut cached, mut uncached) = primed_local();
    assert_eq!(cached.key(b"z"), uncached.key(b"z"));
    let enter = cached.key(b"\r");
    assert_eq!(enter, uncached.key(b"\r"));
    assert!(enter.windows("↵".len()).any(|w| w == "↵".as_bytes()));
    assert_eq!(cached.restore, uncached.restore);
}

#[test]
fn local_preview_invalidates_on_screen_and_still_matches() {
    let later = Instant::now() + Duration::from_secs(1);
    let mut cached = Preview::new(Agent::named("codex").unwrap(), "auto", 10, 80);
    let mut uncached = Preview::new(Agent::named("codex").unwrap(), "auto", 10, 80);
    let mut display = Parser::new(10, 80, 0);
    display.process(&cached.screen(&styled_transcript_frame("AAAA", "BBBB", "\x1b[31m")));
    uncached.screen(&styled_transcript_frame("AAAA", "BBBB", "\x1b[31m"));
    let old = screen_rows(display.screen(), 80);
    display.process(&cached.screen(&styled_transcript_frame("AAAA", "BBBB", "\x1b[34m")));
    uncached.screen(&styled_transcript_frame("AAAA", "BBBB", "\x1b[34m"));
    uncached.drop_local_preview();
    let before = screen_rows(display.screen(), 80);
    assert_ne!(before, old);

    let click = cached.key(b"\x1b[<0;1;1M");
    assert_eq!(click, uncached.key(b"\x1b[<0;1;1M"));
    display.process(&click);
    let restored = cached.expire(later);
    assert_eq!(restored, uncached.expire(later));
    display.process(&restored);
    assert_eq!(screen_rows(display.screen(), 80), before);

    cached.screen(&prompt("codex", "ab"));
    uncached.screen(&prompt("codex", "ab"));
    uncached.drop_local_preview();
    assert_eq!(cached.key(b"x"), uncached.key(b"x"));
    cached.screen(&prompt("codex", "ab"));
    uncached.screen(&prompt("codex", "ab"));
    uncached.drop_local_preview();
    assert_eq!(cached.key(b"\x7f"), uncached.key(b"\x7f"));
    cached.screen(&prompt("codex", "ab"));
    uncached.screen(&prompt("codex", "ab"));
    uncached.drop_local_preview();
    assert_eq!(cached.key(b"z"), uncached.key(b"z"));
    assert_eq!(cached.key(b"\r"), uncached.key(b"\r"));
}

fn prime_rows() -> (Preview, Parser) {
    let mut p = Preview::new(Agent::named("codex").unwrap(), "auto", 10, 80);
    let mut display = Parser::new(10, 80, 0);
    for i in 0..=5 {
        display.process(&p.screen(&test_cached_rows_frame(i)));
    }
    (p, display)
}

fn away() -> &'static [u8] {
    b"\x1b[32;1Hdialog"
}

fn tall_display(lines: &[String]) -> Parser {
    let mut display = Parser::new(TALL_ROWS, TALL_COLS, 0);
    display.process(&tall_frame_from(lines));
    display
}

#[test]
fn navigation_keys_keep_scroll_cache() {
    for key in [
        "\x1b[A",
        "\x1bOB",
        "\t",
        "\x1b[Z",
        "\x1b",
        "\x1b[1;3D",
        "\x1bf",
        "\x1b[13;2u",
        "\x1b[200~a b\x1b[201~",
    ] {
        let case = EdgeCase::Header;
        let mut p = prime_tall(case);
        // The second key arrives before the remote repaints the prompt.
        p.key(key.as_bytes());
        p.key(key.as_bytes());
        assert!(p.key(WHEEL_UP).is_empty(), "{key:?}");
        p.screen(&tall_frame(10, 10, case));
        let mut display = tall_display(&tall_lines(10, 10, case));
        display.process(&p.key(WHEEL_UP));
        assert_tall_rows(display.screen(), 9, 10, case);
    }
}

#[test]
fn redrawing_keys_drop_scroll_cache() {
    for key in ["\x0f", "\x0c", "\x1b[6~", "\x1b\x0f", "\x1b[A\x0f"] {
        let mut p = prime_tall(EdgeCase::Header);
        p.key(key.as_bytes());
        assert!(p.history.is_empty(), "{key:?}");
        // The prompt is unrecognized until the next frame.
        let mut p = prime_tall(EdgeCase::Header);
        p.key(b"\t");
        p.key(key.as_bytes());
        assert!(p.history.is_empty(), "{key:?} after tab");
        for typed in ["x", "x\r"] {
            let mut p = prime_tall(EdgeCase::Header);
            p.key(typed.as_bytes());
            assert!(!p.history.is_empty(), "{typed:?}");
            p.key(key.as_bytes());
            assert!(p.history.is_empty(), "{key:?} after {typed:?}");
        }
    }
}

#[test]
fn scroll_cache_survives_a_dialog_when_most_rows_line_up() {
    let case = EdgeCase::Both;
    for (origin, frame) in [(10, 10), (10, 11), (13, 13), (8, 12)] {
        let mut p = prime_tall(case);
        p.screen(away());
        assert!(p.key(WHEEL_UP).is_empty());
        p.screen(&tall_frame(origin, frame, case));
        let mut display = tall_display(&tall_lines(origin, frame, case));
        display.process(&p.key(WHEEL_UP));
        assert_tall_rows(display.screen(), origin - 1, frame, case);
    }
}

#[test]
fn chance_edge_matches_after_a_dialog_never_paint_old_rows() {
    let edge = ["    }", "", "• Ran cargo test"].map(String::from);
    let rows = |from: usize, n: usize| (from..from + n).map(|i| format!("line {i}"));
    for shared in 1..=3 {
        let tail = &edge[..shared];
        for hidden in [away(), b"\x1b[6~".as_slice()] {
            let mut p = Preview::new(Agent::named("codex").unwrap(), "auto", TALL_ROWS, TALL_COLS);
            for from in 0..=10 {
                let mut lines: Vec<String> = rows(from, 26).collect();
                if from == 10 {
                    lines.truncate(26 - shared);
                    lines.extend_from_slice(tail);
                }
                p.screen(&tall_frame_from(&lines));
            }
            if hidden == away() {
                p.screen(hidden);
            } else {
                p.key(hidden);
            }
            let mut after = tail.to_vec();
            after.extend(rows(90, 26 - shared));
            p.screen(&tall_frame_from(&after));
            let mut display = tall_display(&after);
            display.process(&p.key(WHEEL_UP));
            assert_tall(display.screen(), &after);
        }
    }
}

#[test]
fn restyled_rows_after_a_dialog_drop_scroll_cache() {
    let lines = tall_lines(10, 10, EdgeCase::Header);
    let mut p = prime_tall(EdgeCase::Header);
    p.screen(away());
    let green: Vec<String> = lines.iter().map(|l| format!("\x1b[32m{l}\x1b[m")).collect();
    p.screen(&tall_frame_from(&green));
    assert!(p.history.is_empty());
}

#[test]
fn sensitive_text_during_a_gap_drops_scroll_cache() {
    let far = "\x1b[32;1HPIN:\x1b[2;1H";
    let hidden = format!("\x1b[?25l{far}");
    let steps: [&[&[u8]]; 3] = [
        &[b"s", hidden.as_bytes(), b"k", b"\t"],
        &[b"k", b"\t", b"s", hidden.as_bytes()],
        &[
            b"k",
            b"\x1b[A",
            b"k",
            b"\x1b[A",
            b"s",
            b"\x1b[2;1H\x1b[2KPIN:\x1b[28;3H",
        ],
    ];
    for (i, step) in steps.iter().enumerate() {
        let mut p = prime_tall(EdgeCase::Header);
        for pair in step.chunks(2) {
            if pair[0] == b"k" {
                p.key(pair[1]);
            } else {
                p.screen(pair[1]);
            }
        }
        assert!(p.history.is_empty(), "case {i}");
    }
    let mut p = prime_tall(EdgeCase::Header);
    p.key(b"password:");
    assert!(p.history.is_empty(), "typed label");
}

#[test]
fn sensitive_text_anywhere_in_an_unrecognized_screen_drops_scroll_cache() {
    // The first case hides the label far from a cursor that left the prompt.
    for change in ["\x1b[9;1HPIN:\x1b[2;1H", "\x1b[2;1HPIN:\x1b[4;3H"] {
        let (mut p, _) = prime_rows();
        p.screen(change.as_bytes());
        assert!(p.history.is_empty(), "{change:?}");
        assert!(p.lines.is_empty(), "{change:?}");
    }
}

#[test]
fn cache_losses_are_counted_by_reason_only_when_rows_were_cached() {
    let losses = |change: &dyn Fn(&mut Preview)| {
        let (mut p, _) = prime_rows();
        assert_eq!(p.take_losses(), [0; CACHE_LOSSES]);
        change(&mut p);
        change(&mut p);
        p.take_losses()
    };
    let taller = "\x1b[?2026h\x1b[2J\x1b[1;1HA\x1b[2;1HB\x1b[3;1HC\x1b[4;1H────────\x1b[6;1H────────\x1b[7;1H? for shortcuts\x1b[5;1H› \x1b[5;3H\x1b[?2026l";
    assert_eq!(
        losses(&|p| drop(p.screen(taller.as_bytes()))),
        [1, 0, 0, 0, 0]
    );
    assert_eq!(
        losses(&|p| drop(p.screen(&transcript_frame("FRESH-TOP", "FRESH-BOT")))),
        [0, 1, 0, 0, 0]
    );
    assert_eq!(
        losses(&|p| drop(p.screen(b"\x1b[9;1HPIN:\x1b[2;1H"))),
        [0, 0, 1, 0, 0]
    );
    assert_eq!(losses(&|p| p.reset_input()), [0, 0, 0, 1, 0]);
    assert_eq!(losses(&|p| drop(p.key(b"\x1b[A"))), [0; CACHE_LOSSES]);

    let (mut p, _) = prime_rows();
    let cached = p.history.len();
    for _ in 0..CACHE_ROWS + 2 - cached {
        p.push_history(b"x".to_vec());
    }
    assert_eq!(p.take_losses(), [0, 0, 0, 0, 2]);
}

// The shapes below follow Claude Code's fullscreen renderer: the cursor stays hidden, the
// composer shows an inverse cell, and only changed cells are redrawn.
const FULL_ROWS: u16 = 24;
const FULL_COLS: u16 = 60;
const BUTTON: &str = " Jump to bottom (click) ";

struct Fullscreen {
    top: usize,
    header: &'static str,
}

impl Fullscreen {
    fn paint(&self, composer: &str) -> Vec<u8> {
        let mut out = format!("\x1b[?2026h\x1b[?25l\x1b[2J\x1b[1;1H{}", self.header);
        for i in 0..14 {
            out.push_str(&format!("\x1b[{};1H  line {}", i + 2, self.top + i));
        }
        let rule = "─".repeat(FULL_COLS.into());
        out.push_str(&format!(
            "\x1b[17;1H* Working (1s)\x1b[18;1Hstatus\x1b[20;1H{rule}\x1b[21;1H❯\u{a0}{composer}\x1b[22;1H{rule}\
             \x1b[23;1H  bypass permissions on · 2 tasks\x1b[24;1H\x1b[21;3H\x1b[?2026l"
        ));
        out.into_bytes()
    }

    fn scroll(&mut self, up: bool, button: bool) -> Vec<u8> {
        self.top = if up { self.top - 1 } else { self.top + 1 };
        let (cmd, row, line) = if up {
            ("1T", 2, self.top)
        } else {
            ("1S", 15, self.top + 13)
        };
        // Scrolling carries the old button along, so the agent repaints that row.
        let mut tail = format!("\x1b[14;1H\x1b[K  line {}", self.top + 12);
        if button {
            tail.push_str(&format!("\x1b[15;20H\x1b[K{BUTTON}"));
        }
        format!(
            "\x1b[?2026h\x1b[H\x1b[2;15r\x1b[{cmd}\x1b[r\x1b[H\x1b[{row};1H\x1b[K  line {line}{tail}\x1b[24;1H\x1b[21;3H\x1b[?2026l"
        )
        .into_bytes()
    }
}

fn fullscreen() -> (Preview, Parser, Fullscreen) {
    let mut p = Preview::new(Agent::Claude, "auto", FULL_ROWS, FULL_COLS);
    let mut term = Parser::new(FULL_ROWS, FULL_COLS, 0);
    let view = Fullscreen {
        top: 100,
        header: "",
    };
    term.process(&p.screen(&view.paint("\x1b[7m \x1b[27m")));
    assert!(p.recognized());
    (p, term, view)
}

fn assert_restored(p: &Preview, term: &Parser) {
    assert!(!p.restoring());
    assert_eq!(
        term.screen().contents_formatted(),
        p.parser.screen().contents_formatted()
    );
}

fn band_rows(term: &Parser) -> Vec<String> {
    (1..14)
        .map(|r| cells(term.screen(), r, 0, FULL_COLS).trim_end().to_owned())
        .collect()
}

fn lines_from(top: usize) -> Vec<String> {
    (top..top + 13).map(|i| format!("  line {i}")).collect()
}

const UP: &[u8] = b"\x1b[<64;5;5M";
const DOWN: &[u8] = b"\x1b[<65;5;5M";

#[test]
fn drawn_cursor_typing_moves_the_inverse_cell_and_restores_exactly() {
    for composer in [
        "\x1b[7m \x1b[27m",
        "\x1b[7mM\x1b[27;2message the agent…\x1b[22m",
    ] {
        let mut p = Preview::new(Agent::Claude, "auto", FULL_ROWS, FULL_COLS);
        let mut term = Parser::new(FULL_ROWS, FULL_COLS, 0);
        let view = Fullscreen { top: 1, header: "" };
        term.process(&p.screen(&view.paint(composer)));
        assert!(p.recognized(), "{composer}");
        for key in ["h", "한", "i"] {
            term.process(&p.key(key.as_bytes()));
        }
        let s = term.screen();
        assert_eq!(cells(s, 20, 0, FULL_COLS).trim_end(), "❯\u{a0}h한i");
        assert!(s.cell(20, 6).unwrap().inverse());
        assert!(!s.cell(20, 5).unwrap().inverse());
        term.process(&p.key(b"\x7f"));
        let s = term.screen();
        assert_eq!(cells(s, 20, 0, FULL_COLS).trim_end(), "❯\u{a0}h한");
        assert!(s.cell(20, 5).unwrap().inverse());
        term.process(&p.clear());
        assert_restored(&p, &term);
    }
}

#[test]
fn drawn_cursor_inside_text_is_not_a_placeholder() {
    let view = Fullscreen { top: 1, header: "" };
    for composer in ["\x1b[7ma\x1b[27m", "\x1b[7ma\x1b[27mbc", "abc"] {
        let mut p = Preview::new(Agent::Claude, "auto", FULL_ROWS, FULL_COLS);
        p.screen(&view.paint(composer));
        assert!(!p.recognized(), "{composer}");
    }
}

#[test]
fn hidden_cursor_still_blocks_other_agents() {
    for agent in ["codex", "agy"] {
        let mut p = Preview::new(Agent::named(agent).unwrap(), "auto", 10, 80);
        let mut frame = b"\x1b[?25l".to_vec();
        frame.extend(prompt(agent, ""));
        p.screen(&frame);
        assert!(!p.recognized(), "{agent}");
    }
}

#[test]
fn drawn_cursor_prompt_returns_without_a_marker_repaint() {
    let (mut p, mut term, _) = fullscreen();
    term.process(&p.key(b"\x1b[200~"));
    term.process(&p.key(b"\x1b[200~"));
    assert!(!p.recognized());
    term.process(
        &p.screen(b"\x1b[?2026h\x1b[21;3H\x1b[7m \x1b[27m\x1b[24;1H\x1b[21;3H\x1b[?2026l"),
    );
    assert!(p.recognized());
    assert!(!p.key(b"a").is_empty());
}

#[test]
fn split_first_paint_recognizes_an_idle_composer() {
    let mut p = Preview::new(Agent::Codex, "auto", 10, 80);
    p.screen("\x1b[3;1H────────\x1b[4;1H› Ask Codex to do anything\x1b[4;3H".as_bytes());
    assert!(!p.recognized());
    p.screen("\x1b[5;1H────────\x1b[6;1H? for shortcuts\x1b[4;3H".as_bytes());
    assert!(p.recognized());
}

#[test]
fn declared_scroll_previews_the_rows_the_agent_shows_next() {
    let (mut p, mut term, mut view) = fullscreen();
    for _ in 0..5 {
        term.process(&p.screen(&view.scroll(false, false)));
    }
    assert_eq!(p.history.len(), 5);
    for i in 1..=4 {
        term.process(&p.key(UP));
        assert_eq!(band_rows(&term), lines_from(view.top - 1), "up {i}");
        term.process(&p.screen(&view.scroll(true, i > 1)));
        assert_restored(&p, &term);
        assert_eq!(band_rows(&term), lines_from(view.top), "up {i}");
    }
    assert_eq!((p.history.len(), p.future.len()), (1, 4));

    // The agent drops the first step after a quick change of direction.
    term.process(&p.key(DOWN));
    assert_eq!(band_rows(&term), lines_from(view.top));
    for i in 1..=2 {
        term.process(&p.key(DOWN));
        assert_eq!(band_rows(&term), lines_from(view.top + 1), "down {i}");
        term.process(&p.screen(&view.scroll(false, true)));
        assert_restored(&p, &term);
    }
    // A step back in the first direction counts, even right after the dropped one.
    term.process(&p.key(UP));
    assert_eq!(band_rows(&term), lines_from(view.top));
    term.process(&p.key(DOWN));
    assert_eq!(band_rows(&term), lines_from(view.top + 1));
}

#[test]
fn declared_scroll_survives_a_new_header_and_live_rows() {
    let (mut p, _, mut view) = fullscreen();
    for i in 0..4 {
        p.screen(&view.scroll(false, false));
        p.screen(format!("\x1b[1;1H\x1b[K❯ question {i}\x1b[7;1H\x1b[K  running {i}\x1b[17;1H* Working ({i}s)\x1b[21;3H").as_bytes());
    }
    assert_eq!(p.history.len(), 4);
    assert!(p.future.is_empty());
}

#[test]
fn declared_scroll_forgets_rows_when_the_edge_or_page_changes() {
    let (mut p, _, mut view) = fullscreen();
    p.screen(&view.scroll(false, false));
    p.screen(&view.scroll(false, false));
    assert_eq!(p.history.len(), 2);
    p.screen(b"\x1b[2;1H\x1b[K  edited\x1b[21;3H");
    assert_eq!(p.history.len(), 0);

    p.screen(&view.scroll(false, false));
    assert_eq!(p.history.len(), 1);
    let page = Fullscreen {
        top: 900,
        header: "",
    };
    p.screen(&page.paint("\x1b[7m \x1b[27m"));
    assert_eq!((p.history.len(), p.future.len()), (0, 0));
}

#[test]
fn best_shift_needs_one_clear_answer() {
    let rows = |r: std::ops::Range<usize>| r.map(|i| format!("L{i}")).collect::<Vec<_>>();
    assert_eq!(best_shift(&rows(0..12), &rows(0..12)), Some(0));
    assert_eq!(best_shift(&rows(0..12), &rows(4..16)), Some(4));
    assert_eq!(best_shift(&rows(4..16), &rows(0..12)), Some(-4));
    assert_eq!(best_shift(&rows(0..12), &rows(50..62)), None);
    assert_eq!(best_shift(&rows(0..12), &rows(10..22)), None);
    assert_eq!(best_shift(&rows(0..2), &rows(0..2)), None);
    let same = vec!["same".to_owned(); 12];
    assert_eq!(best_shift(&same, &same), None);
}

#[test]
fn keys_stay_unseen_until_the_composer_draws_its_cursor() {
    for composer in ["", "\x1b[2mMessage the agent…\x1b[22m"] {
        let mut p = Preview::new(Agent::Claude, "auto", FULL_ROWS, FULL_COLS);
        let mut term = Parser::new(FULL_ROWS, FULL_COLS, 0);
        let view = Fullscreen { top: 1, header: "" };
        term.process(&p.screen(&view.paint(composer)));
        assert!(p.recognized());
        for key in [b"a", b"b"] {
            assert!(p.key(key).is_empty());
        }
        let echo = |text: &str, col: u16| {
            format!("\x1b[?2026h\x1b[21;3H{text}\x1b[7m \x1b[27m\x1b[K\x1b[21;{col}H\x1b[?2026l")
        };
        term.process(&p.screen(echo("a", 4).as_bytes()));
        assert!(p.key(b"c").is_empty());
        term.process(&p.screen(echo("abc", 6).as_bytes()));
        term.process(&p.key(b"d"));
        let row = cells(term.screen(), 20, 0, FULL_COLS);
        assert_eq!(row.trim_end(), "❯\u{a0}abcd");
    }
}

#[test]
fn moved_or_absurd_scroll_regions_are_safe() {
    let (mut p, _, _) = fullscreen();
    for region in ["2;8", "12;18", "2;18", "65535;5", "5;2", "1;65535", "0;0"] {
        p.screen(
            format!("\x1b[{region}r\x1b[1S\x1b[r\x1b[13;1H\x1b[K{region}\x1b[21;3H").as_bytes(),
        );
        p.key(UP);
        p.key(DOWN);
    }
    let view = Fullscreen { top: 1, header: "" };
    p.screen(&view.paint("\x1b[7m \x1b[27m"));
    assert!(p.recognized());
}

#[test]
fn resize_forgets_a_pending_scroll_region() {
    let (mut p, _, _) = fullscreen();
    p.screen(b"\x1b[?2026h\x1b[2;8r\x1b[1S\x1b[r");
    p.resize(FULL_ROWS, FULL_COLS);
    assert!(p.frame.scrolled.is_none());
}

#[test]
fn rows_that_look_the_same_match_however_they_were_written() {
    let same = |a: &str, b: &str| same_look(a.as_bytes(), b.as_bytes(), 20);
    assert!(same("a b", "a\x1b[Cb"));
    assert!(same("a   b  ", "a\x1b[3Cb"));
    assert!(same("\x1b[31ma b", "\x1b[31ma\x1b[Cb"));
    assert!(same("한 글", "한\x1b[C글"));
    assert!(!same("a b", "a c"));
    assert!(!same("a", "\x1b[31ma"));
    assert!(!same("a", "\x1b[2ma"));
    assert!(!same("\x1b[44ma b", "\x1b[44ma\x1b[Cb"));
    assert!(!same("\x1b[4ma b", "\x1b[4ma\x1b[Cb"));
    assert!(!same("\x1b[7ma b", "\x1b[7ma\x1b[Cb"));
}

#[test]
fn declared_scroll_keeps_rows_the_agent_rewrites_with_skipped_cells() {
    let (mut p, mut term, mut view) = fullscreen();
    for _ in 0..5 {
        term.process(&p.screen(&view.scroll(false, false)));
    }
    let skipped = |frame: Vec<u8>| {
        let text = String::from_utf8(frame).unwrap();
        text.replace("line ", "line\x1b[C").into_bytes()
    };
    for i in 1..=5 {
        term.process(&p.key(UP));
        assert_eq!(band_rows(&term), lines_from(view.top - 1), "up {i}");
        term.process(&p.screen(&skipped(view.scroll(true, false))));
        assert_restored(&p, &term);
    }
    assert_eq!((p.history.len(), p.future.len()), (0, 5));
}

#[test]
fn korean_echo_counts_edits_across_partial_redraw_and_backspace() {
    let mut p = Preview::new(Agent::Codex, "auto", 10, 80);
    let mut display = Parser::new(10, 80, 0);
    display.process(&p.screen(&prompt("codex", "")));
    for byte in "한글".as_bytes() {
        display.process(&p.key(&[*byte]));
    }
    display.process(&p.screen(&prompt("codex", "한")));
    assert!(display.screen().contents().contains("한글"));
    assert_eq!(p.pending.keys, "글");
    display.process(&p.key(b"\x7f"));
    display.process(&p.key("국".as_bytes()));
    display.process(&p.screen(&prompt("codex", "한국")));
    assert!(display.screen().contents().contains("한국"));
    assert!(p.pending.keys.is_empty());
    assert_eq!(
        session_stats(),
        "confirmed_edits=4 unmatched_edits=0 expired_overlays=0"
    );
}

#[test]
fn expired_overlay_can_still_match_and_sensitive_repaint_drops_pending() {
    let mut p = Preview::new(Agent::Codex, "auto", 10, 80);
    let mut display = Parser::new(10, 80, 0);
    display.process(&p.screen(&prompt("codex", "")));
    display.process(&p.key("한".as_bytes()));
    let deadline = p.deadline().unwrap();
    display.process(&p.expire(deadline));
    assert!(p.expire(deadline).is_empty());
    assert!(!display.screen().contents().contains("한"));
    display.process(&p.screen(&prompt("codex", "한")));
    display.process(&p.key(b"x"));
    display.process(&p.screen(&prompt("codex", "한y")));
    display.process(&p.key(b"z"));
    assert_eq!(p.pending.keys, "z");
    display.process(&p.screen(&prompt("codex", "Password: ")));
    assert!(p.pending.keys.is_empty());
    assert!(p.key("글".as_bytes()).is_empty());
    assert!(!display.screen().contents().contains("한yz"));
    assert_eq!(
        session_stats(),
        "confirmed_edits=1 unmatched_edits=1 expired_overlays=1"
    );
}
