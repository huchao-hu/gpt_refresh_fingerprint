(async () => {
  "use strict";
  const tauri = window.__TAURI__;
  if (!tauri?.core || !tauri.event) return;
  const store = window.AppPreferences;
  if (store) {
    await store.ready;
    if (store.boot.recovery) return;
  }

  const byId = id => document.getElementById(id);
  const setting = byId("closeBehavior");
  const settingError = byId("closeSettingError");
  const dialog = byId("closeDialog");
  const error = byId("closeError");
  const remember = byId("rememberClose");
  const cancel = byId("cancelClose");
  const minimize = byId("closeMinimize");
  const quit = byId("closeQuit");
  let saved = "ask";

  async function save(behavior) {
    settingError.textContent = "";
    setting.disabled = true;
    try {
      const writing = tauri.core.invoke("save_close_behavior", { behavior });
      await (store ? store.track(writing) : writing);
      saved = behavior;
    } finally {
      setting.value = saved;
      setting.disabled = !!store?.boot.readonly;
    }
  }

  setting.addEventListener("change", async () => {
    try {
      await save(setting.value);
    } catch (err) {
      settingError.textContent = String(err);
    }
  });

  async function apply(action) {
    if (!dialog.open || cancel.disabled) return;
    const controls = [cancel, minimize, quit, remember];
    for (const control of controls) control.disabled = true;
    error.textContent = "";
    try {
      if (remember.checked) await save(action);
      await tauri.core.invoke("apply_close_action", { action });
      dialog.close();
    } catch (err) {
      error.textContent = String(err);
    } finally {
      for (const control of controls) control.disabled = false;
      remember.disabled = !!store?.boot.readonly;
    }
  }

  minimize.addEventListener("click", () => apply("minimize"));
  quit.addEventListener("click", () => apply("quit"));
  cancel.addEventListener("click", () => dialog.close());
  dialog.addEventListener("cancel", event => {
    if (cancel.disabled) event.preventDefault();
  });

  async function syncCloseState() {
    try {
      const { behavior, pending } = await tauri.core.invoke("read_close_state");
      if (dialog.open) return;
      saved = setting.value = behavior;
      setting.disabled = remember.disabled = !!store?.boot.readonly;
      if (pending) {
        remember.checked = false;
        error.textContent = "";
        dialog.showModal();
      }
    } catch (err) {
      settingError.textContent = String(err);
    }
  }

  // 先订阅再检查，避免漏掉页面加载期间的第一次关闭。
  tauri.event.listen("guard-close-requested", syncCloseState)
    .then(syncCloseState)
    .catch(err => { settingError.textContent = String(err); });
})();
