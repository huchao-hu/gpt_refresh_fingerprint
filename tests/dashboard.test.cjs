// node --test tests/dashboard.test.cjs
const test = require("node:test");
const assert = require("node:assert/strict");
const { readFileSync } = require("node:fs");
const { join } = require("node:path");
const vm = require("node:vm");

const source = ["card-order.js", "app.js"].map(name => readFileSync(join(__dirname, "../ui", name), "utf8")).join("\n");

function dashboard(hidden = false, event, saved = new Map()) {
  const timers = new Set();
  const requests = [];
  const versions = [];
  const renders = [];
  const document = {
    hidden,
    documentElement: { classList: { toggle() {} } },
    addEventListener(name, handler) { this[name] = handler; },
  };
  const page = vm.createContext({
    localStorage: {
      getItem: key => saved.get(key) ?? null,
      setItem: (key, value) => saved.set(key, value),
    },
    document, renders,
    setInterval(callback, delay) {
      assert.equal(delay, 5000);
      timers.add(callback);
      return callback;
    },
    clearInterval: (callback) => timers.delete(callback),
    window: { __TAURI__: { event, core: {
      invoke(command, args) {
        assert.equal(command, "get_dashboard_snapshot");
        versions.push(args.knownVersion);
        return new Promise((resolve) => requests.push(resolve));
      },
    } } },
  });
  vm.runInContext(source, page);
  const renderSnapshot = page.renderSnapshot;
  vm.runInContext(`
    applyDisplayPrefs = bindEvents = () => {};
    showToast = () => {};
    renderSnapshot = () => renders.push(uiState.snapshot);
  `, page);
  return { page, timers, requests, versions, renders, document, renderSnapshot };
}

test("房卡柜只消费最新一次成功切换，置顶在线账号，第二位可移动且刷新和重启不覆盖", () => {
  const saved = new Map(), { page } = dashboard(false, null, saved);
  const order = vm.runInContext("cardPages.accounts.order", page);
  const snapshot = (current, previous, n) => ({
    accounts: ["A", "B", "C", "D"].map(accountKey => ({ accountKey, isOnline: current === accountKey })),
    accountTransition: previous ? { previous, current, id: "session:" + n } : null,
  });
  page.applySnapshot(snapshot("A"));
  assert.equal(order.move(order.ids, "B", "A"), false);
  assert.equal(order.move(order.ids, "A", "C"), false);
  assert.equal(saved.size, 0);
  // 后台先切到 B 再切到 C，界面只看到后一次。
  const latest = snapshot("C", "B", 2);
  page.applySnapshot(latest);
  assert.deepEqual([...order.ids], ["C", "B", "A", "D"]);
  assert.ok(order.move(order.ids, "B", "D"));
  const moved = ["C", "A", "D", "B"];
  assert.deepEqual([...order.ids], moved);
  page.applySnapshot(snapshot("B", "A", 1));
  assert.deepEqual([...order.ids], moved);
  page.applySnapshot({ ...latest, logs: ["无关更新"] });
  assert.deepEqual([...order.ids], moved);
  assert.deepEqual(latest.accounts.map(a => a.accountKey), ["A", "B", "C", "D"]);
  const restarted = dashboard(false, null, saved).page;
  const restored = vm.runInContext("cardPages.accounts.order", restarted);
  restarted.applySnapshot(snapshot("C"));
  restarted.applySnapshot(latest);
  assert.deepEqual([...restored.ids], moved);
  // C → B → C 后在线账号相同，仍要提升刚刚下线的 B。
  restarted.applySnapshot(snapshot("C", "B", 4));
  assert.deepEqual([...restored.ids], ["C", "B", "A", "D"]);
  restarted.applySnapshot(snapshot(null));
  assert.ok(restored.move(restored.ids, "C", "B"));
  assert.deepEqual([...restored.ids], ["B", "C", "A", "D"]);
});

