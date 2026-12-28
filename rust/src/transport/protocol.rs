//! Herdr generation 1 framing, channel lifetime and display credit.
use crate::agents::Agent;
use crate::prediction::{Preview, CACHE_LOSSES};
use crate::security::{permit_path, permitted, Until};
use serde_json::Value;
use std::collections::{HashMap, VecDeque};
use std::io::{self, ErrorKind};
use std::path::PathBuf;
use std::time::{Duration, Instant};

const DATA: u8 = 0;
const CREDIT: u8 = 1;
const CLOSE: u8 = 2;
const RESIZE: u8 = 3;
const LIMIT: usize = 16 << 20;
const STREAM: usize = 64 << 10;
pub(super) const INCOMING_BATCH: usize = 8;
pub(super) const LOCAL_LIMIT: usize = 256 * 1024;
pub(super) const REMOTE_LIMIT: usize = 256 * 1024;
pub(super) const PREVIEW_RESERVE: usize = 16 * 1024;
pub(super) type Queue = VecDeque<u8>;

struct Raw {
    remaining: usize,
    deferred: Queue,
}

fn send(out: &mut Queue, ch: u32, kind: u8, data: &[u8]) {
    out.extend(ch.to_le_bytes());
    out.push_back(kind);
    out.extend((data.len() as u32).to_le_bytes());
    out.extend(data);
}

fn identical_complete_next(rest: &[u8], ch: u32, data: &[u8]) -> bool {
    let rest = rest.get(..STREAM).unwrap_or(rest);
    if rest.len() < 9 {
        return false;
    }
    let n = u32::from_le_bytes(rest[5..9].try_into().unwrap()) as usize;
    n <= STREAM
        && rest.len() >= 9 + n
        && u32::from_le_bytes(rest[..4].try_into().unwrap()) == ch
        && rest[4] == DATA
        && &rest[9..9 + n] == data
}

fn local_writes<'a>(raw: &'a mut Option<Raw>, local: &'a mut Queue) -> &'a mut Queue {
    match raw {
        Some(raw) => &mut raw.deferred,
        None => local,
    }
}

struct View {
    permit: Option<PathBuf>,
    until: Option<Until>,
    agent: Agent,
    pids: Option<(u32, u32)>,
    rows: u16,
    cols: u16,
    preview: Option<Preview>,
    enabled: bool,
    extra: u64,
    first_paint: bool,
    held: Option<(Instant, Vec<u8>, usize)>,
}

impl View {
    fn resize(&mut self) {
        if !(3..=512).contains(&self.rows)
            || !(4..=1024).contains(&self.cols)
            || usize::from(self.rows) * usize::from(self.cols) > 131072
        {
            self.preview = None;
        } else if let Some(p) = &mut self.preview {
            p.resize(self.rows, self.cols);
        } else {
            self.preview = Some(Preview::new(self.agent, "auto", self.rows, self.cols));
        }
    }

    fn refresh(&mut self, out: &mut Queue, ch: u32) {
        let enabled =
            permitted(self.permit.as_deref()) || self.until.as_ref().is_some_and(Until::granted);
        if enabled != self.enabled {
            self.clear(out, ch);
            if let Some(p) = &mut self.preview {
                p.reset_input();
            }
            self.enabled = enabled;
        }
    }

    fn display(&mut self, out: &mut Queue, ch: u32, data: &[u8], original: usize) {
        self.extra += data.len().saturating_sub(original) as u64;
        for chunk in data.chunks(LIMIT) {
            send(out, ch, DATA, chunk);
        }
    }

    fn flush_snapshot(&mut self, out: &mut Queue, ch: u32) {
        if let Some((_, bytes, original)) = self.held.take() {
            self.display(out, ch, &bytes, original);
            self.first_paint = false;
        }
    }

    fn clear(&mut self, out: &mut Queue, ch: u32) {
        self.flush_snapshot(out, ch);
        if let Some(p) = &mut self.preview {
            let restore = p.clear();
            self.display(out, ch, &restore, 0);
        }
    }
}

#[derive(Default)]
pub(super) struct Link {
    requests: HashMap<String, (u16, u16, bool)>,
    views: HashMap<u32, View>,
    pub(super) local: Queue,
    pub(super) remote: Queue,
    base: Option<PathBuf>,
    next_scan: Option<Instant>,
    framed: [bool; 2],
    hello_id: Option<Value>,
    continuation: Option<(u32, usize)>,
    raw: Option<Raw>,
    pending: bool,
    frames: [u64; 9],
    passed: u64,
    local_input: u64,
    local_control: u64,
}

