const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const vm = require("node:vm");
const path = require("node:path");
const source = fs.readFileSync(path.join(__dirname, "../ui/updates.js"), "utf8");
const html = fs.readFileSync(path.join(__dirname, "../ui/index.html"), "utf8");
const tick = () => new Promise(resolve => setImmediate(resolve));

function createElement(tagName) {
  return {
    tagName, children: [],
    get childElementCount() { return this.children.length; },
    get textContent() { return this.children.map(child => child.textContent ?? child).join(""); },
    set textContent(text) { this.children = [text]; },
    append(...nodes) { this.children.push(...nodes); },
    replaceChildren() { this.children = []; },
  };
}

async function open({ prefs, portable, download, cancel, install, check, history, openTag, previous, cached } = {}) {
  const calls = [], ui = {}, handlers = {};
  for (const [, id] of html.matchAll(/id="([^"]+)"/g)) {
    ui[id] = {
      open: false, hidden: true, style: {}, classList: { toggle() {} },
      setAttribute() {}, removeAttribute(name) { delete this[name]; },
      showModal() { this.open = true; }, close() { this.open = false; this.onclose?.(); },
    };
  }
  ui.updateNotes = createElement("div");
  ui.updatedNotes = createElement("div");
  ui.historyList = createElement("div");
  const api = {
    core: { async invoke(name, args) {
      calls.push(name);
      if (name === "installed_version") return portable ? null : "0.1.3";
      if (name === "take_updated_from") return previous;
      if (name === "check_update") return check ? check() : { version: "0.1.4", notes: "## 本次更新\n- 修复问题" };
      if (name === "cancel_update_download") return cancel(args.taskId);
      if (name === "get_release_history") return history();
      if (name === "release_history") return openTag?.(args.tag);
      assert.equal(args.version, "0.1.4");
      if (name === "download_update") return download ? download(args.taskId) : true;
      if (name === "discard_update") return;
      if (name === "install_update") return install?.();
      throw Error(name);
    } },
    event: { listen(name, cb) { handlers[name] = cb; } },
  };
  const storage = {
    value: prefs, cached,
    getItem(key) { return JSON.stringify((key === "aegis.update" ? this.value : this.cached) ?? null); },
    setItem(key, value) { this[key === "aegis.update" ? "value" : "cached"] = JSON.parse(value); },
    removeItem(key) { if (key === "aegis.pendingReleaseNotes") this.cached = null; },
  };
  vm.runInNewContext(source, {
    window: { __TAURI__: api }, document: { getElementById: id => ui[id], createElement },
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

test("升级成功显示原版本、当前版本及本地更新说明，新版提醒不叠加", async () => {
  const { ui, calls, storage } = await open({ previous: "0.1.2",
    cached: { version: "0.1.3", notes: "### 新增\n- **后台下载**" } });
  assert(ui.updatedDialog.open && !ui.updateDialog.open);
  assert.equal(ui.updatedVersion.textContent, "v0.1.3");
  assert.equal(ui.updatedFrom.textContent, "已从 v0.1.2 更新到 v0.1.3");
  assert.equal(ui.updatedNotes.textContent, "新增后台下载");
  assert(!calls.includes("get_release_history"));
  assert.equal(storage.cached, null);
  ui.updatedDone.onclick();
  assert(!ui.updatedDialog.open && ui.updateDialog.open);
  assert.equal(ui.updateTarget.textContent, "v0.1.4");
});

test("普通启动和同版覆盖不会因缓存残留显示升级成功", async () => {
  for (const previous of [null, "0.1.3"]) {
    const { ui, calls } = await open({ previous, check: () => null, cached: { version: "0.1.3", notes: "旧记录" } });
    assert(!ui.updatedDialog.open && !calls.includes("get_release_history"));
  }
});

test("旧版升级按当前版本查找更新说明，离线也能关闭成功弹窗", async () => {
  const { ui } = await open({ previous: "0.1.1", check: () => null, cached: { version: "0.1.2", notes: "旧缓存" },
    history: () => [{ tag_name: "v0.1.4", body: "较新的版本" }, { tag_name: "v0.1.3", body: "- 本次内容" }] });
  assert.equal(ui.updatedNotes.textContent, "本次内容");
  ui.updatedClose.onclick();
  assert(!ui.updatedDialog.open);
  const offline = await open({ previous: "0.1.2", check: () => null, history: () => { throw Error("offline"); } });
  assert.match(offline.ui.updatedNotes.textContent, /更新记录/);
  assert(offline.ui.updatedDialog.open);
});

test("调用安装前保存对应版本说明，安装未启动时丢弃缓存", async () => {
  let fail;
  const { ui, storage } = await open({ install: () => new Promise((_, reject) => { fail = reject; }) });
  await ui.updateNow.onclick();
  const pending = ui.updateNow.onclick();
  assert.equal(storage.cached.version, "0.1.4");
  assert.match(storage.cached.notes, /修复问题/);
  fail("无法启动安装程序");
  await pending;
  assert.equal(storage.cached, null);
  assert(!ui.updatedDialog.open);
});

test("更新弹窗区分版本和分组，保留粗体和文本，下载时不重置滚动位置", async () => {
  const notes = "## 本次更新\n- **界面**优化\n### 变更\n- <img> [说明](https://example.com)";
  const { ui } = await open({ check: () => ({ version: "0.1.4", notes }) });
  assert.equal(ui.updateTarget.textContent, "v0.1.4");
  assert.equal(ui.updateFrom.textContent, "当前版本 v0.1.3，新版本已可用。");
  assert.deepEqual(ui.updateNotes.children.map(node => node.tagName), ["ul", "h4", "ul"]);
  assert.equal(ui.updateNotes.children[0].children[0].children[1].tagName, "strong");
  assert.equal(ui.updateNotes.textContent, "界面优化变更<img> 说明");
  ui.updateNotes.scrollTop = 120;
  await ui.updateNow.onclick();
  assert.equal(ui.updateNotes.scrollTop, 120);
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
  assert.equal(ui.updateNowLabel.textContent, "下载中...");
  assert(ui.updateNow.disabled && ui.updateSkip.hidden && !ui.updateDownload.hidden);
  assert.equal(ui.updateLater.textContent, "稍后");
  assert.equal(ui.updateProgressText.textContent, "下载中...");
  assert.equal(ui.updateFrom.textContent, "当前版本 v0.1.3，新版本已可用。");
  handlers["update-progress"]({ payload: { taskId: 1, percent: 34 } });
  assert.equal(ui.updateProgress.value, 34);
  ui.updateLater.onclick();
  assert.equal(ui.updateShortcutLabel.textContent, "34%");
  assert.equal(ui.updateFill.style.width, "34%");
  handlers["update-progress"]({ payload: { taskId: 1, percent: 37 } });
  ui.updateShortcut.onclick();
  assert(ui.updateDialog.open);
  assert.equal(ui.updateProgressText.textContent, "下载中... 37%");
  assert.equal(calls.filter(name => name === "download_update").length, 1);
  ui.updateLater.onclick();
  await handlers.hour();
  handlers["update-progress"]({ payload: { taskId: 1, percent: 53 } });
  await ui.checkUpdate.onclick();
  assert.equal(ui.updateProgressText.textContent, "下载中... 53%");
  ui.updateClose.onclick();
  finish(true);
  await running;
  assert.equal(calls.filter(c => c === "check_update").length, 1);
  assert(!ui.updateDialog.open && !calls.includes("install_update"));
  assert.equal(ui.updateShortcutLabel.textContent, "重启");
  ui.updateShortcut.onclick();
  assert.equal(ui.updateNowLabel.textContent, "立即重启");
  assert(ui.updateDownload.hidden && !ui.updateSkip.hidden);
  assert.match(ui.updateHint.textContent, /已就绪/);
  await ui.updateNow.onclick();
  assert.equal(calls.at(-1), "install_update");
  assert.equal(ui.updateNowLabel.textContent, "重启中...");
  assert(ui.updateNow.disabled && ui.updateClose.disabled && ui.updateLater.disabled);
});

test("手动检查接管启动请求，只有手动检查在关于页反馈结果", async () => {
  let done;
  const { ui, calls, handlers } = await open({ check: () => new Promise(resolve => { done = resolve; }) });
  assert(!ui.updateDialog.open);
  await ui.checkUpdate.onclick();
  assert(ui.updateDialog.open && !ui.updateChecking.hidden && ui.updateInfo.hidden);
  assert(ui.checkUpdate.disabled && ui.updateNow.hidden);
  handlers["update-check-retry"]({ payload: "网络波动，正在重试检查 (1/3)..." });
  assert.match(ui.updateCheckingLabel.textContent, /1\/3/);
  assert.equal(calls.filter(name => name === "check_update").length, 1);
  done(null);
  await tick();
  assert(!ui.updateDialog.open && !ui.checkUpdate.disabled);
  assert.equal(ui.updateStatus.textContent, "已是最新版本 v0.1.3");
  const again = ui.checkUpdate.onclick();
  ui.updateLater.onclick();
  done({ version: "0.1.4", notes: "" });
  await again;
  assert(!ui.updateDialog.open && !ui.updateShortcut.hidden);
  assert.equal(ui.updateShortcutLabel.textContent, "更新");
  ui.updateShortcut.onclick();
  assert(ui.updateDialog.open && ui.updateChecking.hidden && !ui.updateInfo.hidden);
});

test("手动检查失败关闭等待弹窗，关于页显示错误并可再次检查", async () => {
  const { ui } = await open({ check: () => { throw Error("检查失败"); } });
  assert(!ui.updateStatus.textContent && !ui.updateDialog.open);
  await ui.checkUpdate.onclick();
  assert(!ui.updateDialog.open && !ui.checkUpdate.disabled);
  assert.match(ui.updateStatus.textContent, /检查失败/);
});

test("更新提醒与后台下载独立，关闭提醒仍能查看进度和确认重启", async () => {
  let finish;
  const { ui, handlers, calls } = await open({ prefs: { remind: false }, download: () => new Promise(resolve => { finish = resolve; }) });
  assert(ui.updateShortcut.hidden && !ui.updateDialog.open);
  ui.updateAuto.onchange({ target: { value: "on" } });
  assert(!calls.includes("download_update"));
  const run = handlers.hour();
  await tick();
  assert(!ui.updateShortcut.hidden);
  ui.updateShortcut.onclick();
  assert(!ui.updateDownload.hidden);
  ui.updateLater.onclick();
  finish(true);
  await run;
  assert(!ui.updateDialog.open && !ui.updateShortcut.hidden);
  await ui.checkUpdate.onclick();
  assert(ui.updateDialog.open && !calls.includes("install_update"));
});

test("应用内更新记录按版本展示，点击下载时才打开对应发布页", async () => {
  const tags = [];
  const { ui } = await open({ check: () => null, openTag: tag => tags.push(tag),
    history: () => [{ tag_name: "v0.1.4", published_at: "2026-03-04T13:14:15Z", body: "## 本次更新\n- **修复** <script>" }] });
  await ui.releaseHistory.onclick();
  assert(ui.historyDialog.open && !ui.releaseHistory.disabled);
  assert.match(ui.historyList.textContent, /v0.1.42026-03-04下载此版本修复 <script>/);
  assert.deepEqual(tags, []);
  await ui.historyList.children[0].children[0].children[2].onclick();
  assert.deepEqual(tags, ["v0.1.4"]);
  ui.historyDone.onclick();
  assert(!ui.historyDialog.open);
});

test("取消下载中止当前任务，重新下载忽略旧进度，跳过已下载版本释放安装包", async () => {
  let finish, cancelled;
  const { ui, handlers, calls, storage } = await open({
    download: () => new Promise(resolve => { finish = resolve; }),
    cancel: id => { cancelled = id; finish(false); },
  });
  const running = ui.updateNow.onclick();
  handlers["update-progress"]({ payload: { taskId: 1, percent: null, retry: "网络波动，正在重试下载 (1/3)..." } });
  assert.match(ui.updateHint.textContent, /重试下载/);
  await ui.updateCancelDownload.onclick();
  await running;
  assert.equal(cancelled, 1);
  assert(ui.updateDialog.open && ui.updateDownload.hidden && !ui.updateSkip.hidden);
  assert.equal(ui.updateNowLabel.textContent, "立即更新");
  assert.equal(ui.updateHint.textContent, "");
  const second = ui.updateNow.onclick();
  handlers["update-progress"]({ payload: { taskId: 2, percent: 12 } });
  handlers["update-progress"]({ payload: { taskId: 1, percent: 99 } });
  assert.equal(ui.updateProgressText.textContent, "下载中... 12%");
  finish(true);
  await second;
  await ui.updateSkip.onclick();
  assert.equal(calls.at(-1), "discard_update");
  assert.equal(storage.value.skip, "0.1.4");
  assert(!ui.updateDialog.open && ui.updateShortcut.hidden);
  await handlers.hour();
  assert.equal(calls.at(-1), "check_update");
});

test("后台静默下载与提醒独立，下载完成后才按设置弹窗", async () => {
  for (const remind of [true, false]) {
    let finish;
    const { ui, calls } = await open({ prefs: { remind, auto: true },
      download: () => new Promise(resolve => { finish = resolve; }) });
    assert(!ui.updateDialog.open);
    finish(true);
    await tick();
    assert.equal(ui.updateDialog.open, remind);
    assert.equal(calls.at(-1), "download_update");
    await ui.checkUpdate.onclick();
    assert(ui.updateDialog.open);
    assert.equal(ui.updateNowLabel.textContent, "立即重启");
  }
});

test("静默下载失败不自动弹窗，手动打开可重试或前往发布页", async () => {
  let target;
  const { ui, calls } = await open({ prefs: { auto: true }, openTag: tag => { target = tag; },
    download() { throw { message: "自动更新失败，已重试 3 次。", detail: "下载请求失败 (HTTP 503)" }; } });
  assert(!ui.updateDialog.open && !ui.updateShortcut.hidden);
  ui.updateShortcut.onclick();
  assert(!ui.updateRetry.hidden && ui.updateSkip.hidden);
  assert.match(ui.updateHint.textContent, /已重试 3 次/);
  assert.equal(ui.updateErrorDetail.textContent, "下载请求失败 (HTTP 503)");
  await ui.updateNow.onclick();
  assert.equal(calls.at(-1), "release_history");
  assert.equal(target, "v0.1.4");
  assert(!ui.updateDialog.open);
});

test("手动下载失败重新显示更新弹窗，详情可展开收起，重试时清空旧错误", async () => {
  let fail;
  const { ui, calls } = await open({ download(id) {
    if (id === 1) return new Promise((_, reject) => { fail = reject; });
    return true;
  } });
  const running = ui.updateNow.onclick();
  ui.updateLater.onclick();
  fail({ message: "自动更新失败，已重试 1 次。您可以稍后重试或手动下载安装。", detail: "error decoding response body" });
  await running;
  assert(ui.updateDialog.open && !ui.updateHintBox.hidden && ui.updateDownload.hidden);
  assert.match(ui.updateHint.textContent, /已重试 1 次/);
  assert(ui.updateErrorDetail.hidden && !ui.updateErrorToggle.hidden);
  assert.equal(ui.updateErrorToggle.textContent, "查看详情");
  ui.updateErrorToggle.onclick();
  assert(!ui.updateErrorDetail.hidden);
  assert.equal(ui.updateErrorDetail.textContent, "error decoding response body");
  assert.equal(ui.updateErrorToggle.textContent, "收起详情");
  ui.updateErrorToggle.onclick();
  assert(ui.updateErrorDetail.hidden);
  ui.updateErrorToggle.onclick();
  const retry = ui.updateRetry.onclick();
  assert(ui.updateErrorToggle.hidden && ui.updateErrorDetail.hidden && ui.updateHintBox.hidden);
  assert.equal(ui.updateErrorDetail.textContent, "");
  await retry;
  assert.equal(ui.updateNowLabel.textContent, "立即重启");
  assert(!calls.includes("install_update"));
});

test("校验失败不安装，可以重试，设置保存在本地", async () => {
  const { ui, calls, storage } = await open({ download(id) {
    if (id === 1) throw Error("签名校验失败");
    return true;
  } });
  await ui.updateNow.onclick();
  assert.match(ui.updateHint.textContent, /校验失败/);
  assert.equal(ui.updateNowLabel.textContent, "前往下载");
  await ui.updateRetry.onclick();
  assert.equal(ui.updateNowLabel.textContent, "立即重启");
  assert(!calls.includes("install_update"));
  ui.updateReminder.onchange({ target: { value: "off" } });
  assert.equal(storage.value.remind, false);
});