test("房卡柜和作废库独立保存，按文件夹区分同号档案，新增档案在前，新增离线账号在后", () => {
  const saved = new Map([["cg_retired_order_v1", "格式损坏"],
    ["cg_accounts_order_v1", JSON.stringify({ ids: ["x", "B", "B", "A"] })]]);
  const { page } = dashboard(false, null, saved);
  const { accounts, retired } = vm.runInContext("cardPages", page);
  const data = {
    accounts: ["C", "A", "B"].map(accountKey => ({ accountKey })),
    retired: ["d3", "d2", "d1"].map(folderName => ({ folderName, accountKey: "A" })),
  };
  page.applySnapshot(data);
  assert.deepEqual([...accounts.order.ids], ["B", "A", "C"]);
  assert.ok(retired.order.move(["d3", "d2", "d1"], "d3", "d1"));
  assert.deepEqual(JSON.parse(saved.get("cg_retired_order_v1")).ids, ["d2", "d1", "d3"]);
  page.applySnapshot({
    accounts: [{ accountKey: "D" }, ...data.accounts.slice(0, 2)],
    retired: [{ folderName: "d4", accountKey: "B" }, ...data.retired],
  });
  assert.deepEqual([...accounts.order.ids], ["A", "C", "D"]);
  assert.deepEqual([...retired.order.ids], ["d4", "d2", "d1", "d3"]);
  page.applySnapshot({ ...data, retired: [data.retired[0], ...data.retired] });
  assert.equal(retired.order.items.length, 4);
  assert.equal(retired.order.move(["d3", "d2"], "d2", "d3"), false);
});

test("大列表按搜索结果当前页插入，其他页和未命中的槽位不动，拒绝陈旧或越界的页", () => {
  const { page } = dashboard();
  const order = vm.runInContext("cardPages.accounts.order", page);
  const ids = Array.from({ length: 1001 }, (_, i) => "account-" + i);
  page.applySnapshot({ accounts: ids.map((accountKey, i) => ({ accountKey, isOnline: i === 0 })) });
  const visible = ids.filter((_, i) => i % 3 === 1).slice(50, 100);
  const expected = ids.slice();
  const changed = visible.slice();
  changed.unshift(changed.pop());
  visible.forEach((id, i) => { expected[ids.indexOf(id)] = changed[i]; });
  assert.equal(order.move(visible, visible[0], ids[2]), false);
  assert.equal(order.move(visible, visible[0], visible[0]), false);
  assert.ok(order.move(visible, visible.at(-1), visible[0]));
  assert.equal(order.move(visible, visible[1], visible[2]), false);
  assert.deepEqual([...order.ids], expected);
  assert.ok(order.move(changed, changed[0], changed.at(-1)));
  assert.deepEqual([...order.ids], ids);
});

test("在线身份有歧义时仍展示原始数据，不写顺序，明确后再消费切号事件", () => {
  const saved = new Map();
  const { page } = dashboard(false, null, saved);
  const order = vm.runInContext("cardPages.accounts.order", page);
  const accounts = ["A", "B", "C", "D"].map(accountKey => ({ accountKey, isOnline: "AC".includes(accountKey) }));
  const accountTransition = { previous: "D", current: "A", id: "session:1" };
  page.applySnapshot({ accounts, accountTransition });
  assert.equal(order.items, accounts);
  assert.equal(order.move(["B", "D"], "B", "D"), false);
  assert.equal(saved.size, 0);
  page.applySnapshot({ accounts: accounts.filter(a => a.accountKey !== "C"), accountTransition });
  assert.deepEqual([...order.ids], ["A", "D", "B"]);
  assert.equal(saved.size, 1);
});

function copyButton() {
  const classes = new Set();
  return {
    "aria-label": "复制",
    classList: { add: name => classes.add(name), remove: name => classes.delete(name) },
    setAttribute(name, value) { this[name] = value; },
    get copied() { return classes.has("copied"); },
  };
}

function overview() {
  const { page, document, requests } = dashboard();
  const nodes = {};
  const get = document.getElementById = id => nodes[id] ??= {
    dataset: {}, textContent: "", querySelectorAll: () => [],
  };
  const render = vm.runInContext(`(snapshot, privacy = false) => {
    const previous = uiState.snapshot;
    uiState.privacyMode = privacy;
    uiState.snapshot = snapshot;
    renderTab(previous);
  }`, page);
  const initial = {
    activeSlot: "A", observedAuth: "A", currentEmail: "demo@example.test", currentMaskedEmail: "d***@example.test",
    currentInstallationId: "id-a", currentStatsigId: "stable-a", accounts: [{ accountKey: "A" }], retired: [],
    switchSummary: { status: "ready", switches: 3, accounts: 2 }, watcherRunning: true, codexRunning: false,
    envChecks: [
      { id: "cockpit_switch", status: "ok", detail: "codex_launch_on_switch=false" },
      { id: "config_toml", status: "ok", detail: "配置检查通过" },
      { id: "remote_control", status: "ok", detail: "0" },
    ],
  };
  return { page, document, get, render, initial, requests };
}