impl Link {
    pub(super) fn new(base: Option<PathBuf>) -> Self {
        Self {
            base,
            ..Self::default()
        }
    }

    pub(super) fn flush_snapshots(&mut self) {
        let out = local_writes(&mut self.raw, &mut self.local);
        for (&ch, view) in &mut self.views {
            view.flush_snapshot(out, ch);
        }
    }

    fn control(&mut self, incoming: bool, data: &[u8]) -> Option<()> {
        // Large control payloads (e.g. file listings) do not need inspection.
        if data.len() > 1 << 20 || (incoming && self.requests.is_empty()) {
            return None;
        }
        let m: Value = serde_json::from_slice(data).ok()?;
        let id = m.get("id")?;
        if !(id.is_u64() || id.as_str().is_some_and(|s| s.len() <= 128)) {
            return None;
        }
        let id = id.to_string();
        if !incoming {
            self.requests.remove(&id);
            let args = &m["params"];
            if m["method"] == "terminal.attach"
                && self.requests.len() < 1024
                && matches!(args.get("observe"), None | Some(Value::Bool(false)))
            {
                let rows = args["rows"].as_u64()?.try_into().ok()?;
                let cols = args["cols"].as_u64()?.try_into().ok()?;
                let resumed = args.get("resumed") == Some(&Value::Bool(true));
                self.requests.insert(id, (rows, cols, resumed));
            }
            return Some(());
        }
        let (rows, cols, resumed) = self.requests.remove(&id)?;
        let result = &m["result"];
        let ch = u32::try_from(result["channel"].as_u64()?).ok()?;
        if ch == 0
            || self.views.len() >= 128
            || self.views.contains_key(&ch)
            || !m["error"].is_null()
        {
            return None;
        }
        let terminal = &result["terminal"];
        let recognized = recognize(terminal);
        let pids = recognized.and_then(|agent| resume_key(terminal, agent));
        let want = match (resumed, recognized, pids) {
            (true, Some(agent), Some((terminal, foreground))) => {
                Some((agent_name(agent), terminal, foreground))
            }
            _ => None,
        };
        let permit = permit_path(self.base.as_deref(), terminal);
        let until = permit.as_ref().and_then(|p| {
            if self
                .views
                .values()
                .any(|v| v.until.is_some() && v.permit.as_ref() == Some(p))
            {
                None
            } else {
                Until::claim(p, want)
            }
        });
        let agent = recognized?;
        let mut view = View {
            permit,
            until,
            agent,
            pids,
            rows,
            cols,
            preview: None,
            enabled: false,
            extra: 0,
            first_paint: true,
            held: None,
        };
        view.resize();
        self.views.insert(ch, view);
        Some(())
    }

    pub(super) fn take_local_counts(&mut self) -> (u64, u64) {
        (
            std::mem::take(&mut self.local_input),
            std::mem::take(&mut self.local_control),
        )
    }

    pub(super) fn take_passed(&mut self) -> u64 {
        std::mem::take(&mut self.passed)
    }

    pub(super) fn take_losses(&mut self) -> [u64; CACHE_LOSSES] {
        let mut total = [0u64; CACHE_LOSSES];
        for p in self.views.values_mut().filter_map(|v| v.preview.as_mut()) {
            for (dst, src) in total.iter_mut().zip(p.take_losses()) {
                *dst = dst.saturating_add(src);
            }
        }
        total
    }

    pub(super) fn take_frames(&mut self) -> [u64; 9] {
        std::mem::take(&mut self.frames)
    }

    fn frame(&mut self, incoming: bool, ch: u32, kind: u8, data: &[u8]) {
        self.frame_defer(incoming, ch, kind, data, &[]);
    }

