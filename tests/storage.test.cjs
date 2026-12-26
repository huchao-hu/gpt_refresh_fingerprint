// 使用内存中的 Tauri、浏览器存储和 DOM，禁止触碰实际应用目录。
const { test } = require("node:test");
const assert = require("node:assert/strict");
const { readFileSync } = require("node:fs");
const { join } = require("node:path");
const vm = require("node:vm");
const { randomUUID } = require("node:crypto");
const source = name => readFileSync(join(__dirname, "../ui", name), "utf8");
const html = source("index.html");
const tick = () => new Promise(resolve => setImmediate(resolve));
const copy = value => JSON.parse(JSON.stringify(value));
const values = {
  cg_privacy: "1", cg_view_mode: "list", cg_retired_view_mode: "grid",
  cg_accounts_page_size: "50", cg_retired_page_size: "100", cg_plan_interval_minutes: "12",
  cg_plan_badges_v1: JSON.stringify([["A", "PLUS", 1700000000]]),
  "aegis.update": JSON.stringify({ auto: true, skip: "2.0.1", remind: false }),
  "aegis.pendingReleaseNotes": JSON.stringify({ version: "2.0.2", notes: "更新记录" }),
};
const adjustment = { strength: 55, position: "center", blur: 0 };
const metadata = {
  selected: "second", adjustments: adjustment, skins: ["first", "second"].map((id, blur) => ({
    id, name: "背景 " + id, adjustments: { ...adjustment, blur }, type: "image/webp", size: 3,
  })),
};
const bytes = id => new Uint8Array([id === "first" ? 1 : 2, 8, 255]);
function gallery() {
  const saved = copy(metadata);
  for (const item of saved.skins) {
    item.image = new Blob([bytes(item.id)], { type: item.type });
    delete item.size;
    delete item.type;
  }
  return saved;
}
function element(tag = "div") {
  return {
    tag, children: [], dataset: {}, style: { setProperty() {} }, classList: { toggle() {} },
    parentElement: {}, hidden: false, disabled: false, open: false,
    setAttribute() {}, removeAttribute() {}, focus() {}, add() {},
    append(...nodes) { this.children.push(...nodes); },
    replaceChildren(...nodes) { this.children = nodes; },
    set textContent(value) { this.children = value ? [value] : []; },
    get textContent() { return this.children.map(child => child?.textContent ?? child).join(""); },
    get lastElementChild() { return this.children.at(-1); },
    get valueAsNumber() { return Number(this.value); },
    showModal() { this.open = true; }, close() { this.open = false; },
    addEventListener(name, handler) { this["on" + name] = handler; },
    querySelectorAll() { return []; }, querySelector() { return element(); },
  };
}
function database(initial) {
  const state = { current: initial, reads: 0 };
  state.open = (name, version) => {
    assert.equal(name, "codex-guard-appearance");
    assert.equal(version, 1);
    const db = {
      close() {},
      transaction(table, mode) {
        assert.equal(table, "background");
        const tx = { db, objectStore: () => ({
          get(key) {
            assert.equal(key, "current");
            state.reads++;
            const result = { result: structuredClone(state.current) };
            queueMicrotask(() => { result.onsuccess?.(); tx.oncomplete(); });
            return result;
          },
          put(value, key) {
            assert.equal(mode, "readwrite");
            assert.equal(key, "current");
            state.current = structuredClone(value);
            queueMicrotask(() => tx.oncomplete());
            return {};
          },
          delete(key) {
            assert.equal(mode, "readwrite");
            assert.equal(key, "current");
            state.current = undefined;
          },
        }) };
        return tx;
      },
    };
    const request = { result: db };
    queueMicrotask(() => request.onsuccess());
    return request;
  };
  return state;
}
function fixture({ boot = {}, commands = {}, saved = values, background, scripts = ["preferences", "background", "storage"] } = {}) {
  const calls = [], events = {}, controls = {};
  for (const [, id] of html.matchAll(/id="([^"]+)"/g)) controls[id] = element();
  const local = new Map(Object.entries(saved));
  const localStorage = {
    getItem: key => local.get(key) ?? null,
    setItem: (key, value) => local.set(key, value),
    removeItem: key => local.delete(key),
  };
  const indexedDB = database(background);
  const handlers = {
    storage_bootstrap: () => copy(boot),
    storage_status: () => ({ phase: "idle" }),
    storage_background: () => null,
    storage_image_read: args => bytes(args.id),
    storage_pick: () => ({ path: "D:\\数据 文件", nonEmpty: false }),
    storage_preview: args => ({ path: args.path + (args.subfolder ? "\\AegisData" : ""),
      previewId: "preview", requiredBytes: 1024, freeBytes: 10240 }),
    storage_info: () => ({ totalBytes: 100, readonly: false,
      items: ["mail", "profiles", "settings", "logs"].map(key => ({ key, bytes: 25, path: "D:\\" + key })) }),
    ...commands,
  };
  const api = {
    core: { async invoke(name, args, options) {
      calls.push({ name, args, options });
      return handlers[name]?.(args, options);
    } },
    event: { async listen(name, fn) { events[name] = fn; } },
  };
  const window = { __TAURI__: api, addEventListener() {} };
  const document = {
    getElementById(id) { assert.ok(controls[id], id); return controls[id]; },
    createElement: element, querySelectorAll: () => [], querySelector: () => element(),
    addEventListener(name, callback) { document[name] = callback; },
    documentElement: { classList: { toggle() {} } },
  };
  const ctx = vm.createContext({
    window, document, localStorage, indexedDB, Blob, URL, Uint8Array, crypto: { randomUUID }, Option: class {},
    setTimeout, clearTimeout, setInterval() {}, clearInterval() {}, requestAnimationFrame() {},
  });
  for (const name of scripts) vm.runInContext(source(name + ".js"), ctx, { filename: name + ".js" });
  const names = () => calls.map(call => call.name);
  const button = text => {
    const action = controls.storageActions.children.find(child => child.textContent === text);
    assert.ok(action, "未找到操作 " + text + "，当前为 " + controls.storageActions.textContent);
    return action;
  };
  return { local, indexedDB, ctx, window, document, calls, names, button, handlers, events,
    ui: controls, store: window.AppPreferences };
}

