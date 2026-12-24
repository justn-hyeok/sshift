// Exercise the settings controller without touching live grants or terminals.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import vm from "node:vm";

const source = readFileSync(new URL("herdr/sshift/main.js", import.meta.url), "utf8");
const actions = [];
const Settings = vm.runInNewContext(
  source.replace(/^import .*;$/gm, "").replace("export default class Sshift", "(class Sshift") + ")",
  {
    View: class {},
    home: () => "/home/tester",
    appHome: () => "/home/tester/.config/herdr-app",
    hc: async () => ({code: 0, stdout: '{"machines":[],"terminals":[]}'}),
    exec: async (cmd, args) => { actions.push([cmd, ...args]); return {code: 0}; },
  },
);
const tasks = [];
const cx = {notify() {}, spawn(fn) { tasks.push(fn(cx)); }};
const settings = new Settings();
settings.update(cx);
settings.toggle({host: "home", id: "t1", createdMs: 123, enabled: true}, cx);
for (const task of tasks) await task;
assert.deepEqual(actions, [["/bin/rm", "-f", "/home/tester/.config/sshift/home.tabs/t1-123.preview"]]);

const HOME = "/home/tester";
const VIA = '"$HOME/.local/bin/sshift" herdr ';
const folder = host => HOME + "/.config/sshift/" + host + ".tabs";
const tick = () => new Promise(resolve => setTimeout(resolve, 0));

function loadSettings({ hcImpl, execImpl, appHome } = {}) {
  const execCalls = [];
  const hcCalls = [];
  let pending = [];
  const context = {
    View: class {},
    home: () => HOME,
    appHome: () => appHome ?? HOME + "/.config/herdr-app",
    hc: async (...args) => {
      const call = args.length === 1 && Array.isArray(args[0]) ? args[0] : args;
      hcCalls.push(call);
      return hcImpl ? hcImpl(...call) : {code: 0, stdout: '{"machines":[],"terminals":[]}'};
    },
    exec: async (cmd, args) => {
      execCalls.push([cmd, ...args]);
      return execImpl ? execImpl(cmd, args) : {code: 0};
    },
  };
  const Controller = vm.runInNewContext(
    source.replace(/^import .*;$/gm, "").replace("export default class Sshift", "(class Sshift") + ")",
    context,
  );
  const controller = new Controller();
  const localCx = {notify() {}, spawn(fn) { pending.push(fn(localCx)); }};
  const settle = async () => {
    while (pending.length) {
      const batch = pending;
      pending = [];
      await Promise.all(batch);
    }
  };
  return { controller, cx: localCx, execCalls, hcCalls, settle };
}

function makeBackend({ machines = [], terminals = [], enabled = new Set() } = {}) {
  const state = {
    machines: machines.map(m => ({ ...m })),
    terminals: terminals.map(t => ({ ...t })),
    enabled: new Set(enabled),
    gateGet: null,
    gateTouch: null,
  };
  const hcImpl = async (...args) => {
    if (args[0] === "machine" && args[1] === "ls") {
      return { code: 0, stdout: JSON.stringify({ machines: state.machines }) };
    }
    if (args[0] === "ls") {
      return { code: 0, stdout: JSON.stringify({ terminals: state.terminals.map(t => ({ address: t.address, state: t.state })) }) };
    }
    if (args[0] === "get") {
      const address = args[1];
      if (state.gateGet) await state.gateGet(address);
      const term = state.terminals.find(t => t.address === address);
      if (!term) return { code: 1 };
      const terminal = {
        address: term.address,
        state: term.state,
        created_ms: term.created_ms,
        status: "status" in term ? term.status : { app: term.app },
      };
      if ("argv" in term) terminal.argv = term.argv;
      if ("foreground" in term) terminal.foreground = term.foreground;
      return { code: 0, stdout: JSON.stringify(terminal) };
    }
    return { code: 1 };
  };
  const execImpl = async (cmd, args) => {
    if (cmd === "/usr/bin/stat") {
      const path = args[2];
      if (state.enabled.has(path)) {
        return { code: 0, stdout: Math.floor(Date.now() / 1000) + " 0 Regular File" };
      }
      return { code: 1 };
    }
    if (cmd === "/bin/test" && args[0] === "-L") return { code: 1 };
    if (cmd === "/usr/bin/touch") {
      if (state.gateTouch) await state.gateTouch(args[0]);
      state.enabled.add(args[0]);
      return { code: 0 };
    }
    if (cmd === "/bin/rm") {
      state.enabled.delete(args[1]);
      return { code: 0 };
    }
    return { code: 0 };
  };
  return { state, hcImpl, execImpl };
}