    fn frame_defer(&mut self, incoming: bool, ch: u32, kind: u8, data: &[u8], next: &[u8]) {
        // Count complete local frames before any credit adjustment or preview decision.
        let input = !incoming && ch != 0 && kind == DATA && !data.is_empty();
        if input {
            self.local_input = self.local_input.saturating_add(1);
        } else if !incoming && (ch == 0 || kind != DATA) {
            self.local_control = self.local_control.saturating_add(1);
        }
        {
            let out = local_writes(&mut self.raw, &mut self.local);
            if incoming && kind != DATA && kind != CREDIT {
                if let Some(view) = self.views.get_mut(&ch) {
                    view.flush_snapshot(out, ch);
                }
            }
            if kind == DATA {
                if let Some(view) = self.views.get_mut(&ch) {
                    view.refresh(out, ch);
                }
            }
        }
        if kind == CLOSE {
            self.views.remove(&ch);
        }
        let dest = if incoming {
            &mut self.local
        } else {
            &mut self.remote
        };
        if ch == 0 {
            send(dest, ch, kind, data);
            if kind == DATA {
                self.control(incoming, data);
            }
            return;
        }
        let Some(view) = self.views.get_mut(&ch) else {
            if input {
                self.passed = self.passed.saturating_add(1);
            }
            return send(dest, ch, kind, data);
        };
        if !incoming && kind == CREDIT && data.len() == 4 && view.extra > 0 {
            // The viewer credits previews too. Only the balance belongs to SSH.
            let n = u32::from_le_bytes(data.try_into().unwrap());
            let local = view.extra.min(n as u64);
            view.extra -= local;
            if n as u64 > local {
                send(dest, ch, CREDIT, &(n - local as u32).to_le_bytes());
            }
            return;
        }
        if kind == DATA && !data.is_empty() {
            if let Some(p) = &mut view.preview {
                if !view.enabled {
                    // Keep remote context across grants. Never parse denied keystrokes.
                    if incoming {
                        p.observe(data);
                    } else {
                        self.frames[0] = self.frames[0].saturating_add(1);
                    }
                    return send(dest, ch, kind, data);
                }
                if incoming {
                    let restoring = p.restoring();
                    let rendered = p.screen(data);
                    // Hold viewer output across a first Codex paint, a split
                    // wheel repaint or a synchronized repaint that undoes the
                    // preview. Parse immediately; never hold keys or non-sync data.
                    let room =
                        view.held.as_ref().map_or(0, |(_, b, _)| b.len()) + rendered.len() <= 65536;
                    if room
                        && ((view.first_paint && view.agent == Agent::Codex && p.synchronizing())
                            || (p.painted_wheel() && p.incomplete())
                            || (p.synchronizing() && (restoring || view.held.is_some())))
                    {
                        let (_, bytes, original) = view.held.get_or_insert_with(|| {
                            (Instant::now() + Duration::from_millis(120), Vec::new(), 0)
                        });
                        bytes.extend(rendered);
                        *original = original.saturating_add(data.len());
                        return;
                    }
                    view.first_paint = false;
                    if let Some((_, mut bytes, original)) = view.held.take() {
                        bytes.extend(rendered);
                        view.display(
                            &mut self.local,
                            ch,
                            &bytes,
                            original.saturating_add(data.len()),
                        );
                    } else {
                        view.display(&mut self.local, ch, &rendered, data.len());
                    }
                } else {
                    send(&mut self.remote, ch, kind, data);
                    self.frames[1] = self.frames[1].saturating_add(1);
                    if self.raw.is_some()
                        || self.pending
                        || self.local.len() + PREVIEW_RESERVE >= LOCAL_LIMIT
                    {
                        let restore = p.clear();
                        p.reset_input();
                        let out = local_writes(&mut self.raw, &mut self.local);
                        view.flush_snapshot(out, ch);
                        if !restore.is_empty() {
                            view.display(out, ch, &restore, 0);
                        }
                        return;
                    }
                    let paint = !(Preview::complete_sgr_wheel(data)
                        && identical_complete_next(next, ch, data));
                    let preview = p.count_key_paint(data, &mut self.frames, paint);
                    view.display(&mut self.local, ch, &preview, 0);
                }
                return;
            }
        }
        send(dest, ch, kind, data);
        if kind == RESIZE && data.len() == 4 {
            let cols = u16::from_le_bytes([data[0], data[1]]);
            let rows = u16::from_le_bytes([data[2], data[3]]);
            if (cols, rows) == (view.cols, view.rows) {
                return;
            }
            view.clear(local_writes(&mut self.raw, &mut self.local), ch);
            view.cols = cols;
            view.rows = rows;
            view.resize();
        }
    }

