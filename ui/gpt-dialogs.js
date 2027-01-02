// 账号表单、详情和确认窗口。异步回调只允许更新发起操作的那次弹窗。
window.createGptDialogs = function (core, page, run) {
  "use strict";
  const {state, $, api, find, draw, conceal, toast, message} = core;
  const M = window.GptModel;
  const {esc, icon, tool, btn, editorHealth, plan, time, fields, actions, address, safeText, details} = window.GptView;
  const {changePage, refresh, resetSelection} = page;
  let dialog, draft, emailTimer, saving = false;
  const editorTimers = new Map();
  const modal = {show, get draft() { return draft; }};
  const sessions = window.createGptSessions(core,page,modal);
  const subscriptions = window.createGptSubscriptions(core,modal);
  function mount() {
    dialog = $(".gp-dialog");
    dialog.addEventListener("cancel", e => {
      e.preventDefault();
      if (!sessions.back()) dismiss();
    });
  }
  function unmount() {
    dismiss(true);
    subscriptions.close();
    dialog = null;
  }
  function hideEditorSecret(input) {
    clearTimeout(editorTimers.get(input));
    editorTimers.delete(input);
    input.type = "password";
    const button = input.parentElement.querySelector("button");
    button.innerHTML = icon("eye");
    button.setAttribute("aria-label",button.title = "查看"+fields[input.name]);
  }
  function hideEditorSecrets() {
    for (const input of editorTimers.keys()) hideEditorSecret(input);
  }
  function peek(b) {
    const input = b.parentElement.querySelector("input");
    if (input.type !== "password") return hideEditorSecret(input);
    input.type = "text";
    b.innerHTML = icon("hide");
    b.setAttribute("aria-label",b.title = "隐藏"+fields[input.name]);
    editorTimers.set(input,setTimeout(() => hideEditorSecret(input),8000));
  }
  // 检查可在资料窗口打开期间结束。只刷新派生字段，保留正在输入的值和焦点。
  function syncDialog() {
    const a = draft?.id && find(draft.id);
    if (!dialog?.open) return;
    if (draft?.type === "sessions") { sessions.sync(); return; }
    if (draft?.type === "settings") return;
    if (draft?.type === "connect" && draft.batch) {
      if (page.reviewing) { dismiss(true); return; }
      if (draft.scope ? draft.scope.selection !== state.scope ||
          draft.scope.version !== state.selectionVersion : draft.ids.some(id => !state.selected.has(id))) dismiss(true);
      return;
    }
    if (!a) {
      if (draft?.id && !state.error) dismiss(true);
      return;
    }
    // 状态改变时撤销旧弹窗的全部操作，包括已打开的编辑表单和确认按钮。
    if (draft.type === "connect" ? draft.status !== a.status : !M.selectable(a)) {
      dismiss(true);
      return;
    }
    if (draft.type === "edit") {
      $("#gp-health").innerHTML = editorHealth(a,state);
      $("#gp-plan").innerHTML = planText(a);
    } else if (draft.type === "details") {
      $(".gp-body").innerHTML = details(a,state) + '<p id="gp-error" role="alert" hidden></p>';
    }
  }
  function dismiss(force = false) {
    clearTimeout(emailTimer);
    if ((saving || draft?.saving) && !force) return;
    const previous = draft;
    draft = null;
    hideEditorSecrets();
    if (dialog?.open) dialog.close();
    dialog?.replaceChildren();
    if (previous?.type === "sessions") sessions.closed(previous,force);
    if (previous?.type === "settings") {
      subscriptions.closeSettings();
      if (state.active) $(".gs-gear")?.focus();
    }
  }
  function show(type, title, body, footer, data = {}) {
    dismiss(); conceal();
    return render(type,title,body,footer,data);
  }
  function render(type,title,body,footer,data) {
    draft = { type, ...data };
    dialog.dataset.type = type;
    const heading = type === "settings" ? window.GptSubscriptionView.header() :
      type === "sessions" ? window.GptSessionView.header(draft) :
      `<h2 id="gp-heading">${icon(type === "edit" ? "person" : "user")}${title}</h2>${tool("close","关闭","close")}`;
    dialog.innerHTML = `<form autocomplete="off" novalidate>
      <header>${heading}</header>
      <div class="gp-body">${body}<p id="gp-error" role="alert" hidden></p></div>
      <footer>${footer}</footer></form>`;
    if (!dialog.open) dialog.showModal();
    return draft;
  }
  const submit = (title,disabled = false) => `<button type="submit" class="gp-primary"${disabled ? " disabled" : ""}>${title}</button>`;
  const cancel = () => btn("close","取消");
  function error(text, field) {
    const hint = $("#gp-error");
    hint.textContent = text; hint.hidden = !text;
    if (field) { field.setAttribute("aria-invalid","true"); field.focus(); }
  }
  function matchEmail(check = false) {
    const input = $("#gp-email"), key = M.key(input.value);
    const link = $("#gp-link"), ctx = draft;
    const known = ctx.lookup?.key === key;
    const duplicate = !ctx.id && !!key && ((known && ctx.lookup.found) ||
      state.items.some(a => M.key(a.email) === key));
    const unverified = !ctx.id && !duplicate && (!known || ctx.lookup.failed);
    input.removeAttribute("aria-invalid");
    error("");
    link.classList.toggle("ok",!state.privacy && !!state.links?.get(key) && !duplicate && !unverified);
    link.textContent = state.privacy ? "已隐藏" : duplicate ? "已有同邮箱账号" : !key ? "等待填写邮箱" :
      unverified || !state.links ? "暂时无法确认" : state.links.get(key) ?
        `房卡 ${state.links.get(key)} · ${ctx.id ? "已关联" : "保存后自动关联"}` : "未匹配，可独立保存";
    if (duplicate && !state.privacy) error("此邮箱已添加，请查看已有账号。");
    if (check) {
      clearTimeout(emailTimer);
      if (key && unverified && !state.privacy) {
        emailTimer = setTimeout(async () => {
          const result = {key};
          try { result.found = await api("contains",{email:key}); }
          catch { result.failed = true; }
          if (draft !== ctx || state.privacy || M.key(input.value) !== key || saving) return;
          ctx.lookup = result;
          matchEmail();
        },160);
      }
    }
    return !!key && (!duplicate || state.privacy);
  }
  const planText = a => a?.plan ? plan(a) + time(a.planAt) + " 确认" :
    icon("refresh") + (a?.planError ? "未获取，可校验 Token 或刷新订阅" : "校验 Token 或刷新订阅时获取");
  function secretField(field,has,login = false) {
    return `<div class="gp-entry">
      <label for="gp-${field}">${fields[field]} <small>${has ? "已设置" : login ? "登录前补填" : "可后补"}</small></label>
      <div class="gp-slot">${icon(field === "mfa" ? "safe" : "key")}
      <input data-secret id="gp-${field}" name="${field}" type="password" maxlength="${field === "mfa" ? 2048 : 4096}"
        autocomplete="new-password" spellcheck="false" placeholder="${has ? "留空保留原值" : "未设置"}">
        ${tool("peek","查看"+fields[field],"eye")}</div></div>`;
  }
  function editor(a, focus) {
    if (state.readOnly || (a && (state.privacy || !M.selectable(a)))) return;
    const label = a ? "编辑 GPT 账号" : "添加 GPT 账号";
    const option = (name,label,values) => `<label class="gp-entry gp-${name}">${label}<select name="${name}">
      <option value="">未记录</option>${values.map(v => `<option ${a?.[name] === v ? "selected" : ""}>${v}</option>`).join("")}</select></label>`;
    const body = `<h3>${icon("user")}账号资料</h3><div class="gp-form">
      <div class="gp-entry"><label for="gp-email">账号邮箱 <em>*</em></label>
        <div class="gp-slot">${icon("mail")}<input id="gp-email" name="email" type="email" autocomplete="off"
          maxlength="254" required placeholder="请输入账号邮箱" value="${esc(a?.email)}" ${a ? "readonly" : ""}></div></div>
      <div class="gp-entry"><span>关联房卡 <small>自动匹配</small></span>
        <div class="gp-slot gp-auto">${icon("link")}<output id="gp-link"></output></div></div>
      ${secretField("password",a?.hasPassword)}${secretField("mfa",a?.hasMfa)}
      ${option("method","注册方式",["邮箱注册","手机注册","第三方登录"])}
      ${option("sms","是否接码",["是","否"])}
      ${option("payment","支付方式",["日本 PayPal","巴西 PIX","美区 PayPal","印度 UPI","其他"])}
      <div class="gp-entry"><label for="gp-plan">账号套餐 <small>只读</small></label>
      <output class="gp-slot gp-auto" id="gp-plan">${planText(a)}</output></div>
      <label class="gp-entry">备注<input name="note" maxlength="2000" placeholder="如工作账号、备用账号" value="${esc(a?.note)}"></label></div>
      <section id="gp-health" aria-label="账号状态与登录检查结果" aria-live="polite">${editorHealth(a,state)}</section>`;
    show("edit",label,body,(a ? "" : `<label class="gp-left"><input type="checkbox" id="gp-after">保存后登录 GPT</label>`) +
      cancel()+submit(a ? "保存修改" : "保存账号"),{id:a?.id, original:a});
    matchEmail();
    (focus ? $("#gp-"+focus) : a ? $("[name=note]") : $("#gp-email")).focus();
  }
  function showDetails(a) {
    if (!M.selectable(a)) return;
    const canEdit = !state.readOnly && !state.privacy;
    const footer = canEdit ? btn("retire","停用账号","","gp-left") +
      btn("close","关闭") + btn("edit","编辑资料","","gp-primary") : btn("close","关闭");
    show("details","账号详情",details(a,state),footer,{ id:a.id });
  }
  function proxyField(kind,batch) {
    const label = kind === "trial" ? "试用资格" : kind === "login" ? "登录" : "Token 检查";
    return `<label class="gp-entry" for="gp-proxy"><span>${label}代理 <small>选填</small></span>
      <input type="password" id="gp-proxy" autocomplete="new-password" maxlength="2048" spellcheck="false"
        placeholder="http://127.0.0.1:7890"></label>
      <p>留空使用默认网络。${batch ? "本批次共用，" : "仅本次使用，"}结束后清除。</p>`;
  }
  async function connectionScope(kind,selection,changed = false) {
    const login = kind === "login", trial = kind === "trial";
    if (core.batchLocked() || state.scope !== selection || (!selection && !login)) return;
    const request = selection ? {...selection.request,excluded:[...selection.excluded]} :
      {ids:[...state.selected.keys()]};
    if (!selection && !request.ids.length) return;
    if (!selection && !state.failureView) {
      if (state.filter) request.filter = state.filter;
      if (state.query.trim()) request.query = state.query;
    }
    const version = state.selectionVersion;
    const title = login ? "批量登录" : "批量" + actions[kind].label;
    const all = selection?.mode === "all";
    const range = selection ? `${all ? "全部账号" : "当前筛选结果"} · 跨所有页` : "手动勾选的账号";
    const picked = (selection?.total ?? request.ids.length).toLocaleString("zh-CN");
    const pending = show("connect",title,`<div class="gp-summary" aria-busy="true">
      <strong>${range}</strong><p>已勾选 <b>${picked}</b> 个账号</p>
      <div class="gp-checking" role="status">${icon("refresh")}正在核对账号名单…</div></div>`,
      cancel()+submit("正在核对…",true),{batch:true,kind,scope:{selection,version,unavailable:true}});
    let preview;
    try {
      preview = await core.previewSelection(kind,request);
    } catch (err) {
      if (draft !== pending) return;
      dismiss(true);
      throw err;
    }
    // 取消、换页或改选后，迟到的结果不能重新打开确认框。
    if (draft !== pending) return;
    if (!preview || !state.active || core.batchLocked() ||
        selection !== state.scope || version !== state.selectionVersion) return dismiss(true);
    if (!selection && preview.total !== request.ids.length) {
      dismiss(true);
      resetSelection();
      draw();
      toast("可选账号已变化，请重新勾选");
      return;
    }
    // 不同操作的任务版本不可直接比较。可选名单和手动排除后的计数必须分别一致。
    if (selection && (preview.roster !== selection.roster || preview.total !== selection.total)) {
      dismiss(true);
      page.invalidateScope();
      draw();
      return;
    }
    if (!preview.total) { dismiss(true); toast("这个范围内没有可勾选的账号"); return; }
    const total = preview.total.toLocaleString("zh-CN");
    const skipped = login ? preview.missingCredentials : preview.needsLogin;
    const count = preview.total - skipped;
    const unavailable = login && !count;
    const sessions = login && preview.existingSessions;
    const outside = all && (state.query.trim() || state.filter) ? "，包含当前筛选之外的账号" : "";
    const body = `<div class="gp-summary">
      <strong>${range}</strong>
      <p>已选 <b>${total}</b> 个可选账号${outside}。</p>
      <div class="gp-scope-counts">
        <div><span>${login ? "预计登录" : "预计检查"}</span><b>${count.toLocaleString("zh-CN")}</b></div>
        <div><span>${login ? "缺密码或 2FA，计入跳过" : "需登录，计入跳过"}</span><b>${skipped.toLocaleString("zh-CN")}</b></div>
      </div>
      ${sessions ? `<p class="gp-session-warning">其中 ${sessions.toLocaleString("zh-CN")} 个账号已有会话，重新登录成功后将替换本地会话。</p>` : ""}
      <p>按全局设置的并发数 <b>${preview.concurrency.toLocaleString("zh-CN")}</b> 执行。</p>
      ${unavailable ? "<p>请先为要登录的账号保存密码和 2FA 密钥。</p>" : ""}
    </div>${proxyField(kind,true)}`;
    render("connect",title,body,
      cancel()+submit(login ? "开始登录" : trial ? "开始核对试用" : "开始检查",unavailable),
      {ids:[],kind,batch:true,scope:{selection,version,request,preview,unavailable}});
    if (changed) error(login ? "账号名单或登录条件已变化，请核对后重新确认。" : "账号名单或检查条件已变化，请核对后重新确认。");
    $("#gp-proxy").focus();
  }
  function connection(kind,ids,batch = false) {
    if (M.actionsLocked(state) || !ids.length) return;
    const lookup = id => find(id) || (batch && state.selected.get(id));
    if (batch) ids = ids.filter(id => M.selectable(lookup(id)));
    const a = lookup(ids[0]), trial = kind === "trial", login = kind === "login";
    if (!a || (!batch && !login && !M.canCheck(a,kind))) return;
    if (batch && ids.every(id => !M.canCheck(lookup(id),kind))) { run(kind,ids,"",batch); return; }
    const locked = M.loginOnly(a);
    const title = (batch ? "批量" : "") + (login && (locked || a.hasSession || a.loginAt) ? "重新登录 GPT" : actions[kind].label);
    const who = batch ? `已选择 ${ids.length} 个账号` : address(a,state.privacy);
    const hint = login ? "登录后自动校验 Token 并获取套餐。校验通过且保存成功后可用。" :
      trial ? "先校验 Token，再从 ChatGPT 本次返回的活动列表核对 Plus 一个月试用。只查询，不领取。未取得明确结果时保留上次记录。" :
      "在后台校验登录会话并读取套餐。接口失败时保留上次确认的结果。";
    const missing = !a.hasPassword || !a.hasMfa;
    const repair = !locked ? "" : state.privacy ? "<p>如需更正登录资料，请先退出隐私模式。</p>" :
      `<details class="gp-repair" ${missing || a.loginError ? "open" : ""}>
        <summary>补填或更正登录资料</summary><p>只保存本次填写的字段。登录失败时保留「${M.labels[a.status]}」状态。</p>
        ${secretField("password",a.hasPassword,true)}${secretField("mfa",a.hasMfa,true)}</details>`;
    const pending = a.logoutUnsaved ? "<p>提交时先保存本机授权清理。保存成功后才开始登录。</p>" :
      a.officialUnsaved || a.retirementUnsaved ?
        `<p>提交时先保存${a.officialUnsaved ? "官方禁用" : "停用"}状态。若保存失败，将停止本次操作。</p>` : "";
    const body = `<div class="gp-summary"><strong>${esc(who)}</strong><p>${hint}</p>${pending}</div>${repair}${proxyField(kind,batch)}`;
    show("connect",title,body,cancel()+submit(login ? "开始后台登录" : trial ? "开始核对试用" : "开始检查"),
      {ids,kind,batch,status:a.status,id:batch ? null : a.id});
    if (locked && missing && !state.privacy) $(a.hasPassword ? "#gp-mfa" : "#gp-password").focus();
    else $("#gp-proxy").focus();
  }
  async function saveForm(form) {
    if (state.readOnly || (draft.id && (state.privacy || !M.selectable(find(draft.id))))) {
      dismiss(true);
      return;
    }
    const email = $("#gp-email");
    if (!matchEmail()) {
      error(M.key(email.value) ? "该邮箱已添加，请查看已有账号。" : "请填写完整有效的账号邮箱。",email);
      return;
    }
    const ctx = draft, login = $("#gp-after")?.checked;
    const values = Object.fromEntries(new FormData(form));
    if (ctx.id) values.id = ctx.id;
    const version = page.version, opened = state.generation;
    const noteOnly = ctx.id && !state.busy && !page.pending && !values.password && !values.mfa &&
      ["email","method","sms","payment"].every(k => (values[k] || "") === (ctx.original[k] || ""));
    if (noteOnly && find(ctx.id) === ctx.original && (values.note || "").trim() === ctx.original.note) {
      dismiss();
      toast("账号资料没有变化");
      return;
    }
    saving = true;
    form.querySelectorAll("button").forEach(b => b.disabled = true);
    try {
      const item = await api("save",{form:values});
      if (draft !== ctx) {
        if (state.active) await refresh();
        return;
      }
      dismiss(true);
      if (!ctx.id) { page.leaveFailures(); resetSelection(); state.query = state.filter = ""; state.page = 1; }
      if (noteOnly && !state.query.trim() && !state.busy && !state.readOnly && version === page.version &&
          item.id === ctx.id && find(ctx.id) === ctx.original) {
        Object.assign(ctx.original,item);
        if (state.selected.has(ctx.id)) state.selected.set(ctx.id,M.picked(item));
        draw(ctx.id);
      } else if (!ctx.id) {
        await changePage();
      } else {
        await refresh();
      }
      if (!state.active || opened !== state.generation || draft) return;
      if (state.error) toast("资料已保存，列表刷新失败，请重试刷新",true);
      else if (login && !item.hasPassword) toast("账号已保存，登录前请先补填密码",true);
      else if (login) connection("login",[item.id]);
      else toast(ctx.id ? "账号资料已更新" : "已保存为待检查");
    } catch (e) {
      if (draft === ctx) {
        form.querySelectorAll("button").forEach(b => b.disabled = false);
        error(state.privacy ? "无法保存，请关闭隐私模式后核对资料" : message(e));
      }
    } finally { saving = false; }
  }
  async function submitConnection(form) {
    const ctx = draft, {kind,ids,batch,id,scope} = ctx;
    if (scope?.unavailable) return;
    const input = $("#gp-proxy"), proxy = input.value.trim();
    const a = find(id);
    if ((batch ? core.batchLocked() : M.actionsLocked(state) || state.error) ||
        (scope ? state.scope !== scope.selection || state.selectionVersion !== scope.version :
          batch ? ids.some(key => !M.selectable(state.selected.get(key))) :
          !a || ctx.status !== a.status || (kind !== "login" && !M.canCheck(a,kind)))) {
      dismiss(true);
      return;
    }
    if (!M.validProxy(proxy)) { error("请输入有效的 HTTP 或 HTTPS 代理地址",input); return; }
    if (!batch && M.loginOnly(a)) {
      if (state.privacy && (!a.hasPassword || !a.hasMfa)) {
        error("请先退出隐私模式，再补填登录资料。");
        return;
      }
      const values = state.privacy ? {} : Object.fromEntries(new FormData(form));
      const missing = !values.password && !a.hasPassword ? "password" :
        !values.mfa?.trim() && !a.hasMfa ? "mfa" : "";
      if (missing) {
        $(".gp-repair").open = true;
        error("请补填"+fields[missing],$("#gp-"+missing));
        return;
      }
      if (values.password || values.mfa?.trim()) {
        saving = true;
        form.querySelectorAll("button").forEach(b => b.disabled = true);
        try {
          await api("repairLogin",{id,password:values.password || "",mfa:values.mfa || ""});
        } catch (err) {
          if (draft === ctx) {
            form.querySelectorAll("button").forEach(b => b.disabled = false);
            error(safeText(message(err),state.privacy,"保存登录资料失败"));
          }
          return;
        } finally {
          saving = false;
        }
        if (draft !== ctx || !state.active || state.readOnly || find(id)?.status !== ctx.status) {
          if (state.active) await refresh();
          return;
        }
      }
    }
    input.value = "";
    dismiss();
    if (scope) {
      const changed = await run(kind,ids,proxy,true,scope);
      if (changed && !draft) return connectionScope(kind,scope.selection,true);
      return;
    }
    return run(kind,ids,proxy,batch);
  }
  function onSubmit(form) {
    if (!draft || saving) return;
    if (draft.type === "settings") return subscriptions.submit(draft,form);
    if (draft.type === "edit") return saveForm(form);
    if (draft.type === "connect") return submitConnection(form);
  }
  return {
    get draft() { return draft; },
    get open() { return !!dialog?.open; },
    mount, unmount, dismiss, error, matchEmail, editor, showDetails, connection, connectionScope, peek, onSubmit, sessions, subscriptions,
    sync:syncDialog, mask:hideEditorSecrets,
  };
};
