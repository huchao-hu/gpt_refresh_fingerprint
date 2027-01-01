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
  cg_privacy: "1", cg_view_mode: "list", cg_retired_view_mode: "grid", cg_mail_master_view_mode: "list",
  cg_accounts_page_size: "50", cg_retired_page_size: "100", cg_mail_master_page_size: "100",
  cg_accounts_order_v1: JSON.stringify({ ids: ["B", "A"], transition: "test:1" }),
  cg_retired_order_v1: JSON.stringify({ ids: ["folder-2", "folder-1"] }),
  cg_mail_master_order_v1: JSON.stringify({ ids: ["m2", "m1"] }),
  cg_plan_interval_minutes: "12",
  cg_plan_badges_v1: JSON.stringify([["A", "PLUS", 1700000000]]),
  cg_gpt_dismissed_v1: JSON.stringify([["token:a1",1700000000]]),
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
  const pendingLabel = element("span");
  controls.storagePending.append(pendingLabel, controls.storagePendingDetails);
  controls.storagePending.querySelector = () => pendingLabel;
  const local = new Map(Object.entries(saved));
  const localStorage = {
    getItem: key => local.get(key) ?? null,
    setItem: (key, value) => local.set(key, value),
    removeItem: key => local.delete(key),
  };
  const indexedDB = database(background);
  const handlers = {
    storage_bootstrap: () => copy(boot),
    storage_cleanup_status: () => copy(boot),
    storage_status: () => ({ phase: "idle" }),
    storage_ui_ready: () => true,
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
    event: { async listen(name, fn) { events[name] = fn; return () => { delete events[name]; }; }, async emit() {} },
  };
  const window = { __TAURI__: api, addEventListener() {} };
  const document = {
    getElementById(id) { assert.ok(controls[id], id); return controls[id]; },
    createElement: element, querySelectorAll: () => [], querySelector: () => element(),
    addEventListener(name, callback) { document[name] = callback; },
    documentElement: { classList: { toggle() {} } },
  };
  const ctx = vm.createContext({
    window, document, localStorage, indexedDB, Blob, URL, Uint8Array, performance, crypto: { randomUUID }, Option: class {},
    setTimeout, clearTimeout, setInterval() {}, clearInterval() {}, requestAnimationFrame: queueMicrotask,
  });
  if (scripts.includes("app")) vm.runInContext(source("card-order.js"), ctx, { filename: "card-order.js" });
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

// 手动推进进度查询，覆盖断连及过时回调，不让测试依赖实际的 1.5 秒延时。
function progressClock(f) {
  const pending = new Set();
  f.ctx.setTimeout = fn => { pending.add(fn); return fn; };
  f.ctx.clearTimeout = fn => pending.delete(fn);
  return {
    get count() { return pending.size; },
    next() {
      assert.equal(pending.size, 1);
      const [fn] = pending;
      pending.delete(fn);
      return fn();
    },
  };
}