    pub(super) fn tick(&mut self, now: Instant, mut next: Instant) -> Instant {
        // Check the active channel on every data frame. Scan idle channels only once per second.
        let scan = self.next_scan.is_none_or(|deadline| now >= deadline);
        if scan {
            self.next_scan = Some(now + Duration::from_secs(1));
        }
        if let Some(deadline) = self.next_scan {
            next = next.min(deadline);
        }
        let out = local_writes(&mut self.raw, &mut self.local);
        for (&ch, view) in &mut self.views {
            if let Some((deadline, ..)) = view.held {
                if deadline <= now {
                    view.flush_snapshot(out, ch);
                } else {
                    next = next.min(deadline);
                }
            }
            if scan {
                view.refresh(out, ch);
            }
            if let Some(deadline) = view.preview.as_ref().and_then(Preview::deadline) {
                if deadline <= now {
                    view.flush_snapshot(out, ch);
                    if let Some(p) = &mut view.preview {
                        let restore = p.expire(now);
                        view.display(out, ch, &restore, 0);
                    }
                } else {
                    next = next.min(deadline)
                }
            }
        }
        next
    }

    fn flood(&mut self, ch: u32) {
        let Some(view) = self.views.get_mut(&ch) else {
            return;
        };
        view.refresh(&mut self.local, ch);
        if let Some(p) = &mut view.preview {
            let restore = p.clear();
            p.reset_input();
            view.flush_snapshot(&mut self.local, ch);
            if !restore.is_empty() {
                view.display(&mut self.local, ch, &restore, 0);
            }
        } else {
            view.flush_snapshot(&mut self.local, ch);
        }
    }

    fn feed(&mut self, ch: u32, data: &[u8], last: bool) {
        if last {
            self.frame(true, ch, DATA, data);
            return;
        }
        if data.is_empty() {
            return;
        }
        if let Some(view) = self.views.get_mut(&ch) {
            view.refresh(&mut self.local, ch);
            if let Some(p) = &mut view.preview {
                p.observe(data);
            }
        }
        send(&mut self.local, ch, DATA, data);
    }

    pub(super) fn pending(&self) -> bool {
        self.pending
    }

    pub(super) fn complete(&self) -> bool {
        !self.pending && self.continuation.is_none() && self.raw.is_none()
    }

    pub(super) fn park_grants(&mut self) {
        for view in self.views.values_mut() {
            let Some((terminal, foreground)) = view.pids else {
                continue;
            };
            let Some(until) = view.until.as_mut() else {
                continue;
            };
            until.park(agent_name(view.agent), terminal, foreground);
        }
    }

    pub(super) fn parse(&mut self, incoming: bool, buf: &mut Vec<u8>) -> io::Result<()> {
        let mut off = 0;
        self.parse_from(incoming, buf, &mut off, usize::MAX)?;
        if off == buf.len() {
            buf.clear();
        } else if off > 0 {
            buf.drain(..off);
        }
        Ok(())
    }

    pub(super) fn parse_incoming(&mut self, buf: &[u8], off: &mut usize) -> io::Result<()> {
        self.parse_from(true, buf, off, INCOMING_BATCH)
    }