test("总览首次读取失败时结束加载提示，重试成功后恢复真实状态", async () => {
  const { page, get, render, initial, requests } = overview();
  const failed = page.fetchSnapshot();
  requests[0](Promise.reject(new Error("unavailable")));
  await failed;
  assert.match(get("ovEmail").textContent, /刷新重试/);
  assert.equal(get("ovSwitchNotice").textContent, "统计暂不可用");
  assert.equal(get("mGuardState").textContent, "守护状态未知");
  render(initial);
  assert.equal(get("ovEmail").textContent, initial.currentEmail);
  assert.equal(get("ovSwitchNotice").hidden, true);
  assert.equal(get("mGuardState").textContent, "守护运行中");
});

test("总览按当前绑定账号绘制缓存套餐与设备信息，切号中、退出、空白槽不显示旧资料", () => {
  const { page, get, render, initial } = overview();
  const paints = [];
  page.window.planBadges = { paint(node) {
    paints.push(node.dataset.planKey);
    node.textContent = node.dataset.planKey === "A" ? "BUSINESS" : "TEAM";
  } };
  render(initial);
  assert.equal(get("ovEmail").textContent, initial.currentEmail);
  assert.equal(get("ovPlan").textContent, "BUSINESS");
  assert.equal(get("ovInstallId").textContent, "id-a");
  assert.equal(get("ovStatsigId").textContent, "stable-a");
  assert.equal(get("btnRetireOnlineQuick").hidden, false);
  render({ ...initial, recentLogs: ["后台活动"] });
  assert.deepEqual(paints, ["A"]);
  for (const [activeSlot, observedAuth, changing] of [
    ["A", "updating...", true], ["A", "B", true], ["A", "signed_out", false],
    ["fresh_pending", undefined, false], ["fresh_forced", "signed_out", false],
  ]) {
    const snapshot = { ...initial, activeSlot, observedAuth };
    render(snapshot);
    assert.equal(page.overviewIdentity(snapshot).changing, changing);
    assert.equal(page.overviewIdentity(snapshot).key, "");
    assert.equal(get("ovPlan").hidden, true);
    assert.equal(get("ovPlan").dataset.planKey, "");
    assert.doesNotMatch(get("ovEmail").textContent, /example/);
    for (const id of ["ovAccountKey", "ovInstallId", "ovStatsigId"]) assert.equal(get(id).textContent, "");
    assert.equal(get("btnRetireOnlineQuick").hidden, true);
  }
  assert.match(get("ovAccountNotice").textContent, /强制全新/);
  render({ ...initial, activeSlot: "B", observedAuth: undefined, currentStatsigId: "<pending-init>" }, true);
  assert.equal(get("ovEmail").textContent, initial.currentMaskedEmail);
  assert.equal(get("ovPlan").textContent, "TEAM");
  assert.equal(get("ovStatsigIdCopy").disabled, true);
  assert.deepEqual(paints, ["A", "B"]);
});

test("总览作废确认期间切换账号时，拒绝对旧账号继续操作", async () => {
  const { page, render, initial } = overview();
  render(initial);
  let confirm, warning;
  page.openConfirmModal = (title, message, submit) => { confirm = submit; };
  page.showToast = message => { warning = message; };
  page.triggerRetireModal("A", initial.currentEmail, true);
  render({ ...initial, observedAuth: "B" });
  await confirm();
  assert.match(warning, /当前账号已变化/);
});

test("总览自检使用实际结果，异常可展开修复，沿用房卡柜统计的缺失与零值口径", () => {
  const { get, render, initial } = overview();
  render(initial);
  assert.equal(get("ovCheckSummary").textContent, "3 项正常");
  assert.equal(get("mCodexState").textContent, "Codex 未运行");
  assert.equal(get("mGuardState").textContent, "守护运行中");
  assert.equal(get("mAccountCount").textContent, "1");
  assert.equal(get("mRetiredCount").textContent, "0");
  assert.equal(get("ovSwitchCount").textContent, "3");
  assert.equal(get("ovSwitchAccounts").textContent, "2");
  const list = get("envCheckList");
  assert.doesNotMatch(list.innerHTML, /data-fix-id=/);
  list.querySelectorAll = () => [
    { dataset: { check: "config_toml" }, className: "ok", open: true },
    { dataset: { check: "cockpit_switch" }, className: "ok", open: false },
  ];
  const [cockpit, ...rest] = initial.envChecks;
  render({ ...initial, watcherRunning: false, codexRunning: true, switchSummary: { status: "incomplete" },
    envChecks: [{ ...cockpit, status: "warn", fixable: true, detail: "<script>unsafe</script>" }, ...rest] });
  assert.equal(get("mGuardState").textContent, "守护已暂停");
  assert.equal(get("mCodexState").textContent, "Codex 运行中");
  assert.equal(get("ovCheckSummary").textContent, "1 项需处理");
  assert.match(list.innerHTML, /data-check="config_toml"[^>]* open>/);
  assert.match(list.innerHTML, /data-check="cockpit_switch"[^>]* open>/);
  assert.match(list.innerHTML, /data-fix-id="cockpit_switch"/);
  assert.doesNotMatch(list.innerHTML, /<script>/);
  assert.equal(get("ovSwitchNumbers").hidden, true);
  assert.equal(get("ovSwitchCount").textContent, "");
  assert.match(get("ovSwitchNotice").textContent, /记录不全/);
  render({ ...initial, envChecks: [], switchSummary: { status: "ready", switches: 0, accounts: 0 } });
  assert.equal(get("ovSwitchCount").textContent, "0");
  assert.equal(get("ovSwitchNotice").hidden, true);
  assert.equal(get("ovCheckSummary").textContent, "暂无结果");
});

