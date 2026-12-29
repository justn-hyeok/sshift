use crate::{agents::Agent, prediction::Preview};
use std::io::{self, IsTerminal};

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
    #[test]
    fn synthetic_prompts() {
        assert_eq!(super::run(), 0);
    }
}