{
  const terminals = Array.from({ length: 10 }, (_, i) => ({
    address: "sm/t" + (i + 1),
    state: "live",
    created_ms: 100 + i,
    app: "codex",
  }));
  let inFlight = 0;
  let maxInFlight = 0;
  const gates = [];
  const backend = makeBackend({
    machines: [{ name: "sm", via: true, target: VIA + "home" }],
    terminals,
    enabled: new Set(),
  });
  backend.state.gateGet = async () => {
    inFlight++;
    maxInFlight = Math.max(maxInFlight, inFlight);
    await new Promise(resolve => gates.push(resolve));
    inFlight--;
  };
  const { controller, cx, settle } = loadSettings({ hcImpl: backend.hcImpl, execImpl: backend.execImpl });
  controller.update(cx);
  await tick();
  assert.equal(gates.length, 4);
  assert.equal(maxInFlight, 4);
  while (gates.length) {
    const batch = gates.splice(0);
    for (const release of batch) release();
    await tick();
  }
  await settle();
  assert.equal(maxInFlight, 4);
  assert.deepEqual(Array.from(controller.hosts, h => h.id), ["t1", "t2", "t3", "t4", "t5", "t6", "t7", "t8", "t9", "t10"]);
}

{
  const gates = [];
  let gateGet = true;
  const backend = makeBackend({
    machines: [{ name: "sm", via: true, target: VIA + "home" }],
    terminals: Array.from({ length: 5 }, (_, i) => ({
      address: "sm/t" + (i + 1),
      state: "live",
      created_ms: 200 + i,
      app: "codex",
    })),
  });
  backend.state.gateGet = async () => {
    if (!gateGet) return;
    await new Promise(resolve => gates.push(resolve));
  };
  const { controller, cx, settle } = loadSettings({ hcImpl: backend.hcImpl, execImpl: backend.execImpl });
  controller.update(cx);
  await tick();
  assert.equal(gates.length, 4);
  backend.state.terminals = [{ address: "sm/t9", state: "live", created_ms: 900, app: "codex" }];
  gateGet = false;
  controller.toggle({ host: "home", id: "t9", createdMs: 900, enabled: true }, cx);
  await tick();
  await tick();
  assert.equal(controller.hosts.length, 1);
  assert.equal(controller.hosts[0].id, "t9");
  while (gates.length) {
    const batch = gates.splice(0);
    for (const release of batch) release();
    await tick();
  }
  await tick();
  assert.equal(controller.hosts.length, 1);
  assert.equal(controller.hosts[0].id, "t9");
  await settle();
}

{
  const backend = makeBackend();
  const { controller, cx, settle, execCalls } = loadSettings({ hcImpl: backend.hcImpl, execImpl: backend.execImpl });
  controller.toggle({ host: "home", id: "t1", createdMs: 123, app: "codex", enabled: false }, cx);
  await settle();
  const base = folder("home");
  assert.deepEqual(execCalls, [
    ["/bin/mkdir", "-p", "-m", "700", base],
    ["/bin/test", "-L", base],
    ["/bin/test", "-L", base + "/t1-123.preview"],
    ["/usr/bin/touch", base + "/t1-123.preview"],
  ]);
}

{
  const backend = makeBackend();
  const { controller, cx, settle, execCalls } = loadSettings({ hcImpl: backend.hcImpl, execImpl: backend.execImpl });
  controller.toggle({ host: "../escape", id: "t1", createdMs: 123, app: "codex", enabled: false }, cx);
  await settle();
  assert.equal(execCalls.length, 0);
  assert.ok(controller.message.length > 0);
  controller.toggle({ host: "home", id: "bad/id", createdMs: 123, app: "codex", enabled: false }, cx);
  await settle();
  assert.equal(execCalls.length, 0);
  controller.toggle({ host: "home", id: "t1", createdMs: 0, app: "codex", enabled: false }, cx);
  await settle();
  assert.equal(execCalls.length, 0);
  controller.toggle({ host: "home", id: "t1", createdMs: 123, app: "zsh", enabled: false }, cx);
  await settle();
  assert.equal(execCalls.length, 0);
  assert.ok(controller.message.includes("지원하지"));
}