test("旧布局只带入允许的偏好键，便携版也保留更新项。取消选择不改变界面，非空目录需额外确认", async () => {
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
  assert.equal(f.local.size, Object.keys(values).length + 1);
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
  const preview = f.calls.find(call => call.name === "storage_preview").args;
  const metadata = new Blob([JSON.stringify(args.values), JSON.stringify(args.background)]).size;
  const images = writes.reduce((sum, entry) => sum + entry.args.byteLength, 0);
  assert.equal(preview.extraBytes, metadata * 2 + images);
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
  assert.equal(parseFloat(meter.children[0].style.width), (1 + 0.75) / 6 * 100);
  assert.match(f.ui.storageContent.textContent, /3 B \/ 4 B · 75%/);
  assert.match(f.ui.storageContent.textContent, /正在复制/);
  const cancel = f.button("取消迁移");
  assert(!cancel.hidden);
  await cancel.onclick();
  await result;
  assert.equal(f.calls.find(c => c.name === "storage_cancel").args.requestId,
    f.calls.find(c => c.name === "storage_start").args.requestId);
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

test("迁移冻结期间切号不影响导出内容，取消迁移仅保存最新顺序，随后允许手动重排", async () => {
  const f = fixture({ boot: { unified: true, preferences: values }, scripts: ["preferences", "app"] });
  f.ctx.showToast = () => assert.fail("冻结时不应误报保存错误");
  await f.document.DOMContentLoaded();
  const order = vm.runInContext("cardPages.accounts.order", f.ctx);
  const rows = current => ["A", "B", "C"].map(accountKey => ({ accountKey, isOnline: accountKey === current }));
  f.store.freeze(true);
  order.update(rows("C"), { previous: "B", current: "C", id: "test:2" });
  order.update(rows("A"), { previous: "C", current: "A", id: "test:3" });
  await f.store.flush();
  assert.deepEqual(copy(f.store.snapshot()), values);
  assert.equal(f.names().includes("storage_preferences"), false);
  f.store.freeze(false);
  await f.store.flush();
  assert.equal(f.names().filter(n => n === "storage_preferences").length, 1);
  const saved = () => JSON.parse(f.store.getItem("cg_accounts_order_v1"));
  assert.deepEqual(saved(), { ids: ["A", "C", "B"], transition: "test:3" });
  assert.ok(order.move(order.ids, "C", "B"));
  await f.store.flush();
  assert.deepEqual(saved(), { ids: ["A", "B", "C"], transition: "test:3" });
});

test("排序提交失败或只读只影响持久化，后续拖动可重试且不覆盖其他两个页面", async () => {
  for (const readonly of [true, false]) {
    const f = fixture({ boot: { unified: true, readonly, preferences: values }, scripts: ["preferences", "app"],
      commands: { storage_preferences() { throw "无法写入"; } } });
    const warnings = [];
    f.ctx.showToast = msg => warnings.push(msg);
    await f.document.DOMContentLoaded();
    const order = f.ctx.mailContext().masterOrder;
    order.update(["m1", "m2", "m3"].map(id => ({ id })));
    assert.ok(order.move(order.ids, "m1", "m2"));
    await tick();
    assert.deepEqual([...order.ids], ["m1", "m2", "m3"]);
    assert.match(warnings.at(-1), readonly ? /只读/ : /未保存/);
    assert.deepEqual(copy(f.store.snapshot()), values);
    f.handlers.storage_preferences = () => {};
    assert.ok(order.move(order.ids, "m3", "m1"));
    await f.store.flush();
    assert.equal(f.names().filter(n => n === "storage_preferences").length, readonly ? 0 : 2);
    const latest = JSON.stringify({ ids: ["m3", "m1", "m2"] });
    assert.deepEqual(copy(f.store.snapshot()), readonly ? values : { ...values, cg_mail_master_order_v1: latest });
  }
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

test("旧版清理只删允许的偏好键中未变更的值，图片内容或选中项若变更则保留整套旧图库", async () => {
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

test("统一目录独立保存主邮箱视图和每页条数，旧配置默认网格和 50 条，只读窗口允许临时切换", async () => {
  for (const readonly of [false, true]) {
    const preferences = { ...values };
    if (!readonly) {
      delete preferences.cg_mail_master_view_mode;
      delete preferences.cg_mail_master_page_size;
    }
    const f = fixture({ boot: { unified: true, readonly, preferences }, scripts: ["preferences", "app"] });
    f.ctx.showToast = () => {};
    await f.document.DOMContentLoaded();
    const updates = [];
    f.window.MailUI = {
      setMasterView: view => updates.push(view),
      renderMasterPage: () => context.onMasterPage(120, false),
    };
    vm.runInContext('uiState.tab = "mail"', f.ctx);
    const context = f.ctx.mailContext();
    assert.equal(context.masterView, readonly ? "list" : "grid");
    context.onMasterVisible(true);
    assert.equal(context.onMasterPage(120, true).end, readonly ? 100 : 50);
    f.ctx.changeCardPage(0, readonly ? 20 : 100);
    assert.equal(f.ui.pageSize.value, readonly ? "20" : "100");
    const view = readonly ? "grid" : "list";
    f.ctx.changeCardView(view);
    await f.store.flush();
    assert.deepEqual(updates, [view]);
    assert.equal(f.ctx.mailContext().masterView, view);
    assert.equal(f.names().includes("storage_preferences"), !readonly);
    if (!readonly) assert.deepEqual(copy(f.calls.at(-1).args.values), values);
    assert.equal(f.store.getItem("cg_mail_master_view_mode"), "list");
    assert.equal(f.store.getItem("cg_mail_master_page_size"), "100");
    assert.equal(f.store.getItem("cg_view_mode"), "list");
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
  assert.equal(f.calls.find(c => c.name === "storage_abort_window").args.requestId,
    f.calls.find(c => c.name === "storage_prepare_window").args.requestId);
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

test("独立窗确认可见后才保存和提交，连续点击沿用一个请求号", async () => {
  let ready;
  const f = fixture({ commands: {
    storage_prepare_window: () => new Promise(resolve => { ready = resolve; }),
  } });
  await tick();
  await f.ui.storagePick.onclick();
  const start = f.button("一键迁移并重启");
  let flushed = false;
  f.store.flush = async () => { flushed = true; };
  const result = start.onclick();
  await start.onclick();
  assert.equal(f.ui.storageDialogTitle.textContent, "正在准备迁移");
  assert(f.store.frozen && f.ui.storagePick.disabled);
  assert(!flushed && !f.names().includes("storage_start"));
  ready(true);
  await result;
  assert(flushed);
  assert.equal(f.names().filter(x => x === "storage_prepare_window").length, 1);
  const prepare = f.calls.find(c => c.name === "storage_prepare_window").args;
  const submit = f.calls.find(c => c.name === "storage_start").args;
  assert.equal(prepare.requestId, submit.requestId);
  assert.equal(prepare.previewId, submit.previewId);
  assert(!f.names().includes("storage_abort_window"));
  assert.match(f.ui.storageContent.textContent, /独立进度窗口/);
  assert.doesNotMatch(f.ui.storageContent.textContent, /复制应用数据/);
});

test("窗口创建失败不会开始迁移，解除锁定后允许重新预览", async () => {
  const f = fixture({ commands: {
    storage_prepare_window() { throw "无法打开进度窗口"; },
  } });
  await tick();
  await f.ui.storagePick.onclick();
  await f.button("一键迁移并重启").onclick();
  assert(!f.names().includes("storage_start"));
  assert(!f.store.frozen && !f.ui.storagePick.disabled);
  assert.match(f.ui.storageContent.textContent, /无法打开进度窗口/);
  assert.match(f.ui.storageContent.textContent, /尚未执行迁移/);
  await f.button("重试").onclick();
  assert.equal(f.ui.storageDialogTitle.textContent, "确认迁移应用数据");
});

test("独立窗口失联回到内置进度，拒绝迟到的旧任务消息，切换时进度不归零", async () => {
  const f = fixture({ commands: {
    storage_status: () => ({ phase: "waiting", requestId: "current", nativeWindow: true }),
  } });
  await tick();
  const report = (phase, args) => f.events["storage-progress"]({ payload: {
    requestId: "current", phase, nativeWindow: false, ...args,
  } });
  report("switching", { requestId: "other" });
  assert.match(f.ui.storageContent.textContent, /独立进度窗口/);
  report("copying", { done: 1, total: 1, cancellable: true });
  assert.match(f.ui.storageContent.textContent, /步骤 2 \/ 6/);
  assert.doesNotMatch(f.ui.storageContent.textContent, /100%/);
  assert.match(f.ui.storageContent.textContent, /等待确认/);
  assert(!f.button("取消迁移").hidden);
  const width = () => parseFloat(f.ui.storageContent.children[1].children[0].style.width);
  const copied = width();
  assert(copied > 0 && copied < 100);
  const full = { done: 1, total: 1, cancellable: true };
  report("settings", { ...full, message: "正在保存设置和背景" });
  assert.match(f.ui.storageContent.textContent, /正在保存设置和背景/);
  report("flushing", { ...full, message: "正在确认关键文件已写入磁盘" });
  report("copying", { ...full, message: "过时的进度" });
  assert.match(f.ui.storageContent.textContent, /步骤 2 \/ 6/);
  assert.match(f.ui.storageContent.textContent, /正在确认关键文件已写入磁盘/);
  assert.doesNotMatch(f.ui.storageContent.textContent, /100%|过时的进度/);
  assert.equal(width(), copied);
  report("verifying", { done: 0, total: 2 });
  assert.equal(width(), copied);
  assert.match(f.ui.storageContent.textContent, /复制应用数据已完成/);
  report("verifying", { done: 2, total: 2 });
  assert.match(f.ui.storageContent.textContent, /2 \/ 2 个文件/);
  const verified = width();
  report("switching");
  assert(f.button("取消迁移").hidden);
  assert.equal(width(), verified);
  report("idle", { requestId: "other" });
  assert(f.store.frozen);
  report("idle");
  assert(!f.store.frozen);
});

test("重载后在第二步恢复磁盘确认，独立窗口掉线的旧消息不回退且允许取消", async () => {
  const status = { phase: "flushing", nativeWindow: true, requestId: "flush",
    done: 0, total: 0, cancellable: true, message: "正在确认关键文件已写入磁盘" };
  const f = fixture({ boot: { migrationActive: true }, commands: { storage_status: () => status } });
  const clock = progressClock(f);
  await tick();
  assert(f.store.frozen);
  assert.match(f.ui.storageContent.textContent, /独立进度窗口/);
  const report = payload => f.events["storage-progress"]({ payload: { requestId: "flush", ...payload } });
  report({ phase: "settings", message: "过时的设置进度", nativeWindow: false });
  assert.match(f.ui.storageContent.textContent, /步骤 2 \/ 6/);
  assert.match(f.ui.storageContent.textContent, /正在确认关键文件已写入磁盘/);
  assert(!f.button("取消迁移").hidden);
  await f.button("取消迁移").onclick();
  assert.equal(f.calls.find(call => call.name === "storage_cancel").args.requestId, "flush");
  report({ phase: "idle" });
  assert(!f.store.frozen);
  assert.equal(clock.count, 0);
});

function migration() {
  return {
    id: "test-migration", elapsedMs: 17335, attempt: 2,
    steps: ["暂停后台任务", "复制应用数据", "校验数据库与文件", "重启应用", "验证新数据目录", "清理旧数据"]
      .map((label, i) => ({ label, ms: [35, 2600, 200, 12400, 1200, 900][i], status: "已完成" })),
  };
}

function backgroundBoot() {
  return { unified: true, migrationActive: false, migration: migration(), path: "D:\\新数据",
    cleanupId: "new", migrationId: "new", cleanup: true, cleaning: true };
}
const cleaned = { migrationId: "new", cleanup: false, cleaning: false, success: true, notice: "旧数据已清理" };
const retainedReport = { state: "retained", count: 3, bytes: 1536, profiles: 2, changed: 1,
  reason: "原文件已更改或无法核对，不会再自动删除。" };
const pendingReport = { state: "pending", count: 0, bytes: 0, profiles: 0, changed: 0, reason: "文件暂时被占用。" };

test("普通重启时保留上次清理结果供设置回查，不重复弹出迁移完成窗口", async () => {
  for (const report of [retainedReport, { ...pendingReport, state: "done" }, { ...retainedReport, count: 0, bytes: 0 }]) {
    const f = fixture({ boot: { unified: true, migrationActive: false, cleanupReport: report } });
    await tick();
    assert(!f.ui.storageDialog.open);
    assert.equal(f.ui.storagePending.hidden, report.state === "done");
    assert(!f.ui.storagePick.disabled);
    if (!report.count) assert.doesNotMatch(f.ui.storagePending.textContent, /0 个旧文件/);
    if (report.state === "retained" && !report.count) {
      f.ui.storagePendingDetails.onclick();
      assert.equal(f.ui.storageDialogTitle.textContent, "旧目录待核对");
      assert.doesNotMatch(f.ui.storageActions.textContent, /重试|删除/);
    }
  }
});

test("启动结果和存储明细按原生报告展示保留数量、大小及原因，不回显通知中的文件路径", async () => {
  const boot = { ...backgroundBoot(), ...cleaned, cleanupId: "", noticeKind: "success",
    cleanupReport: retainedReport, notice: "已完成 D:\\旧文件\\私密档案.json" };
  boot.migration.steps[5].status = "后台处理中";
  const f = fixture({ boot });
  await tick();
  assert.equal(f.ui.storageDialogTitle.textContent, "已保留部分旧文件");
  assert(!f.ui.storagePick.disabled && !f.ui.storagePending.hidden);
  assert.match(f.ui.storagePending.textContent, /3 个旧文件.*1.5 KB/);
  assert.doesNotMatch(f.ui.storageActions.textContent, /重试|删除/);
  assert(!f.names().includes("storage_cleanup_status"));
  function checkDetails() {
    const text = f.ui.storageContent.textContent;
    assert.match(text, /清理旧数据已保留 3 个文件/);
    assert.match(text, /1.5 KB/);
    assert.match(text, /账号档案 2 个.*其他文件 1 个/);
    assert(text.includes(retainedReport.reason));
    assert.doesNotMatch(text, /私密档案|后台处理中|待重试/);
  }
  checkDetails();
  f.button("完成").onclick();
  f.window.StoragePanel.visible(true);
  await tick();
  f.ui.storageDetails.onclick();
  checkDetails();
});

test("重试后最新报告替换过期的保留记录，临时占用时不显示未知的数量和大小", async () => {
  const boot = { ...backgroundBoot(), cleaning: false, cleanupReport: pendingReport };
  boot.migration.steps[5].status = "已保留 9 个文件";
  const f = fixture({ boot, commands: {
    storage_retry_cleanup: () => "已保留 9 个文件",
    storage_cleanup_status: () => ({ ...cleaned, notice: "已保留 9 个文件",
      cleanupReport: { ...pendingReport, state: "done", reason: "已清理全部旧文件。" } }),
  } });
  await tick();
  assert.match(f.ui.storageContent.textContent, /文件暂时被占用/);
  assert.match(f.ui.storageContent.textContent, /清理旧数据待重试/);
  assert.doesNotMatch(f.ui.storageContent.textContent, /已保留|0 个|0 B/);
  await f.button("重试清理").onclick();
  assert.equal(f.ui.storageDialogTitle.textContent, "旧数据清理完成");
  assert.match(f.ui.storageContent.textContent, /已清理全部旧文件/);
  assert.match(f.ui.storageContent.textContent, /清理旧数据已完成/);
  assert.doesNotMatch(f.ui.storageContent.textContent, /占用|待重试|已保留/);
  assert(!f.ui.storagePick.disabled && f.ui.storagePending.hidden);
});

test("清理重试报错后重新核对原生状态，查询失败也不泄露文件路径或解除限制", async () => {
  for (const offline of [false, true]) {
    const boot = { ...backgroundBoot(), cleaning: false, cleanupReport: pendingReport };
    const f = fixture({ boot, commands: {
      storage_retry_cleanup() { throw "无法打开 D:\\旧文件\\私密档案.json"; },
      storage_cleanup_status() {
        if (offline) throw "无法连接";
        return { ...boot, cleanupReport: { ...pendingReport, reason: "原磁盘暂时不可用。" } };
      },
    } });
    await tick();
    await f.button("重试清理").onclick();
    assert.equal(f.names().filter(name => name === "storage_cleanup_status").length, 1);
    assert.match(f.ui.storageContent.textContent, offline ? /无法读取清理结果/ : /原磁盘暂时不可用/);
    assert.doesNotMatch(f.ui.storageContent.textContent, /私密档案|文件暂时被占用/);
    assert(f.ui.storagePick.disabled && f.button("重试清理"));
  }
});

test("关闭后台进度后收到保留结果，可从设置回查且不能重试删除", async () => {
  const f = fixture({ boot: backgroundBoot() });
  await tick();
  f.button("继续使用").onclick();
  f.events["storage-cleanup-finished"]({ payload: { ...cleaned, success: false, notice: "核对结束",
    cleanupReport: { ...retainedReport, profiles: 0, changed: 3 } } });
  assert(!f.ui.storageDialog.open && !f.ui.storagePick.disabled && !f.ui.storagePending.hidden);
  f.ui.storagePendingDetails.onclick();
  assert.equal(f.ui.storageDialogTitle.textContent, "已保留部分旧文件");
  assert.match(f.ui.storageContent.textContent, /其他文件 3 个/);
  assert.doesNotMatch(f.ui.storageContent.textContent, /账号档案 0 个|后台处理中/);
  assert.doesNotMatch(f.ui.storageActions.textContent, /重试|删除/);
});

test("旧版设置清理失败与文件保留并存，重试设置后仍可查看保留原因", async () => {
  let retry = false;
  const f = fixture({ boot: { ...backgroundBoot(), legacyCleanup: true }, commands: {
    storage_legacy_done() { if (!retry) throw "被占用"; },
  } });
  await tick();
  f.events["storage-cleanup-finished"]({ payload: { ...cleaned, success: false, cleanupReport: retainedReport } });
  assert.match(f.ui.storageContent.textContent, /旧版界面数据未清理/);
  assert.match(f.ui.storageContent.textContent, /重试只会清理旧版界面数据/);
  assert(f.ui.storageContent.textContent.includes(retainedReport.reason));
  retry = true;
  await f.button("重试清理").onclick();
  assert(!f.names().includes("storage_retry_cleanup"));
  assert.equal(f.ui.storageDialogTitle.textContent, "已保留部分旧文件");
  assert.match(f.ui.storageContent.textContent, /清理旧数据已保留 3 个文件/);
  assert(f.ui.storageContent.textContent.includes(retainedReport.reason));
});

test("后台核对不阻塞界面交接，保留六步、允许修改设置，关闭结果后不再弹窗", async () => {
  const f = fixture({ boot: backgroundBoot() });
  const clock = progressClock(f);
  await tick();
  assert.equal(f.names().filter(name => name === "storage_ui_ready").length, 1);
  assert.equal(f.names().filter(name => name === "storage_cleanup_status").length, 1);
  assert.equal(clock.count, 0);
  assert.match(f.ui.storageContent.textContent, /前台用时 17.3 秒/);
  assert.match(f.ui.storageContent.textContent, /清理旧数据后台处理中$/);
  assert.match(f.ui.storagePending.textContent, /后台/);
  assert.doesNotMatch(f.ui.storageActions.textContent, /重试/);
  assert(!f.ui.storageClose.hidden && !f.store.frozen && !f.ui.appShell.inert);
  f.button("继续使用").onclick();
  f.store.setItem("cg_privacy", "0");
  await f.store.flush();
  assert(f.names().includes("storage_preferences"));
  await f.ui.storagePick.onclick();
  assert(!f.names().includes("storage_pick"));
  const report = f.events["storage-cleanup-finished"];
  report({ payload: { ...cleaned, migrationId: "old" } });
  assert(f.ui.storagePick.disabled);
  report({ payload: cleaned });
  assert(!f.events["storage-cleanup-finished"]);
  assert(!f.ui.storageDialog.open && f.ui.storagePending.hidden && !f.ui.storagePick.disabled);
  assert(!f.names().includes("storage_info"));
});

test("后台完成通知早于页面订阅时补查状态，迟到的查询不能覆盖更新的完成结果", async () => {
  for (const early of [true, false]) {
    let resolve;
    const boot = backgroundBoot();
    const f = fixture({ boot, commands: {
      storage_cleanup_status: () => early ? cleaned : new Promise(done => { resolve = done; }),
    } });
    await tick();
    if (!early) {
      f.events["storage-cleanup-finished"]({ payload: { ...cleaned, success: false, notice: "已保留 2 个文件" } });
      resolve(boot);
      await tick();
    }
    assert(!f.ui.storagePick.disabled && f.ui.storagePending.hidden);
    assert.equal(f.ui.storageDialogTitle.textContent, early ? "旧数据清理完成" : "已保留部分旧文件");
    assert.match(f.ui.storageContent.textContent, early ? /清理旧数据已完成/ : /已保留 2 个文件/);
    assert.doesNotMatch(f.ui.storageContent.textContent, /后台处理中|待重试/);
  }
});

test("后台任务早于启动配置读取结束，摘要残留的处理中状态也会核对", async () => {
  const boot = { ...backgroundBoot(), ...cleaned, cleanupId: "" };
  boot.migration.steps[5].status = "后台处理中";
  const f = fixture({ boot });
  await tick();
  assert.equal(f.names().filter(name => name === "storage_cleanup_status").length, 1);
  assert(!f.ui.storagePick.disabled);
  assert.match(f.ui.storageContent.textContent, /清理旧数据已完成/);
  assert.doesNotMatch(f.ui.storageContent.textContent, /后台处理中/);
});

test("完成事件丢失后进入设置，统计发现变化才补查一次轻量状态", async () => {
  const boot = backgroundBoot();
  const f = fixture({ boot });
  await tick();
  f.button("继续使用").onclick();
  Object.assign(boot, cleaned, { cleanupId: "" });
  const measure = f.handlers.storage_info;
  f.handlers.storage_info = () => ({ ...measure(), ...cleaned });
  f.window.StoragePanel.visible(true);
  await tick();
  assert.equal(f.names().filter(name => name === "storage_cleanup_status").length, 2);
  assert(!f.ui.storagePick.disabled && !f.ui.storageDialog.open && f.ui.storagePending.hidden);
  assert(!f.events["storage-cleanup-finished"]);
});

test("后台核对失败后允许重试，再次转入后台时旧按钮不能重复启动", async () => {
  const boot = backgroundBoot();
  const f = fixture({ boot, commands: { storage_retry_cleanup: () => "已启动后台清理" } });
  await tick();
  f.events["storage-cleanup-finished"]({ payload: { ...cleaned, cleanup: true, cleanupId: "new",
    success: false, notice: "无法核对文件" } });
  assert.match(f.ui.storageContent.textContent, /无法核对文件/);
  assert(f.ui.storagePick.disabled);
  const retry = f.button("重试清理");
  await retry.onclick();
  await retry.onclick();
  assert.equal(f.names().filter(name => name === "storage_retry_cleanup").length, 1);
  assert.match(f.ui.storageContent.textContent, /后台处理中/);
  assert.doesNotMatch(f.ui.storageActions.textContent, /重试/);
  f.events["storage-cleanup-finished"]({ payload: cleaned });
  assert(!f.ui.storagePick.disabled);
});

test("后台文件核对完成不会掩盖旧偏好清理失败，重试只处理旧设置", async () => {
  let retry = false;
  const f = fixture({ boot: { ...backgroundBoot(), legacyCleanup: true }, commands: {
    storage_legacy_done() { if (!retry) throw "配置被占用"; },
  } });
  await tick();
  assert.match(f.ui.storageContent.textContent, /后台处理中/);
  f.events["storage-cleanup-finished"]({ payload: cleaned });
  assert(f.ui.storagePick.disabled);
  assert.match(f.ui.storageContent.textContent, /旧版界面数据未清理/);
  retry = true;
  await f.button("重试清理").onclick();
  assert(!f.names().includes("storage_retry_cleanup"));
  assert.equal(f.ui.storageWarning.textContent, "");
  assert(!f.ui.storagePick.disabled);
  assert.match(f.ui.storageContent.textContent, /清理旧数据已完成/);
});

test("后台处理事件订阅失败才定时查轻量状态，清理完成后恢复明细操作并停止补查", async () => {
  const boot = backgroundBoot();
  let status = boot;
  const f = fixture({ boot, commands: { storage_cleanup_status: () => status } });
  const clock = progressClock(f);
  const api = f.window.__TAURI__.event, listen = api.listen;
  api.listen = (name, fn) => name === "storage-cleanup-finished" ? Promise.reject("暂不可用") : listen(name, fn);
  await tick();
  f.button("继续使用").onclick();
  f.window.StoragePanel.visible(true);
  await tick();
  f.ui.storageDetails.onclick();
  assert.doesNotMatch(f.ui.storageActions.textContent, /更改位置/);
  assert.match(f.ui.storageContent.textContent, /后台处理中/);
  status = cleaned;
  clock.next();
  await tick();
  assert.equal(clock.count, 0);
  assert.equal(f.ui.storageDialogTitle.textContent, "存储明细");
  assert.match(f.ui.storageActions.textContent, /更改位置/);
  assert.match(f.ui.storageContent.textContent, /清理旧数据已完成/);
});

test("结果页完成两帧绘制后才确认交接，正常启动和恢复页均不依赖仪表盘", async () => {
  for (const state of [
    { notice: "核对通过", noticeKind: "success" }, { notice: "" }, { recovery: true },
    { notice: "仍使用原位置", noticeKind: "warning" }, { cleanupId: "retry" },
  ]) {
    const f = fixture({ boot: { ...state, path: "D:\\测试目录", unified: true, migration: migration() } });
    const frames = [];
    f.ctx.requestAnimationFrame = fn => frames.push(fn);
    await tick();
    assert(f.ui.storageDialog.open);
    assert.match(f.ui.storageContent.textContent, /本次迁移记录/);
    assert.match(f.ui.storageContent.textContent, /第 2 次启动 · 总用时 17.3 秒/);
    assert.match(f.ui.storageContent.textContent, /不足 0.1 秒/);
    assert.match(f.ui.storageContent.textContent, /清理旧数据/);
    assert(!f.names().includes("storage_status"));
    assert(!f.names().includes("storage_ui_ready"));
    frames.shift()();
    assert(!f.names().includes("storage_ui_ready"));
    frames.shift()();
    await tick();
    assert.equal(f.calls.filter(c => c.name === "storage_ui_ready").length, 1);
    assert.equal(f.calls.at(-1).args.id, "test-migration");
    if (state.recovery) assert(f.ui.appShell.inert);
    if (state.cleanupId) assert(f.button("重试清理"));
  }
});

test("旧偏好清理完后刷新本次记录再交接，拒绝无关迁移的耗时", async () => {
  for (const same of [true, false]) {
    let finish;
    const updated = migration();
    updated.id = same ? "test-migration" : "other";
    updated.elapsedMs = 19000;
    const f = fixture({ boot: { unified: true, legacyCleanup: true, migration: migration() }, commands: {
      storage_legacy_done: () => new Promise(resolve => { finish = resolve; }),
      storage_summary: () => updated, storage_ui_ready: () => true,
    } });
    await tick();
    assert(!f.names().includes("storage_ui_ready"));
    finish();
    await tick();
    assert.deepEqual(f.names().slice(-2), ["storage_summary", "storage_ui_ready"]);
    assert.match(f.ui.storageContent.textContent, same ? /总用时 19 秒/ : /总用时 17.3 秒/);
  }
});

test("迁移后的配置读取异常时，显示恢复说明后才向进度窗口确认", async () => {
  const f = fixture({ commands: {
    storage_bootstrap() { throw "无法读取设置"; },
    storage_summary: () => migration(), storage_ui_ready: () => true,
  } });
  await tick();
  assert(f.ui.storagePick.disabled);
  assert.match(f.ui.storageDialogTitle.textContent, /未能读取/);
  assert.match(f.ui.storageContent.textContent, /重启应用/);
  assert.equal(f.calls.find(c => c.name === "storage_summary").args.legacyFailed, null);
  assert.equal(f.calls.at(-1).name, "storage_ui_ready");
});

test("隐藏窗口不会提早确认交接，显示后重试失败的首次确认", async () => {
  let attempts = 0;
  const f = fixture({ boot: { migration: migration() }, commands: {
    storage_ui_ready: () => ++attempts > 1,
  } });
  f.document.hidden = true;
  f.ctx.setTimeout = queueMicrotask;
  await tick();
  assert(f.ui.storageDialog.open);
  assert.equal(attempts, 0);
  f.document.hidden = false;
  f.document.visibilitychange();
  await tick();
  assert.equal(attempts, 2);
  assert(!f.names().includes("storage_start"));
});

test("中断后保留实际步骤结果，不为未完成的校验虚构时间", async () => {
  const summary = migration();
  summary.steps[4] = { label: "验证新数据目录", status: "未通过", ms: null };
  summary.steps[5] = { label: "清理旧数据", status: "未执行", ms: null };
  const f = fixture({ boot: { migration: summary, noticeKind: "warning", notice: "仍使用原位置" } });
  await tick();
  assert.match(f.ui.storageContent.textContent, /仍使用原位置/);
  assert.match(f.ui.storageContent.textContent, /验证新数据目录未通过清理旧数据未执行/);
  assert.doesNotMatch(f.ui.storageDialogTitle.textContent, /迁移完成/);
  assert(!f.names().includes("storage_retry_cleanup"));
});

test("页面重载只释放准备状态的旧请求，若同时开始迁移则接续已有任务", async () => {
  for (const running of [false, true]) {
    let status = { phase: "preparing", requestId: "old", nativeWindow: true };
    const f = fixture({ commands: {
      storage_status: () => status,
      storage_abort_window({ requestId }) {
        assert.equal(requestId, "old");
        status = running ? { ...status, phase: "waiting" } : { phase: "idle" };
      },
    } });
    await tick();
    assert.equal(f.names().filter(c => c === "storage_abort_window").length, 1);
    assert(!f.names().includes("storage_start"));
    assert.equal(f.store.frozen, running);
    assert.equal(f.ui.storagePick.disabled, running);
    if (running) f.events["storage-progress"]({ payload: { phase: "idle", requestId: "old" } });
  }
});

test("当前页面已确认迁移时，迟到的准备状态不会中断正在保存的设置", async () => {
  let status, flush;
  const f = fixture({ commands: {
    storage_status: () => new Promise(resolve => { status = resolve; }),
    storage_prepare_window: () => true,
  } });
  await tick();
  await f.ui.storagePick.onclick();
  f.store.flush = () => new Promise(resolve => { flush = resolve; });
  const start = f.button("一键迁移并重启").onclick();
  await tick();
  const requestId = f.calls.find(c => c.name === "storage_prepare_window").args.requestId;
  status({ phase: "preparing", requestId, nativeWindow: true });
  await tick();
  assert(!f.names().includes("storage_abort_window"));
  assert(f.store.frozen);
  flush();
  await start;
});

test("原生窗口掉线时使用最新计数恢复内置进度", async () => {
  const f = fixture({ commands: { storage_status: () => ({
    phase: "copying", requestId: "current", nativeWindow: true, done: 7, total: 10, cancellable: true,
  }) } });
  await tick();
  f.events["storage-progress"]({ payload: {
    phase: "copying", requestId: "current", nativeWindow: false, done: 2, total: 10, cancellable: true,
  } });
  assert.match(f.ui.storageContent.textContent, /70%/);
  assert(!f.button("取消迁移").hidden);
  f.events["storage-progress"]({ payload: { phase: "idle", requestId: "current" } });
});

test("空闲启动不订阅或查询进度，独立窗口正常时不轮询，失联后恢复且相同进度不重绘", async () => {
  let finish;
  const status = { phase: "copying", done: 2, total: 5, nativeWindow: true, cancellable: true };
  const f = fixture({ boot: { migrationActive: false }, commands: {
    storage_prepare_window: () => true,
    storage_start: () => new Promise(resolve => { finish = resolve; }),
    storage_status: () => ({ ...status }),
  } });
  await tick();
  assert(!f.events["storage-progress"]);
  const clock = progressClock(f);
  await f.ui.storagePick.onclick();
  const start = f.button("一键迁移并重启").onclick();
  await tick();
  f.events["storage-progress"]({ payload: { ...status } });
  assert.equal(clock.count, 0);
  assert(!f.names().includes("storage_status"));
  status.nativeWindow = false;
  f.events["storage-progress"]({ payload: { ...status } });
  assert.match(f.ui.storageContent.textContent, /40%/);
  let writes = 0;
  Object.defineProperty(f.ui.storageContent.children[1].children[0].style, "width", { set() { writes++; } });
  await clock.next();
  assert.equal(writes, 0);
  status.done++;
  await clock.next();
  assert.equal(writes, 1);
  assert.match(f.ui.storageContent.textContent, /60%/);
  finish();
  await start;
  assert.equal(clock.count, 0);
  assert(f.button("取消迁移").hidden);
});

test("首次操作遇到订阅延迟或失败时仍可核对进度，补上订阅后停止独立窗轮询", async () => {
  for (const failed of [true, false]) {
    let subscribe, abort;
    const status = { phase: "copying", nativeWindow: true, done: 1, total: 2 };
    const f = fixture({ boot: { migrationActive: false }, commands: {
      storage_prepare_window: () => true,
      storage_start: () => new Promise((_, reject) => { abort = reject; }),
      storage_status: () => ({ ...status }),
    } });
    await tick();
    const clock = progressClock(f);
    const api = f.window.__TAURI__.event;
    const listen = api.listen;
    api.listen = (...args) => new Promise((resolve, reject) => {
      subscribe = () => failed ? reject("暂时无法订阅") : resolve(listen(...args));
    });
    await f.ui.storagePick.onclick();
    const start = f.button("一键迁移并重启").onclick();
    await tick();
    await clock.next();
    subscribe();
    await tick();
    status.nativeWindow = !failed;
    await clock.next();
    assert.equal(clock.count, failed ? 1 : 0);
    assert.match(f.ui.storageContent.textContent, failed ? /50%/ : /独立进度窗口/);
    abort("已取消数据迁移");
    await start;
    assert.equal(clock.count, 0);
    assert(!f.store.frozen);
  }
});

test("页面重载接续后收到停止通知，迟到的查询不恢复定时器或覆盖已停止页面", async () => {
  let resolve;
  const status = { phase: "copying", requestId: "existing", nativeWindow: true };
  const f = fixture({ boot: { migrationActive: true }, commands: { storage_status: () => status } });
  const clock = progressClock(f);
  await tick();
  f.handlers.storage_status = () => new Promise(done => { resolve = done; });
  const request = clock.next();
  f.events["storage-progress"]({ payload: { phase: "idle", requestId: status.requestId } });
  resolve({ ...status, nativeWindow: false });
  await request;
  assert.equal(clock.count, 0);
  assert.equal(f.ui.storageDialogTitle.textContent, "迁移已停止");
  assert(!f.names().includes("storage_start"));
});

test("连续唤回独立进度窗口只发送一次匹配请求，唤回失败时按实际状态切回内置进度", async () => {
  let resolveFocus;
  const status = { phase: "copying", requestId: "native", nativeWindow: true, done: 1, total: 2, cancellable: true };
  const f = fixture({ commands: {
    storage_status: () => ({ ...status }),
    storage_focus_window: () => new Promise(resolve => { resolveFocus = resolve; }),
  } });
  await tick();
  const focus = f.button("显示进度窗口");
  const pending = focus.onclick();
  await focus.onclick();
  assert(focus.disabled);
  assert.deepEqual(f.calls.filter(c => c.name === "storage_focus_window").map(c => c.args.requestId), ["native"]);
  resolveFocus(true);
  await pending;
  assert(!focus.disabled);
  assert.equal(f.names().filter(c => c === "storage_status").length, 1);
  f.handlers.storage_focus_window = () => false;
  await focus.onclick();
  assert.match(f.ui.storageContent.textContent, /暂时无法显示/);
  status.nativeWindow = false;
  await focus.onclick();
  assert.match(f.ui.storageContent.textContent, /50%/);
  assert(!f.button("取消迁移").hidden);
  assert(f.store.frozen);
  assert(!f.names().some(name => ["storage_start", "storage_prepare_window", "storage_cancel"].includes(name)));
  f.events["storage-progress"]({ payload: { phase: "idle", requestId: "native" } });
});

test("等待用户重试的时长单独显示，保持原生总用时不变", async () => {
  for (const retryWaitMs of [0, 2510]) {
    const f = fixture({ boot: { migration: { ...migration(), retryWaitMs } } });
    await tick();
    const text = f.ui.storageContent.textContent;
    assert.match(text, /总用时 17.3 秒/);
    assert.match(text, /含主界面启动时间/);
    if (retryWaitMs) assert.match(text, /等待手动重试 2.5 秒/);
    else assert.doesNotMatch(text, /等待手动重试/);
  }
});

test("启动明细在结果绘制前刷新，未确认时快速关闭结果也不提前允许下一次迁移", async () => {
  const f = fixture({ boot: { migration: migration() }, commands: {
    storage_summary: () => ({ ...migration(), elapsedMs: 25000 }),
  } });
  const frames = [];
  f.ctx.requestAnimationFrame = fn => frames.push(fn);
  await tick();
  const args = f.calls.find(c => c.name === "storage_summary").args;
  assert.deepEqual(copy(args), { id: "test-migration", legacyFailed: false, legacyMs: 0 });
  assert.match(f.ui.storageContent.textContent, /总用时 25 秒/);
  f.button("完成").onclick();
  await f.ui.storagePick.onclick();
  assert(!f.names().includes("storage_pick"));
  frames.shift()();
  frames.shift()();
  await tick();
  assert.equal(f.calls.at(-1).name, "storage_ui_ready");
  assert(!f.ui.storagePick.disabled);
});

test("旧设置清理失败上报实际耗时，重试成功保留六步明细并清掉旧警告", async () => {
  let retry = false;
  const f = fixture({ boot: { migration: migration(), legacyCleanup: true, unified: true }, commands: {
    storage_legacy_done() { if (!retry) throw "配置被占用"; },
    storage_summary: () => {
      const summary = migration();
      summary.steps[5].status = "待重试";
      return summary;
    },
  } });
  let at = 20;
  f.ctx.performance = { now: () => (at += 155.9) };
  await tick();
  const args = f.calls.find(c => c.name === "storage_summary").args;
  assert.deepEqual(copy(args), { id: "test-migration", legacyFailed: true, legacyMs: 156 });
  assert.match(f.ui.storageContent.textContent, /待重试/);
  retry = true;
  await f.button("重试清理").onclick();
  assert.equal(f.ui.storageDialogTitle.textContent, "旧数据清理完成");
  assert.match(f.ui.storageContent.textContent, /清理旧数据已完成/);
  assert.match(f.ui.storageContent.textContent, /本次迁移记录/);
  assert.doesNotMatch(f.ui.storageContent.textContent, /待重试/);
});