test("总览邮箱仅在窗口和总览都可见时活跃，传入有效身份及切换中状态", () => {
  const { page, document, render, initial } = overview();
  let context;
  page.window.OverviewMail = { update(value) { context = value; } };
  page.syncOverviewMail();
  assert.equal(context.identity.changing, true);
  render(initial, true);
  page.syncOverviewMail();
  assert.equal(context.identity.key, "A");
  assert.equal(context.privacy, true);
  assert.equal(context.visible, true);
  render({ ...initial, observedAuth: "B" });
  page.syncOverviewMail();
  assert.equal(context.identity.changing, true);
  assert.equal(context.identity.key, "");
  document.hidden = true;
  page.syncVisibility();
  assert.equal(context.visible, false);
  document.hidden = false;
  vm.runInContext('uiState.tab = "accounts"', page);
  page.syncOverviewMail();
  assert.equal(context.visible, false);
  let target;
  page.switchTab = (tab, alias) => { target = [tab, alias]; };
  context.openMail({ aliasId: "selected" });
  assert.deepEqual(target, ["mail", { aliasId: "selected" }]);
});

test("房卡柜独立更新两项本机统计，数据不全或不可用时不显示旧值或假零值", () => {
  const { page, document } = dashboard();
  const nodes = new Map();
  document.getElementById = id => {
    if (!nodes.has(id)) nodes.set(id, { hidden: false, textContent: "" });
    return nodes.get(id);
  };
  const get = document.getElementById;
  vm.runInContext(`
    uiState.tab = "accounts";
    uiState.search = "找不到的账号";
    uiState.snapshot = { accounts: [] };
    renderAccounts = () => { throw Error("仅统计更新时不应重绘列表"); };
  `, page);
  const set = vm.runInContext(`summary => {
    const previous = uiState.snapshot;
    uiState.snapshot = { ...previous, switchSummary: summary };
    renderTab(previous);
  }`, page);
  set({ status: "ready", accounts: 2, switches: 3 });
  assert.equal(get("switchAccounts").textContent, "2");
  assert.equal(get("switchCount").textContent, "3");
  set({ status: "ready", accounts: 2, switches: 2 });
  assert.equal(get("switchCount").textContent, "2");
  for (const [summary, expected] of [
    [{ status: "incomplete" }, /记录不全/],
    [{ status: "unavailable" }, /暂不可用/],
    [undefined, /暂不可用/],
    [{ status: "ready", accounts: 2 }, /暂不可用/],
  ]) {
    set(summary);
    assert.equal(get("switchNumbers").hidden, true);
    assert.equal(get("switchAccounts").textContent, "");
    assert.equal(get("switchCount").textContent, "");
    assert.equal(get("switchNotice").hidden, false);
    assert.match(get("switchNotice").textContent, expected);
  }
  set({ status: "ready", accounts: 0, switches: 0 });
  assert.equal(get("switchNumbers").hidden, false);
  assert.equal(get("switchNotice").hidden, true);
  assert.equal(get("switchAccounts").textContent, "0");
  assert.equal(get("switchCount").textContent, "0");
  assert.equal(vm.runInContext("uiState.search", page), "找不到的账号");
});