{
  const base = folder("home");
  const { controller, cx, settle, execCalls } = loadSettings({
    hcImpl: async () => ({ code: 0, stdout: '{"machines":[],"terminals":[]}' }),
    execImpl: async (cmd, args) => {
      if (cmd === "/bin/test" && args[0] === "-L") return { code: args[1] === base ? 1 : 0 };
      return { code: 0 };
    },
  });
  controller.toggle({ host: "home", id: "t1", createdMs: 123, app: "codex", enabled: false }, cx);
  await settle();
  assert.equal(execCalls.filter(c => c[0] === "/usr/bin/touch").length, 0);
  assert.ok(controller.message.includes("설정 파일을 확인할 수 없습니다"));
}

{
  const base = folder("home");
  const backend = makeBackend({
    machines: [{ name: "sm", via: true, target: VIA + "home" }],
    terminals: [
      { address: "sm/t1", state: "live", created_ms: 111, app: "codex" },
      { address: "sm/t2", state: "live", created_ms: 222, app: "claude-code" },
      { address: "sm/t3", state: "live", created_ms: 333, app: "claude" },
      { address: "sm/t4", state: "live", created_ms: 444, app: "zsh" },
    ],
    enabled: new Set([base + "/t2-222.preview", base + "/t4-444.preview"]),
  });
  const { controller, cx, settle, execCalls } = loadSettings({ hcImpl: backend.hcImpl, execImpl: backend.execImpl });
  controller.update(cx);
  await settle();
  assert.equal(controller.hosts.length, 4);
  assert.deepEqual(Array.from(controller.hosts, h => h.id), ["t1", "t2", "t3", "t4"]);
  assert.equal(controller.hosts.find(h => h.id === "t2").enabled, true);
  assert.equal(controller.hosts.find(h => h.id === "t4").supported, false);
  backend.state.terminals.find(t => t.address === "sm/t3").state = "dead";
  backend.state.terminals.push({ address: "sm/t5", state: "live", created_ms: 555, app: "codex" });
  controller.bulkGrant(cx);
  await settle();
  const touches = execCalls.filter(c => c[0] === "/usr/bin/touch").map(c => c[1]);
  assert.deepEqual(touches.sort(), [base + "/t1-111.preview", base + "/t2-222.preview"].sort());
  assert.ok(controller.message.includes("15분 허용 2개 완료"));
  assert.ok(controller.message.includes("실패 1개"));
  assert.ok(!touches.includes(base + "/t4-444.preview"));
  assert.ok(!touches.includes(base + "/t5-555.preview"));
}

for (const mutate of [
  state => { state.machines[0].target = VIA + "other"; },
  state => { state.terminals[0].created_ms = 999; },
  state => { state.terminals[0].app = "zsh"; },
  state => { state.terminals[0].state = "dead"; },
]) {
  const backend = makeBackend({
    machines: [{ name: "sm", via: true, target: VIA + "home" }],
    terminals: [{ address: "sm/t1", state: "live", created_ms: 111, app: "codex" }],
  });
  const { controller, cx, settle, execCalls } = loadSettings({ hcImpl: backend.hcImpl, execImpl: backend.execImpl });
  controller.update(cx);
  await settle();
  assert.equal(controller.hosts.length, 1);
  mutate(backend.state);
  controller.bulkGrant(cx);
  await settle();
  assert.equal(execCalls.filter(c => c[0] === "/usr/bin/touch").length, 0);
  assert.ok(controller.message.includes("15분 허용 0개 완료"));
  assert.ok(controller.message.includes("실패 1개"));
}