test("旧布局只带入九个键，便携版也保留更新项。取消选择不改变界面，非空目录需额外确认", async () => {
  const f = fixture({ saved: { ...values, unrelated: "保留" }, commands: { storage_pick: () => null } });
  await tick();
  assert(!f.names().includes("storage_info"));
  assert.equal(f.ui.storageLayout.textContent, "分散存储");
  await f.ui.storagePick.onclick();
  assert(!f.ui.storageDialog.open);
  f.handlers.storage_pick = () => ({ path: "D:\\有文件", nonEmpty: true });
  await f.ui.storagePick.onclick();
  assert.equal(f.ui.storageDialogTitle.textContent, "所选文件夹已有文件");
  assert(!f.names().includes("storage_preview"));
  await f.button("使用独立子目录").onclick();
  assert.match(f.ui.storageContent.textContent, /D:\\有文件\\AegisData/);
  assert.match(f.ui.storageContent.textContent, /自动删除旧数据/);
  assert(!f.names().includes("storage_start"));
  await f.button("一键迁移并重启").onclick();
  const { args } = f.calls.find(call => call.name === "storage_start");
  assert.deepEqual(copy(args.values), values);
  assert.equal(args.background, null);
  assert.equal(args.previewId, "preview");
  assert.ok(args.requestId);
  assert.equal(args.path, undefined);
  assert.equal(f.local.size, 10);
  assert.equal(f.ui.storageClose.hidden, true);
});

test("空间不足和旧任务占用只提供真实重试，重新预览前不会开始复制", async () => {
  const f = fixture();
  await tick();
  const original = f.handlers.storage_preview;
  f.handlers.storage_preview = () => { throw "目标空间不足"; };
  await f.ui.storagePick.onclick();
  assert.match(f.ui.storageContent.textContent, /目标空间不足/);
  f.handlers.storage_preview = () => { throw "邮箱收件任务仍在执行"; };
  await f.button("重试").onclick();
  assert.equal(f.ui.storageDialogTitle.textContent, "暂时无法迁移");
  assert.match(f.ui.storageContent.textContent, /邮箱收件任务/);
  f.handlers.storage_preview = original;
  await f.button("重试").onclick();
  assert.equal(f.ui.storageDialogTitle.textContent, "确认迁移应用数据");
  assert(!f.names().includes("storage_start"));
});