    fn parse_from(
        &mut self,
        incoming: bool,
        buf: &[u8],
        off: &mut usize,
        max_frames: usize,
    ) -> io::Result<()> {
        if incoming {
            self.pending = false;
        }
        let mut rest = &buf[*off..];
        let side = usize::from(incoming);
        let mut frames = 0;
        while !self.framed[side] {
            let Some(end) = rest.iter().position(|&b| b == b'\n') else {
                if rest.len() > 65536 {
                    return Err(io::Error::new(
                        ErrorKind::InvalidData,
                        "oversized Herdr hello",
                    ));
                }
                break;
            };
            let line = &rest[..=end];
            rest = &rest[end + 1..];
            // hc probes a new machine with an unframed hello before attaching.
            let (out, field) = if incoming {
                (&mut self.local, "result")
            } else {
                (&mut self.remote, "params")
            };
            out.extend(line);
            if let Ok(msg) = serde_json::from_slice::<Value>(line) {
                let framed = msg[field]["framed"] == true;
                if incoming {
                    self.framed[side] = framed;
                    if self
                        .hello_id
                        .as_ref()
                        .is_some_and(|id| msg.get("id") == Some(id))
                    {
                        self.framed[0] = framed;
                        self.hello_id = None;
                    }
                } else if framed && msg["method"] == "hello" {
                    // Clients can pipeline frames, but a rejected hello returns to JSON.
                    self.framed[side] = true;
                    self.hello_id = msg.get("id").cloned();
                }
            }
        }
        while self.framed[side] {
            if incoming {
                if let Some(raw) = &mut self.raw {
                    if rest.is_empty() {
                        break;
                    }
                    if frames >= max_frames {
                        self.pending = true;
                        break;
                    }
                    let n = rest.len().min(raw.remaining);
                    self.local.extend(&rest[..n]);
                    rest = &rest[n..];
                    raw.remaining -= n;
                    if raw.remaining == 0 {
                        // Keep local output after the raw frame so bytes never interleave.
                        self.local.append(&mut raw.deferred);
                        self.raw = None;
                        frames += 1;
                    }
                    continue;
                }
                if let Some((ch, left)) = self.continuation {
                    if rest.is_empty() {
                        break;
                    }
                    if frames >= max_frames {
                        self.pending = true;
                        break;
                    }
                    let n = rest.len().min(left);
                    let last = n == left;
                    self.feed(ch, &rest[..n], last);
                    rest = &rest[n..];
                    self.continuation = (!last).then_some((ch, left - n));
                    if last {
                        frames += 1;
                    }
                    continue;
                }
            }
            if rest.len() < 9 {
                break;
            }
            let n = u32::from_le_bytes(rest[5..9].try_into().unwrap()) as usize;
            if n > LIMIT {
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    "oversized Herdr frame",
                ));
            }
            let ch = u32::from_le_bytes(rest[..4].try_into().unwrap());
            let kind = rest[4];
            if incoming
                && kind == DATA
                && n > STREAM
                && self.views.get(&ch).is_some_and(|v| v.preview.is_some())
            {
                if frames >= max_frames {
                    self.pending = true;
                    break;
                }
                rest = &rest[9..];
                self.flood(ch);
                let take = rest.len().min(n);
                if take > 0 {
                    self.feed(ch, &rest[..take], take == n);
                    rest = &rest[take..];
                }
                if take < n {
                    self.continuation = Some((ch, n - take));
                } else {
                    frames += 1;
                }
                continue;
            }
            if incoming && kind == DATA && n > STREAM && ch != 0 && !self.views.contains_key(&ch) {
                if frames >= max_frames {
                    self.pending = true;
                    break;
                }
                self.local.extend(&rest[..9]);
                rest = &rest[9..];
                self.raw = Some(Raw {
                    remaining: n,
                    deferred: Queue::new(),
                });
                continue;
            }
            if rest.len() < n + 9 {
                break;
            }
            if incoming && frames >= max_frames {
                self.pending = true;
                break;
            }
            let data = &rest[9..9 + n];
            self.frame_defer(incoming, ch, kind, data, &rest[9 + n..]);
            rest = &rest[9 + n..];
            frames += 1;
        }
        *off = buf.len() - rest.len();
        Ok(())
    }
}

fn named_app(name: &str) -> Option<Agent> {
    Agent::named(if name == "claude-code" {
        "claude"
    } else {
        name
    })
}

fn agent_name(agent: Agent) -> &'static str {
    match agent {
        Agent::Codex => "codex",
        Agent::Claude => "claude",
        Agent::Agy => "agy",
    }
}

fn direct_agent(terminal: &Value) -> Option<Agent> {
    named_app(terminal["argv"][0].as_str()?.rsplit('/').next()?)
}

fn recognize(terminal: &Value) -> Option<Agent> {
    match terminal.get("foreground") {
        None | Some(Value::Null) => {}
        Some(fg) if fg.is_object() => match fg.get("name") {
            Some(Value::String(name)) if !name.is_empty() => return named_app(name),
            _ => return None,
        },
        Some(_) => return None,
    }
    match terminal["status"]["app"].as_str() {
        Some(app) => named_app(app),
        None => direct_agent(terminal),
    }
}

fn positive_pid(value: Option<&Value>) -> Option<u32> {
    u32::try_from(value?.as_u64()?).ok().filter(|pid| *pid > 0)
}

fn resume_key(terminal: &Value, agent: Agent) -> Option<(u32, u32)> {
    let term = positive_pid(terminal.get("pid"))?;
    match terminal.get("foreground") {
        None | Some(Value::Null) => (direct_agent(terminal) == Some(agent)).then_some((term, 0)),
        Some(fg) if fg.is_object() => match fg.get("name") {
            Some(Value::String(name)) if !name.is_empty() => {
                if named_app(name) != Some(agent) {
                    return None;
                }
                let foreground = positive_pid(fg.get("pid"))?;
                Some((term, foreground))
            }
            _ => None,
        },
        Some(_) => None,
    }
}

#[cfg(test)]
#[path = "herdr_tests.rs"]
mod tests;