{
  const base = folder("home");
  const backend = makeBackend({
    machines: [{ name: "sm", via: true, target: VIA + "home" }],
    terminals: [
      { address: "sm/t1", state: "live", created_ms: 111, app: "codex" },
      { address: "sm/t2", state: "live", created_ms: 222, app: "codex" },
    ],
    enabled: new Set([base + "/t1-111.preview"]),
  });
  const { controller, cx, settle, execCalls } = loadSettings({ hcImpl: backend.hcImpl, execImpl: backend.execImpl });
  controller.update(cx);
  await settle();
  let releaseGet;
  let gateUsed = false;
  backend.state.gateGet = async () => {
    if (gateUsed) return;
    gateUsed = true;
    await new Promise(resolve => { releaseGet = resolve; });
  };
  controller.bulkGrant(cx);
  await tick();
  assert.equal(controller.busy, true);
  assert.equal(typeof releaseGet, "function");
  controller.toggle({ host: "home", id: "t1", createdMs: 111, app: "codex", enabled: true }, cx);
  await tick();
  releaseGet();
  await tick();
  await settle();
  assert.equal(execCalls.filter(c => c[0] === "/usr/bin/touch").length, 0);
  assert.ok(execCalls.some(c => c[0] === "/bin/rm" && c[2] === base + "/t1-111.preview"));
  assert.equal(controller.busy, false);
}

{
  const base = folder("home");
  const path = base + "/t1-111.preview";
  const backend = makeBackend({
    machines: [{ name: "sm", via: true, target: VIA + "home" }],
    terminals: [
      { address: "sm/t1", state: "live", created_ms: 111, app: "codex" },
      { address: "sm/t2", state: "live", created_ms: 222, app: "codex" },
    ],
    enabled: new Set([path]),
  });
  const { controller, cx, settle, execCalls } = loadSettings({ hcImpl: backend.hcImpl, execImpl: backend.execImpl });
  controller.update(cx);
  await settle();
  let releaseTouch;
  let touchGated = false;
  backend.state.gateTouch = async () => {
    if (touchGated) return;
    touchGated = true;
    await new Promise(resolve => { releaseTouch = resolve; });
  };
  controller.bulkGrant(cx);
  await tick();
  assert.equal(controller.busy, true);
  assert.equal(typeof releaseTouch, "function");
  controller.toggle({ host: "home", id: "t1", createdMs: 111, app: "codex", enabled: true }, cx);
  await tick();
  assert.ok(!execCalls.some(c => c[0] === "/bin/rm"));
  releaseTouch();
  await tick();
  await settle();
  const order = execCalls
    .filter(c => (c[0] === "/usr/bin/touch" || c[0] === "/bin/rm") && c[c.length - 1] === path)
    .map(c => c[0]);
  assert.deepEqual(order, ["/usr/bin/touch", "/bin/rm"]);
  assert.equal(execCalls.filter(c => c[0] === "/usr/bin/touch" && c[1] === base + "/t2-222.preview").length, 0);
  assert.equal(controller.busy, false);
}

{
  const backend = makeBackend({
    machines: [{ name: "sm", via: true, target: VIA + "home" }],
    terminals: [],
  });
  const { controller, cx, settle, execCalls } = loadSettings({ hcImpl: backend.hcImpl, execImpl: backend.execImpl });
  controller.update(cx);
  await settle();
  const speedPath = folder("home") + "/speed.disabled";
  assert.equal(controller.machines.length, 1);
  assert.equal(controller.machines[0].logPath, folder("home") + "/speed.log");
  assert.equal(controller.machines[0].speedEnabled, true);
  controller.toggleSpeed(controller.machines[0], cx);
  await settle();
  assert.equal(controller.machines[0].speedEnabled, false);
  assert.ok(execCalls.some(c => c[0] === "/usr/bin/touch" && c[1] === speedPath));
  assert.ok(backend.state.enabled.has(speedPath));
  controller.toggleSpeed(controller.machines[0], cx);
  await settle();
  assert.equal(controller.machines[0].speedEnabled, true);
  assert.ok(execCalls.some(c => c[0] === "/bin/rm" && c[2] === speedPath));
  assert.equal(backend.state.enabled.has(speedPath), false);
}

{
  const speedPath = folder("home") + "/speed.disabled";
  const backend = makeBackend({
    machines: [{ name: "sm", via: true, target: VIA + "home" }],
    terminals: [],
    enabled: new Set([speedPath]),
  });
  const { controller, cx, settle } = loadSettings({ hcImpl: backend.hcImpl, execImpl: backend.execImpl });
  controller.update(cx);
  await settle();
  assert.equal(controller.machines[0].speedEnabled, false);
  controller.toggleSpeed(controller.machines[0], cx);
  await settle();
  assert.equal(controller.machines[0].speedEnabled, true);
  assert.equal(backend.state.enabled.has(speedPath), false);
}