test("迁移前保存最后一次防抖参数，背景图片按顺序逐张传送原始字节", async () => {
  const f = fixture({ background: gallery() });
  await tick();
  assert.equal(f.ui.skinBlur.value, 1);
  f.ui.skinBlur.value = "9";
  f.ui.skinBlur.oninput({ target: f.ui.skinBlur });
  await f.ui.storagePick.onclick();
  await f.button("一键迁移并重启").onclick();
  assert.equal(f.indexedDB.current.skins[1].adjustments.blur, 9);
  const writes = f.calls.filter(call => call.name === "storage_image_write");
  assert.deepEqual(writes.map(call => call.options.headers["x-image-id"]), ["first", "second"]);
  assert.deepEqual(writes[1].args, bytes("second"));
  const { args } = f.calls.find(call => call.name === "storage_start");
  assert.equal(args.background.skins[1].adjustments.blur, 9);
  assert.equal(args.background.selected, "second");
  assert.equal(args.background.skins[0].image, undefined);
  assert.equal(args.background.skins[0].type, "image/webp");
});

test("快速重复确认只发一个任务，进度只更新值，取消后恢复保存能力", async () => {
  let reject;
  const f = fixture({ commands: {
    storage_start: () => new Promise((_, fail) => { reject = fail; }),
    storage_cancel: () => reject("已取消数据迁移"),
  } });
  await tick();
  await f.ui.storagePick.onclick();
  const start = f.button("一键迁移并重启");
  const result = start.onclick();
  start.onclick();
  await tick();
  assert.equal(f.names().filter(n => n === "storage_start").length, 1);
  const meter = f.ui.storageContent.children[1];
  const report = payload => f.events["storage-progress"]({ payload });
  report({ phase: "copying", done: 3, total: 4, cancellable: true, message: "正在复制" });
  assert.equal(f.ui.storageContent.children[1], meter);
  assert.equal(meter.children[0].style.width, "75%");
  assert.match(f.ui.storageContent.textContent, /正在复制/);
  const cancel = f.button("取消迁移");
  assert(!cancel.hidden);
  await cancel.onclick();
  await result;
  assert.equal(f.ui.storageDialogTitle.textContent, "迁移已取消");
  assert(!f.store.frozen);
  f.store.setItem("cg_privacy", "0");
  assert.equal(f.local.get("cg_privacy"), "0");
});

test("设置页按需统计，离开后取消，过时的统计结果不会覆盖重新进入后的数字", async () => {
  let finish;
  const f = fixture({ boot: { unified: true, path: "D:\\新目录" } });
  await tick();
  const measure = f.handlers.storage_info;
  f.handlers.storage_info = () => new Promise(resolve => { finish = resolve; });
  f.window.StoragePanel.visible(true);
  f.window.StoragePanel.visible(false);
  f.handlers.storage_info = measure;
  f.window.StoragePanel.visible(true);
  await tick();
  assert(f.names().includes("storage_cancel"));
  assert.equal(f.ui.storageTotal.textContent, "100 B");
  finish({ ...measure(), totalBytes: 300 });
  await tick();
  assert.equal(f.ui.storageTotal.textContent, "100 B");
  f.ui.storageDetails.onclick();
  assert.match(f.ui.storageContent.textContent, /D:\\新目录/);
  assert.match(f.ui.storageContent.textContent, /D:\\logs/);
});

test("统一布局不读旧版存储，多个面板并发保存按顺序合并，删除的更新说明不会回写", async () => {
  let finish;
  const f = fixture({ boot: { unified: true, preferences: values }, background: gallery(),
    commands: { storage_preferences: () => new Promise(resolve => { finish = resolve; }) } });
  await tick();
  const a = f.store.removeItem("aegis.pendingReleaseNotes");
  const b = f.store.setItem("cg_privacy", "0");
  await tick();
  assert.equal(f.names().filter(n => n === "storage_preferences").length, 1);
  f.handlers.storage_preferences = () => {};
  finish();
  await Promise.all([a, b]);
  const saved = f.calls.at(-1).args.values;
  assert.equal(saved["aegis.pendingReleaseNotes"], undefined);
  assert.equal(saved.cg_privacy, "0");
  assert.equal(saved.cg_retired_page_size, "100");
  assert.equal(f.local.get("cg_privacy"), "1");
  assert.equal(f.indexedDB.reads, 0);
  await f.ui.storagePick.onclick();
  await f.button("一键迁移并重启").onclick();
  assert.equal(f.calls.at(-1).args.background, null);
  assert(!f.names().includes("storage_image_write"));
  assert.equal(f.indexedDB.reads, 0);
});

