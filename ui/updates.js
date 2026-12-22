(() => {
  "use strict";
  const api = window.__TAURI__;
  if (!api?.core || !api.event) return;
  const invoke = api.core.invoke;
  const el = id => document.getElementById(id);
  const key = "aegis.update";
  const prompted = new Set();
  let prefs = { remind: true, auto: false, skip: "" };
  let current, release, busy = "", error = "", progress = 0;
  const dialog = el("updateDialog");

  function save(change) {
    const next = { ...prefs, ...change };
    try {
      localStorage.setItem(key, JSON.stringify(next));
      prefs = next;
      el("updateSettingError").textContent = "";
      return true;
    } catch {
      error = "无法保存更新设置，请检查本机存储空间。";
      el("updateSettingError").textContent = error;
      return false;
    } finally {
      render();
    }
  }

  function render() {
    const ready = release?.ready;
    const downloading = busy === "download";
    const installing = busy === "install";
    const skipped = release && release.version === prefs.skip;
    const status = installing ? "正在准备安装…" : downloading ? "正在下载更新 " + (progress ? progress + "%" : "…")
      : ready ? "更新已就绪" : busy ? "正在检查更新…"
      : skipped ? "已跳过 v" + release.version : release ? "发现新版本 v" + release.version : "已是最新版本";
    el("updateReminder").value = prefs.remind ? "on" : "off";
    el("updateAuto").value = prefs.auto ? "on" : "off";
    el("updateShortcut").hidden = !release || !prefs.remind || !!skipped;
    el("updateShortcut").textContent = status;
    el("checkUpdate").disabled = busy === "check" || installing;
    el("checkUpdate").textContent = ready ? "重启更新" : downloading ? "查看进度" : "检查更新";
    el("updateStatus").textContent = error || status;
    if (!release) return;
    el("updateTitle").textContent = ready || busy ? status : "发现新版本";
    el("updateFrom").textContent = "v" + current + "　→　v" + release.version;
    el("updateNotes").textContent = (release.notes || "此版本没有提供更新说明。")
      .replace(/^#+\s*/gm, "").replace(/\*\*/g, "").replace(/\[([^\]]+)\]\([^)]+\)/g, "$1");
    el("updateHint").classList.toggle("error", !!error);
    el("updateHint").textContent = error || (installing ? "待守护操作完成后自动重启应用。"
      : ready ? "更新包已验证，重启 Codex Aegis 后生效。"
      : downloading ? "关闭弹窗后将继续在后台下载。" : "");
    el("updateProgress").hidden = !downloading;
    if (progress) el("updateProgress").value = progress;
    else el("updateProgress").removeAttribute("value");
    el("updateSkip").hidden = !!busy || ready || !!skipped;
    el("updateNow").hidden = downloading;
    el("updateNow").disabled = !!busy;
    el("updateNow").textContent = ready ? "立即重启" : "立即更新";
    el("updateLater").textContent = ready || downloading ? "稍后" : "取消";
    el("updateLater").disabled = el("updateClose").disabled = installing;
  }

  function show(automatic = false) {
    if (!release || dialog.open) return;
    if (automatic && (!prefs.remind || prompted.has(release.version) || prefs.skip === release.version)) return;
    prompted.add(release.version);
    render();
    dialog.showModal();
  }

  async function download(silent) {
    if (busy || !release || release.ready) return;
    busy = "download";
    progress = 0;
    error = "";
    render();
    try {
      await invoke("download_update", { version: release.version });
      release.ready = true;
    } catch (err) {
      error = String(err);
    } finally {
      busy = "";
      render();
      if (silent) show(true);
    }
  }

  async function check(manual) {
    if (busy || release?.ready || dialog.open) {
      if (manual && busy !== "check") show();
      return;
    }
    error = "";
    busy = "check";
    render();
    try {
      release = await invoke("check_update");
    } catch (err) {
      error = String(err);
      return;
    } finally {
      busy = "";
      render();
    }
    if (!release) return;
    if (manual) show();
    else if (prefs.skip !== release.version) {
      if (prefs.auto && !release.ready) await download(true);
      else show(true);
    }
  }

  async function restart() {
    if (busy || !release?.ready) return;
    busy = "install";
    error = "";
    render();
    try {
      await invoke("install_update", { version: release.version });
    } catch (err) {
      busy = "";
      error = String(err);
      render();
    }
  }

  function tab(about) {
    el("generalSettings").hidden = about;
    el("updateDetails").hidden = !about;
    el("updateAbout").setAttribute("aria-pressed", String(about));
    el("updateGeneral").setAttribute("aria-pressed", String(!about));
  }

  async function init() {
    current = await invoke("installed_version");
    if (!current) return;
    try {
      const stored = JSON.parse(localStorage.getItem(key));
      prefs = { remind: stored?.remind !== false, auto: stored?.auto === true, skip: stored?.skip || "" };
    } catch { /* 损坏的设置不应启用静默下载。 */ }
    el("updateVersion").textContent = "v" + current + " · Windows x64";
    el("updateTabs").hidden = el("updatePreferences").hidden = false;
    el("updateAbout").onclick = () => tab(true);
    el("updateGeneral").onclick = () => tab(false);
    el("updateReminder").onchange = e => save({ remind: e.target.value === "on" });
    el("updateAuto").onchange = e => {
      if (save({ auto: e.target.value === "on" }) && prefs.auto && release && release.version !== prefs.skip) download(true);
    };
    el("checkUpdate").onclick = () => check(true);
    el("releaseHistory").onclick = () => invoke("release_history").catch(err => { el("updateStatus").textContent = String(err); });
    el("updateShortcut").onclick = () => show();
    el("updateSkip").onclick = () => { if (save({ skip: release.version })) dialog.close(); };
    el("updateClose").onclick = el("updateLater").onclick = () => dialog.close();
    dialog.oncancel = e => { if (busy === "install") e.preventDefault(); };
    el("updateNow").onclick = () => {
      if (release.version === prefs.skip && !save({ skip: "" })) return;
      return release.ready ? restart() : download(false);
    };
    await api.event.listen("update-progress", ({ payload }) => {
      if (busy === "download") { progress = payload; render(); }
    });
    setInterval(() => check(false), 3600000);
    await check(false);
  }
  init().catch(err => { el("updateSettingError").textContent = String(err); });
})();
