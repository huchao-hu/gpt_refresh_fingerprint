(() => {
  "use strict";
  const api = window.__TAURI__;
  if (!api?.core || !api.event) return;
  const invoke = api.core.invoke;
  const store = window.AppPreferences ?? localStorage;
  const el = id => document.getElementById(id);
  const key = "aegis.update";
  const notesKey = "aegis.pendingReleaseNotes";
  const prompted = new Set();
  let prefs = { remind: true, auto: false, skip: "" };
  let current, release, busy = "", error = "";
  let manualCheck = false;
  let taskId = 0, progress = null, retry = "", cancelling = false, downloadFailure = null;
  const dialog = el("updateDialog");
  const updated = el("updatedDialog");

  // 只解析发布脚本用到的标题、列表和粗体。远端文本不作为 HTML 执行。
  function renderNotes(notes, container = el("updateNotes")) {
    container.replaceChildren();
    let list;
    for (const line of (notes || "").split(/\r?\n/)) {
      const text = line.trim().replace(/\[([^\]]+)\]\([^)]+\)/g, "$1");
      if (!text || /^#{1,6}\s*(本次更新|更新内容)$/.test(text)) continue;
      const bullet = /^[-*+]\s+/.test(text);
      const heading = /^#{1,6}\s+/.test(text);
      if (bullet && !list) {
        list = document.createElement("ul");
        container.append(list);
      }
      if (!bullet) list = null;
      const row = document.createElement(bullet ? "li" : heading ? "h4" : "p");
      const content = text.replace(/^(?:[-*+]|#{1,6})\s+/, "");
      const parts = content.split(/\*\*([^*]+)\*\*/g);
      parts.forEach((part, index) => {
        if (index % 2 === 0) row.append(part);
        else {
          const strong = document.createElement("strong");
          strong.textContent = part;
          row.append(strong);
        }
      });
      (list || container).append(row);
    }
    if (!container.childElementCount) container.textContent = "此版本没有提供更新说明。";
    container.scrollTop = 0;
  }

  async function showUpgradeResult(previous) {
    const container = el("updatedNotes");
    el("updatedVersion").textContent = "v" + current;
    el("updatedFrom").textContent = "已从 v" + previous + " 更新到 v" + current;
    el("updatedDone").onclick = el("updatedClose").onclick = () => updated.close();
    container.textContent = "正在加载更新内容…";
    updated.showModal();

    // 更新前保存的说明可离线阅读。旧版或手动覆盖安装时需要查询对应的发布记录。
    let cached;
    try {
      cached = JSON.parse(store.getItem(notesKey));
      await store.removeItem(notesKey);
    } catch { /* 本地缓存不可用时继续查询发布记录。 */ }
    if (cached?.version === current && typeof cached.notes === "string" && cached.notes.trim()) {
      renderNotes(cached.notes, container);
      return;
    }
    try {
      const items = await invoke("get_release_history");
      const item = items.find(item => item.tag_name === "v" + current);
      renderNotes(item?.body, container);
    } catch {
      container.textContent = "暂时无法加载本次更新内容，稍后可在「设置 → 关于 → 更新记录」中查看。";
    }
  }

  async function openRelease(tag) {
    try {
      await invoke("release_history", { tag });
    } catch (err) {
      el("historyStatus").classList.toggle("error", true);
      el("historyStatus").textContent = String(err);
      el("historyBody").scrollTop = 0;
    }
  }

  async function showHistory() {
    if (el("releaseHistory").disabled) return;
    const list = el("historyList");
    const status = el("historyStatus");
    el("releaseHistory").disabled = true;
    list.replaceChildren();
    status.classList.toggle("error", false);
    status.textContent = "加载中...";
    el("historyDialog").showModal();
    try {
      const items = await invoke("get_release_history");
      status.textContent = items.length ? "" : "暂无更新记录";
      for (const item of items) {
        const card = document.createElement("article");
        const head = document.createElement("div");
        head.className = "history-head";
        const tag = document.createElement("span");
        tag.className = "history-tag";
        tag.textContent = item.tag_name;
        const download = document.createElement("button");
        download.textContent = "下载此版本";
        download.onclick = () => openRelease(item.tag_name);
        head.append(tag, item.published_at?.slice(0, 10) || "", download);
        const notes = document.createElement("div");
        notes.className = "release-notes";
        renderNotes(item.body, notes);
        card.append(head, notes);
        list.append(card);
      }
    } catch (err) {
      status.classList.toggle("error", true);
      status.textContent = String(err);
    } finally {
      el("releaseHistory").disabled = false;
    }
  }

  async function save(change) {
    const next = { ...prefs, ...change };
    try {
      el("updateReminder").disabled = el("updateAuto").disabled = true;
      const writing = store.setItem(key, JSON.stringify(next));
      if (writing) await writing;
      prefs = next;
      el("updateSettingError").textContent = "";
      return true;
    } catch {
      error = "无法保存更新设置，请检查本机存储空间。";
      el("updateSettingError").textContent = error;
      return false;
    } finally {
      el("updateReminder").disabled = el("updateAuto").disabled = false;
      render();
    }
  }

  function renderProgress() {
    const text = cancelling ? "正在取消下载..." : "下载中..." + (progress == null ? "" : " " + progress + "%");
    el("updateProgressText").textContent = text;
    el("updateFill").style.width = (progress ?? 0) + "%";
    el("updateShortcutLabel").textContent = cancelling ? "取消中" : retry ? "重试中" : progress == null ? "下载中" : progress + "%";
    el("updateShortcut").title = retry || text;
    el("updateShortcut").setAttribute("aria-label", "查看更新进度，" + (retry || text));
    el("updateCancelDownload").disabled = cancelling;
    if (progress != null) el("updateProgress").value = progress;
    else el("updateProgress").removeAttribute("value");
  }

  function expandError(expanded) {
    el("updateErrorToggle").setAttribute("aria-expanded", String(expanded));
    el("updateErrorToggle").textContent = expanded ? "收起详情" : "查看详情";
    el("updateErrorDetail").hidden = !expanded;
  }

  function render() {
    const ready = release?.ready;
    const downloading = busy === "download";
    const installing = busy === "install";
    const checking = busy === "check" && manualCheck;
    const skipped = release && release.version === prefs.skip;
    const shortcut = el("updateShortcut");
    el("updateReminder").value = prefs.remind ? "on" : "off";
    el("updateAuto").value = prefs.auto ? "on" : "off";
    shortcut.hidden = !release || !!skipped || (!prefs.remind && !downloading && !ready);
    shortcut.disabled = !!busy && !downloading;
    shortcut.classList.toggle("downloading", downloading);
    shortcut.classList.toggle("ready", !!ready && !installing);
    if (downloading) renderProgress();
    else {
      const label = installing ? "安装中" : ready ? "重启" : "更新";
      el("updateShortcutLabel").textContent = label;
      shortcut.title = label;
      shortcut.setAttribute("aria-label", label);
    }
    el("checkUpdate").disabled = checking || installing || busy === "discard";
    el("checkUpdate").classList.toggle("checking", checking);
    el("checkUpdateLabel").textContent = checking ? "检查中..." : "检查更新";
    el("updateTitle").textContent = checking ? "检查更新" : "发现新版本";
    el("updateChecking").hidden = !checking;
    el("updateInfo").hidden = checking;
    el("updateNow").hidden = checking;
    el("updateSkip").hidden = !!busy || !!downloadFailure || !!skipped;
    el("updateRetry").hidden = !downloadFailure;
    el("updateLater").textContent = ready || downloading ? "稍后" : "取消";
    el("updateLater").disabled = el("updateClose").disabled = installing;
    if (checking || !release) return;
    el("updateTarget").textContent = "v" + release.version;
    el("updateFrom").textContent = "当前版本 v" + current + "，新版本已可用。";
    const failure = error || downloadFailure?.message;
    const detail = error ? "" : downloadFailure?.detail || "";
    const message = failure || retry || (installing ? "正在等待守护操作完成，随后将自动安装更新并重启。"
      : ready ? "v" + release.version + " 已就绪，重启后生效。" : "");
    el("updateHintBox").hidden = !message;
    el("updateHintBox").classList.toggle("error", !!failure);
    el("updateHintBox").classList.toggle("retry", !!retry && !failure);
    el("updateHint").classList.toggle("ready", !!ready && !error && !installing);
    el("updateHint").textContent = message;
    el("updateErrorToggle").hidden = !detail;
    el("updateErrorDetail").textContent = detail;
    if (!detail) expandError(false);
    el("updateDownload").hidden = !downloading;
    el("updateNow").disabled = !!busy;
    el("updateNow").classList.toggle("restart", !!ready);
    el("updateNowLabel").textContent = installing ? "重启中..." : downloading ? "下载中..."
      : ready ? "立即重启" : downloadFailure ? "前往下载" : "立即更新";
  }

  function show(automatic = false) {
    if (!release || dialog.open || store.frozen || el("storageDialog")?.open) return;
    if (automatic && (!prefs.remind || prompted.has(release.version) || prefs.skip === release.version)) return;
    if (automatic && updated.open) {
      updated.onclose = () => show(true);
      return;
    }
    prompted.add(release.version);
    render();
    dialog.showModal();
  }

  async function download(silent) {
    if (busy || !release || release.ready) return;
    busy = "download";
    taskId++;
    progress = null;
    downloadFailure = null;
    error = "";
    render();
    try {
      release.ready = await invoke("download_update", { version: release.version, taskId });
      error = "";
    } catch (err) {
      downloadFailure = { message: err?.message || String(err), detail: err?.detail || "" };
    } finally {
      busy = "";
      retry = "";
      cancelling = false;
      render();
      if (silent && release.ready) show(true);
      if (!silent && downloadFailure) show();
    }
  }

  async function cancelDownload() {
    if (busy !== "download" || cancelling) return;
    const id = taskId;
    cancelling = true;
    retry = "";
    render();
    try {
      await invoke("cancel_update_download", { taskId: id });
    } catch (err) {
      if (busy !== "download" || taskId !== id) return;
      cancelling = false;
      error = String(err);
      render();
    }
  }

  async function skip() {
    if (busy || !release) return;
    if (release.ready) {
      busy = "discard";
      render();
      try {
        await invoke("discard_update", { version: release.version });
        release.ready = false;
      } catch (err) {
        error = String(err);
        return;
      } finally {
        busy = "";
        render();
      }
    }
    if (await save({ skip: release.version })) dialog.close();
  }

  async function check(manual) {
    if (dialog.open || store.frozen) return;
    if (manual) {
      el("updateStatus").textContent = "";
      el("updateStatus").classList.toggle("error", false);
      if (busy === "download" || release?.ready) return show();
      // 手动检查可以接管正在进行的启动检查，避免重复请求。
      manualCheck = true;
      if (busy === "check") {
        render();
        dialog.showModal();
        return;
      }
    }
    if (busy || release?.ready) return;
    error = "";
    downloadFailure = null;
    busy = "check";
    el("updateCheckingLabel").textContent = "检查中...";
    render();
    if (manual) dialog.showModal();
    try {
      release = await invoke("check_update");
      if (release) renderNotes(release.notes);
    } catch (err) {
      error = String(err);
    }
    busy = "";
    const requested = manualCheck;
    manualCheck = false;
    if (requested && (error || !release)) {
      if (dialog.open) dialog.close();
      el("updateStatus").classList.toggle("error", !!error);
      el("updateStatus").textContent = error || "已是最新版本 v" + current;
    } else if (!error && release) {
      el("updateStatus").textContent = "";
    }
    render();
    if (error || !release || store.frozen) return;
    if (requested) {
      // 检查过程中用户已关闭弹窗时，结果只更新侧栏。
      prompted.add(release.version);
      return;
    }
    if (prefs.skip !== release.version) {
      if (prefs.auto && !release.ready) await download(true);
      else show(true);
    }
  }

  async function restart() {
    if (busy || !release?.ready) return;
    busy = "install";
    error = "";
    render();
    // Windows 启动安装器后立即退出进程，需在调用前保存。缓存本身不触发成功提示。
    try {
      const writing = store.setItem(notesKey, JSON.stringify({ version: release.version, notes: release.notes }));
      if (writing) await writing;
    } catch { /* 保存失败不影响已验证的安装包。 */ }
    try {
      if (store.flush) await store.flush();
      await invoke("install_update", { version: release.version });
    } catch (err) {
      try { await store.removeItem(notesKey); } catch { /* 可选缓存 */ }
      busy = "";
      error = String(err);
      render();
    }
  }

  function tab(about) {
    el("generalSettings").hidden = about;
    window.StoragePanel?.visible(!about);
    el("updateDetails").hidden = !about;
    el("updateAbout").setAttribute("aria-pressed", String(about));
    el("updateGeneral").setAttribute("aria-pressed", String(!about));
  }

  async function init() {
    if (store.ready) {
      await store.ready;
      if (store.boot.recovery) return;
    }
    current = await invoke("installed_version");
    if (!current || store.boot?.readonly) return;
    try {
      const stored = JSON.parse(store.getItem(key));
      prefs = { remind: stored?.remind !== false, auto: stored?.auto === true, skip: stored?.skip || "" };
    } catch { /* 损坏的设置不应启用静默下载。 */ }
    el("updateVersion").textContent = "v" + current;
    el("updateTabs").hidden = el("updatePreferences").hidden = false;
    el("updateAbout").onclick = () => tab(true);
    el("updateGeneral").onclick = () => tab(false);
    el("updateReminder").onchange = e => save({ remind: e.target.value === "on" });
    el("updateAuto").onchange = e => save({ auto: e.target.value === "on" });
    el("checkUpdate").onclick = () => check(true);
    el("releaseHistory").onclick = showHistory;
    el("historyClose").onclick = el("historyDone").onclick = () => el("historyDialog").close();
    el("historyGithub").onclick = () => openRelease(null);
    el("updateShortcut").onclick = () => show();
    el("updateSkip").onclick = skip;
    el("updateCancelDownload").onclick = cancelDownload;
    el("updateErrorToggle").onclick = () => expandError(el("updateErrorDetail").hidden);
    el("updateRetry").onclick = () => download(false);
    el("updateClose").onclick = el("updateLater").onclick = () => dialog.close();
    dialog.oncancel = e => { if (busy === "install") e.preventDefault(); };
    el("updateNow").onclick = async () => {
      if (downloadFailure) return invoke("release_history", { tag: "v" + release.version }).then(() => dialog.close()).catch(err => {
        error = String(err);
        render();
      });
      if (release.version === prefs.skip && !await save({ skip: "" })) return;
      return release.ready ? restart() : download(false);
    };
    await api.event.listen("update-check-retry", ({ payload }) => {
      if (busy === "check") el("updateCheckingLabel").textContent = payload;
    });
    await api.event.listen("update-progress", ({ payload }) => {
      if (busy !== "download" || cancelling || payload.taskId !== taskId) return;
      progress = Number.isFinite(payload.percent) ? Math.max(0, Math.min(100, Math.round(payload.percent))) : null;
      if (retry !== (payload.retry || "")) {
        retry = payload.retry || "";
        render();
      } else renderProgress();
    });
    const previous = store.boot?.notice ? null : await invoke("take_updated_from").catch(() => null);
    if (previous && previous !== current) void showUpgradeResult(previous);
    setInterval(() => check(false), 3600000);
    if (!store.boot?.notice) await check(false);
  }
  init().catch(err => { el("updateSettingError").textContent = String(err); });
})();