test("统一位置读入多图后只改元数据，退出请求等待当前保存完成", async () => {
  let done;
  const f = fixture({ boot: { unified: true }, commands: {
    storage_background: () => copy(metadata),
    storage_background_save: () => new Promise(resolve => { done = resolve; }),
  } });
  await tick();
  assert.equal(f.ui.skinBlur.value, 1);
  f.ui.skinStrength.value = 44;
  f.ui.skinStrength.oninput({ target: f.ui.skinStrength });
  const exiting = f.events["storage-flush"]();
  await tick();
  assert(!f.names().includes("storage_image_write"));
  assert(!f.names().includes("storage_flushed"));
  assert.equal(f.calls.at(-1).args.metadata.skins[1].adjustments.strength, 44);
  done();
  await exiting;
  assert.equal(f.calls.at(-1).name, "storage_flushed");
  assert.equal(f.calls.at(-1).args.ok, true);
});

test("旧版清理只删九个键中未变更的值，图片内容或选中项若变更则保留整套旧图库", async () => {
  for (const kind of ["same", "bytes", "selected"]) {
    const background = gallery();
    if (kind === "bytes") background.skins[1].image = new Blob([bytes("first")], { type: "image/webp" });
    if (kind === "selected") background.selected = "first";
    const f = fixture({
      boot: { unified: true, legacyCleanup: true, legacyPreferences: values, legacyBackground: metadata },
      saved: { ...values, unrelated: "保留", cg_view_mode: "grid" }, background,
      commands: { storage_background: () => copy(metadata) },
    });
    await tick();
    assert.deepEqual([...f.local.keys()].sort(), ["cg_view_mode", "unrelated"]);
    assert.equal(!!f.indexedDB.current, kind !== "same");
    assert.equal(f.names().filter(n => n === "storage_legacy_done").length, 1);
  }
});

test("路径失效时仅显示恢复页，重试、重新定位和退出都交给原生处理", async () => {
  const f = fixture({ boot: { recovery: true, path: "F:\\数据" },
    scripts: ["preferences", "plans", "app", "close-window", "background", "storage", "updates"],
    commands: { storage_relocate: () => false } });
  await f.document.DOMContentLoaded();
  await tick();
  assert.deepEqual(f.names(), ["storage_bootstrap"]);
  assert.equal(f.ui.storageDialogTitle.textContent, "无法访问数据目录");
  assert(f.ui.storageClose.hidden && f.ui.appShell.inert);
  assert.match(f.ui.storageContent.textContent, /F:\\数据/);
  await f.button("重试").onclick();
  await f.button("重新定位").onclick();
  assert.deepEqual(f.calls.slice(1).map(c => c.args.pick), [false, true]);
  await f.button("退出").onclick();
  assert.equal(f.names().at(-1), "storage_exit");
  assert.equal(f.indexedDB.reads, 0);
});

test("启动时先等隐私和路径，读取失败不显示完整邮箱，目录按钮分别打开日志、档案与官方目录", async () => {
  for (const success of [true, false]) {
    let resolve, reject;
    const f = fixture({ scripts: ["preferences", "app"], commands: {
      storage_bootstrap: () => new Promise((ok, fail) => { resolve = ok; reject = fail; }),
    } });
    f.ctx.showToast = () => {};
    const init = f.document.DOMContentLoaded();
    assert.deepEqual(f.names(), ["storage_bootstrap"]);
    if (success) resolve({ unified: true, preferences: values, logPath: "E:\\logs\\guard.log", profilesPath: "E:\\profiles" });
    else reject(Error("磁盘断开"));
    await init;
    assert.equal(f.ui.privacyLabel.textContent, "隐私打码");
    assert.equal(f.ctx.pickDisplayEmail("private@example.org", ""), "未知邮箱");
    if (success) {
      assert.equal(f.ui.retiredPath.textContent, "E:\\profiles\\_retired");
      vm.runInContext('uiState.tab = "logs"; uiState.snapshot = {recentLogs: []}; renderTab()', f.ctx);
      assert.match(f.ui.logPathHint.textContent, /E:\\logs\\guard\.log/);
    }
    f.ui.btnOpenLogDir.onclick();
    f.ui.btnOpenRetiredDir.onclick();
    f.ui.btnOpenCodexDir.onclick();
    assert.deepEqual(f.calls.filter(c => c.name === "open_codex_folder_cmd").map(c => c.args.target), ["logs", "retired", "root"]);
  }
});