test("卡片复制成功后独立显示两秒对勾，重复点击重新计时", async () => {
  const { page } = dashboard();
  const timers = new Set();
  page.navigator = { clipboard: { writeText: async () => {} } };
  page.setTimeout = (fn, delay) => {
    assert.equal(delay, 2000);
    timers.add(fn);
    return fn;
  };
  page.clearTimeout = fn => timers.delete(fn);
  const a = copyButton(), b = copyButton();
  await page.copyText("a", a);
  const [initial] = timers;
  assert.equal(a.copied, true);
  assert.equal(a["aria-label"], "已复制");
  assert.equal(b.copied, false);
  await page.copyText("b", b);
  await page.copyText("a", a);
  assert.equal(timers.has(initial), false);
  assert.equal(timers.size, 2);
  const [resetB, resetA] = timers;
  resetB();
  assert.equal(b.copied, false);
  assert.equal(a.copied, true);
  resetA();
  assert.equal(a.copied, false);
  assert.equal(a["aria-label"], "复制");
});

test("复制等待中和失败时不显示对勾，迟到的成功结果不覆盖最近一次失败", async () => {
  const { page } = dashboard();
  const button = copyButton();
  const notices = [];
  let finish;
  page.showToast = (message, kind) => notices.push(kind);
  page.clearTimeout = () => {};
  page.navigator = { clipboard: { writeText: () => new Promise(resolve => { finish = resolve; }) } };
  const pending = page.copyText("first", button);
  assert.equal(button.copied, false);
  page.navigator.clipboard.writeText = async () => { throw new Error("blocked"); };
  await page.copyText("second", button);
  finish();
  await pending;
  assert.equal(button.copied, false);
  assert.equal(button["aria-label"], "复制");
  assert.deepEqual(notices, ["err"]);
});

test("收到首屏数据并经过两帧后才通知原生窗口停止绘制", async () => {
  const messages = [];
  const frames = [];
  const { page, requests, renders } = dashboard(false, {
    listen: async () => {},
    emit: (name) => messages.push(name),
  });
  page.requestAnimationFrame = (callback) => frames.push(callback);
  const ready = page.initApp();
  await Promise.resolve();
  assert.equal(frames.length, 0);
  requests[0]({ count: 42 });
  await ready;
  assert.equal(renders.length, 1);
  frames.shift()();
  assert.equal(messages.length, 0);
  frames.shift()();
  assert.deepEqual(messages, ["dashboard-ready"]);
});

test("静默启动预加载一次，反复隐藏和显示不会累积轮询", async () => {
  const { page, document, timers, requests, renders } = dashboard(true);
  await page.initApp();
  assert.equal(requests.length, 1);
  assert.equal(timers.size, 0);
  requests[0]({ count: 1 });
  await page.fetchSnapshot();
  assert.equal(renders.length, 1);
  for (let i = 1; i <= 3; i++) {
    document.hidden = false;
    document.visibilitychange();
    assert.equal(timers.size, 1);
    assert.equal(requests.length, i + 1);
    requests[i]({ count: i });
    await page.fetchSnapshot();
    document.hidden = true;
    document.visibilitychange();
    assert.equal(timers.size, 0);
  }
});

test("合并重叠读取，旧请求不能覆盖较新的推送", async () => {
  const { page, requests, renders } = dashboard();
  const a = page.fetchSnapshot();
  const b = page.fetchSnapshot();
  assert.equal(requests.length, 1);
  page.applySnapshot({ recentLogs: ["fresh"] });
  requests[0]({ recentLogs: ["old"] });
  await Promise.all([a, b]);
  assert.deepEqual(renders, [{ recentLogs: ["fresh"] }]);
});

test("读取失败后清除过期统计，恢复时重取相同版本，迟到失败不清掉新推送", async () => {
  const { page, renders, requests, versions } = dashboard();
  const summary = { status: "ready", accounts: 2, switches: 3 };
  page.applySnapshot({ switchSummary: summary }, "v1");
  const failed = page.fetchSnapshot();
  requests[0](Promise.reject(Error("offline")));
  await failed;
  assert.equal(renders.at(-1).switchSummary.status, "unavailable");
  const retry = page.fetchSnapshot();
  requests[1]({ snapshotVersion: "v1", switchSummary: summary });
  await retry;
  assert.deepEqual(versions, ["v1", null]);
  assert.deepEqual(renders.at(-1).switchSummary, summary);
  const stale = page.fetchSnapshot();
  page.applySnapshot({ switchSummary: { ...summary, switches: 4 } });
  requests[2](Promise.reject(Error("stale")));
  await stale;
  assert.equal(renders.at(-1).switchSummary.switches, 4);
});

