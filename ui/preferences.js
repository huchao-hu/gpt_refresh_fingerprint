// 分散布局保留 WebView 原有存储。切换后只读写当前数据目录，旧键仅供一次性核对清理。
(() => {
  "use strict";
  const tauri = window.__TAURI__;
  const invoke = tauri?.core?.invoke;
  const keys = [
    "cg_privacy", "cg_view_mode", "cg_retired_view_mode", "cg_mail_master_view_mode", "cg_gpt_view_mode",
    "cg_accounts_page_size", "cg_retired_page_size", "cg_mail_master_page_size",
    "cg_accounts_order_v1", "cg_retired_order_v1", "cg_mail_master_order_v1",
    "cg_plan_interval_minutes", "cg_plan_badges_v1", "cg_gpt_dismissed_v1",
    "aegis.update", "aegis.pendingReleaseNotes",
  ];
  let boot = {}, values = {}, queue = Promise.resolve();
  let frozen = false;
  let resumeOrder = null;
  const pending = new Set();
  const staged = new Map();

  function select(source) {
    return Object.fromEntries(keys.filter(k => typeof source?.[k] === "string").map(k => [k, source[k]]));
  }
  function snapshot() {
    if (boot.failed) throw Error("读取设置失败，请重新启动应用后重试。");
    if (boot.unified) return { ...values };
    return select(Object.fromEntries(keys.map(k => [k, localStorage.getItem(k)])));
  }
  // 只合并尚未取值的快照。写入中的快照不可变，后续变更仍由同一个队列和 flush 跟踪。
  function seal(key, entry) {
    if (entry.read) {
      staged.delete(key);
      entry.value = entry.read();
      entry.read = null;
    }
    return entry.value;
  }
  // 更新说明和套餐可能同时保存。下一次写入从上次成功提交的内容开始合并。
  function change(key, value) {
    if (!keys.includes(key) || boot.failed || boot.readonly || frozen) throw Error("暂时无法保存设置。");
    const lazy = typeof value === "function";
    if (!boot.unified) {
      if (lazy) value = value();
      if (value === null) localStorage.removeItem(key);
      else localStorage.setItem(key, value);
      return;
    }
    const previous = staged.get(key);
    if (previous && lazy) {
      previous.read = value;
      return;
    }
    if (previous) seal(key,previous);
    const entry = lazy && {read:value};
    if (entry) staged.set(key,entry);
    const write = queue.then(async () => {
      if (entry) {
        value = seal(key,entry);
        if (values[key] === value) return;
      }
      const next = { ...values };
      if (value === null) delete next[key];
      else next[key] = value;
      await invoke("storage_preferences", { values: next });
      values = next;
    });
    queue = write.catch(() => {});
    return track(write);
  }
  function track(task) {
    pending.add(task);
    const done = () => pending.delete(task);
    task.then(done, done);
    return task;
  }
  async function flush() {
    await ready;
    if (boot.recovery) return;
    await window.BackgroundLibrary?.flush();
    while (pending.size) await Promise.all([...pending]);
  }

  async function cleanupLegacy() {
    if (!boot.legacyCleanup || !boot.unified || boot.readonly) return;
    await window.BackgroundLibrary.cleanupLegacy(boot.legacyBackground);
    const previous = select(boot.legacyPreferences);
    for (const [key, old] of Object.entries(previous)) {
      if (localStorage.getItem(key) === old) localStorage.removeItem(key);
    }
    await invoke("storage_legacy_done");
    boot.legacyCleanup = false;
    delete boot.legacyPreferences;
    delete boot.legacyBackground;
  }

  const ready = (async () => {
    if (!invoke) return;
    try {
      boot = { ...await invoke("storage_bootstrap") };
      values = select(boot.preferences);
      // 避免在全局启动信息中长期保留另一份设置。
      delete boot.preferences;
    } catch {
      boot = { failed: true };
    }
  })();
  window.AppPreferences = {
    get boot() { return boot; },
    get frozen() { return frozen; },
    freeze(value) {
      // 迁移只能带走冻结前已接受的内容，不能在之后才读取仍可变化的页面对象。
      if (value) for (const [key,entry] of staged) seal(key,entry);
      frozen = value;
      if (!value && resumeOrder) {
        const save = resumeOrder;
        resumeOrder = null;
        save();
      }
    },
    // 迁移取消才在原目录补存最后一次切号。迁移成功由新进程接收切号信息。
    deferAccountOrder(save) { resumeOrder = save; },
    getItem(key) {
      if (boot.failed) return key === "cg_privacy" ? "1" : null;
      return boot.unified ? values[key] ?? null : localStorage.getItem(key);
    },
    setItem: (key, value) => change(key, String(value)),
    setLatest: (key, read) => change(key, read),
    removeItem: key => change(key, null),
    ready, snapshot, flush, track, cleanupLegacy,
  };
  tauri?.event?.listen("storage-flush", async () => {
    let ok = false;
    try { await flush(); ok = true; }
    catch { /* 由原生端决定是否继续退出。 */ }
    await invoke("storage_flushed", { ok });
  });
})();
