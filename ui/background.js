// 独立加载图库。分散位置使用原 IndexedDB，统一位置只在增删、换图时变更图片文件。
(() => {
  "use strict";
  const byId = id => document.getElementById(id);
  const store = window.AppPreferences;
  const invoke = window.__TAURI__?.core?.invoke;
  const fields = byId("backgroundFields");
  const fileInput = byId("skinFile");
  const strength = byId("skinStrength");
  const blur = byId("skinBlur");
  const position = byId("skinPosition");
  const status = byId("skinStatus");
  const presets = new Map([
    ["default", "默认"], ["mist", "雾蓝"], ["forest", "森林"], ["dusk", "暮紫"], ["sand", "暖沙"],
  ]);
  const defaults = { strength: 55, blur: 0, position: "center" };
  const state = { selected: "default", adjustments: { ...defaults }, skins: [] };
  const urls = new Map();
  const currentSkin = () => state.skins.find(skin => skin.id === state.selected);
  let preparing = false;
  let loadFailed = false;
  let saveFailed = false;
  let imageError = "";

  // 一个事务同时保存皮肤库和选中项，避免退出后指向已删除的图片。
  function legacy(write, expected = null) {
    return new Promise((resolve, reject) => {
      const request = indexedDB.open("codex-guard-appearance", 1);
      let tx;
      let finished = false;
      const timer = setTimeout(() => {
        if (!tx) return finish(false);
        // 提交和超时可能相邻发生。如果事务已结束，以其完成事件为准。
        try { tx.abort(); } catch { /* 已提交，等待 oncomplete */ }
      }, 5000);
      function finish(ok, result) {
        if (finished) return;
        finished = true;
        clearTimeout(timer);
        if (tx) tx.db.close();
        if (ok) resolve(result);
        else reject(new Error("本机背景存储不可用"));
      }
      request.onupgradeneeded = () => request.result.createObjectStore("background");
      request.onerror = request.onblocked = () => finish(false);
      request.onsuccess = () => {
        const db = request.result;
        if (finished) return db.close();
        try {
          tx = db.transaction("background", write || expected ? "readwrite" : "readonly");
          const store = tx.objectStore("background");
          const action = write ? store.put(state, "current") : store.get("current");
          // 核对原始图片后，删除前在同一读写事务中再次检查选中项、图片标识及参数。
          if (expected) action.onsuccess = () => {
            if (action.result && matches(action.result, expected)) store.delete("current");
          };
          tx.oncomplete = () => finish(true, action.result);
          tx.onabort = () => finish(false);
        } catch {
          db.close();
          finish(false);
        }
      };
    });
  }

  const uploaded = new Set();
  function metadata(source) {
    return {
      selected: source.selected,
      adjustments: { ...source.adjustments },
      skins: source.skins.map(({ id, name, adjustments, image }) => ({
        id, name, adjustments: { ...adjustments }, type: image.type, size: image.size,
      })),
    };
  }
  function matches(saved, expected) {
    // 原生端的 JSON 对象字段顺序可能不同，图库顺序则必须完全一致。
    const fields = ["selected", "adjustments", "strength", "blur", "position", "skins", "id", "name", "type", "size"];
    return Array.isArray(saved.skins) && saved.skins.every(s => s.image instanceof Blob)
      && JSON.stringify(metadata(saved), fields) === JSON.stringify(expected, fields);
  }
  function validId(id) {
    if (typeof id !== "string" || !/^[a-zA-Z0-9_-]{1,100}$/.test(id) || presets.has(id)) {
      throw Error("背景图片标识无效。");
    }
    return id;
  }
  async function readImage(skin) {
    const bytes = new Uint8Array(await invoke("storage_image_read", { id: validId(skin.id) }));
    if (bytes.byteLength !== skin.size) throw Error("无法完整读取背景图片。");
    return bytes;
  }
  async function sendImages(skins, migrating = false) {
    for (const skin of skins) {
      const id = validId(skin.id);
      if (!migrating && uploaded.has(id)) continue;
      await invoke("storage_image_write", new Uint8Array(await skin.image.arrayBuffer()), {
        headers: { "x-image-id": id },
      });
    }
  }
  async function cleanupLegacy(expected) {
    if (!expected) return;
    await loading;
    if (loadFailed) throw Error("背景尚未读取，无法核对旧版图库。");
    const saved = await legacy(false);
    if (!saved || !matches(saved, expected)) return;
    // 启动时已加载新目录的图片，复用 Blob 避免再次读取整个图库。
    const images = new Map(state.skins.map(skin => [skin.id, skin.image]));
    for (const skin of saved.skins) {
      const image = images.get(skin.id);
      if (!image || image.size !== skin.image.size) return;
      const old = new Uint8Array(await skin.image.arrayBuffer());
      const next = new Uint8Array(await image.arrayBuffer());
      if (!old.every((byte, index) => byte === next[index])) return;
    }
    await legacy(false, expected);
  }
  async function save() {
    if (!store?.boot.unified) return legacy(true);
    const next = metadata(state);
    // 复制轻量引用，确保更换图片或删除发生在写入期间也能提交同一版本。
    await sendImages(state.skins.map(({ id, image }) => ({ id, image })));
    await invoke("storage_background_save", { metadata: next });
    uploaded.clear();
    next.skins.forEach(({ id }) => uploaded.add(id));
  }
  async function read() {
    if (!store?.boot.unified) return legacy(false);
    const saved = await invoke("storage_background");
    if (!saved) return null;
    uploaded.clear();
    for (const skin of saved.skins) {
      skin.image = new Blob([await readImage(skin)], { type: skin.type });
      uploaded.add(skin.id);
    }
    return saved;
  }

  let dirty = false;
  let writing = false;
  let saveTimer, saving, loading;
  function updateStatus() {
    const error = byId("skinError");
    error.textContent = loadFailed ? "背景读取或保存失败，请重试；原有背景仍会保留。" :
      saveFailed ? "修改已显示，但保存失败。请重试；上次保存的皮肤仍会保留。" : imageError;
    error.parentElement.hidden = !error.textContent;
    byId("retrySkin").hidden = !loadFailed && !saveFailed;
    status.textContent = preparing ? "正在处理图片…" :
      (writing || dirty) && !saveFailed ? "保存中…" : "";
  }

  function flush() {
    clearTimeout(saveTimer);
    if (writing || !dirty || saveFailed) return saving;
    saving = writeChanges();
    return saving;
  }
  async function writeChanges() {
    writing = true;
    updateStatus();
    // 写入期间的新选择在下一次循环保存，旧请求不会覆盖新值。
    while (dirty) {
      dirty = false;
      try {
        await save();
      } catch {
        if (dirty) continue;
        dirty = saveFailed = true;
        break;
      }
    }
    writing = false;
    updateStatus();
  }

  function commit(debounce = false) {
    imageError = "";
    saveFailed = false;
    dirty = true;
    render();
    updateStatus();
    clearTimeout(saveTimer);
    if (debounce) saveTimer = setTimeout(flush, 200);
    else flush();
  }

  function paint(surface, id, settings, thumbnail = false) {
    const url = urls.get(id);
    surface.dataset.preset = url ? "custom" : id;
    surface.style.setProperty("--skin-image", url ? 'url("' + url + '")' : "");
    surface.style.setProperty("--skin-position", settings.position);
    surface.style.setProperty("--skin-strength", thumbnail ? ".85" : settings.strength / 100);
    surface.style.setProperty("--skin-blur", (thumbnail ? 0 : settings.blur) + "px");
  }

  function render() {
    const settings = currentSkin()?.adjustments ?? state.adjustments;
    const isDefault = state.selected === "default";
    byId("windowBackground").hidden = isDefault;
    paint(byId("windowBackground"), state.selected, settings);
    paint(byId("skinPreview"), state.selected, settings);
    fields.querySelectorAll("[data-skin]").forEach(button => {
      button.setAttribute("aria-pressed", String(button.dataset.skin === state.selected));
    });
    strength.disabled = blur.disabled = isDefault;
    position.disabled = presets.has(state.selected);
    strength.value = settings.strength;
    blur.value = settings.blur;
    position.value = settings.position;
    byId("strengthValue").value = settings.strength + "%";
    byId("blurValue").value = settings.blur + " 像素";
  }

  function select(id) {
    closeMenu();
    // 内置皮肤沿用当前参数，自定义图片各自保留参数。
    const previous = currentSkin();
    if (previous && presets.has(id)) state.adjustments = { ...previous.adjustments };
    state.selected = id;
    commit();
  }

  function reset() {
    state.selected = "default";
    state.adjustments = { ...defaults };
    commit();
  }

  function adjust(event) {
    const skin = currentSkin();
    const settings = skin?.adjustments ?? state.adjustments;
    settings.strength = strength.valueAsNumber;
    settings.blur = blur.valueAsNumber;
    settings.position = position.value;
    if (skin && event.target === position) {
      const swatch = byId("customSkins").querySelector('[aria-pressed="true"] .skin-surface');
      swatch.style.setProperty("--skin-position", settings.position);
    }
    commit(event.target !== position);
  }

  function button(text, className, onClick) {
    const el = document.createElement("button");
    el.type = "button";
    el.className = className;
    el.textContent = text;
    el.addEventListener("click", onClick);
    return el;
  }

  function choice(id, name, settings) {
    const tile = button("", "skin-choice", () => select(id));
    tile.dataset.skin = id;
    const swatch = document.createElement("span");
    swatch.className = "skin-swatch";
    const surface = document.createElement("span");
    surface.className = "skin-surface";
    paint(surface, id, settings, true);
    swatch.append(surface);
    const label = document.createElement("span");
    label.textContent = name;
    if (!presets.has(id)) {
      label.className = "skin-name";
      label.title = name;
    }
    tile.append(swatch, label);
    return tile;
  }

  let openMenu;
  function closeMenu() {
    if (!openMenu) return;
    openMenu.hidden = true;
    openMenu.previousElementSibling.setAttribute("aria-expanded", "false");
    openMenu = null;
  }

  function skinTile(skin) {
    const tile = document.createElement("div");
    tile.className = "user-skin";
    const menu = document.createElement("div");
    menu.hidden = true;
    menu.className = "skin-menu";
    const more = button("⋯", "skin-button skin-more", () => {
      const opening = menu.hidden;
      closeMenu();
      if (!opening) return;
      openMenu = menu;
      menu.hidden = false;
      more.setAttribute("aria-expanded", "true");
    });
    more.setAttribute("aria-label", "管理皮肤：" + skin.name);
    more.setAttribute("aria-expanded", "false");
    menu.append(
      button("更换图片", "skin-button", () => pickFile(skin)),
      button("重命名", "skin-button", () => edit(skin, false)),
      button("删除", "skin-button", () => edit(skin, true)),
    );
    menu.addEventListener("click", closeMenu);
    tile.append(choice(skin.id, skin.name, skin.adjustments), more, menu);
    return tile;
  }

  function renderLibrary() {
    closeMenu();
    for (const [id, url] of urls) {
      if (!state.skins.some(skin => skin.id === id)) {
        URL.revokeObjectURL(url);
        urls.delete(id);
      }
    }
    const tiles = state.skins.map(skin => {
      if (!urls.has(skin.id)) urls.set(skin.id, URL.createObjectURL(skin.image));
      return skinTile(skin);
    });
    byId("customSkins").replaceChildren(...tiles, byId("addSkin"));
  }

  const dialog = byId("skinDialog");
  const nameInput = byId("skinName");
  function edit(skin, removing) {
    const confirm = byId("confirmSkinEdit");
    const message = byId("skinDeleteMessage");
    byId("skinDialogTitle").textContent = removing ? "删除皮肤" : "重命名皮肤";
    nameInput.disabled = nameInput.parentElement.hidden = removing;
    nameInput.value = skin.name;
    message.hidden = !removing;
    message.textContent = "确定删除「" + skin.name + "」吗？" +
      (skin.id === state.selected ? "删除后将恢复默认背景。" : "");
    confirm.textContent = removing ? "删除" : "保存";
    confirm.classList.toggle("danger", removing);
    confirm.disabled = false;
    nameInput.oninput = () => { confirm.disabled = !nameInput.value.trim(); };
    dialog.querySelector("form").onsubmit = event => {
      event.preventDefault();
      if (!removing && !nameInput.value.trim()) return;
      if (removing) state.skins = state.skins.filter(item => item !== skin);
      else skin.name = nameInput.value.trim();
      dialog.close();
      renderLibrary();
      if (removing && state.selected === skin.id) reset();
      else commit();
    };
    dialog.showModal();
    if (!removing) nameInput.select();
  }

  // 本机重新编码静态图，避免长期保留原始大图和图片元数据。
  async function prepare(file) {
    if (!["image/jpeg", "image/png", "image/webp"].includes(file.type)) {
      throw new Error("请选择 JPG、PNG 或 WebP 图片。");
    }
    if (file.size > 10 * 1024 * 1024) throw new Error("图片不能超过 10 MB。");
    const image = new Image();
    const url = URL.createObjectURL(file);
    let timer;
    try {
      image.src = url;
      const timeout = new Promise((_, reject) => { timer = setTimeout(reject, 10000); });
      await Promise.race([image.decode(), timeout]);
      const scale = Math.min(1, 2560 / Math.max(image.naturalWidth, image.naturalHeight));
      const canvas = document.createElement("canvas");
      canvas.width = Math.max(1, Math.round(image.naturalWidth * scale));
      canvas.height = Math.max(1, Math.round(image.naturalHeight * scale));
      canvas.getContext("2d").drawImage(image, 0, 0, canvas.width, canvas.height);
      const encoding = new Promise(resolve => canvas.toBlob(resolve, "image/webp", .88));
      const blob = await Promise.race([encoding, timeout]);
      if (!blob) throw new Error();
      return blob;
    } catch {
      throw new Error("无法读取这张图片，请换一张重试。");
    } finally {
      clearTimeout(timer);
      URL.revokeObjectURL(url);
    }
  }

  function pickFile(target) {
    fileInput.value = "";
    fileInput.onchange = async () => {
      const file = fileInput.files[0];
      if (!file || preparing) return;
      preparing = fields.disabled = true;
      imageError = "";
      updateStatus();
      try {
        const image = await prepare(file);
        if (target) {
          URL.revokeObjectURL(urls.get(target.id));
          urls.delete(target.id);
          // 换图先写入新文件，元数据提交成功前保留上一张图。
          const selected = state.selected === target.id;
          target.id = crypto.randomUUID();
          if (selected) state.selected = target.id;
          target.image = image;
        } else {
          const name = file.name.replace(/\.[^.]+$/, "").trim().slice(0, 80) || "自定义";
          state.selected = crypto.randomUUID();
          state.skins.push({ id: state.selected, image, name, adjustments: { ...defaults } });
        }
        renderLibrary();
        commit();
      } catch (error) {
        imageError = error.message;
      } finally {
        fileInput.value = "";
        preparing = fields.disabled = false;
        updateStatus();
        if (imageError) byId("skinError").parentElement.focus();
      }
    };
    fileInput.click();
  }

  function readAdjustments(value) {
    const clamp = (n, max, fallback) => Number.isFinite(n) ? Math.min(max, Math.max(0, n)) : fallback;
    return {
      strength: clamp(value?.strength, 100, defaults.strength),
      blur: clamp(value?.blur, 20, defaults.blur),
      position: ["top", "bottom"].includes(value?.position) ? value.position : defaults.position,
    };
  }

  async function load() {
    if (store) {
      await store.ready;
      if (store.boot.recovery || store.boot.failed) return;
    }
    loadFailed = false;
    updateStatus();
    status.textContent = "加载中…";
    try {
      const saved = await read();
      if (saved) {
        if (!Array.isArray(saved.skins) || !saved.skins.every(s => s?.image instanceof Blob && validId(s.id))
            || new Set(saved.skins.map(s => s.id)).size !== saved.skins.length) throw Error();
        state.skins = saved.skins.map(skin => ({ ...skin, adjustments: readAdjustments(skin.adjustments) }));
        state.selected = saved.selected;
        state.adjustments = readAdjustments(saved.adjustments);
        if (!presets.has(state.selected) && !currentSkin()) {
          state.selected = "default";
          state.adjustments = { ...defaults };
        }
      }
      renderLibrary();
      render();
      fields.disabled = !!store?.boot.readonly;
      if (fields.disabled) imageError = "请在主窗口中修改背景。";
    } catch {
      loadFailed = true;
    }
    updateStatus();
  }

  for (const [id, label] of presets) byId("presetSkins").append(choice(id, label, defaults));
  byId("addSkin").onclick = () => pickFile(null);
  byId("resetSkin").onclick = reset;
  byId("cancelSkinEdit").onclick = () => dialog.close();
  byId("retrySkin").onclick = () => {
    if (loadFailed) return loading = load();
    saveFailed = false;
    flush();
  };
  for (const slider of [strength, blur]) {
    slider.oninput = adjust;
    slider.onchange = slider.onblur = flush;
  }
  position.onchange = adjust;
  document.addEventListener("click", event => {
    if (openMenu && !openMenu.parentElement.contains(event.target)) closeMenu();
  });
  document.addEventListener("keydown", event => {
    if (openMenu && event.key === "Escape") {
      openMenu.previousElementSibling.focus();
      closeMenu();
    }
  });
  window.addEventListener("pagehide", flush);
  document.addEventListener("visibilitychange", () => { if (document.hidden) flush(); });
  loading = load();
  window.BackgroundLibrary = {
    cleanupLegacy,
    async flush() {
      if (preparing) throw Error("正在处理背景图片，请稍后重试。");
      await flush();
      if (dirty || saveFailed) throw Error("背景未保存，请在背景设置中重试。");
    },
    async snapshot(upload = false) {
      await loading;
      if (loadFailed) throw Error("背景读取失败，请在背景设置中重试。");
      await this.flush();
      const saved = await legacy(false);
      if (!saved) return null;
      if (!matches(saved, metadata(state))) throw Error("背景已发生变化，请重新打开应用后迁移。");
      if (upload) await sendImages(saved.skins, true);
      return metadata(state);
    },
  };
})();