{
  const appHome = "/tmp/herdr app's;$(touch pwned)";
  const bundled = appHome + "/mods/sshift/bin/sshift";
  const quoted = "'" + bundled.replace(/'/g, "'\\''") + "'";
  let inputValue = "home";
  const { controller, cx, settle, hcCalls } = loadSettings({
    appHome,
    hcImpl: async (...args) => {
      const call = args.length === 1 && Array.isArray(args[0]) ? args[0] : args;
      if (call[0] === "machine" && call[1] === "ls") return { code: 0, stdout: '{"machines":[]}' };
      if (call[0] === "machine" && call[1] === "add") return { code: 0, stdout: "{}" };
      if (call[0] === "ls") return { code: 0, stdout: '{"terminals":[]}' };
      return { code: 0 };
    },
    execImpl: async (cmd, args) => {
      if (Array.isArray(args) && args.includes("--version")) return { code: 0, stdout: "sshift 0.2.1\n" };
      if (cmd === "/bin/test" && args[0] === "-L") return { code: 1 };
      return { code: 0 };
    },
  });
  controller.input = { value: () => inputValue, set_value: value => { inputValue = value; } };
  controller.add(cx);
  await settle();
  const add = hcCalls.find(c => c[0] === "machine" && c[1] === "add");
  assert.ok(add);
  assert.equal(add[add.indexOf("--via") + 1], quoted + " herdr home");
  assert.equal(inputValue, "");
}

{
  const base = folder("home");
  const bundled = HOME + "/.config/herdr-app/mods/sshift/bin/sshift";
  const bundledVia = "'" + bundled + "' herdr ";
  const backend = makeBackend({
    machines: [
      { name: "new", via: true, target: bundledVia + "home" },
      { name: "old", via: true, target: VIA + "home" },
      { name: "fakeNew", via: true, target: "'" + bundled.replace(/sshift$/, "sshift-evil") + "' herdr home" },
      { name: "fakeOld", via: true, target: '"$HOME/.local/bin/sshift-evil" herdr home' },
    ],
    terminals: [
      { address: "new/t1", state: "live", created_ms: 111, app: "codex" },
      { address: "old/t2", state: "live", created_ms: 222, app: "codex" },
      { address: "fakeNew/t3", state: "live", created_ms: 333, app: "codex" },
      { address: "fakeOld/t4", state: "live", created_ms: 444, app: "codex" },
    ],
    enabled: new Set([base + "/t1-111.preview", base + "/t2-222.preview"]),
  });
  const { controller, cx, settle } = loadSettings({ hcImpl: backend.hcImpl, execImpl: backend.execImpl });
  controller.update(cx);
  await settle();
  assert.deepEqual(Array.from(controller.hosts, h => h.id), ["t1", "t2"]);
  assert.equal(controller.hosts.find(h => h.id === "t1").enabled, true);
  assert.equal(controller.hosts.find(h => h.id === "t2").enabled, true);
}

{
  const backend = makeBackend({
    machines: [{ name: "sm", via: true, target: VIA + "home" }],
    terminals: [{ address: "sm/t1", state: "live", created_ms: 111, app: "codex" }],
  });
  const P = folder("home") + "/t1-111.preview", OPEN = P + ".open";
  const A1 = "0123456789abcdef0123456789abcdef", A2 = "fedcba9876543210fedcba9876543210";
  let attachment = A1;
  const execImpl = async (cmd, args) => {
    const path = args[args.length - 1], fmt = args[args.length - 2] || "";
    if (cmd === "/usr/bin/stat") {
      const ts = fmt.includes("%Fm") ? "1700000000 " : "";
      if (path === OPEN) return {code: 0, stdout: ts + "32 Regular File"};
      if (path.endsWith(".tab")) return backend.state.enabled.has(path)
        ? {code: 0, stdout: ts + "0 Regular File"} : {code: 1};
    }
    if (cmd === "/bin/cat" && path === OPEN) return {code: 0, stdout: attachment};
    return backend.execImpl(cmd, args);
  };
  const { controller, cx, execCalls, settle } = loadSettings({
    hcImpl: backend.hcImpl, execImpl, appHome: HOME + "/.config/herdr-app",
  });
  const touchCount = from => execCalls.slice(from).filter(c => c[0] === "/usr/bin/touch").length;
  await controller.update(cx); await settle();
  let item = controller.hosts[0];
  assert.ok(item);
  assert.equal(item.attachment, A1);
  assert.equal(item.tabEnabled, false);
  await controller.grantTab(item, cx); await settle();
  assert.equal(backend.state.enabled.size, 1);
  assert.ok([...backend.state.enabled][0].includes(A1));
  await controller.update(cx); await settle();
  item = controller.hosts[0];
  assert.equal(item.tabEnabled, true);
  let mark = execCalls.length;
  await controller.bulkGrant(cx);
  await settle();
  assert.equal(touchCount(mark), 0);
  await controller.toggle(item, cx); await settle();
  assert.equal(backend.state.enabled.size, 0);
  await controller.update(cx); await settle();
  item = controller.hosts[0];
  assert.equal(item.tabEnabled, false);
  const old = item;
  attachment = A2;
  await controller.update(cx); await settle();
  assert.equal(controller.hosts[0].attachment, A2);
  mark = execCalls.length;
  await controller.grantTab(old, cx); await settle();
  assert.equal(touchCount(mark), 0);
  assert.equal(backend.state.enabled.size, 0);
  backend.state.terminals[0].app = "claude";
  await controller.update(cx); await settle();
  const appItem = controller.hosts[0];
  assert.equal(appItem.app, "claude");
  mark = execCalls.length;
  await controller.grantTab({ ...appItem, app: "codex" }, cx); await settle();
  assert.equal(touchCount(mark), 0);
  assert.equal(backend.state.enabled.size, 0);
}

{
  const backend = makeBackend({
    machines: [{ name: "sm", via: true, target: VIA + "home" }],
    terminals: [
      { address: "sm/t1", state: "live", created_ms: 111, app: "codex",
        status: null, argv: ["/bin/zsh", "-l"], foreground: { name: "codex", pid: 432 } },
      { address: "sm/t2", state: "live", created_ms: 222, app: "claude-code",
        status: { app: "claude-code" }, foreground: { name: "zsh", pid: 7 } },
      { address: "sm/t3", state: "live", created_ms: 333, app: "claude", status: { app: "claude" } },
      { address: "sm/t4", state: "live", created_ms: 444, app: "agy",
        status: null, argv: ["/usr/local/bin/agy", "--x"] },
      { address: "sm/t5", state: "live", created_ms: 555, app: "codex",
        status: null, argv: ["/bin/zsh"], foreground: { name: "", pid: 9 } },
      { address: "sm/t6", state: "live", created_ms: 666, app: "codex",
        status: { app: "codex" }, foreground: "codex" },
      { address: "sm/t7", state: "live", created_ms: 777, app: "codex",
        status: { app: "codex" }, foreground: { name: "codex", pid: "432" } },
      { address: "sm/t8", state: "live", created_ms: 888, app: "codex",
        status: { app: "codex" }, foreground: { name: "claude-code", pid: 12 } },
      { address: "sm/t9", state: "live", created_ms: 999, app: "claude",
        status: { app: "claude" }, argv: ["/bin/zsh"], foreground: { name: "", pid: 10 } },
      { address: "sm/t10", state: "live", created_ms: 1010, app: "codex",
        status: { app: "codex" }, foreground: { name: "vim", pid: 13 } },
    ],
  });
  const { controller, cx, settle } = loadSettings({ hcImpl: backend.hcImpl, execImpl: backend.execImpl });
  controller.update(cx);
  await settle();
  assert.deepEqual(Array.from(controller.hosts, h => h.id), ["t1", "t3", "t4", "t8"]);
  const t1 = controller.hosts.find(h => h.id === "t1");
  assert.equal(t1.app, "codex");
  assert.equal(t1.supported, true);
  assert.equal(t1.foregroundPid, 432);
  assert.equal(controller.hosts.find(h => h.id === "t4").app, "agy");
  assert.equal(controller.hosts.find(h => h.id === "t8").app, "claude-code");
  assert.equal(controller.hosts.find(h => h.id === "t9"), undefined);
}

{
  const base = folder("home");
  const backend = makeBackend({
    machines: [{ name: "sm", via: true, target: VIA + "home" }],
    terminals: [
      { address: "sm/t1", state: "live", created_ms: 111, app: "codex",
        status: null, argv: ["/bin/zsh"], foreground: { name: "codex", pid: 432 } },
    ],
  });
  const { controller, cx, settle, execCalls } = loadSettings({ hcImpl: backend.hcImpl, execImpl: backend.execImpl });
  controller.update(cx);
  await settle();
  assert.equal(controller.hosts[0].foregroundPid, 432);
  controller.bulkGrant(cx);
  await settle();
  assert.ok(execCalls.some(c => c[0] === "/usr/bin/touch" && c[1] === base + "/t1-111.preview"));
  assert.ok(controller.message.includes("15분 허용 1개 완료"));
  backend.state.terminals[0].foreground = { name: "codex", pid: 433 };
  const mark = execCalls.length;
  controller.bulkGrant(cx);
  await settle();
  assert.equal(execCalls.slice(mark).filter(c => c[0] === "/usr/bin/touch").length, 0);
  assert.ok(controller.message.includes("15분 허용 0개 완료"));
  assert.ok(controller.message.includes("실패 1개"));
}

{
  const backend = makeBackend({
    machines: [{ name: "sm", via: true, target: VIA + "home" }],
    terminals: [
      { address: "sm/t1", state: "live", created_ms: 111, app: "codex",
        status: null, argv: ["/bin/zsh"], foreground: { name: "codex", pid: 432 } },
    ],
  });
  const P = folder("home") + "/t1-111.preview", OPEN = P + ".open";
  const A1 = "0123456789abcdef0123456789abcdef";
  const execImpl = async (cmd, args) => {
    const path = args[args.length - 1], fmt = args[args.length - 2] || "";
    if (cmd === "/usr/bin/stat" && path === OPEN) {
      return { code: 0, stdout: (fmt.includes("%Fm") ? "1700000000 " : "") + "32 Regular File" };
    }
    if (cmd === "/bin/cat" && path === OPEN) return { code: 0, stdout: A1 };
    return backend.execImpl(cmd, args);
  };
  const { controller, cx, settle, execCalls } = loadSettings({ hcImpl: backend.hcImpl, execImpl });
  controller.update(cx);
  await settle();
  const item = controller.hosts[0];
  assert.equal(item.foregroundPid, 432);
  backend.state.terminals[0].foreground = { name: "codex", pid: 433 };
  const mark = execCalls.length;
  await controller.grantTab(item, cx);
  await settle();
  assert.equal(execCalls.slice(mark).filter(c => c[0] === "/usr/bin/touch").length, 0);
  assert.ok(controller.message.includes("포그라운드 프로세스"));
}

{
  const base = folder("home");
  const backend = makeBackend({
    machines: [{ name: "sm", via: true, target: VIA + "home" }],
    terminals: [
      { address: "sm/t1", state: "live", created_ms: 111, app: "codex",
        status: { app: "codex" }, foreground: { name: "vim", pid: 55 } },
      { address: "sm/t2", state: "live", created_ms: 222, app: "codex",
        status: { app: "codex" }, foreground: { name: "codex", pid: 56 } },
      { address: "sm/t3", state: "live", created_ms: 333, app: "codex",
        status: { app: "codex" }, foreground: { name: 123, pid: 57 } },
    ],
    enabled: new Set([base + "/t1-111.preview", base + "/t3-333.preview"]),
  });
  const { controller, cx, settle, execCalls } = loadSettings({ hcImpl: backend.hcImpl, execImpl: backend.execImpl });
  controller.update(cx);
  await settle();
  assert.deepEqual(Array.from(controller.hosts, h => h.id), ["t1", "t2", "t3"]);
  assert.equal(controller.hosts.find(h => h.id === "t1").supported, false);
  assert.equal(controller.hosts.find(h => h.id === "t3").supported, false);
  controller.toggle(controller.hosts.find(h => h.id === "t1"), cx);
  controller.toggle(controller.hosts.find(h => h.id === "t3"), cx);
  await settle();
  assert.equal(backend.state.enabled.has(base + "/t1-111.preview"), false);
  assert.equal(backend.state.enabled.has(base + "/t3-333.preview"), false);
  const mark = execCalls.length;
  controller.toggle({ host: "home", id: "t1", createdMs: 111, app: "vim", enabled: false }, cx);
  await settle();
  assert.equal(execCalls.slice(mark).filter(c => c[0] === "/usr/bin/touch").length, 0);
}