test("相同快照跳过渲染，列表内容变化时即使长度不变也更新", () => {
  const { page, renders } = dashboard();
  page.applySnapshot({ items: [{ name: "a" }], count: 1 });
  page.applySnapshot({ count: 1, items: [{ name: "a" }] });
  page.applySnapshot({ count: 1, items: [{ name: "b" }] });
  assert.equal(renders.length, 2);
  assert.equal(renders[1].items[0].name, "b");
});

test("静默轮询带上版本，空响应保留原数据，手动刷新请求完整快照", async () => {
  const { page, requests, versions, renders } = dashboard();
  const first = page.fetchSnapshot();
  requests[0]({ count: 1, snapshotVersion: "v1" });
  await first;
  const poll = page.fetchSnapshot();
  requests[1](null);
  await poll;
  const manual = page.fetchSnapshot(false);
  requests[2]({ count: 1, snapshotVersion: "v2" });
  await manual;
  const next = page.fetchSnapshot();
  requests[3]({ count: 2, snapshotVersion: "v3" });
  await next;
  assert.deepEqual(versions, [null, "v1", null, "v2"]);
  assert.deepEqual(renders.map((value) => value.count), [1, 2]);
});

test("推送使旧版本失效，迟到的轮询结果不能写回版本", async () => {
  const { page, requests, versions, renders } = dashboard();
  page.applySnapshot({ count: 1 }, "v1");
  const poll = page.fetchSnapshot();
  page.applySnapshot({ count: 2 });
  requests[0]({ count: 1, snapshotVersion: "stale" });
  await poll;
  const next = page.fetchSnapshot();
  requests[1]({ count: 2, snapshotVersion: "v2" });
  await next;
  assert.deepEqual(versions, ["v1", null]);
  assert.deepEqual(renders.map((value) => value.count), [1, 2]);
});

test("仅日志变化时复用账号列表，内容变化时替换列表", () => {
  const { page, renders } = dashboard();
  const update = (email, log) => page.applySnapshot({ accounts: [{ email }], recentLogs: [log] });
  update("a", "x");
  update("a", "y");
  update("b", "y");
  assert.equal(renders[0].accounts, renders[1].accounts);
  assert.notEqual(renders[1].accounts, renders[2].accounts);
  assert.equal(renders[1].recentLogs, renders[2].recentLogs);
});

test("长列表挂载范围随视口变化，首尾留白加上已挂载行始终等于总行数", () => {
  const { page } = dashboard();
  for (const columns of [1, 2, 3, 5]) {
    for (const count of [13, 31, 1001]) {
      const rows = Math.ceil(count / columns);
      for (const offset of [-120, 0, 601, (rows - 3) * 200, rows * 200 + 800]) {
        const { start, end, before, after } = page.cardRange(count, columns, 200, offset, 600);
        assert.ok(start >= 0 && start < end && end <= count);
        assert.equal(start % columns, 0);
        assert.ok(end - start <= columns * 6);
        assert.equal(before + Math.ceil((end - start) / columns) * 200 + after, rows * 200);
        if (offset <= 0) assert.equal(start, 0);
        if (offset + 600 >= rows * 200) assert.equal(end, count);
        if (offset > 0 && offset + 600 < rows * 200) {
          assert.ok(before <= offset && rows * 200 - after >= offset + 600);
        }
      }
    }
  }
});

test("分页切片覆盖全部结果，末页减少时回到最后一个有效页", () => {
  const { page } = dashboard();
  for (const size of [20, 50, 100]) {
    for (const total of [0, 7, size, size + 1, 101]) {
      const pages = Math.max(1, Math.ceil(total / size));
      let offset = 0;
      for (let number = 1; number <= pages; number++) {
        const bounds = page.pageBounds(total, number, size);
        assert.equal(bounds.page, number);
        assert.equal(bounds.pages, pages);
        assert.equal(bounds.start, offset);
        assert.equal(bounds.end, Math.min(total, offset + size));
        offset = bounds.end;
      }
      assert.equal(offset, total);
      assert.equal(page.pageBounds(total, pages + 1, size).page, pages);
      assert.equal(page.pageBounds(total, 0, size).page, 1);
    }
  }
});

