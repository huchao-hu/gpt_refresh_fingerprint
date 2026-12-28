// node --test tests/dashboard.test.cjs
const test = require("node:test");
const assert = require("node:assert/strict");
const { readFileSync } = require("node:fs");
const { join } = require("node:path");
const vm = require("node:vm");

const source = readFileSync(join(__dirname, "../ui/app.js"), "utf8");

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
  vm.runInContext(`
    applyDisplayPrefs = bindEvents = () => {};
    showToast = () => {};
    renderSnapshot = () => renders.push(uiState.snapshot);
  `, page);
  return { page, timers, requests, versions, renders, document };
}

function copyButton() {
  const classes = new Set();
  return {
    "aria-label": "复制",
    classList: { add: name => classes.add(name), remove: name => classes.delete(name) },
    setAttribute(name, value) { this[name] = value; },
    get copied() { return classes.has("copied"); },
  };
}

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

test("房卡柜、档案库、主邮箱独立切换并在重开后恢复，其他页面隐藏切换器", () => {
  const saved = new Map([["cg_view_mode", "list"]]);
  function open() {
    const { page, document } = dashboard(false, undefined, saved);
    const controls = { logTerminal: { replaceChildren() {} } };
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
