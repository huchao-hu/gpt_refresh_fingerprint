// node --test tests/dashboard.test.cjs
const test = require("node:test");
const assert = require("node:assert/strict");
const { readFileSync } = require("node:fs");
const { join } = require("node:path");
const vm = require("node:vm");

const source = readFileSync(join(__dirname, "../ui/app.js"), "utf8");

function dashboard(hidden = false, event) {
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
    localStorage: { getItem: () => null },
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
    applyThemeAndPrefs = bindEvents = () => {};
    showToast = () => {};
    renderSnapshot = () => renders.push(uiState.snapshot);
  `, page);
  return { page, timers, requests, versions, renders, document };
}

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