test("只读窗口可查占用，统计结果不解除只读限制，也不丢失旧目录待清理状态", async () => {
  const f = fixture({ boot: { readonly: true, cleanupId: "pending" } });
  await tick();
  f.window.StoragePanel.visible(true);
  await tick();
  assert(!f.ui.storageDetails.disabled);
  assert(f.ui.storagePick.disabled);
  assert(!f.ui.storagePending.hidden);
  assert(f.ui.backgroundFields.disabled);
  assert.throws(() => f.store.setItem("cg_privacy", "0"));
  assert.equal(f.local.get("cg_privacy"), "1");
  await f.ui.storagePick.onclick();
  assert(!f.names().includes("storage_pick"));
  f.ui.storageDetails.onclick();
  assert.doesNotMatch(f.ui.storageActions.textContent, /更改位置/);
});

test("只重试清理未完成项，原生端核对完成后收起待清理入口", async () => {
  const boot = { unified: true, path: "D:\\已切换", noticeKind: "warning",
    notice: "部分旧文件被占用", cleanupId: "task-1" };
  const f = fixture({ boot, commands: { storage_retry_cleanup() {
    boot.cleanupId = "";
    return "旧文件已清理";
  } } });
  await tick();
  assert.equal(f.ui.storageDialogTitle.textContent, "部分旧数据待清理");
  await f.button("重试清理").onclick();
  assert.equal(f.ui.storageDialogTitle.textContent, "旧数据清理完成");
  assert(f.ui.storagePending.hidden);
  assert(!f.names().includes("storage_start"));
  assert.equal(f.calls.find(c => c.name === "storage_retry_cleanup").args, undefined);
});

test("偏好保存失败时后续成功请求不会带上尚未提交的修改", async () => {
  const f = fixture({ boot: { unified: true, preferences: values },
    commands: { storage_preferences() { throw "无法写入"; } } });
  await tick();
  await assert.rejects(f.store.setItem("cg_view_mode", "grid"), /无法写入/);
  f.handlers.storage_preferences = () => {};
  await f.store.setItem("cg_privacy", "0");
  assert.equal(f.calls.at(-1).args.values.cg_view_mode, "list");
  assert.equal(f.calls.at(-1).args.values.cg_privacy, "0");
});

test("背景未保存时不启动迁移，退出请求收到失败反馈，重试成功后才允许重启", async () => {
  const f = fixture({ boot: { unified: true }, commands: {
    storage_background: () => copy(metadata),
    storage_background_save() { throw "磁盘已满"; },
  } });
  await tick();
  f.ui.skinStrength.value = 28;
  f.ui.skinStrength.oninput({ target: f.ui.skinStrength });
  await f.ui.storagePick.onclick();
  await f.button("一键迁移并重启").onclick();
  assert(!f.names().includes("storage_start"));
  assert(!f.store.frozen);
  assert.match(f.ui.storageContent.textContent, /背景未保存/);
  await f.events["storage-flush"]();
  assert.equal(f.calls.at(-1).args.ok, false);
  f.handlers.storage_background_save = () => {};
  f.ui.retrySkin.onclick();
  await f.events["storage-flush"]();
  assert.equal(f.calls.at(-1).args.ok, true);
});

test("页面重新加载只订阅已有迁移，切换目录后禁止取消", async () => {
  const f = fixture({ commands: {
    storage_status: () => ({ phase: "verifying", done: 4, total: 10, cancellable: true }),
  } });
  await tick();
  assert(f.store.frozen);
  assert.match(f.ui.storageContent.textContent, /40%/);
  assert(!f.button("取消迁移").hidden);
  f.events["storage-progress"]({ payload: { phase: "switching", cancellable: false } });
  assert(f.button("取消迁移").hidden);
  assert(!f.names().includes("storage_start"));
  f.events["storage-progress"]({ payload: { phase: "idle" } });
  assert.equal(f.ui.storageDialogTitle.textContent, "迁移已停止");
  assert(!f.store.frozen);
});
