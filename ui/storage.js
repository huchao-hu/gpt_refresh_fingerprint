// 目录选择、空间校验和文件操作均由原生端完成。确认按钮只提交原生预览编号。
(() => {
  "use strict";
  const store = window.AppPreferences;
  const tauri = window.__TAURI__;
  const invoke = tauri?.core?.invoke;
  if (!store || !invoke) return;
  const el = id => document.getElementById(id);
  const dialog = el("storageDialog"), title = el("storageDialogTitle"), close = el("storageClose");
  const actions = el("storageActions"), content = el("storageContent");
  const pickButton = el("storagePick"), measureButton = el("storageMeasure"), detailsButton = el("storageDetails");
  const labels = {
    mail: ["邮箱数据", "#589aff"], profiles: ["账号档案", "#40d1bd"],
    settings: ["设置与背景", "#b097f7"], logs: ["审计日志", "#efb16c"],
  };
  const phases = [
    ["waiting", "暂停后台任务"], ["copying", "复制应用数据"], ["verifying", "校验数据库与文件"],
    ["switching", "重启并验证新目录"], ["cleaning", "自动删除已迁移的旧数据"],
  ];
  const boot = () => store.boot;
  const current = () => boot().unified ? boot().path : "分散存储";
  let info, showing = false, measuring = false, generation = 0, busy = false;
  let moving = false, progress, cancelRequested = false;
  let statusTimer;
  let openDetailsAfterMeasure = false;

  function size(bytes) {
    const units = ["B", "KB", "MB", "GB", "TB"];
    let unit = 0;
    while (bytes >= 1024 && unit < units.length - 1) { bytes /= 1024; unit++; }
    return Number(bytes.toFixed(bytes < 10 ? 2 : 1)) + " " + units[unit];
  }
  function node(tag, text, className = "") {
    const result = document.createElement(tag);
    result.className = className;
    result.textContent = text;
    return result;
  }
  function group(className, ...children) {
    const div = node("div", "", className);
    div.append(...children);
    return div;
  }
  const path = value => node("p", value, "storage-path");
  const box = (...rows) => group("storage-box", ...rows);
  const row = (...children) => group("storage-row", ...children);
  function item(label, detail, end = "") {
    const text = group("", node("strong", label));
    if (detail) text.append(typeof detail === "string" ? node("p", detail) : detail);
    return group("storage-item", text, node("span", end));
  }
  function note(text, kind = "") {
    const p = node("p", text, "storage-note " + kind);
    p.setAttribute("role", kind === "error" ? "alert" : "status");
    return p;
  }
  function button(text, handler, kind = "btn-secondary") {
    const result = node("button", text, "btn " + kind);
    result.type = "button";
    result.onclick = handler;
    return result;
  }
  const main = (text, handler) => button(text, handler, "btn-primary");
  const back = (text = "取消") => button(text, () => dialog.close());
  function settings() {
    dialog.close();
    if (!showing) document.querySelector('[data-tab="settings"]')?.click();
  }
  function sheet(name, body, footer, locked = false) {
    title.textContent = name;
    content.replaceChildren(...body);
    content.scrollTop = 0;
    actions.replaceChildren(...footer);
    close.hidden = locked;
    if (!dialog.open) dialog.showModal();
    title.focus();
  }
  close.onclick = () => dialog.close();
  dialog.oncancel = event => { if (close.hidden || busy) event.preventDefault(); };

  function warning(error = "") {
    el("storageWarning").textContent = error || (boot().failed ? "未能读取数据位置，请重启应用后重试。" :
      boot().readonly ? "只读窗口无法迁移，请在主窗口操作。" : "");
  }
  function controls() {
    const pending = !!(boot().cleanupId || boot().legacyCleanup);
    pickButton.disabled = !!(busy || moving || pending || boot().readonly || boot().failed);
    detailsButton.disabled = busy || moving || !info;
    measureButton.disabled = busy || moving;
    el("storagePending").hidden = !pending;
  }
  function paintUsage() {
    el("storageTotal").textContent = size(info.totalBytes);
    const bar = el("storageBar"), legend = el("storageLegend");
    bar.replaceChildren();
    legend.replaceChildren();
    for (const { key, bytes } of info.items) {
      const [name, color] = labels[key];
      const entry = node("span", name);
      entry.style.setProperty("--accent", color);
      entry.append(node("small", size(bytes)));
      legend.append(entry);
      if (!bytes) continue;
      const segment = node("span", "");
      segment.style.setProperty("--accent", color);
      segment.style.flex = String(bytes);
      bar.append(segment);
    }
  }
  async function extraBytes() {
    if (boot().unified) return 0;
    const metadata = await window.BackgroundLibrary.snapshot();
    const values = store.snapshot();
    return new Blob([JSON.stringify(values), metadata ? JSON.stringify(metadata) : ""]).size
      + (metadata?.skins.reduce((sum, s) => sum + s.size, 0) ?? 0);
  }
  // 只在打开设置时计算占用。离开页面或取消统计后忽略旧结果。
  async function measure() {
    if (measuring || moving || boot().failed) return;
    const request = ++generation;
    measuring = true;
    warning();
    el("storageTotal").textContent = "正在统计…";
    measureButton.hidden = false;
    measureButton.textContent = "取消统计";
    try {
      const result = await invoke("storage_info");
      if (request !== generation) return;
      const extra = await extraBytes();
      if (request !== generation) return;
      result.items.find(item => item.key === "settings").bytes += extra;
      result.totalBytes += extra;
      info = result;
      paintUsage();
      if (openDetailsAfterMeasure && !dialog.open) details();
    } catch (err) {
      if (request !== generation) return;
      warning(String(err));
      el("storageTotal").textContent = "统计失败";
    } finally {
      if (request === generation) {
        openDetailsAfterMeasure = false;
        measuring = false;
        measureButton.textContent = "重新统计";
        controls();
      }
    }
  }
  async function stopMeasuring() {
    if (!measuring || moving) return;
    generation++;
    openDetailsAfterMeasure = false;
    measuring = false;
    measureButton.textContent = "重新统计";
    el("storageTotal").textContent = info ? size(info.totalBytes) : "已取消";
    try { await invoke("storage_cancel"); } catch (err) { warning(String(err)); }
  }
  measureButton.onclick = () => measuring ? stopMeasuring() : measure();
  window.StoragePanel = {
    visible(next) {
      if (next === showing) return;
      showing = next;
      if (next) measure();
      else stopMeasuring();
    },
  };

  function details() {
    const rows = info.items.map(({ key, bytes, path: location }) => item(labels[key][0], path(location), size(bytes)));
    const buttons = [back("返回")];
    if (!pickButton.disabled) buttons.push(main("更改位置", pick));
    sheet("存储明细", [
      item("当前存储", path(current())), box(...rows),
      note("仅迁移 Codex Aegis 管理的数据。官方 Codex、Cockpit Tools 和手动另存的附件、导出文件留在原位。"),
    ], buttons);
  }
  detailsButton.onclick = details;

  async function pick() {
    if (pickButton.disabled) return;
    busy = true;
    controls();
    let selected;
    try {
      await stopMeasuring();
      selected = await invoke("storage_pick");
    } catch (err) {
      sheet("无法选择文件夹", [note(String(err), "error")], [back(), main("重试", pick)]);
    } finally {
      busy = false;
      controls();
    }
    if (!selected) return;
    if (!selected.nonEmpty) return preview(selected);
    sheet("所选文件夹已有文件", [
      box(item("所选文件夹", path(selected.path), "已有文件"),
        item("建议使用独立子目录", path(selected.path.replace(/[\\/]+$/, "") + "\\AegisData"))),
      note("只向新建的子目录写入应用数据。已有文件保持原样，下一步可核对完整路径。"),
      node("p", "确认迁移后，应用会校验数据并重启。新位置启用成功后，自动删除原位置中已迁移的应用数据。"),
    ], [button("重选空文件夹", pick), main("使用独立子目录", () => preview(selected))]);
  }
  pickButton.onclick = pick;

  function interrupted(err, selected, target, started) {
    const message = err?.message || String(err);
    const cancelled = message.includes("已取消");
    const occupied = /任务|占用|实例|正在更新/.test(message);
    const name = cancelled ? "迁移已取消" : occupied ? "暂时无法迁移" : started ? "迁移已中断" : "更改数据位置";
    const buttons = [button("返回设置", settings), button("重新选择", pick)];
    if (!cancelled) buttons.push(main("重试", () => preview(selected)));
    sheet(name, [
      box(item("本次目标", path(target))), note(message, cancelled ? "" : occupied ? "warning" : "error"),
      node("p", started ? "请按提示处理后重试。重试前会重新检查目标位置。" : "尚未执行迁移，原数据保持不变。"),
    ], buttons);
  }

  async function preview(selected) {
    if (moving || busy) return;
    busy = true;
    controls();
    sheet("检查数据位置", [path(selected.path), node("p", "正在检查目录、磁盘空间与应用数据…")], [], true);
    try {
      const result = await invoke("storage_preview", {
        path: selected.path, subfolder: selected.nonEmpty, extraBytes: await extraBytes(),
      });
      sheet("确认迁移应用数据", [
        item("当前位置", path(current())),
        group("", node("strong", selected.nonEmpty ? "新数据目录（确认后创建）" : "新数据目录"),
          row(path(result.path), button("更改", pick, "storage-link"))),
        box(item("空间充足", "含校验空间，预计需要 " + size(result.requiredBytes), "可用 " + size(result.freeBytes)),
          item("全部应用数据", "邮箱、账号与作废档案、设置、背景、日志和历史备份")),
        note("应用将暂停后台任务，复制并校验数据。从新目录启动成功后，应用会自动删除旧数据。核对不一致的文件将保留。", "warning"),
      ], [back(), main("一键迁移并重启", () => start(selected, result))]);
    } catch (err) {
      interrupted(err, selected, selected.path, false);
    } finally {
      busy = false;
      controls();
    }
  }
  function showProgress(target) {
    const fill = node("span", "");
    const percent = node("strong", "");
    const message = node("p", "正在保存应用设置…");
    message.setAttribute("role", "status");
    const rows = phases.map(([, label]) => item(label, "", "等待中"));
    const cancel = button("取消迁移", async () => {
      if (cancelRequested || !moving || cancel.hidden) return;
      cancelRequested = cancel.disabled = true;
      message.textContent = "正在取消迁移…";
      try { await invoke("storage_cancel"); }
      catch (err) {
        cancelRequested = cancel.disabled = false;
        message.textContent = String(err);
      }
    });
    cancel.hidden = true;
    sheet("正在迁移应用数据", [
      row(path(target), percent), group("storage-meter", fill), box(...rows), message,
    ], [node("p", "切换目录期间请勿退出。"), cancel], true);
    progress = { rows, fill, percent, message, cancel };
  }
  function updateProgress(status) {
    if (!moving || !progress || !status) return;
    if (status.phase === "idle" && progress.resumed) {
      clearTimeout(statusTimer);
      moving = false;
      progress = null;
      store.freeze(false);
      controls();
      sheet("迁移已停止", [
        item("当前位置", path(current())), note("应用仍使用原位置，请重新选择要迁移的目录。", "warning"),
      ], [button("返回设置", settings), main("重新选择", pick)]);
      return;
    }
    const index = phases.findIndex(([key]) => key === status.phase);
    if (index < 0 || index < progress.index) return;
    const { rows, fill, percent, message, cancel } = progress;
    const amount = status.total > 0 ? Math.min(100, Math.floor(status.done * 100 / status.total)) : 0;
    if (progress.index === index && status.done < progress.done && status.total === progress.total) return;
    progress.done = status.done;
    progress.total = status.total;
    percent.textContent = status.total > 0 ? "当前阶段 " + amount + "%" : "";
    fill.style.width = amount + "%";
    if (!cancelRequested || index >= 3) message.textContent = status.message || phases[index][1];
    cancel.hidden = !status.cancellable || index >= 3;
    if (progress.index === index) return;
    progress.index = index;
    rows.forEach((entry, i) => {
      entry.lastElementChild.textContent = i < index ? "已完成" : i === index ? "进行中" : "等待中";
      entry.lastElementChild.className = i < index ? "done" : "";
    });
  }
  // 事件用于即时进度，低频查询用于补回窗口恢复时遗漏的状态。
  function followStatus() {
    const operation = progress;
    async function poll() {
      try {
        const status = await invoke("storage_status");
        if (operation === progress) updateProgress(status);
      } catch { /* 保留上一次已确认的状态，继续等待原生任务结果。 */ }
      if (operation === progress && moving && !operation.handoff) statusTimer = setTimeout(poll, 1500);
    }
    statusTimer = setTimeout(poll, 1500);
  }
  async function start(selected, preview) {
    if (busy || moving) return;
    moving = true;
    cancelRequested = false;
    controls();
    store.freeze(true);
    showProgress(preview.path);
    try {
      await store.flush();
      const background = boot().unified ? null : await window.BackgroundLibrary.snapshot(true);
      followStatus();
      await invoke("storage_start", {
        previewId: preview.previewId, requestId: crypto.randomUUID(), values: store.snapshot(), background,
      });
      // 返回表示已交给重启流程。新实例完成验证后才会展示最后结果。
      progress.handoff = true;
      updateProgress({ phase: "switching", message: "正在切换目录并重启应用，请勿退出。" });
    } catch (err) {
      moving = false;
      progress = null;
      store.freeze(false);
      controls();
      interrupted(err, selected, preview.path, true);
    } finally { clearTimeout(statusTimer); }
  }

  async function pending(retry = false) {
    if (busy || moving) return;
    let message = boot().noticeKind === "warning" ? boot().notice : "部分旧数据暂时无法清理。下次启动会重试，期间更改过的文件将保留。";
    if (retry) {
      busy = true;
      sheet("正在清理旧数据", [node("p", "正在核对原文件…")], [], true);
      try {
        await stopMeasuring();
        if (boot().legacyCleanup) {
          await store.cleanupLegacy();
          message = "已核对旧版界面数据。";
        }
        if (boot().cleanupId) message = await invoke("storage_retry_cleanup");
        const refreshed = await invoke("storage_bootstrap");
        boot().cleanupId = refreshed.cleanupId;
        if (!boot().cleanupId && !boot().legacyCleanup) {
          sheet("旧数据清理完成", [note(message || "已完成核对，当前目录不受影响。", "success")], [main("完成", () => dialog.close())]);
          return;
        }
      } catch (err) { message = String(err); }
      finally { busy = false; controls(); }
    }
    const buttons = [button("返回设置", settings)];
    if (!boot().readonly) buttons.push(main("重试清理", () => pending(true)));
    sheet("部分旧数据待清理", [
      box(item("已启用新目录", path(current()))), note(message, "warning"),
      node("p", "已完成迁移，无需重新迁移。稍后可再次清理未完成的项目，期间更改过的文件会保留。"),
    ], buttons);
  }
  el("storagePendingDetails").onclick = () => pending();

  function recovery(error) {
    el("appShell").inert = true;
    async function relocate(pick) {
      if (busy) return;
      busy = true;
      sheet("正在核对数据目录", [node("p", "核对通过后将继续启动。")], [], true);
      try {
        if (!await invoke("storage_relocate", { pick })) recovery(error);
      } catch (err) { recovery(String(err)); }
      finally { busy = false; }
    }
    sheet("无法访问数据目录", [
      box(item("上次使用的数据目录", path(boot().path || "无法读取路径"))),
      note(error || "应用已暂停写入，没有创建空数据库。", "warning"),
      node("p", "请重新连接磁盘后重试，或定位同一份应用数据。核对通过后才会继续启动。"),
    ], [button("退出", () => invoke("storage_exit")), button("重新定位", () => relocate(true)), main("重试", () => relocate(false))], true);
  }

  async function initialize() {
    await store.ready;
    if (boot().recovery) return recovery(boot().notice);
    el("storageLayout").textContent = boot().failed ? "位置未知" : boot().unified ? "统一存储" : "分散存储";
    el("storagePath").textContent = boot().unified ? current() : "邮箱、账号档案和设置存放在不同位置，可统一迁移到一个文件夹。";
    el("storagePath").classList.toggle("mono", !!boot().unified);
    controls();
    warning();
    if (boot().failed) return;
    await tauri.event.listen("storage-progress", event => updateProgress(event.payload));
    const status = await invoke("storage_status");
    if (!moving && phases.some(([phase]) => phase === status?.phase)) {
      // WebView 重载时只接续已存在的原生任务，无需重新提交迁移。
      moving = true;
      store.freeze(true);
      controls();
      showProgress("正在处理应用数据");
      progress.resumed = true;
      updateProgress(status);
      followStatus();
      return;
    }
    if (boot().legacyCleanup && !boot().readonly) {
      busy = true;
      controls();
      try { await store.cleanupLegacy(); }
      catch { warning("旧版界面数据未清理，请重试。"); }
      finally { busy = false; controls(); }
    }
    if (boot().notice && !dialog.open) {
      if (boot().cleanupId || boot().legacyCleanup) return pending();
      const ok = boot().noticeKind === "success";
      sheet(ok ? "迁移完成" : "应用数据位置", [
        box(item("当前数据目录", path(current()))), note(boot().notice, ok ? "success" : "warning"),
      ], [button("查看存储明细", () => {
        openDetailsAfterMeasure = true;
        settings();
        if (showing && !measuring) measure();
      }), main("完成", () => dialog.close())]);
    }
  }
  initialize().catch(err => warning(String(err)));
})();
