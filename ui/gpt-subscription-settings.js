// 订阅设置与单账号间隔表单。弹窗只编辑草稿，保存后交给页面核对最新摘要。
window.createGptSubscriptionSettings = function (core, modal, updates) {
  "use strict";
  const {listen,reload} = updates;
  const {state,root,$,api,find,toast} = core;
  const V = window.GptSubscriptionView;
  const progress = window.GptSubscriptionProgress.create(core,modal);
  const {btn} = window.GptView;
  const menu = window.GptSubscriptionMenu.create(core,saveSchedule,updates.patch);
  let opening = false, planVersion = 0, countTimer;
  const footer = label => btn("close","取消") + `<button class="gp-primary" type="submit">${label}</button>`;
  function selectTab(tab) {
    const ctx = modal.draft;
    ctx.tab = tab;
    for (const name of ["auto","proxy"]) {
      const selected = tab === name, button = $("#gs-"+name+"-tab");
      button.setAttribute("aria-selected",String(selected));
      button.tabIndex = selected ? 0 : -1;
      $("#gs-"+name+"-page").hidden = !selected;
    }
    progress.visibility();
  }
  function searchSettings() {
    const query = $("#gs-search").value.trim().toLowerCase();
    const hits = new Set();
    for (const row of root.querySelectorAll(".gs-setting")) {
      const group = row.closest("section").id === "gs-auto-page" ? "auto" : "proxy";
      const words = (group === "auto" ? "自动刷新 " : "代理 ") + row.dataset.search+" "+row.textContent;
      row.hidden = !words.toLowerCase().includes(query);
      if (!row.hidden) hits.add(group);
    }
    const visible = hits.has(modal.draft.tab) ? modal.draft.tab : hits.values().next().value;
    $("#gs-empty").hidden = !!visible;
    if (visible) selectTab(visible);
    else progress.visibility();
  }
  function navigate(tab) {
    core.dialogs.error("");
    $("#gs-search").value = "";
    selectTab(tab);
    searchSettings();
  }
  function keydown(e) {
    if (["ArrowUp","ArrowDown"].includes(e.key) && !e.target.closest(".gs-menu")) {
      const toggle = e.target.dataset?.act==="subscription-menu" ? e.target :
        e.target.closest(".gs-limit-field")?.querySelector("button");
      if (toggle) {
        e.preventDefault();
        return menu.open(toggle,find(toggle.closest("[data-id]")?.dataset.id));
      }
    }
    if (modal.draft?.type!=="settings") return;
    if (e.target.id === "gs-search" && e.key === "Enter") { e.preventDefault(); return; }
    if (!e.target.closest(".gs-tabs") || !["ArrowLeft","ArrowRight","Home","End"].includes(e.key)) return;
    e.preventDefault();
    const tab = e.key==="Home" ? "proxy" : e.key==="End" ? "auto" : modal.draft.tab==="proxy" ? "auto":"proxy";
    navigate(tab);
    $("#gs-"+tab+"-tab").focus();
  }
  const checked = () => Array.from(root.querySelectorAll(".gs-plans input:checked"), el => el.dataset.plan);
  const proxyBlocked = ctx => ctx.independent && ctx.config.proxyBlocked && !$("#gs-url").value.trim();
  function renderSummary(ctx) {
    const {counts} = ctx.config;
    if (counts) $("#gs-summary").innerHTML = V.summary(counts,$("#gs-enabled").checked,new Set(checked()),proxyBlocked(ctx));
  }
  function update() {
    const {config,independent} = modal.draft;
    const enabled = $("#gs-enabled").checked;
    $("#gs-period").disabled = !enabled;
    $("#gs-enabled-note").textContent = enabled ? "只影响跟随全局的账号，自定义间隔继续生效。" :
      "仅暂停跟随全局的账号，自定义间隔仍然生效。";
    for (const mode of ["default","independent"]) {
      $(".gs-network [data-act=subscription-"+mode+"]").setAttribute("aria-pressed",String((mode==="independent")===independent));
    }
    $("#gs-address").hidden = !independent;
    const clear = !independent && config.proxySet;
    const blocked = proxyBlocked(modal.draft);
    $("#gs-network-note").textContent = clear ? "保存后将清除原代理，后续订阅刷新使用默认网络。" :
      blocked ? "原代理无法读取，请填写新地址，或选择默认网络并清除原代理。" :
      independent ? "地址由当前 Windows 用户加密保存。连接失败时，下个刷新周期使用原代理重试。" :
      "使用默认网络刷新订阅。";
    $("#gs-network-note").classList.toggle("gs-warn",clear || blocked);
    $(".gp-dialog button[type=submit]").textContent = clear ? "清除并保存" : "保存设置";
    renderSummary(modal.draft);
  }
  // 只在设置窗口打开时合并套餐变化通知。保留当前勾选和输入，不按账号逐条统计。
  function scheduleCounts(ctx) {
    if (countTimer || ctx.counting || ctx.saving) return;
    countTimer = setTimeout(() => {
      countTimer = null;
      if (modal.draft === ctx && !ctx.saving) loadCounts(ctx);
    }, 500);
    countTimer.unref?.();
  }
  function plansChanged() {
    const ctx = modal.draft;
    if (!opening && ctx?.type !== "settings") return;
    planVersion++;
    if (ctx?.type === "settings") scheduleCounts(ctx);
  }
  // 统计返回时用户可能已切到代理页或更改开关，只填数字，不重建表单。
  async function loadCounts(ctx) {
    if (ctx.counting) return;
    clearTimeout(countTimer);
    countTimer = null;
    const version = planVersion;
    ctx.countsVersion = version;
    ctx.counting = true;
    if (!ctx.config.counts) $("#gs-summary").textContent = "正在统计指定账号…";
    $("#gs-summary").setAttribute("aria-busy","true");
    try {
      const counts = await api("subscriptionCounts",{version:ctx.config.version});
      if (modal.draft !== ctx) return;
      if (version !== planVersion) return;
      const totals = V.planTotals(counts);
      for (const el of root.querySelectorAll(".gs-plans input")) {
        el.nextElementSibling.textContent = V.countText(totals.get(el.dataset.plan) || 0);
      }
      ctx.config.counts = counts;
      renderSummary(ctx);
    } catch {
      if (modal.draft === ctx && version === planVersion) {
        $("#gs-summary").innerHTML = '统计暂不可用'+btn("subscription-recount","重新统计","","gp-link");
      }
    } finally {
      ctx.counting = false;
      if (modal.draft === ctx) {
        $("#gs-summary").removeAttribute("aria-busy");
        if (version !== planVersion) scheduleCounts(ctx);
      }
    }
  }
  async function openSettings() {
    if (opening || state.readOnly || modal.draft) return;
    const generation = state.generation;
    const before = planVersion;
    $(".gs-gear").disabled = opening = true;
    try {
      listen();
      const config = await api("subscriptionSettings");
      if (!state.active || generation !== state.generation || state.readOnly || modal.draft) return;
      if (config.proxyBlocked && !state.subscriptions?.proxyBlocked) reload();
      const ctx = modal.show("settings","GPT 账号设置",V.settings(config),
        '<div id="gs-summary" aria-live="polite"></div>'+footer("保存设置"),
        {config,independent:config.proxySet,countsVersion:before});
      $("#gs-limit").value = String(config.concurrency);
      $("#gs-manual-limit").value = String(config.manualConcurrency);
      $("#gs-batch-check-limit").value = String(config.batchCheckConcurrency ?? 3);
      $("#gs-period").value = String(config.minutes);
      progress.edit();
      if (!config.counts || planVersion !== before) loadCounts(ctx);
      selectTab(config.proxyBlocked ? "proxy":"auto");
      update();
      $("#gs-"+modal.draft.tab+"-tab").focus();
    } catch {
      if (state.active && state.generation===generation) toast("无法读取订阅设置，请稍后重试",true);
    } finally {
      if (generation === state.generation) {
        opening = false;
        sync();
      }
    }
  }
  function click(cmd,a,button) {
    if (cmd==="subscription-menu") return menu.open(button,a);
    if (cmd==="subscription-settings") return openSettings();
    const ctx = modal.draft;
    if (ctx?.type!=="settings" || ctx.saving) return;
    if (["subscription-detail","subscription-retry-progress"].includes(cmd)) {
      return progress.click(cmd);
    }
    if (cmd==="subscription-recount") return loadCounts(ctx);
    if (cmd==="subscription-auto" || cmd==="subscription-proxy") return navigate(cmd.slice(13));
    if (cmd==="subscription-all" || cmd==="subscription-none") {
      for (const input of root.querySelectorAll(".gs-plans input")) input.checked = cmd==="subscription-all";
    }
    if (cmd==="subscription-default" || cmd==="subscription-independent") ctx.independent = cmd==="subscription-independent";
    core.dialogs.error("");
    update();
  }
  function input(el) {
    if (el.id==="gs-search") return searchSettings();
    if (el.id==="gs-minutes" || el.id==="gs-window") return;
    if (["gs-limit","gs-manual-limit","gs-batch-check-limit"].includes(el.id)) {
      core.dialogs.error("");
      return progress.edit();
    }
    el.removeAttribute("aria-invalid");
    core.dialogs.error("");
    if (el.id==="gs-url") update();
  }
  function change(el) {
    if (el.id==="gs-window") {
      modal.draft.windowMinutes=Number(el.value);
      return progress.render(modal.draft);
    }
    if (el.id==="gs-minutes") return;
    core.dialogs.error("");
    update();
  }
  async function saveSchedule(id,schedule) {
    // 首次加入名单会唤醒后台任务，在保存前接好进度监听。
    await listen();
    if (!state.active || state.readOnly) return;
    await api("setSubscriptionSchedule",{id,schedule});
    state.subscriptionErrors.delete(id);
    return reload(id);
  }
  function formError(message, field) {
    const hint = $("#gp-error");
    const location = field?.closest(".gs-setting") || $(".gp-dialog .gp-body");
    location.append(hint);
    core.dialogs.error(message,field);
    hint.scrollIntoView({block:"nearest"});
  }
  function validate(ctx) {
    const enabled = $("#gs-enabled").checked;
    const minutes = V.minuteValue($("#gs-period").value);
    const {config,independent} = ctx;
    const limits = progress.edit();
    if (!limits || !minutes) {
      navigate("auto");
      $("#gs-auto-page [aria-invalid=true]")?.focus();
      return;
    }
    const url = $("#gs-url").value.trim();
    const keep = !url && config.proxySet && !config.proxyBlocked;
    if (independent && !keep && (!url || /\s/.test(url) || !window.GptModel.validProxy(url))) {
      navigate("proxy");
      formError("请输入有效的 HTTP 或 HTTPS 代理地址",$("#gs-url"));
      return;
    }
    const proxy = !independent ? {mode:"default"} : keep ? {mode:"keep"} : {mode:"independent",url};
    return {enabled,minutes,...limits,proxy,plans:checked(),version:config.version};
  }
  async function submit(ctx,form) {
    if (ctx.saving || state.readOnly) return;
    const data = validate(ctx);
    if (!data) return;
    menu.close();
    ctx.saving = true;
    progress.close();
    const controls = Array.from(form.querySelectorAll("button:enabled,input:enabled,select:enabled"));
    for (const el of controls) el.disabled = true;
    try {
      let refreshed;
      await api("saveSubscriptionSettings",{settings:data});
      const cfg = ctx.config;
      const unchanged = cfg.enabled===data.enabled && cfg.minutes===data.minutes &&
        data.plans.length===cfg.plans.length && data.plans.every(name=>cfg.plans.includes(name)) &&
        (data.proxy.mode==="keep" || (data.proxy.mode==="default" && !cfg.proxySet && !cfg.proxyBlocked));
      if (!unchanged) {
        state.subscriptionErrors.clear();
        refreshed = await reload();
      }
      if (modal.draft === ctx) {
        core.dialogs.dismiss(true);
        if (refreshed === false) toast("设置已保存，订阅信息读取失败，请刷新账号列表",true);
        else toast("设置已保存");
      }
    } catch {
      if (modal.draft === ctx) {
        for (const el of controls) el.disabled = false;
        formError("保存失败，请核对设置后重试。若配置已变化，请重新打开设置。");
      }
    } finally {
      ctx.saving = false;
      if (modal.draft===ctx) {
        progress.refresh();
        if (ctx.countsVersion !== planVersion) scheduleCounts(ctx);
      }
    }
  }
  function sync() {
    menu.sync();
    if (state.active) $(".gs-gear").disabled = state.readOnly || !!state.error || opening;
  }
  function close() {
    clearTimeout(countTimer);
    countTimer = null;
    menu.close();
    progress.close();
    opening = false;
  }
  return {click,input,change,keydown,submit,sync,progress,plansChanged,deferRow:menu.deferRow,close};
};
