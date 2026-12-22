const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const vm = require("node:vm");
const path = require("node:path");
const source = fs.readFileSync(path.join(__dirname, "../ui/updates.js"), "utf8");
const html = fs.readFileSync(path.join(__dirname, "../ui/index.html"), "utf8");
const tick = () => new Promise(resolve => setImmediate(resolve));

async function open({ prefs, portable, download, install, check } = {}) {
  const calls = [], ui = {}, handlers = {};
  for (const [, id] of html.matchAll(/id="([^"]+)"/g)) {
    ui[id] = {
      open: false, hidden: true, classList: { toggle() {} },
      setAttribute() {}, removeAttribute() {},
      showModal() { this.open = true; }, close() { this.open = false; },
    };
  }
  const api = {
    core: { async invoke(name, args) {
      calls.push(name);
      if (name === "installed_version") return portable ? null : "0.1.3";
      if (name === "check_update") return check ? check() : { version: "0.1.4", notes: "## 本次更新\n- 修复问题" };
      assert.equal(args.version, "0.1.4");
      if (name === "download_update") return download?.();
      if (name === "install_update") return install?.();
      throw Error(name);
    } },
    event: { listen(name, cb) { handlers[name] = cb; } },
  };
  const storage = {
    value: prefs,
    getItem() { return JSON.stringify(this.value); },
    setItem(_, value) { this.value = JSON.parse(value); },
  };
  vm.runInNewContext(source, {
    window: { __TAURI__: api }, document: { getElementById: id => ui[id] },
    localStorage: storage, setInterval(cb, ms) { assert.equal(ms, 3600000); handlers.hour = cb; },
  });
  await tick();
  return { calls, ui, handlers, storage };
}

test("便携版无更新入口、网络检查和定时任务", async () => {
  const { calls, ui, handlers } = await open({ portable: true });
  assert.deepEqual(calls, ["installed_version"]);
  assert.equal(handlers.hour, undefined);
  assert(ui.updateTabs.hidden && ui.updatePreferences.hidden);
});

test("启动自动提示，同版本每次运行只弹一次，跳过不妨碍手动检查", async () => {
  const { ui, handlers, storage, calls } = await open();
  assert(ui.updateDialog.open);
  assert.match(ui.updateNotes.textContent, /修复问题/);
  ui.updateLater.onclick();
  await handlers.hour();
  assert(!ui.updateDialog.open && !ui.updateShortcut.hidden);
  assert(!calls.includes("download_update"));
  ui.updateShortcut.onclick();
  ui.updateSkip.onclick();
  assert(ui.updateShortcut.hidden);
  const next = await open({ prefs: { ...storage.value, auto: true } });
  assert(!next.ui.updateDialog.open && !next.calls.includes("download_update"));
  await next.ui.checkUpdate.onclick();
  assert(next.ui.updateDialog.open);
});

test("手动更新时稍后仅收窗，继续下载，重启前不触发安装", async () => {
  let finish;
  const { ui, handlers, calls } = await open({ download: () => new Promise(resolve => { finish = resolve; }) });
  const running = ui.updateNow.onclick();
  handlers["update-progress"]({ payload: 34 });
  assert.equal(ui.updateProgress.value, 34);
  ui.updateLater.onclick();
  await handlers.hour();
  finish();
  await running;
  assert.equal(calls.filter(c => c === "check_update").length, 1);
  assert(!ui.updateDialog.open && !calls.includes("install_update"));
  ui.updateShortcut.onclick();
  assert.equal(ui.updateNow.textContent, "立即重启");
  await ui.updateNow.onclick();
  assert.equal(calls.at(-1), "install_update");
});

test("后台静默下载与提醒独立，下载完成后才按设置弹窗", async () => {
  for (const remind of [true, false]) {
    let finish;
    const { ui, calls } = await open({ prefs: { remind, auto: true },
      download: () => new Promise(resolve => { finish = resolve; }) });
    assert(!ui.updateDialog.open);
    finish();
    await tick();
    assert.equal(ui.updateDialog.open, remind);
    assert.equal(calls.at(-1), "download_update");
    await ui.checkUpdate.onclick();
    assert(ui.updateDialog.open);
    assert.equal(ui.updateNow.textContent, "立即重启");
  }
});

test("校验失败不安装，可以重试，设置保存在本地", async () => {
  const { ui, calls, storage } = await open({ download() { throw Error("签名校验失败"); } });
  await ui.updateNow.onclick();
  assert.match(ui.updateHint.textContent, /校验失败/);
  assert.equal(ui.updateNow.textContent, "立即更新");
  assert(!calls.includes("install_update"));
  ui.updateReminder.onchange({ target: { value: "off" } });
  assert.equal(storage.value.remind, false);
});
