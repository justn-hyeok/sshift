import { View, div } from "gpui-kit";
import { v_flex, h_flex, InputState, Input } from "gpui-base";
import { checking, exec, hc, home, theme, props, closeOverlay, appHome } from "herdr";

const alias = /^[a-zA-Z0-9][a-zA-Z0-9_.-]{0,62}$/;
const terminal = /^t[a-zA-Z0-9]{1,32}$/;
const attachmentId = /^[0-9a-f]{32}$/;
const via = '"$HOME/.local/bin/sshift" herdr ';
const folder = host => home() + "/.config/sshift/" + host + ".tabs";
const agents = ["codex", "claude-code", "claude", "agy"];
const ttl = 15 * 60 * 1000;
const limit = 4;

const quote = value => "'" + String(value).replace(/'/g, "'\\''") + "'";

const bundledBin = () => {
  if (typeof appHome !== "function") return "";
  const root = appHome();
  return typeof root === "string" && root.startsWith("/") ? root + "/mods/sshift/bin/sshift" : "";
};

const hostFromTarget = target => {
  if (typeof target !== "string") return null;
  const bin = bundledBin();
  const prefixes = [via, bin ? quote(bin) + " herdr " : ""];
  for (const prefix of prefixes) {
    if (!prefix || !target.startsWith(prefix)) continue;
    const host = target.slice(prefix.length);
    if (alias.test(host)) return host;
  }
  return null;
};

const prefixOf = async () => {
  const bin = bundledBin();
  if (!bin) return via;
  let file;
  let link;
  try {
    file = await exec("/bin/test", ["-e", bin]);
    link = await exec("/bin/test", ["-L", bin]);
  } catch {
    throw Error("내장 sshift 상태를 확인할 수 없습니다. 설치를 복구하세요.");
  }
  if (!file || !link || typeof file.code !== "number" || typeof link.code !== "number") {
    throw Error("내장 sshift 상태를 확인할 수 없습니다. 설치를 복구하세요.");
  }
  if (file.code === 1 && link.code === 1) return via;
  if (link.code === 0) throw Error("내장 sshift가 심볼릭 링크입니다. 실제 파일로 설치하세요.");
  if (file.code !== 0 || link.code !== 1) throw Error("내장 sshift 상태를 확인할 수 없습니다. 설치를 복구하세요.");
  let ver;
  try {
    ver = await exec(bin, ["--version"]);
  } catch {
    throw Error("내장 sshift를 실행할 수 없습니다. 설치를 복구하세요.");
  }
  if (!ver || ver.code !== 0 || typeof ver.stdout !== "string" || !ver.stdout.startsWith("sshift ")) {
    throw Error("내장 sshift --version 응답이 올바르지 않습니다. 설치를 복구하세요.");
  }
  return quote(bin) + " herdr ";
};

const parse = text => {
  try { return JSON.parse(text); } catch { return null; }
};

const recognize = info => {
  if (!info || typeof info !== "object" || Array.isArray(info)) return { app: null, pid: null };
  let pid = null;
  if (info.foreground !== undefined && info.foreground !== null) {
    const fg = info.foreground;
    if (typeof fg !== "object" || Array.isArray(fg)) return { app: null, pid: null };
    if (typeof fg.name !== "string" || fg.name.trim().length === 0) return { app: null, pid: null };
    if (fg.pid !== undefined && fg.pid !== null) {
      if (!Number.isSafeInteger(fg.pid) || fg.pid <= 0) return { app: null, pid: null };
      pid = fg.pid;
    }
    return { app: fg.name, pid };
  }
  const statusApp = info.status?.app;
  if (statusApp !== undefined && statusApp !== null) {
    if (typeof statusApp !== "string") return { app: null, pid: null };
    return { app: statusApp || null, pid };
  }
  const first = Array.isArray(info.argv) ? info.argv[0] : null;
  if (typeof first !== "string" || !first) return { app: null, pid: null };
  const base = first.split("/").pop();
  return { app: base || null, pid };
};

const eachLimit = async (items, max, fn) => {
  const results = new Array(items.length);
  let next = 0;
  const worker = async () => {
    while (true) {
      const index = next++;
      if (index >= items.length) return;
      results[index] = await fn(items[index], index);
    }
  };
  await Promise.all(Array.from({ length: Math.min(max, items.length) }, worker));
  return results;
};

const fileState = async path => {
  const state = await exec("/usr/bin/stat", ["-f", "%Fm %z %HT", path]);
  if (!state || state.code !== 0 || typeof state.stdout !== "string") return false;
  const [modified, size, ...type] = state.stdout.trim().split(" ");
  const age = Date.now() - Math.floor(Number(modified) * 1000);
  return type.join(" ") === "Regular File" && size === "0" && Number.isFinite(age) && age >= 0 && age < ttl;
};

const fileExists = async path => {
  const state = await exec("/usr/bin/stat", ["-f", "%Fm %z %HT", path]);
  return Boolean(state) && state.code === 0;
};

const emptyRegular = async path => {
  const state = await exec("/usr/bin/stat", ["-f", "%z %HT", path]);
  if (!state || state.code !== 0 || typeof state.stdout !== "string") return false;
  return state.stdout.trim() === "0 Regular File";
};

const readAttachment = async preview => {
  const open = preview + ".open";
  const state = await exec("/usr/bin/stat", ["-f", "%z %HT", open]);
  if (!state || state.code !== 0 || typeof state.stdout !== "string") return null;
  if (state.stdout.trim() !== "32 Regular File") return null;
  const body = await exec("/bin/cat", [open]);
  if (!body || body.code !== 0 || typeof body.stdout !== "string") return null;
  return attachmentId.test(body.stdout) ? body.stdout : null;
};

const tabGrantPath = (preview, id) => {
  if (typeof preview !== "string" || typeof id !== "string" || !attachmentId.test(id)) return null;
  return preview + "." + id + ".tab";
};

const prepareTarget = async (host, path) => {
  if (!alias.test(host)) throw Error("머신 별칭이 올바르지 않습니다.");
  const dir = folder(host);
  const made = await exec("/bin/mkdir", ["-p", "-m", "700", dir]);
  if (made.code) throw Error("예측 설정 폴더를 만들지 못했습니다.");
  const dirLink = await exec("/bin/test", ["-L", dir]);
  if (dirLink.code !== 1) throw Error("설정 폴더를 확인할 수 없습니다.");
  const link = await exec("/bin/test", ["-L", path]);
  if (link.code !== 1) throw Error("설정 파일을 확인할 수 없습니다.");
};

const targetPath = item => {
  if (!item || typeof item.host !== "string" || !alias.test(item.host)) return null;
  if (typeof item.id !== "string" || !terminal.test(item.id)) return null;
  if (!Number.isSafeInteger(item.createdMs) || item.createdMs <= 0) return null;
  return folder(item.host) + "/" + item.id + "-" + item.createdMs + ".preview";
};

const bulkEligible = item => Boolean(item) && item.live === true && item.supported === true &&
  agents.includes(item.app) && typeof item.machine === "string" && typeof item.target === "string" &&
  item.address === item.machine + "/" + item.id && Boolean(targetPath(item)) && item.tabEnabled !== true;

const canOfferTab = item => Boolean(item) && item.live === true && item.supported === true &&
  agents.includes(item.app) && typeof item.machine === "string" && typeof item.target === "string" &&
  item.address === item.machine + "/" + item.id && Boolean(targetPath(item)) &&
  typeof item.attachment === "string" && attachmentId.test(item.attachment) &&
  item.enabled !== true && item.tabEnabled !== true;

export default class Sshift extends View {
  init(_props, cx) {
    this.hosts = [];
    this.machines = [];
    this.message = "";
    this.input = InputState.new({ placeholder: "SSH 별칭 (예: home)" });
    this.input.on("submit", (_, cx) => this.add(cx));
    if (!checking()) this.update(cx);
  }

  runWrite(fn) {
    const locked = (this.writes || Promise.resolve()).then(fn, fn);
    this.writes = locked.then(() => undefined, () => undefined);
    return locked;
  }

  update(cx, action, revoke = false) {
    if (this.busy && !revoke) return;
    const request = this.request = (this.request || 0) + 1;
    this.busy = true;
    this.message = "";
    cx.notify();
    cx.spawn(async cx => {
      try {
        if (action) await action(request);
        if (request !== this.request) return;
        const machinesRes = await hc(["machine", "ls", "--json"]);
        if (request !== this.request) return;
        if (!machinesRes || machinesRes.code) throw Error("머신 목록을 불러오지 못했습니다.");
        const machineData = parse(machinesRes.stdout);
        if (!machineData || !Array.isArray(machineData.machines)) throw Error("머신 목록 형식이 올바르지 않습니다.");
        const liveRes = await hc(["ls", "--json"]);
        if (request !== this.request) return;
        if (!liveRes || liveRes.code) throw Error("터미널 목록을 불러오지 못했습니다.");
        const liveData = parse(liveRes.stdout);
        if (!liveData || !Array.isArray(liveData.terminals)) throw Error("터미널 목록 형식이 올바르지 않습니다.");
        const terminals = liveData.terminals;
        const foundMachines = [];
        const byName = new Map();
        const byHost = new Set();
        for (const m of machineData.machines) {
          if (!m || typeof m.name !== "string" || typeof m.target !== "string" || !m.via) continue;
          const host = hostFromTarget(m.target);
          if (!host || byName.has(m.name)) continue;
          const row = { name: m.name, host, target: m.target, speedPath: folder(host) + "/speed.disabled", logPath: folder(host) + "/speed.log" };
          byName.set(m.name, row);
          if (byHost.has(host)) continue;
          foundMachines.push(row);
          byHost.add(host);
        }
        const machineRows = await eachLimit(foundMachines, limit, async row => {
          if (request !== this.request) return null;
          const speedEnabled = !(await fileExists(row.speedPath));
          if (request !== this.request) return null;
          return { ...row, speedEnabled };
        });
        if (request !== this.request) return;
        const candidates = [];
        for (const t of terminals) {
          if (!t || typeof t.address !== "string" || t.state !== "live") continue;
          const [machine, id] = t.address.split("/");
          if (!byName.has(machine) || !id || !terminal.test(id)) continue;
          candidates.push({ machine, host: byName.get(machine).host, target: byName.get(machine).target, address: t.address, id });
        }
        const results = await eachLimit(candidates, limit, async c => {
          if (request !== this.request) return null;
          const result = await hc(["get", c.address, "--json"]);
          if (request !== this.request) return null;
          if (!result || result.code) return null;
          const info = parse(result.stdout);
          if (!info || info.address !== c.address || info.state !== "live") return null;
          if (!Number.isSafeInteger(info.created_ms) || info.created_ms <= 0) return null;
          const { app, pid } = recognize(info);
          const path = folder(c.host) + "/" + c.id + "-" + info.created_ms + ".preview";
          const enabled = await fileState(path);
          if (request !== this.request) return null;
          const attachment = await readAttachment(path);
          if (request !== this.request) return null;
          let tabEnabled = false;
          if (attachment) {
            const tab = tabGrantPath(path, attachment);
            tabEnabled = Boolean(tab) && await emptyRegular(tab);
            if (request !== this.request) return null;
          }
          const supported = agents.includes(app);
          if (!enabled && !tabEnabled && !supported) return null;
          return {
            host: c.host, machine: c.machine, target: c.target, address: c.address, id: c.id,
            createdMs: info.created_ms, app: app || "셸", supported, live: true, foregroundPid: pid,
            path, enabled, tabEnabled, attachment,
            name: c.address + " · " + (app || "셸"),
          };
        });
        if (request !== this.request) return;
        this.machines = machineRows.filter(Boolean);
        this.hosts = results.filter(Boolean);
      } catch (error) {
        if (request === this.request) this.message = String(error?.message || error);
      } finally {
        if (request === this.request) this.busy = false;
        cx.notify();
      }
    });
  }

  add(cx) {
    const host = this.input.value().trim();
    this.update(cx, async request => {
      if (!alias.test(host)) throw Error("SSH 설정에 등록된 별칭을 입력하세요.");
      if (request !== this.request) return;
      const machines = await hc(["machine", "ls", "--json"]);
      if (request !== this.request) return;
      if (machines.code) throw Error("머신 목록을 읽지 못했습니다.");
      const data = parse(machines.stdout);
      if (!data || !Array.isArray(data.machines)) throw Error("머신 목록 형식이 올바르지 않습니다.");
      if (data.machines.some(m => hostFromTarget(m && m.target) === host)) throw Error("이미 추가한 머신입니다.");
      const prefix = await prefixOf();
      if (request !== this.request) return;
      const r = await hc(["machine", "add", "--name", "sshift-" + host,
        "--via", prefix + host, "--session", "sshift", "--json"]);
      if (r.code) throw Error("연결 실패 · SSH 접속과 원격 hc 설치 상태를 확인하세요.");
      this.input.set_value("");
    });
  }

  toggle(item, cx) {
    const remove = Boolean(item.enabled) || Boolean(item.tabEnabled);
    this.update(cx, async request => {
      let host;
      let path;
      if (item.host && item.id && Number.isSafeInteger(item.createdMs)) {
        if (!alias.test(item.host) || !terminal.test(item.id) || item.createdMs <= 0) throw Error("대상을 확인할 수 없습니다.");
        host = item.host;
        path = folder(host) + "/" + item.id + "-" + item.createdMs + ".preview";
      } else {
        throw Error("대상을 확인할 수 없습니다.");
      }
      let tab = null;
      if (typeof item.attachment === "string") {
        if (!attachmentId.test(item.attachment)) throw Error("대상을 확인할 수 없습니다.");
        tab = tabGrantPath(path, item.attachment);
        if (!tab) throw Error("대상을 확인할 수 없습니다.");
      } else if (item.tabEnabled) {
        throw Error("대상을 확인할 수 없습니다.");
      }
      if (remove) {
        const result = await this.runWrite(async () => {
          const r = await exec("/bin/rm", ["-f", path]);
          if (r.code || !tab) return r;
          return exec("/bin/rm", ["-f", tab]);
        });
        if (result.code) throw Error("예측 설정을 취소하지 못했습니다.");
      } else {
        if (!agents.includes(item.app)) throw Error("지원하지 않는 탭입니다.");
        const result = await this.runWrite(async () => {
          if (request !== this.request) return "stale";
          if (tab && await emptyRegular(tab)) return "overlap";
          await prepareTarget(host, path);
          if (request !== this.request) return "stale";
          const r = await exec("/usr/bin/touch", [path]);
          return r.code ? "error" : "ok";
        });
        if (result === "stale") return;
        if (result === "overlap") throw Error("이미 다른 방식으로 허용된 탭입니다.");
        if (result !== "ok") throw Error("예측 설정을 저장하지 못했습니다.");
      }
    }, remove);
  }

  grantTab(item, cx) {
    this.update(cx, async request => {
      if (!item || typeof item.attachment !== "string" || !attachmentId.test(item.attachment)) {
        throw Error("대상을 확인할 수 없습니다.");
      }
      if (!canOfferTab(item)) throw Error("지원하지 않는 탭입니다.");
      const path = targetPath(item);
      const tab = tabGrantPath(path, item.attachment);
      if (!path || !tab) throw Error("대상을 확인할 수 없습니다.");
      const ctx = await this.loadActiveLive(request);
      if (ctx === "stale" || request !== this.request) return;
      const checked = await this.revalidateTab(item, request, ctx.active, ctx.live, path, tab);
      if (checked === "stale" || request !== this.request) return;
      if (!checked || !checked.ready) throw Error(checked && checked.error ? checked.error : "대상을 확인할 수 없습니다.");
      const written = await this.writeTab(checked, request);
      if (written === "stale" || request !== this.request) return;
      if (written !== "ok") throw Error(written);
    });
  }

  bulkGrant(cx) {
    if (this.busy) return;
    const targets = this.hosts.filter(bulkEligible).map(item => ({ ...item }));
    if (!targets.length) return;
    this.update(cx, async request => {
      const ctx = await this.loadActiveLive(request);
      if (ctx === "stale" || request !== this.request) return;
      const { active, live } = ctx;
      const checked = await eachLimit(targets, limit, target => this.revalidate(target, request, active, live));
      if (request !== this.request) return;
      let ok = 0;
      const failures = [];
      for (const outcome of checked) {
        if (!outcome || outcome === "stale") continue;
        if (!outcome.ready) {
          failures.push(outcome.error);
          continue;
        }
        const written = await this.writeGrant(outcome, request);
        if (written === "stale" || request !== this.request) return;
        if (written === "ok") ok++;
        else failures.push(written);
      }
      if (request === this.request) {
        this.message = `15분 허용 ${ok}개 완료` + (failures.length ? ` · 실패 ${failures.length}개 (${failures[0]})` : "");
      }
    });
  }

  async loadActiveLive(request) {
    const machinesRes = await hc(["machine", "ls", "--json"]);
    if (request !== this.request) return "stale";
    if (!machinesRes || machinesRes.code) throw Error("머신 목록을 불러오지 못했습니다.");
    const machineData = parse(machinesRes.stdout);
    if (!machineData || !Array.isArray(machineData.machines)) throw Error("머신 목록 형식이 올바르지 않습니다.");
    const active = new Map();
    for (const m of machineData.machines) {
      if (m && typeof m.name === "string" && m.via && typeof m.target === "string") active.set(m.name, m.target);
    }
    const liveRes = await hc(["ls", "--json"]);
    if (request !== this.request) return "stale";
    if (!liveRes || liveRes.code) throw Error("터미널 목록을 불러오지 못했습니다.");
    const liveData = parse(liveRes.stdout);
    if (!liveData || !Array.isArray(liveData.terminals)) throw Error("터미널 목록 형식이 올바르지 않습니다.");
    const live = new Set();
    for (const t of liveData.terminals) {
      if (t && typeof t.address === "string" && t.state === "live") live.add(t.address);
    }
    return { active, live };
  }

  async revalidate(item, request, active, live) {
    if (!bulkEligible(item)) return { error: "지원하지 않는 탭입니다." };
    const path = targetPath(item);
    if (!path) return { error: "대상을 확인할 수 없습니다." };
    try {
      if (request !== this.request) return "stale";
      if (!active || active.get(item.machine) !== item.target) return { error: "머신 연결이 변경되었습니다." };
      if (!live || !live.has(item.address)) return { error: "탭이 종료되었습니다." };
      if (request !== this.request) return "stale";
      const infoRes = await hc(["get", item.address, "--json"]);
      if (request !== this.request) return "stale";
      if (!infoRes || infoRes.code) return { error: "탭 정보를 확인하지 못했습니다." };
      const info = parse(infoRes.stdout);
      if (!info || info.address !== item.address || info.state !== "live") return { error: "탭이 종료되었습니다." };
      if (info.created_ms !== item.createdMs) return { error: "탭 생성 정보가 변경되었습니다." };
      const { app, pid } = recognize(info);
      if (!agents.includes(app) || app !== item.app) return { error: "앱 정보가 변경되었습니다." };
      const storedPid = item.foregroundPid ?? null;
      const currentPid = pid ?? null;
      if ((storedPid !== null || currentPid !== null) && storedPid !== currentPid) {
        return { error: "포그라운드 프로세스가 변경되었습니다." };
      }
      if (request !== this.request) return "stale";
      return { ready: true, item, path };
    } catch (error) {
      return { error: String(error?.message || error) };
    }
  }

  async revalidateTab(item, request, active, live, path, tab) {
    if (!canOfferTab(item)) return { error: "지원하지 않는 탭입니다." };
    if (!path || !tab || tab !== tabGrantPath(path, item.attachment)) return { error: "대상을 확인할 수 없습니다." };
    try {
      const base = await this.revalidate(item, request, active, live);
      if (!base || base === "stale" || !base.ready) return base;
      if (base.path !== path) return { error: "대상을 확인할 수 없습니다." };
      if (request !== this.request) return "stale";
      const attachment = await readAttachment(path);
      if (request !== this.request) return "stale";
      if (attachment !== item.attachment) return { error: "연결이 변경되었습니다." };
      return { ready: true, item, path, tab };
    } catch (error) {
      return { error: String(error?.message || error) };
    }
  }

  async writeGrant(checked, request) {
    const { item, path } = checked;
    return this.runWrite(async () => {
      if (request !== this.request) return "stale";
      if (item.path && item.path !== path) return "대상을 확인할 수 없습니다.";
      const tab = typeof item.attachment === "string" ? tabGrantPath(path, item.attachment) : null;
      if (tab && await emptyRegular(tab)) return "닫을 때까지 허용된 탭입니다.";
      try {
        await prepareTarget(item.host, path);
      } catch (error) {
        return String(error?.message || error);
      }
      if (request !== this.request) return "stale";
      const result = await exec("/usr/bin/touch", [path]);
      if (result.code) return "예측 설정을 저장하지 못했습니다.";
      return "ok";
    });
  }

  async writeTab(checked, request) {
    const { item, path, tab } = checked;
    return this.runWrite(async () => {
      if (request !== this.request) return "stale";
      if (!tab || tab !== tabGrantPath(path, item.attachment)) return "대상을 확인할 수 없습니다.";
      if (item.path && item.path !== path) return "대상을 확인할 수 없습니다.";
      const attachment = await readAttachment(path);
      if (request !== this.request) return "stale";
      if (attachment !== item.attachment) return "연결이 변경되었습니다.";
      if (await fileState(path)) return "이미 다른 방식으로 허용된 탭입니다.";
      const existed = await emptyRegular(tab);
      if (request !== this.request) return "stale";
      try {
        await prepareTarget(item.host, tab);
      } catch (error) {
        return String(error?.message || error);
      }
      const drop = async () => {
        if (!existed) await exec("/bin/rm", ["-f", tab]);
      };
      if (request !== this.request) {
        await drop();
        return "stale";
      }
      const result = await exec("/usr/bin/touch", [tab]);
      if (request !== this.request) {
        await drop();
        return "stale";
      }
      if (result.code) return "예측 설정을 저장하지 못했습니다.";
      return "ok";
    });
  }

  toggleSpeed(machine, cx) {
    const disable = Boolean(machine.speedEnabled);
    this.update(cx, async request => {
      if (!machine || typeof machine.host !== "string" || !alias.test(machine.host)) throw Error("머신 별칭이 올바르지 않습니다.");
      const host = machine.host;
      const path = folder(host) + "/speed.disabled";
      if (disable) {
        const result = await this.runWrite(async () => {
          if (request !== this.request) return "stale";
          await prepareTarget(host, path);
          if (request !== this.request) return "stale";
          const r = await exec("/usr/bin/touch", [path]);
          return r.code ? "error" : "ok";
        });
        if (result === "stale") return;
        if (result !== "ok") throw Error("속도 로그 설정을 저장하지 못했습니다.");
      } else {
        const result = await this.runWrite(() => exec("/bin/rm", ["-f", path]));
        if (result.code) throw Error("속도 로그 설정을 취소하지 못했습니다.");
      }
    }, disable);
  }

  render() {
    const t = theme();
    const button = (id, label, click, active) => div().id(id).rounded(7).px(12).py(7)
      .text_size(12).font_medium().bg(active ? t.solid : t.hover)
      .text_color(active ? t.solid_foreground : t.foreground)
      .cursor_pointer().hover(s => s.opacity(0.8)).on_click((_, cx) => click(cx)).child(label);
    const note = text => div().text_size(12).line_height("18px").text_color(t.muted).child(text);
    const machines = this.machines || [];
    const hosts = this.hosts || [];
    const eligible = hosts.filter(bulkEligible).length;
    const machineRows = machines.map(m => v_flex().gap(2)
      .child(h_flex().items_center().gap(8)
        .child(div().flex_1().text_size(13).child(m.host))
        .child(button("speed-" + m.host, m.speedEnabled ? "속도 로그 끄기" : "속도 로그 켜기", cx => this.toggleSpeed(m, cx), m.speedEnabled)))
      .child(note(m.logPath + " · 로컬 일반 텍스트")));
    const hostRows = hosts.map(m => {
      const active = Boolean(m.enabled || m.tabEnabled);
      const label = m.name + (m.tabEnabled ? " · 닫을 때까지" : "");
      let row = h_flex().items_center().gap(6).flex_wrap()
        .child(div().flex_1().min_w_0().text_size(13).child(label));
      if (this.busy && !active) return row.child(note("확인 중…"));
      if (active) return row.child(button(m.name, "허용 취소", cx => this.toggle(m, cx), true));
      row = row.child(button(m.name, "15분 허용", cx => this.toggle(m, cx), false));
      if (canOfferTab(m)) {
        row = row.child(button(m.name + "-until", "닫을 때까지 허용", cx => this.grantTab(m, cx), false));
      }
      return row;
    });
    return v_flex().w_full().p(20).gap(12).bg(t.popover).text_color(t.foreground)
      .child(h_flex().items_center()
        .child(div().flex_1().font_semibold().text_size(16).child("sshift  ·  입력 예측"))
        .child(button("close", "닫기", () => closeOverlay(props().overlay))))
      .child(note("기본은 원격 화면만 표시합니다. 탭별로 15분 또는 닫을 때까지 예측을 허용할 수 있습니다. 짧은 연결 끊김은 120초 안에 같은 터미널과 같은 프로세스로 다시 연결하면 이어집니다. 탭을 닫거나 허용을 취소하면 해제 상태가 유지됩니다."))
      .child(h_flex().items_center().gap(8)
        .child(Input.new(this.input).flex_1().h(34).px(10).rounded(7).border_1()
          .border_color(t.border).bg(t.background).text_color(t.foreground).text_size(13))
        .child(button("add", this.busy ? "확인 중…" : "머신 추가", cx => this.add(cx), true)))
      .when(Boolean(this.message), el => el.child(div().text_size(12).child(this.message)))
      .when(eligible > 0, el => el.child(h_flex().items_center().gap(8)
        .child(div().flex_1().text_size(12).text_color(t.muted).child("현재 탭 " + eligible + "개 · 15분 허용"))
        .child(button("bulk", this.busy ? "확인 중…" : "현재 탭 전체 15분 허용", cx => this.bulkGrant(cx), !this.busy))))
      .when(!this.busy && !hosts.length, el => el.child(note("sshift 머신에서 Codex, Claude Code 또는 agy를 열어주세요.")))
      .when(machines.length > 0, el => el.child(v_flex().id("machines").max_h(130).overflow_y_scroll().gap(8).children(machineRows)))
      .child(v_flex().id("hosts").max_h(210).overflow_y_scroll().gap(8).children(hostRows))
      .child(note("목록은 허용 상태를 표시합니다. 셸에서 앱을 시작했다면 탭을 다시 연결하세요. 비밀번호나 토큰을 입력하기 전에 허용을 취소하세요."));
  }
}