test("进入 GPT 只传一次房卡摘要，后续变更和恢复按最新只读状态通知", () => {
  const { page, document, renderSnapshot } = dashboard();
  const controls = {};
  document.getElementById = id => controls[id] ??= {style:{},classList:{toggle(){}}};
  document.querySelectorAll = () => [];
  document.querySelector = () => ({getAnimations: () => []});
  page.renderSnapshot = renderSnapshot;
  const calls = [];
  page.window.GptUI = {
    open: ctx => calls.push(["open",ctx]),
    context: ctx => calls.push(["context",ctx]),
  };
  vm.runInContext(`uiState.snapshot = {
    accounts:[{accountKey:"a",email:"a@example.test",extra:"private"}],
    retired:[],singletonConflict:false
  }`, page);
  page.switchTab("gpt");
  assert.deepEqual(calls.map(([name]) => name), ["open"]);
  assert.deepEqual({...calls[0][1].cards[0]}, {accountKey:"a",email:"a@example.test"});

  vm.runInContext("applySnapshot({...uiState.snapshot, recentLogs:[]})", page);
  assert.equal(calls.length,1);
  vm.runInContext('applySnapshot({...uiState.snapshot, accounts:[{accountKey:"b",email:"b@example.test"}]})', page);
  assert.equal(calls.length,2);
  assert.equal(calls[1][0],"context");
  assert.equal(calls[1][1].cards[0].accountKey,"b");

  vm.runInContext("gptCardsUnavailable = true; applySnapshot({...uiState.snapshot, singletonConflict:true})", page);
  assert.deepEqual(calls.map(([,ctx]) => ctx.readOnly), [false,false,true]);
  vm.runInContext("gptCardsUnavailable = true; applySnapshot({...uiState.snapshot})", page);
  assert.equal(calls.length,4);
  assert.equal(calls[3][1].cards[0].email,"b@example.test");
});

test("进出 GPT 账号页直接呈现，其他页面保留原有切换动画", () => {
  const { page, document } = dashboard();
  const controls = { btnLaunchCodex:{classList:{toggle(){}}} };
  let played = 0, cancelled = 0;
  const scroller = {
    getAnimations: () => [{cancel(){ cancelled++; }}],
    animate() { played++; }
  };
  document.getElementById = id => controls[id] ??= {style:{}};
  document.querySelectorAll = () => [];
  document.querySelector = () => scroller;
  page.matchMedia = () => ({matches:false});
  page.switchTab("gpt");
  page.switchTab("overview");
  assert.equal(played,0);
  assert.equal(cancelled,2);
  page.switchTab("accounts");
  assert.equal(played,1);
  page.matchMedia = () => ({matches:true});
  page.switchTab("overview");
  assert.equal(played,1);
});

test("房卡柜、档案库、主邮箱独立切换并在重开后恢复，其他页面隐藏切换器", () => {
  const saved = new Map([["cg_view_mode", "list"]]);
  function open() {
    const { page, document } = dashboard(false, undefined, saved);
    const controls = { logTerminal: { replaceChildren() {} } };
    let launchLabel;
    controls.btnLaunchCodex = { classList: { toggle(name, on) {
      assert.equal(name, "on-overview");
      launchLabel = on;
    } } };
    const buttons = ["list", "grid"].map(view => ({
      dataset: { view }, setAttribute(key, value) { this[key] = value; },
    }));
    document.getElementById = id => controls[id] ??= { id, style: {} };
    document.querySelectorAll = selector => selector === "#viewModeGroup .seg-btn" ? buttons : [];
    document.querySelector = () => ({ getAnimations: () => [] });
    page.matchMedia = () => ({ matches: true });
    function checkButtons(target, view) {
      assert.equal(controls.viewModeGroup.style.display, view ? "flex" : "none");
      if (!view) return;
      for (const btn of buttons) {
        assert.equal(btn["aria-controls"], target);
        assert.equal(btn["aria-pressed"], String(btn.dataset.view === view));
      }
    }
    function check(tab, view) {
      page.switchTab(tab);
      assert.equal(launchLabel, tab === "overview");
      checkButtons(tab + "Container", view);
      if (view) assert.equal(controls[tab + "Container"].className, "accounts-container " + view);
    }
    let context;
    const updates = [];
    page.window.MailUI = {
      open(options) { context = options; }, close() {},
      setMasterView(view) { updates.push(view); },
      context() { assert.fail("切换主邮箱视图不应重新加载邮箱数据"); },
    };
    function checkMail(view) {
      check("mail");
      assert.equal(context.masterView, view);
      context.onMasterVisible(true);
      checkButtons("mailMasterList", view);
      return context;
    }
    return { page, check, checkMail, checkButtons, updates };
  }
  const { page, check, checkMail, checkButtons, updates } = open();
  check("accounts", "list");
  check("retired", "grid");
  page.changeCardView("list");
  check("accounts", "list");
  page.changeCardView("grid");
  check("retired", "list");
  assert.equal(saved.get("cg_view_mode"), "grid");
  assert.equal(saved.get("cg_retired_view_mode"), "list");
  const mailbox = checkMail("grid");
  page.changeCardView("list");
  checkButtons("mailMasterList", "list");
  page.changeCardView("list");
  mailbox.onMasterVisible(false);
  checkButtons(null);
  page.changeCardView("grid");
  mailbox.onMasterVisible(true);
  checkButtons("mailMasterList", "list");
  assert.deepEqual(updates, ["list"]);
  assert.equal(saved.get("cg_mail_master_view_mode"), "list");
  check("accounts", "grid");
  checkMail("list");
  const reopened = open();
  reopened.checkMail("list");
  reopened.check("retired", "list");
  reopened.check("accounts", "grid");
  for (const tab of ["overview", "logs", "settings"]) reopened.check(tab);
});

