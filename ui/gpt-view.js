// 仅接收展示字段，不接触凭据。账号资料和检查结果统一转义后渲染。
(() => {
  "use strict";
  const M = window.GptModel;
  const paths = {
    add: "M5 12h14M12 5v14",
    hand: "M8 11V4a1.5 1.5 0 013 0v6-3a1.5 1.5 0 013 0v3-2a1.5 1.5 0 013 0v3-1a1.5 1.5 0 013 0v4a7 7 0 01-12.5 4.3L3.7 13a1.6 1.6 0 012.4-2.1L8 13v-2",
    down: "M6 9l6 6 6-6",
    funnel: "M3 5h18l-7 8v5l-4 2v-7z",
    ban: "M21 12a9 9 0 11-18 0 9 9 0 0118 0M5.7 5.7l12.6 12.6",
    minus: "M21 12a9 9 0 11-18 0 9 9 0 0118 0M8 12h8",
    alert: "M10.3 4a2 2 0 013.4 0l8 14a2 2 0 01-1.7 3H4a2 2 0 01-1.7-3zM12 9v4M12 17v.2",
    power: "M12 2v10M6 5a9 9 0 1012 0",
    globe: "M21 12a9 9 0 11-18 0 9 9 0 0118 0M3 12h18M12 3a15 15 0 000 18 15 15 0 000-18",
    speed: "M3 18a10 10 0 1118 0M6 13H4M7 7l1.5 1.5M12 4v2M12 15l5-6M20 13h-2M13.5 15a1.5 1.5 0 11-3 0 1.5 1.5 0 013 0",
    person: "M16 21v-2a4 4 0 00-4-4H6a4 4 0 00-4 4v2M13 7a4 4 0 11-8 0 4 4 0 018 0M19 8v6m-3-3h6",
    user: "M20 21v-2a5 5 0 00-5-5H9a5 5 0 00-5 5v2M16 7a4 4 0 11-8 0 4 4 0 018 0",
    mail: "M3 5h18v14H3zM3 6l9 7 9-7",
    close: "M6 6l12 12M6 18L18 6",
    search: "M17 10a7 7 0 11-14 0 7 7 0 0114 0M15 15l6 6",
    grid: "M3 3h7v7H3zM14 3h7v7h-7zM3 14h7v7H3zM14 14h7v7h-7z",
    list: "M3 5h2m4 0h12M3 12h2m4 0h12M3 19h2m4 0h12",
    copy: "M10 8h9a2 2 0 012 2v9a2 2 0 01-2 2h-9a2 2 0 01-2-2v-9a2 2 0 012-2zM15 5a2 2 0 00-2-2H5a2 2 0 00-2 2v8a2 2 0 002 2",
    check: "M4 12.5l5.5 5.5L20 6.5",
    link: "M9 15l6-6M8 11l-3 3a4 4 0 005 6l4-4M16 13l3-3a4 4 0 00-5-6l-4 4",
    key: "M15 13a5.5 5.5 0 115-6 5.5 5.5 0 01-5 6l-2-.3-2 2H8v3H6V21H3v-5l7-7M16 7h.1",
    safe: "M12 2l8 3v6q0 6-8 11-8-5-8-11V5zM8 12l3 3 5-6",
    eye: "M2 12q10-16 20 0-10 16-20 0M15 12a3 3 0 11-6 0 3 3 0 016 0",
    hide: "M3 3l18 18M9 5q7-2 13 7l-3 4M5 8l-3 4q6 9 13 7",
    lock: "M5 10h14v11H5zM8 10V7a4 4 0 018 0v3M12 14v3",
    device: "M3 4h18v12H3zM8 21h8M12 16v5",
    devices: "M11 16H4a2 2 0 01-2-2V5a2 2 0 012-2h13a2 2 0 012 2v1M8 16v4m-3 0h6M15 9h6a1 1 0 011 1v10a1 1 0 01-1 1h-6a1 1 0 01-1-1V10a1 1 0 011-1M17.5 18h1",
    phone: "M7 2h10a2 2 0 012 2v16a2 2 0 01-2 2H7a2 2 0 01-2-2V4a2 2 0 012-2M10 18h4",
    more: "M4 12h.25M12 12h.25M20 12h.25",
    gift: "M3 9h18v4H3zM5 13v8h14v-8M12 9v12m0-12C4 10 4 3 8 3q3 0 4 6c8 1 8-6 4-6q-3 0-4 6",
    time: "M21 12a9 9 0 11-18 0 9 9 0 0118 0M12 7v5l4 2",
    calendar: "M5 5h14a2 2 0 012 2v13H3V7a2 2 0 012-2M7 3v4m10-4v4M3 10h18M8 15l2.5 2.5L16 13",
    layers: "M12 3l10 5-10 5L2 8zM2 12l10 5 10-5M2 16l10 5 10-5",
    gear: "M10 2h4l.6 2.6L17 6l2.6-.7 2 3.5-2 1.9v2.6l2 1.9-2 3.5L17 18l-2.4 1.4L14 22h-4l-.6-2.6L7 18l-2.6.7-2-3.5 2-1.9v-2.6l-2-1.9 2-3.5L7 6l2.4-1.4zM15.5 12a3.5 3.5 0 11-7 0 3.5 3.5 0 017 0",
    login: "M14 3h6v18h-6M3 12h12M9 6l6 6-6 6",
    done: "M22 12a10 10 0 11-20 0 10 10 0 0120 0M7.5 12l3 3 6-6",
    paused: "M22 12a10 10 0 11-20 0 10 10 0 0120 0M9 9v6M15 9v6",
    info: "M22 12a10 10 0 11-20 0 10 10 0 0120 0M12 11v5M12 7.5v.3",
    warn: "M22 12a10 10 0 11-20 0 10 10 0 0120 0M12 7v6M12 16.5v.3",
    spinner: "M21 12a9 9 0 11-9-9",
    refresh: "M3 10a9 9 0 0116-4l2 2M21 3v5h-5M21 14a9 9 0 01-16 4l-2-2M3 21v-5h5",
    prev: "M15 6l-6 6 6 6", next: "M9 6l6 6-6 6"
  };
  const esc = s => String(s ?? "").replace(/[&<>"']/g, c =>
    ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[c]);
  // 固定图标只拼接一次。缓存中不放按钮、账号和用户输入。
  const icons = Object.create(null);
  const icon = name => icons[name] ??= `<svg viewBox="0 0 24 24" aria-hidden="true" stroke-width="${name === "more" ? 3.7 : 1.7}"><path d="${paths[name]}"/></svg>`;
  const btn = (cmd, text, glyph = "", css = "", disabled = false, attrs = "") =>
    `<button type="button" class="${css}" data-act="${cmd}" ${disabled ? "disabled" : ""} ${attrs}>${glyph ? icon(glyph) : ""}${esc(text)}</button>`;
  const tool = (cmd, label, glyph, attrs = "") =>
    btn(cmd, "", glyph, "gp-icon", false, `aria-label="${esc(label)}" title="${esc(label)}" ${attrs}`);
  let clock;
  function time(stamp) {
    // 存档采用秒。超出 Date 范围的时间会让 Intl.format 抛错并中断整页绘制。
    if (!M.validStamp(stamp)) return "—";
    clock ??= new Intl.DateTimeFormat("zh-CN", {
      month:"2-digit", day:"2-digit", hour:"2-digit", minute:"2-digit", hour12:false
    });
    return clock.format(stamp * 1000);
  }
  const statusIcons = {pending:"time",available:"done",retired:"paused",officialDisabled:"warn"};
  const status = (key,label = M.labels[key]) => `<span class="gp-state ${esc(key)}">${icon(statusIcons[key])}${label}</span>`;
  function editorHealth(a, state) {
    const current = a?.status || "pending";
    const context = a ? M.resultContext(a,state) : {};
    const hint = current === "pending" ? "Token 校验通过后自动转为「可用」" : "此账号已通过 Token 校验";
    const loggingIn = context.activeKind === "login";
    const login = loggingIn && !state.report?.batch ? {text:"登录中",tone:"info"} :
      a?.loginError && !loggingIn ? {text:a.loginCancelled ? "已取消" : "登录失败",tone:"warn"} :
      a?.hasSession ? {text:"已登录",tone:"ok"} : {text:"待登录",tone:"info"};
    function check(kind) {
      if (!a) return {text:kind === "token" ? "未检查" : "未查询"};
      if (M.awaitingLogin(a) && !context.stage && M.checkResult(a,kind,context).previous) {
        const label = kind === "token" ? (a.token.value ? "有效" : "失效") : (a.trial.value ? "有资格" : "无资格");
        return {text:"上次"+label};
      }
      const item = M.latest(a,kind,context.stage,true);
      // 重新登录前的试用记录、失败的前置校验均不能作为当前结论。
      if (!a[kind].error && !a[kind].restricted && context.stage !== kind &&
          M.checkResult(a,kind,context).previous) {
        return {text:"上次"+item.text};
      }
      return item;
    }
    const content = (glyph,label,text) => `<i>${icon(glyph)}</i><span>${label}</span><strong>${text}</strong>`;
    const cell = (glyph,label,{text,tone=""}) =>
      `<div class="gp-stat ${tone}">${content(glyph,label,text)}</div>`;
    return `<button type="button" class="gp-stat ${current === "pending" ? "warn" : "ok"}"
      popovertarget="gp-state-tip" aria-describedby="gp-state-tip" title="${hint}">
      ${content(statusIcons[current],"账号状态",M.labels[current])}</button>
      ${cell("login","登录",login)}${cell("safe","Token",check("token"))}${cell("gift","试用",check("trial"))}
      <div id="gp-state-tip" popover>${hint}</div>`;
  }
  const planLabel = a => a.plan || (a.planError ? "未获取" : "待获取");
  const plan = a => `<span class="plan-badge" data-plan="${esc(a.plan)}">${esc(planLabel(a))}</span>`;
  const address = (a, privacy) => privacy ? a.email.slice(0,1) + "***@***" : a.email;
  const linked = (state, email) => state.privacy ? "已隐藏" : !state.links ? "暂时无法确认" :
    state.links.get(M.key(email)) ? "房卡 " + state.links.get(M.key(email)) : "未关联";
  const fields = { password: "登录密码", mfa: "2FA 密钥" };
  const stageText = { login: "正在登录 GPT", password: "正在验证密码", mfa: "正在验证 2FA", callback: "正在确认登录会话",
    token: "正在校验 Token", trialAuth: "查询试用前校验 Token", trial: "正在核对 Plus 试用" };
  const actions = {
    login: { label:"登录 GPT", busy:"登录中", icon:"login", name:"登录" },
    token: { label:"检查 Token", busy:"检查中", icon:"safe", name:"Token 检查" },
    trial: { label:"检查试用", busy:"查询中", icon:"gift", name:"试用查询" },
  };
  const actionEntries = Object.entries(actions);
  // 隐私视图只显示本地定义的文案，包含地址或服务端原文的字段不进入 DOM。
  const safeText = (text, privacy, fallback = "已隐藏错误详情") => privacy || !text ? fallback : text;
  function rowText(kind, row, privacy) {
    if (M.official(row)) {
      if (row.outcome === "skip") return "官方禁用，已跳过";
      return M.officialLabel(row.officialReason) + (row.reason === "officialUnsaved" ? " · 状态未保存" : "");
    }
    if (row.reason === "retired") return "账号已停用，已跳过";
    if (row.reason === "isolated") return "账号资料异常，已隔离";
    if (row.reason === "invalidSessionUnsaved") return "授权已失效，停用状态未保存";
    if (row.reason === "invalidSession") return "授权已失效，需重新登录";
    if (row.reason === "trialRestricted") return "试用查询受限";
    const name = actions[kind].name;
    let label;
    switch (row.outcome) {
      case "yes":
        label = kind === "login" ? "登录成功，Token 有效" : M.result(kind,true);
        if (row.planSource === "missing") label += " · 套餐未获取";
        break;
      case "no": label = M.result(kind,false); break;
      case "skip": label = "需登录，已跳过"; break;
      case "cancelled": label = name + "已取消"; break;
      default: label = name + "失败";
    }
    return safeText(row.text,privacy,label);
  }

  function secret(a, field, state) {
    const has = field === "mfa" ? a.hasMfa : a.hasPassword;
    const editable = !state.privacy && !state.readOnly && M.selectable(a);
    const text = state.privacy ? "已隐藏" : !has ? "未设置" : field === "password" ? "••••••••••" : "•••• ••••";
    const action = !editable ? "" : has ? tool("reveal","查看"+fields[field],"eye") : btn("edit","补填","add","gp-link");
    const copy = M.canCopy(a,field,state) ? tool("copy","复制"+fields[field],"copy") : "";
    return `<div class="gp-secret" data-field="${field}">
      <span>${icon(field === "password" ? "key" : "safe")}${fields[field]}</span>
      <code class="${!has && !state.privacy ? "gp-muted" : ""}">${text}</code>
      <div>${action}${copy}</div>
    </div>`;
  }
  function result(a, kind, context, details = false) {
    const {text,stamp,previous,current,tone} = M.checkResult(a,kind,context);
    const at = time(stamp), h = a[kind];
    const label = (previous ? "上次 " : current ? "本次 " : "") + text;
    const tag = previous ? '<b class="gp-history">上次</b>' : current ? "本次 " : "";
    const when = at === "—" ? "暂无记录" : at;
    let note = "";
    if (details && h.error && context.activeKind !== kind) {
      const prefix = M.previousFailure(a,kind,context.confirmed) ? "上次 " : "";
      const reason = h.cancelled || h.restricted ? "" : " · " + safeText(h.error,context.privacy);
      const stamp = time(h.attemptedAt);
      note = `<small>${prefix}${M.latest(a,kind,"").text}${stamp === "—" ? "" : " · " + stamp}${esc(reason)}</small>`;
    }
    return `<div class="gp-result ${tone}" role="group" aria-label="${label} · ${when}">
      <span>${icon(kind === "token" ? "safe" : "gift")}${tag}${text}</span>
      <time>${when}</time>${note}</div>`;
  }
  function actionButtons(a, state) {
    const active = state.busy && state.stageId === a.id && state.stage && state.report?.kind;
    const buttons = actionEntries.map(([kind,action]) => {
      const running = active === kind;
      const again = kind === "login" && (M.loginOnly(a) || a.hasSession || a.loginAt);
      const disabled = M.actionsLocked(state) || (kind !== "login" && !M.canCheck(a,kind));
      return btn(kind, running ? action.busy : again ? "重新登录" : action.label,
        running ? "spinner" : action.icon, "gp-task" + (kind === "login" && (!a.hasSession || M.loginOnly(a)) ? " gp-first" : ""),
        disabled, running ? 'aria-busy="true"' : "");
    }).join("");
    const running = state.sessionBusy === a.id;
    const hint = state.readOnly ? "当前为只读模式" : !M.canCheck(a,"token") ?
      "请先重新登录并通过 Token 校验" : "查看此账号已登录的设备";
    return buttons + btn("sessions",running ? "处理中" : "活动会话",running ? "spinner" : "devices","gp-task gp-sessions",
      !M.canManageSessions(a,state),running ? 'aria-busy="true"' : `title="${hint}"`);
  }
  function feedback(state) {
    const r = state.report, row = r.rows[0], name = actions[r.kind].name;
    let tone = "info", glyph = "info", text;
    if (state.busy) {
      text = r.stopping ? "正在停止" : r.stopError || stageText[state.stage] || "正在准备";
      if (r.stopError) { tone = "error"; glyph = "warn"; }
      else glyph = "time";
    } else if (row?.outcome === "cancelled" || (!row && r.cancelled)) {
      text = name + "已取消";
    } else if (row?.reason) {
      tone = row.reason === "invalidSession" || M.official(row) ? "error" : "warn";
      glyph = "warn";
      text = rowText(r.kind,row,state.privacy);
    } else if (!row || row.outcome === "failed") {
      tone = "error"; glyph = "warn";
      const reason = !state.privacy && row?.text;
      text = name + "失败" + (reason ? " · " + reason : "");
    } else {
      text = rowText(r.kind,row,state.privacy);
      if (row.outcome === "yes" && row.planSource !== "missing") { tone = "success"; glyph = "done"; }
      else if (row.outcome !== "no" || r.kind !== "trial") { tone = "warn"; glyph = "warn"; }
    }
    const control = state.busy ? btn("cancel","取消","","gp-link",r.stopping,'aria-label="取消任务"') :
      tool("dismiss-report","关闭结果","close");
    return `<div class="gp-feedback" data-tone="${tone}"><span role="status" aria-atomic="true">${icon(glyph)}${esc(text)}</span>${control}</div>`;
  }
  function receipt(a,state) {
    return `<section class="gp-receipt"><header><b>${esc(address(a,state.privacy))}</b></header>
      ${feedback(state)}</section>`;
  }
  function taskNotice(a,state) {
    const email = a?.email || state.report.fallbackEmail;
    const title = email ? address({email},state.privacy) : state.busy ? "当前任务" : "本次操作结果";
    return `<div class="gp-run"><b>${esc(title)}</b>
      ${a && state.busy ? btn("locate","定位账号","search","gp-link") : ""}
      ${feedback(state)}</div>`;
  }
  function loginNote(a, state) {
    if (!a.loginError) return "";
    const text = a.loginCancelled ? "登录已取消" :
      "登录失败 · " + safeText(a.loginError,state.privacy);
    return `<small>${esc(text)}</small>`;
  }
  function avatar(email) {
    return `<span class="gp-avatar" aria-hidden="true" data-tone="${email.charCodeAt(0) % 4}">${esc(email[0].toUpperCase())}</span>`;
  }
  function notice(title, reason, {tone="error",stamp,close=""} = {}) {
    const at = time(stamp);
    return `<div class="gp-alert" data-tone="${tone}" role="status">
      ${icon(tone === "error" ? "warn" : tone === "success" ? "done" : "info")}<div><strong>${esc(title)}</strong>${at === "—" ? "" : `<time>${at}</time>`}
      ${reason ? `<p>${esc(reason)}</p>` : ""}</div>${close ? tool(close,"关闭结果","close") : ""}</div>`;
  }
  // 不复用正常账号的交互模板。即使字段存在，隔离行也没有可操作的编号或房卡关系。
  function isolatedCard(a, privacy) {
    const email = !privacy && M.key(a.email) ? a.email : "GPT 账号";
    const field = text => text == null ? "无法读取" : text || "未设置";
    const row = (label,value,stamp) => `<div><dt>${label}</dt><dd>${value}${stamp ? `<time>${time(stamp)}</time>` : ""}</dd></div>`;
    const privateRow = (label,value) => row(label,privacy ? "已隐藏" : esc(field(value)));
    const history = (label,kind) => {
      const h = a[kind];
      const value = !h ? "无法读取" : M.result(kind,h.value) || "未检查";
      return row(label,value,h?.checkedAt);
    };
    const note = privacy ? "已隐藏" : field(a.note);
    const tier = a.plan == null ? "无法读取" : a.plan ? plan(a) : "待获取";
    return `<article class="gp-card gp-isolated">
      <header>${avatar(email)}<div class="gp-title"><div class="gp-mail">
        <strong title="${esc(email)}">${esc(email)}</strong>
        <span class="gp-state isolated">${icon("lock")}已隔离</span></div>
        <div><span class="gp-note" title="${esc(note)}">${esc(note)}</span></div></div></header>
      <dl class="gp-readable">
        ${privateRow("注册方式",a.method)}${privateRow("接码方式",a.sms)}${privateRow("支付方式",a.payment)}
        ${row("账号套餐",tier,a.plan ? a.planAt : 0)}
        ${history("上次 Token 校验","token")}${history("上次试用检查","trial")}
        ${a.loginAt ? row("最近登录",time(a.loginAt)) : ""}
        ${a.refreshedAt ? row("最近续期",time(a.refreshedAt)) : ""}
        ${a.expiresAt ? row("Token 到期",time(a.expiresAt)) : ""}
      </dl>
      ${notice("本地资料异常 · 只读","部分资料无法读取，请核对备份。修复后可点击刷新重新核验。")}
    </article>`;
  }
  function restriction(a, context) {
    if (a.logoutUnsaved) return notice("本机授权清理待保存","请在账号页上方点击「查看并处理」。",{tone:"warn"});
    if (a.status === "officialDisabled") {
      const reason = M.officialLabel(a.officialReason);
      const hint = a.officialUnsaved ? "状态未保存，重新登录时将先重试保存。" : "重新登录并通过校验后可恢复使用。";
      return notice(reason,hint,{stamp:a.officialAt});
    }
    if (a.status !== "retired") return "";
    if (a.retirementUnsaved) return notice("授权已失效","停用状态未保存，重新登录时将先重试保存。");
    if (a.token.value === false || context.entry?.reason === "invalidSession") {
      return notice("授权异常","Token 已失效，请重新登录。",{stamp:a.token.value === false && a.token.checkedAt});
    }
    return notice("已手动停用","重新登录并通过校验后可恢复使用。",{tone:"warn"});
  }
  function historyText(kind,history,privacy) {
    const stamp = time(history.recordedAt);
    return "本批记录 · "+(stamp === "—" ? "" : stamp+" · ")+rowText(kind,history,privacy);
  }
  function accountNotice(a, state, context) {
    const {report,row,confirmed,privacy} = context;
    const persistent = restriction(a,context);
    if (state.sessionBusy === a.id) return persistent + notice("处理活动会话中","完成后将自动更新。",{tone:"info"});
    if (report && (state.busy || !row)) return persistent + feedback(state);
    const batch = state.batchReport;
    const history = state.failureView && batch?.history.get(a.id);
    const showHistory = history && !history.dismissed && !state.notices?.historyHidden(a.id,batch);
    if (!persistent && history?.recoveredAt && !history.dismissed &&
        (!report || (confirmed === batch.kind && !M.blocked(row)))) {
      const title = batch.kind === "login" ? "重新登录成功" : history.ineligible ? "已确认无资格" : "单独检查已通过";
      return notice(title,showHistory ? historyText(batch.kind,history,privacy) : "",
        {tone:"success",stamp:history.recoveredAt,close:"dismiss-recovery"});
    }
    if (!persistent && context.entry?.outcome === "skip" && !context.entry.reason && !report) {
      return notice("需登录，已跳过","本次未执行检查，请先登录。",{tone:"warn"});
    }
    const issue = M.lastIssue(a,context);
    let message = "";
    if (issue && !state.notices?.hidden(a,context,issue)) {
      const {kind,stamp,cancelled,restricted} = issue;
      const historical = kind !== "login" && M.previousFailure(a,kind,confirmed);
      const name = kind === "trial" && a.trial.precheckFailed && !report?.syncing ? "试用前 Token 校验" : actions[kind].name;
      const title = restricted ? "试用查询受限" : name + (cancelled ? "已取消" : "失败");
      const reason = cancelled ? "" : restricted ? "本次未能确认试用资格。" : safeText(issue.error,privacy,"已隐藏错误详情");
      const tone = cancelled ? "info" : restricted ? "warn" : "error";
      const close = context.issueReport && report ? "dismiss-report" : "dismiss-issue";
      message = notice((historical ? "上次 " : "") + title,reason,{tone,stamp,close});
    }
    if (report && !M.blocked(row) && (confirmed || (!issue && row))) message += feedback(state);
    // 查看失败名单时，后续操作有自己的结论，不能把它误当成本批的原始错误。
    if (showHistory && context.entry !== history &&
        !(issue?.kind === batch.kind && issue.stamp === history.recordedAt && issue.error === history.text)) {
      message += `<small class="gp-batch-history">${esc(historyText(batch.kind,history,privacy))}</small>`;
    }
    return persistent + message;
  }
  function card(a, state) {
    const { privacy } = state;
    if (a.damaged) return isolatedCard(a,privacy);
    const context = M.resultContext(a,state);
    const {stage,row} = context;
    const email = address(a,privacy), link = linked(state,a.email);
    const locked = M.loginOnly(a) || a.logoutUnsaved, noAction = M.actionsLocked(state) || !M.selectable(a);
    // 汇总只有跳过数量。卡片说明当前缺失的资料，不从总数推断某行的历史结果。
    const showMissing = !privacy && !locked && !state.failureView && state.batchReport?.kind === "login" &&
      state.batchReport.skipped.credentials && (a.hasPassword === false || a.hasMfa === false);
    const missing = showMissing && (a.hasPassword ? "缺少 2FA 密钥" : a.hasMfa ? "缺少登录密码" : "缺少登录密码和 2FA 密钥");
    const planNote = a.planError && !stage ? [
      row?.planSource === "missing" ? "" : safeText(a.planError,privacy,"套餐未获取"),
      a.planAt ? "套餐确认时间 " + time(a.planAt) : ""
    ].filter(Boolean).join(" · ") : "";
    const id = esc(a.id);
    return `<article class="gp-card" data-id="${id}">
      <header>
        <input type="checkbox" ${locked ? "" : `data-pick="${id}"`} aria-label="选择 ${esc(email)}" ${M.isSelected(a,state) ? "checked" : ""} ${noAction ? "disabled" : ""}>
        ${avatar(email)}
        <div class="gp-title">
          <div class="gp-mail">${locked ? `<strong title="${esc(email)}">${esc(email)}</strong>` : `<button type="button" data-act="details" title="${esc(email)}">${esc(email)}</button>`}
            ${M.canCopy(a,"email",state) ? `<span class="gp-mail-copy">${tool("email","复制邮箱","copy")}</span>` : ""}${status(a.status,M.awaitingLogin(a) ? "待登录" : undefined)}
            ${locked ? "" : tool("details","账号详情","more")}</div>
          <div class="gp-meta">${plan(a)}
            ${!privacy && a.note ? `<span class="gp-note" title="${esc(a.note)}">${esc(a.note)}</span>` : ""}
            ${locked ? `<span class="gp-pair">${icon("link")}${esc(link)}</span>` : `<button type="button" data-act="details" class="gp-pair" title="${esc(link)}">${icon("link")}${esc(link)}</button>`}
          </div>
        </div>
      </header>
      <div class="gp-credentials">${secret(a,"password",state)}${secret(a,"mfa",state)}</div>
      <div class="gp-results">
        ${result(a,"token",context)}${result(a,"trial",context)}
        ${accountNotice(a,state,context)}
        ${missing ? `<small class="gp-skip-hint">${missing}，批量登录会跳过此账号。</small>` : ""}
        ${planNote ? `<small class="gp-plan-note">${esc(planNote)}</small>` : ""}
      </div>
      ${window.GptSubscriptionView.row(a,state)}
      <footer>${actionButtons(a,state)}</footer>
    </article>`;
  }
  const line = (label,value) => `<div class="gp-line"><span>${label}</span><strong>${esc(value || "未记录")}</strong></div>`;
  function details(a,s) {
    const missing = s.privacy ? "已隐藏" : "未设置";
    const context = M.resultContext(a,s);
    const subscription = s.subscriptions?.items?.[a.id];
    const source = a.planSource === "subscription" ? "订阅刷新" : a.planSource === "token" ? "后台登录会话（Token 校验）" : "";
    return `<div class="gp-profile">${icon("user")}<b>${esc(address(a,s.privacy))}</b>${status(a.status,M.awaitingLogin(a) ? "待登录" : undefined)}</div>
      ${line("关联房卡",linked(s,a.email))}
      ${line("备注",s.privacy ? "已隐藏" : a.note)}
      <div class="gp-pairs">
      ${line("注册方式",s.privacy ? "已隐藏" : a.method)}${line("是否接码",s.privacy ? "已隐藏" : a.sms)}
      ${line("登录密码",s.privacy || !a.hasPassword ? missing : "已设置")}
      ${line("2FA 密钥",s.privacy || !a.hasMfa ? missing : "已设置")}
      ${line("支付方式",s.privacy ? "已隐藏" : a.payment)}
      ${line("账号套餐",a.plan ? planLabel(a)+" · "+time(a.planAt) : planLabel(a))}
      ${line("最近登录",time(a.loginAt))}${line("Token 到期",time(a.expiresAt))}
      ${line("最近续期",time(a.refreshedAt))}${line("后台续期",a.renewable ? "已授权" : "未授权")}
      ${line("套餐来源",source)}
      ${line("登录授权",a.hasSession ? "后台登录会话" : "未授权")}</div>
      ${subscription ? line("订阅时间",window.GptSubscriptionView.detailText(subscription)) : ""}
      <div class="gp-review">${context.activeKind === "login" ? "" : loginNote(a,s)}${result(a,"token",context,true)}
        ${a.planError ? `<small>${esc(safeText(a.planError,s.privacy,"套餐未获取"))}</small>` : ""}</div>
      <div class="gp-review"><b>Plus 一个月试用</b>${result(a,"trial",context,true)}</div>`;
  }
  window.GptView = { esc, icon, tool, btn, status, editorHealth, plan, time, fields, actions, stageText, address, linked,
    safeText, rowText, card, receipt, taskNotice, details };
})();
