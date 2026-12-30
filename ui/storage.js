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
    settings: ["设置、背景与 GPT 账号", "#b097f7"], logs: ["审计日志", "#efb16c"],
  };
  const phases = [
    ["waiting", "暂停后台任务"], ["copying", "复制应用数据"], ["verifying", "校验数据库与文件"],
    ["switching", "重启 Codex Aegis"], ["activating", "验证新数据目录"], ["cleaning", "清理旧数据"],
  ];
  // 第二步内的消息同样可能乱序到达。旧版本将设置进度合并在 copying 中。
  const copyStages = ["copying", "settings", "flushing"];
  const stepIndex = phase => copyStages.includes(phase) ? 1 : phases.findIndex(([key]) => key === phase);
  const boot = () => store.boot;
  const current = () => boot().unified ? boot().path : "分散存储";
  const fileCleanupPending = () => boot().cleanupReport
    ? boot().cleanupReport.state === "pending" : !!(boot().cleanup || boot().cleanupId);
  const cleanupPending = () => boot().cleaning || fileCleanupPending() || boot().legacyCleanup;
  const cleanupState = () => boot().cleanupReport?.state ?? legacyResult;
  const retainedTitle = () => boot().cleanupReport?.count === 0 ? "旧目录待核对" : "已保留部分旧文件";
  let info, showing = false, measuring = false, generation = 0, busy = false;
  let progress, listening, subscribed = false, confirming = false, openDetailsAfterMeasure = false;
  let refreshCleanupSheet, cleanupNotice, legacyResult, checkCleanup, backgroundCleanup = false;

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
  const pathRow = (value, action) => group("storage-row storage-path-row", path(value), action);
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
    refreshCleanupSheet = null;
    title.textContent = name;
    content.replaceChildren(...body);
    content.scrollTop = 0;
    actions.replaceChildren(...footer);
    close.hidden = locked;
    if (!dialog.open) dialog.showModal();
    title.focus();
  }
  function duration(ms) {
    if (!Number.isFinite(ms) || ms < 0) return "";
    return ms < 100 ? "不足 0.1 秒" : Math.round(ms / 100) / 10 + " 秒";
  }
  // 只展示原生汇总，避免在清理结果中列出旧文件路径或账号信息。
  function cleanupRows() {
    const report = boot().cleanupReport;
    if (!report || boot().cleaning) return [];
    const { state, count, bytes, profiles, changed, reason } = report;
    if (state === "done") return boot().legacyCleanup ? [] : [note(reason || "旧数据已清理。", "success")];
    const retained = state === "retained";
    const rows = [note(reason || (retained ? "未通过核对的旧文件会保留。" : "旧文件暂时无法清理。"), "warning")];
    if (count > 0) {
      const categories = [profiles && "账号档案 " + profiles + " 个", changed && "其他文件 " + changed + " 个"];
      rows.push(box(item((retained ? "已保留 " : "待清理 ") + count + " 个旧文件",
        categories.filter(Boolean).join(" · "), size(bytes))));
    }
    return rows;
  }
  // 明细来自本次交接。缺少耗时或状态时不根据后续阶段推断成功。
  function historyRows() {
    const summary = boot().migration;
    if (!summary?.steps?.length) return [];
    const elapsed = duration(summary.elapsedMs);
    const attempt = summary.attempt > 1 ? "第 " + summary.attempt + " 次启动" : "";
    const wait = summary.retryWaitMs > 0 && duration(summary.retryWaitMs);
    const detail = [elapsed && "含主界面启动时间", wait && "等待手动重试 " + wait].filter(Boolean).join(" · ");
    const heading = item("本次迁移记录", detail,
      [attempt, elapsed && (backgroundCleanup ? "前台用时 " : "总用时 ") + elapsed].filter(Boolean).join(" · "));
    const steps = summary.steps.map(({ label, status, ms }, i) => {
      if (i === phases.length - 1) {
        const state = cleanupState();
        if (backgroundCleanup) ms = null;
        if (boot().cleaning) status = "后台处理中";
        else if (state && cleanupPending()) status = "待重试";
        else if (state === "retained") status = boot().cleanupReport?.count
          ? "已保留 " + boot().cleanupReport.count + " 个文件" : "旧目录待核对";
        else if (state === "done") status = "已完成";
        else if (cleanupPending() && ["已完成", "正在清理设置", "后台处理中"].includes(status)) status = "待清理";
      }
      const entry = item(label, "", [status || "未记录", duration(ms)].filter(Boolean).join(" · "));
      if (status === "已完成") entry.lastElementChild.className = "done";
      return entry;
    });
    return [group("storage-box storage-history", heading, ...steps)];
  }
  close.onclick = () => dialog.close();
  dialog.oncancel = event => { if (close.hidden || busy) event.preventDefault(); };

  function warning(error = "") {
    el("storageWarning").textContent = error || (boot().failed ? "未能读取数据位置，请重启应用后重试。" :
      boot().readonly ? "只读窗口无法迁移，请在主窗口操作。" : "");
  }
  function controls() {
    const pending = cleanupPending();
    const locked = busy || !!progress;
    pickButton.disabled = !!(locked || confirming || pending || boot().readonly || boot().failed);
    detailsButton.disabled = locked || !info;
    measureButton.disabled = locked;
    const report = boot().cleanupReport;
    const footer = el("storagePending");
    footer.hidden = !pending && report?.state !== "retained";
    if (footer.hidden) return;
    const label = footer.querySelector("span");
    if (boot().cleaning) label.textContent = "文件核对和旧数据清理正在后台进行";
    else if (pending) label.textContent = "部分旧数据待清理";
    else label.textContent = report.count ? "已保留 " + report.count + " 个旧文件 · " + size(report.bytes) : "旧目录待核对";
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
  async function extraBytes(migrating = false) {
    if (boot().unified) return 0;
    const metadata = await window.BackgroundLibrary.snapshot();
    const values = store.snapshot();
    // 首次迁移需要暂存两份设置和图库元数据，实际图片只复制一次。
    const gallery = (metadata || migrating) ? JSON.stringify(metadata) : "";
    const jsonSize = new Blob([JSON.stringify(values), gallery]).size;
    return jsonSize * (migrating ? 2 : 1)
      + (metadata?.skins.reduce((sum, s) => sum + s.size, 0) ?? 0);
  }
  // 只在打开设置时计算占用。离开页面或取消统计后忽略旧结果。
  async function measure() {
    if (measuring || progress || boot().failed) return;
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
      // 完成事件若在窗口失联期间丢失，打开设置时用最新状态恢复操作。
      if (result.cleaning === false && result.migrationId === boot().migrationId) checkCleanup?.();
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
    if (!measuring || progress) return;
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
      ...cleanupRows(), ...historyRows(),
      note("仅迁移 Codex Aegis 管理的数据。官方 Codex、Cockpit Tools 和手动另存的附件、导出文件留在原位。"),
    ], buttons);
    refreshCleanupSheet = details;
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
    if (progress || busy) return;
    busy = true;
    controls();
    sheet("检查数据位置", [path(selected.path), node("p", "正在检查目录、磁盘空间与应用数据…")], [], true);
    try {
      const result = await invoke("storage_preview", {
        path: selected.path, subfolder: selected.nonEmpty, extraBytes: await extraBytes(true),
      });
      sheet("确认迁移应用数据", [
        item("当前位置", path(current())),
        group("", node("strong", selected.nonEmpty ? "新数据目录（确认后创建）" : "新数据目录"),
          pathRow(result.path, button("更改", pick, "storage-link"))),
        box(item("空间充足", "含校验空间，预计需要 " + size(result.requiredBytes), "可用 " + size(result.freeBytes)),
          item("全部应用数据", "邮箱、账号与作废档案、设置、背景、日志和历史备份")),
        note("应用将暂停后台任务，复制并校验数据。新目录启用后，应用会核对并自动删除旧数据。文件较多时将在后台处理，核对不一致的文件将保留。", "warning"),
      ], [back(), main("一键迁移并重启", () => start(selected, result))]);
    } catch (err) {
      interrupted(err, selected, selected.path, false);
    } finally {
      busy = false;
      controls();
    }
  }
  function subscribe() {
    listening ??= tauri.event.listen("storage-progress", event => updateProgress(event.payload))
      .then(() => { subscribed = true; }, err => { listening = null; warning(String(err)); });
  }
  async function readProgress(operation) {
    try {
      const status = await invoke("storage_status");
      if (operation === progress && !operation.handoff) updateProgress(status);
    } catch { /* 保留已确认的进度 */ }
  }
  // 正常独立窗口只接收事件。页面重载、订阅不可用或窗口失联时才定时核对。
  function followStatus(operation) {
    if (operation !== progress || operation.handoff || operation.timer) return;
    if (operation.nativeWindow && subscribed && !operation.resumed) return;
    operation.timer = setTimeout(async () => {
      await readProgress(operation);
      operation.timer = null;
      followStatus(operation);
    }, 1500);
  }
  function showProgress(operation, nativeWindow) {
    operation.nativeWindow = nativeWindow;
    followStatus(operation);
    if (nativeWindow) {
      const instruction = "请在独立进度窗口查看当前步骤。";
      const hint = node("p", instruction);
      hint.setAttribute("role", "status");
      const active = () => operation === progress && operation.nativeWindow;
      const focus = main("显示进度窗口", async () => {
        if (focus.disabled || !active()) return;
        focus.disabled = true;
        const shown = await invoke("storage_focus_window", { requestId: operation.requestId }).catch(() => false);
        if (!shown && active()) await readProgress(operation);
        if (active()) hint.textContent = shown ? instruction : "暂时无法显示进度窗口，请稍后重试。";
        focus.disabled = false;
      });
      sheet("正在迁移应用数据", [hint], [focus], true);
      return;
    }
    const fill = node("span", "");
    const percent = node("strong", "");
    const message = node("p", "正在准备迁移…");
    message.setAttribute("role", "status");
    const rows = phases.map(([, label]) => item(label, "", "等待中"));
    const cancel = button("取消迁移", async () => {
      if (operation !== progress || cancel.disabled || cancel.hidden) return;
      cancel.disabled = true;
      message.textContent = "正在取消迁移…";
      try { await invoke("storage_cancel", { requestId: operation.requestId }); }
      catch (err) {
        if (operation !== progress) return;
        cancel.disabled = false;
        message.textContent = String(err);
      }
    });
    cancel.hidden = true;
    sheet("正在迁移应用数据", [
      pathRow(operation.target, percent), group("storage-meter", fill), box(...rows), message,
    ], [node("p", "切换目录期间请勿退出。"), cancel], true);
    Object.assign(operation, { rows, fill, percent, message, cancel });
  }
  function releaseProgress() {
    clearTimeout(progress.timer);
    progress = null;
    store.freeze(false);
    controls();
  }
  function updateProgress(status) {
    if (!progress || progress.preparing || !status?.phase) return;
    if (progress.requestId && status.requestId && status.requestId !== progress.requestId) return;
    if (status.phase === "idle") {
      if (!progress.resumed) return;
      releaseProgress();
      sheet("迁移已停止", [
        item("当前位置", path(current())), note("应用仍使用原位置，请重新选择要迁移的目录。", "warning"),
      ], [button("返回设置", settings), main("重新选择", pick)]);
      return;
    }
    // 窗口失联时即使最后一次通知带的是旧计数，也先恢复页面，再使用最新的进度。
    const fallback = progress.nativeWindow && status.nativeWindow === false;
    const last = progress.lastStatus;
    const same = last?.phase === status.phase;
    let index = same ? progress.index : stepIndex(status.phase);
    const olderCount = same && status.done < last.done && status.total === last.total;
    const olderCopy = !same && index === 1 && copyStages.indexOf(status.phase) < copyStages.indexOf(last?.phase);
    if (index < 0 || index < progress.index || olderCount || olderCopy) {
      if (!fallback || !last) return;
      status = last;
      index = progress.index;
    }
    if (fallback) showProgress(progress, false);
    else if (same && last.done === status.done && last.total === status.total
      && last.message === status.message && last.cancellable === status.cancellable) return;
    progress.index = index;
    progress.lastStatus = status;
    if (progress.nativeWindow) return;
    const { rows, fill, percent, message, cancel } = progress;
    // 无总量的阶段保留已经完成的分段，避免重启时退回空条。
    const counted = status.total > 0 && status.done >= 0;
    const ratio = counted ? Math.min(1, status.done / status.total) : 0;
    progress.fraction = Math.max(progress.fraction || 0, index + ratio);
    fill.style.width = (progress.fraction / phases.length * 100) + "%";
    let detail = "进行中";
    if (status.phase === "settings") detail = "保存设置中";
    else if (status.phase === "flushing") detail = "确认写入中";
    else if (status.phase === "copying" && ratio === 1) detail = "等待确认";
    else if (counted) {
      const amount = status.phase === "copying" ? size(status.done) + " / " + size(status.total)
        : status.done + " / " + status.total + " 个文件";
      detail = amount + " · " + Math.floor(ratio * 100) + "%";
    }
    rows[index].lastElementChild.textContent = detail;
    const text = status.message || phases[index][1];
    if ((!cancel.disabled || index >= 3) && message.textContent !== text) message.textContent = text;
    cancel.hidden = !status.cancellable || index >= 3;
    if (same && !fallback) return;
    percent.textContent = "步骤 " + (index + 1) + " / " + phases.length;
    rows.forEach((entry, i) => {
      if (i >= index) return;
      entry.lastElementChild.textContent = "已完成";
      entry.lastElementChild.className = "done";
    });
  }
  async function start(selected, preview) {
    if (busy || progress) return;
    const requestId = crypto.randomUUID(), previewId = preview.previewId;
    progress = { target: preview.path, requestId, preparing: true };
    controls();
    store.freeze(true);
    sheet("正在准备迁移", [node("p", "正在打开独立进度窗口…")], [], true);
    let started = false;
    try {
      subscribe();
      const nativeWindow = await invoke("storage_prepare_window", { previewId, requestId });
      progress.preparing = false;
      showProgress(progress, !!nativeWindow);
      await store.flush();
      const background = boot().unified ? null : await window.BackgroundLibrary.snapshot(true);
      started = true;
      await invoke("storage_start", { previewId, requestId, values: store.snapshot(), background });
      // 返回表示已交给重启流程。新实例完成验证后才会展示最后结果。
      progress.handoff = true;
      clearTimeout(progress.timer);
      updateProgress({ phase: "switching", message: "正在切换目录并重启应用，请勿退出。" });
    } catch (err) {
      // 原生端仅释放编号匹配且尚未交接的进度窗，已保存的迁移记录由启动流程恢复。
      try { await invoke("storage_abort_window", { requestId }); } catch { /* 保留初始错误 */ }
      releaseProgress();
      interrupted(err, selected, preview.path, started);
    }
  }

  function cleanupResult() {
    if (busy || progress) return;
    if (boot().cleaning) {
      sheet("新目录已启用", [
        box(item("当前数据目录", path(current()))),
        note("可以正常使用应用。文件核对和旧数据清理正在后台进行，处理结束后可再次迁移。"),
        ...historyRows(),
      ], [main("继续使用", () => dialog.close())]);
      refreshCleanupSheet = cleanupResult;
      return;
    }
    const rows = cleanupRows();
    if (!cleanupPending()) {
      const kept = cleanupState() === "retained";
      if (!rows.length) rows.push(note(cleanupNotice || "已完成核对，当前目录不受影响。", kept ? "warning" : "success"));
      sheet(kept ? retainedTitle() : "旧数据清理完成", [...rows, ...historyRows()],
        [main("完成", () => dialog.close())]);
      return;
    }
    if (boot().legacyCleanup) rows.push(note("旧版界面数据未清理，请重试。", "warning"));
    if (!rows.length) rows.push(note(cleanupNotice || (boot().noticeKind === "warning" && boot().notice)
      || "部分旧数据暂时无法清理。下次启动会重试，期间更改过的文件将保留。", "warning"));
    const buttons = [button("返回设置", settings)];
    if (!boot().readonly) buttons.push(main("重试清理", retryCleanup));
    sheet("部分旧数据待清理", [
      box(item("已启用新目录", path(current()))), ...rows,
      node("p", fileCleanupPending()
        ? "已完成迁移，无需重新迁移。稍后可再次清理未完成的项目，期间更改过的文件会保留。"
        : "重试只会清理旧版界面数据，不会删除已保留的文件。"),
      ...historyRows(),
    ], buttons);
  }
  el("storagePendingDetails").onclick = cleanupResult;

  function updateCleanup(status, message = status.notice) {
    const data = boot();
    data.cleanupId = status.cleanupId || "";
    data.cleanupReport = status.cleanupReport ?? null;
    data.cleanup = status.cleanup ?? status.success === false;
    data.cleaning = !!status.cleaning;
    cleanupNotice = message;
    // 旧版完成通知用 success 和待清理记录区分保留与失败，不解析本地化文案。
    legacyResult = fileCleanupPending() ? "pending" : status.success === false ? "retained" : "done";
    controls();
  }

  // 先订阅再补查一次，覆盖首次启动及页面重载时任务先于订阅结束的情况。
  async function observeCleanup() {
    backgroundCleanup = true;
    let active = true, checking = false, unlisten, timer;
    function finish(status) {
      if (!active || !status || status.cleaning || status.migrationId !== boot().migrationId) return;
      active = false;
      checkCleanup = null;
      clearTimeout(timer);
      unlisten?.();
      updateCleanup(status);
      if (dialog.open) refreshCleanupSheet?.();
    }
    async function check() {
      if (!active || checking) return;
      checking = true;
      clearTimeout(timer);
      try {
        finish(await invoke("storage_cleanup_status"));
        if (unlisten) return;
      } catch { /* 订阅或状态查询暂时不可用时才低频补查 */ }
      finally { checking = false; }
      if (active) timer = setTimeout(check, 5000);
    }
    try {
      unlisten = await tauri.event.listen("storage-cleanup-finished", event => finish(event.payload));
    } catch { /* 使用轻量状态查询 */ }
    if (active) {
      checkCleanup = check;
      check();
    } else unlisten?.();
  }

  async function retryCleanup() {
    if (busy || progress || boot().readonly || boot().cleaning || !cleanupPending()) return;
    busy = true;
    controls();
    sheet("正在清理旧数据", [node("p", "正在核对原文件…")], [], true);
    try {
      await stopMeasuring();
      if (boot().legacyCleanup) {
        await store.cleanupLegacy();
        warning();
      }
      if (fileCleanupPending()) {
        // 即使重试失败，原生也可能更新了报告。已受理但补查失败时继续等待后台结果。
        const message = await invoke("storage_retry_cleanup").catch(() => null);
        const status = await invoke("storage_cleanup_status").catch(() => ({
          cleanup: true, cleaning: message !== null, notice: "暂时无法读取清理结果，请稍后重试。",
        }));
        updateCleanup(status, status.notice || message);
        if (boot().cleaning) observeCleanup();
      } else if (!cleanupState()) updateCleanup({}, "已核对旧版界面数据。");
    } catch (err) { cleanupNotice = String(err); }
    finally { busy = false; controls(); }
    cleanupResult();
  }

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
      ...historyRows(),
    ], [button("退出", () => invoke("storage_exit")), button("重新定位", () => relocate(true)), main("重试", () => relocate(false))], true);
  }

  // 不依赖仪表盘的预加载事件。恢复页、待清理页和正常结果都必须完成绘制才能接手。
  async function confirmVisible(id) {
    for (let attempt = 0; attempt < 3; attempt++) {
      if (document.hidden) await new Promise(resolve => document.addEventListener("visibilitychange", resolve, { once: true }));
      await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
      if (id !== boot().migration?.id) return;
      if (!document.hidden) {
        try { if (await invoke("storage_ui_ready", { id })) return; }
        catch { /* 启动通信暂时不可用，重新确认当前窗口 */ }
      }
      if (attempt < 2) await new Promise(resolve => setTimeout(resolve, 300));
    }
    if (id !== boot().migration?.id || progress) return;
    const warningText = "进度窗口未收到启动确认。";
    if (!dialog.open) return warning(warningText);
    const retry = button("重新确认", () => {
      message.remove();
      confirmVisible(id);
    });
    const message = group("storage-row", note(warningText, "warning"), retry);
    content.append(message);
  }
  async function refreshSummary(legacyFailed = false, legacyMs = 0) {
    const id = boot().migration?.id;
    try {
      const summary = await invoke("storage_summary", { id, legacyFailed, legacyMs });
      if (summary?.id && (!id || id === summary.id)) boot().migration = summary;
    } catch { /* 摘要只用于展示，沿用启动时已确认的记录 */ }
  }
  async function initialize() {
    await store.ready;
    confirming = !!boot().migration?.id;
    if (boot().recovery) {
      if (confirming) await refreshSummary();
      recovery(boot().notice);
      return;
    }
    el("storageLayout").textContent = boot().failed ? "位置未知" : boot().unified ? "统一存储" : "分散存储";
    el("storagePath").textContent = boot().unified ? current() : "邮箱、账号档案和设置存放在不同位置，可统一迁移到一个文件夹。";
    el("storagePath").classList.toggle("mono", !!boot().unified);
    controls();
    warning();
    if (boot().failed) {
      // 启动信息读取失败时只取进度，不确认旧设置已经清理。
      await refreshSummary(null);
      if (boot().migration?.id) {
        sheet("未能读取应用数据位置", [
          note("请重启应用以核对迁移记录，无需重新复制数据。", "error"), ...historyRows(),
        ], [back("关闭")]);
      }
      return;
    }
    // 普通启动无需进度订阅。旧版本未携带标记时仍核对一次任务状态。
    if (!confirming && boot().migrationActive !== false) {
      subscribe();
      let status = await invoke("storage_status");
      if (progress) return updateProgress(status);
      if (status?.phase === "preparing" && status.requestId) {
        // 页面重载会中断准备阶段的 JS 调用。原生仅撤销尚未开始的同一请求。
        busy = true;
        controls();
        try {
          await invoke("storage_abort_window", { requestId: status.requestId });
          status = await invoke("storage_status");
        } finally {
          busy = false;
          controls();
        }
      }
      if (stepIndex(status?.phase) >= 0) {
        progress = { target: "正在处理应用数据", requestId: status.requestId, resumed: true };
        store.freeze(true);
        controls();
        showProgress(progress, !!status.nativeWindow);
        updateProgress(status);
        return;
      }
    }
    let legacyFailed = false, legacyMs = 0;
    if (boot().legacyCleanup && !boot().readonly) {
      busy = true;
      controls();
      const startedAt = performance.now();
      try { await store.cleanupLegacy(); }
      catch { legacyFailed = true; warning("旧版界面数据未清理，请重试。"); }
      finally { busy = false; controls(); }
      legacyMs = Math.round(performance.now() - startedAt);
    }
    if (confirming) await refreshSummary(legacyFailed, legacyMs);
    const id = boot().migration?.id;
    // 后台工作也可能在 bootstrap 返回前结束，此时交接摘要还停在第六步。
    if (boot().migration?.steps?.[phases.length - 1]?.status === "后台处理中") {
      backgroundCleanup = true;
      if (!boot().cleanupReport) boot().cleaning = true;
    }
    if (boot().cleaning) {
      controls();
      observeCleanup();
    }
    // 上次清理的汇总只留在设置中，普通启动不重复弹出历史结果。
    if (!boot().notice && !id && !cleanupPending()) return;
    if (cleanupPending()) {
      cleanupResult();
    } else if (!dialog.open || id) {
      const state = cleanupState();
      const ok = state ? state === "done" : boot().noticeKind === "success";
      const rows = cleanupRows();
      if (!rows.length && boot().notice) rows.push(note(boot().notice, ok ? "success" : "warning"));
      sheet(state === "retained" ? retainedTitle() : ok ? "迁移完成" : "应用数据位置", [
        box(item("当前数据目录", path(current()))),
        ...rows, ...historyRows(),
      ], [button("查看存储明细", () => {
        openDetailsAfterMeasure = true;
        settings();
        if (showing && !measuring) measure();
      }), main("完成", () => dialog.close())]);
    }
  }
  initialize().then(() => {
    const id = boot().migration?.id;
    if (id) return confirmVisible(id);
  }).catch(err => warning(String(err))).finally(() => {
    if (!confirming) return;
    confirming = false;
    if (!boot().recovery) controls();
  });
})();