test("主邮箱复用房卡柜底栏，独立翻页和调整条数，搜索和切换到隐私邮箱正确重置底栏", () => {
  const saved = new Map();
  const { page, document } = dashboard(false, undefined, saved);
  const controls = {};
  document.getElementById = id => controls[id] ??= { style: {} };
  document.querySelectorAll = () => [];
  vm.runInContext('uiState.tab = "mail"', page);
  const mail = page.mailContext();
  mail.onMasterVisible(true);
  let total = 112;
  page.window.MailUI = { renderMasterPage() { mail.onMasterPage(total, false); } };
  assert.equal(mail.onMasterPage(total, true).end, 50);
  assert.equal(controls.pageSize.value, "50");
  assert.equal(controls.pageRange.textContent, "显示 1 - 50 条，共 112 条");
  assert.equal(controls.prevPage.disabled, true);
  page.changeCardPage(1);
  assert.equal(controls.pageNumber.textContent, "第 2 / 3 页");
  page.changeCardPage(0, 20);
  assert.equal(controls.pageRange.textContent, "显示 41 - 60 条，共 112 条");
  page.changeCardPage(0, 100);
  assert.equal(controls.pageNumber.textContent, "第 1 / 2 页");
  assert.equal(saved.get("cg_mail_master_page_size"), "100");
  assert.equal(saved.has("cg_accounts_page_size"), false);
  page.changeCardPage(1);
  assert.equal(controls.pageRange.textContent, "显示 101 - 112 条，共 112 条");
  assert.equal(controls.nextPage.disabled, true);
  total = 99;
  assert.equal(mail.onMasterPage(total, false).page, 1);
  assert.equal(controls.prevPage.disabled, true);
  assert.equal(mail.onMasterPage(0, true).end, 0);
  assert.equal(controls.cardPagination.hidden, true);
  mail.onMasterPage(112, true);
  assert.equal(controls.cardPagination.hidden, false);
  mail.onMasterVisible(false);
  assert.equal(controls.cardPagination.hidden, true);
  assert.equal(mail.onMasterPage(112, false), undefined);
  vm.runInContext('uiState.tab = "accounts"', page);
  assert.equal(page.paginateCards(Array(112)).length, 20);
  assert.equal(controls.pageSize.value, "20");
  assert.equal(controls.cardPagination.hidden, false);
});

test("两页独立保留分页状态，切换每页条数后原页首仍在当前页", () => {
  const saved = new Map();
  const { page, document } = dashboard(false, undefined, saved);
  const controls = {};
  document.getElementById = id => controls[id] ??= {};
  document.querySelector = () => ({ scrollTop: 0 });
  const data = Array.from({ length: 101 }, (_, i) => i + 1);
  vm.runInContext('uiState.tab = "accounts"', page);
  page.changeCardPage(4);
  assert.equal(page.paginateCards(data)[0], 81);
  page.changeCardPage(0, 50);
  assert.ok(page.paginateCards(data).includes(81));
  assert.equal(controls.pageRange.textContent, "显示 51 - 100 条，共 101 条");
  assert.equal(controls.pageNumber.textContent, "第 2 / 3 页");
  assert.equal(saved.get("cg_accounts_page_size"), "50");

  vm.runInContext('uiState.tab = "retired"', page);
  assert.equal(page.paginateCards(data).length, 20);
  assert.equal(page.paginateCards(data.slice(0, 7)).length, 7);
  assert.equal(controls.pageRange.textContent, "显示 1 - 7 条，共 7 条");
  assert.equal(controls.prevPage.disabled, true);
  assert.equal(controls.nextPage.disabled, true);
  page.paginateCards([]);
  assert.equal(controls.cardPagination.hidden, true);

  vm.runInContext('uiState.tab = "accounts"', page);
  assert.equal(page.paginateCards(data)[0], 51);
  assert.equal(controls.cardPagination.hidden, false);
});
