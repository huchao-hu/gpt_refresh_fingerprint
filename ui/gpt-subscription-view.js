// 订阅行、设置和预览共用同一套时间、状态和套餐口径。这里不发请求。
(() => {
  "use strict";
  const {icon, btn, tool, esc} = window.GptView;
  const {validStamp, selectable} = window.GptModel;
  const planLabels = {FREE:"免费",GO:"Go",PLUS:"Plus",PRO:"Pro",TEAM:"团队",BUSINESS:"商务",ENTERPRISE:"企业",EDU:"教育",UNKNOWN:"未知"};
  const {presets,interval,positive:minuteValue} = window.GptSubscriptionMenu;
  const pad = n => String(n).padStart(2,"0");
  function date(stamp, full = false) {
    const d = new Date(stamp * 1000), y = d.getFullYear(), m = pad(d.getMonth()+1), day = pad(d.getDate());
    return (full ? `${y}-${m}-${day}` : `${m}/${day}`) + ` ${pad(d.getHours())}:${pad(d.getMinutes())}`;
  }
  function retry(stamp, now) {
    const d = date(stamp,true), today = date(now,true);
    if (d.slice(0,10) === today.slice(0,10)) return d.slice(11);
    return d.slice(0,4) === today.slice(0,4) ? date(stamp) : d;
  }
  function plannedTime(stamp, now, full = false) {
    const text = full ? date(stamp,true) : retry(stamp,now);
    return text + ":" + pad(stamp % 60);
  }
  const unconfirmed = item => !!(item?.failure || item?.deferred);
  function display(item, now) {
    const confirmed = validStamp(item?.confirmedAt) && item.confirmedAt <= now;
    if (unconfirmed(item)) return {text:"本次未确认",tone:"warn",glyph:"info",
      date:validStamp(item.until) ? "原到期 "+date(item.until) : confirmed && item.until===null ? "上次无付费订阅" : ""};
    if (!validStamp(item?.until)) return confirmed && item.until===null
      ? {text:"无付费订阅 · 已确认",tone:"ok",date:""} : {text:"待查询",tone:"",date:"",glyph:"time"};
    const left = item.until - now;
    if (left <= 0) return {text:"已过期",tone:"expired",date:date(item.until,true)};
    const remaining = left < 86400 ? Math.ceil(left/3600)+" 小时" : Math.ceil(left/86400)+" 天";
    return {text:"订阅剩余 "+remaining,tone:left <= 7*86400 ? "warn" : "ok",date:date(item.until)+" 到期"};
  }
  function detailText(item) {
    if (item.pause === "damaged") return "订阅记录异常";
    const {text,date} = display(item,Math.floor(Date.now()/1000));
    return date ? text + " · " + date : text;
  }
  function authorized(a, now) {
    return selectable(a) && a.status === "available" && a.hasSession && a.token?.value === true &&
      (!a.expiresAt || a.expiresAt > now);
  }
  // 到点时只更新文案或授权跨过边界的行，保留其它下拉菜单和焦点。
  function changedAt(a, item, before, now) {
    if (authorized(a,before) !== authorized(a,now)) return true;
    if (validStamp(item?.nextAt) && (item.nextAt > before) !== (item.nextAt > now)) return true;
    if (validStamp(item?.nextAt) && retry(item.nextAt,before) !== retry(item.nextAt,now)) return true;
    if (validStamp(item?.confirmedAt) && (item.confirmedAt>before)!==(item.confirmedAt>now)) return true;
    if (item?.failure && validStamp(item.attemptedAt) && retry(item.attemptedAt,before)!==retry(item.attemptedAt,now)) return true;
    if (unconfirmed(item) || !validStamp(item?.until)) return false;
    const prev = display(item,before), next = display(item,now);
    return prev.text !== next.text || prev.tone !== next.tone;
  }
  function canRefresh(a, state, now = Math.floor(Date.now()/1000)) {
    // 已进入自动等待队列时仍可占用独立的手动名额。后台将两次意图合并为同一份结果。
    const task = state.subscriptionBusy?.get(a.id);
    return (!task || (task.owner==="automatic" && task.phase==="queued")) &&
      authorized(a,now) && !state.readOnly && !state.busy && !state.sessionBusy && !state.error &&
      !state.subscriptions?.proxyBlocked && !state.subscriptions?.unavailable &&
      !["authorization","damaged"].includes(state.subscriptions?.items[a.id]?.pause);
  }
  const refreshing = "正在刷新订阅信息";
  const waitReasons = {
    capacity:"等待空闲并发", writes:"等待写入完成", foreground:"等待前台任务结束",
    storage:"等待存储恢复", inactive:"自动刷新已暂停"
  };
  function showBusy(row) {
    const button = row.querySelector("[data-act=subscription-refresh]");
    row.setAttribute("aria-busy","true");
    row.setAttribute("data-phase","querying");
    button.disabled = true;
    button.setAttribute("aria-label",button.title = refreshing);
    button.innerHTML = icon("spinner");
    const schedule = row.querySelector(".gs-schedule");
    schedule.title = refreshing;
    schedule.setAttribute("aria-label","订阅自动刷新，"+refreshing);
    const next = row.querySelector(".gs-next");
    if (next) next.textContent = "";
    let message = row.querySelector(".gs-message");
    if (!message) {
      message = document.createElement("div");
      message.className = "gs-message";
      message.setAttribute("role","status");
      row.append(message);
    }
    message.textContent = refreshing;
  }
  const failureText = {network:"网络连接失败",proxy:"订阅代理连接失败",restricted:"订阅查询受限",
    unconfirmed:"未能确认订阅日期",authorization:"请先确认账号授权"};
  function subscriptionIssue(item) {
    if (item?.pause === "damaged") return "damaged";
    // 代理暂停时没有新的尝试时间，按重试计划区分不同轮次。
    if (item?.deferred) return "deferred:"+item.nextAt;
    return item?.failure ? item.failure+":"+item.attemptedAt : "";
  }
  function errorNotice(id,item,error,confirmed,now,notices) {
    const stored = subscriptionIssue(item);
    const issue = error && stored !== "damaged" ? "local" : stored;
    if (!issue || (issue === "local" ? error.dismissed : notices?.subscriptionHidden(id,issue))) return "";
    let message;
    if (item?.pause === "damaged") {
      message = "此账号订阅记录异常，订阅刷新已暂停";
    } else if (error) {
      message = error.message;
    } else if (unconfirmed(item)) {
      const when = !item.deferred && validStamp(item.attemptedAt) ? retry(item.attemptedAt,now)+" " : "";
      const cause = item.deferred ? "代理连接失败，本轮暂停" : failureText[item.failure] || "订阅刷新失败";
      message = when + cause + (confirmed ? "，保留上次结果。" : "。");
    } else return "";
    return `<div class="gs-message" role="status"><span>${esc(message)}</span>
      ${tool("subscription-dismiss","关闭订阅错误提示","close",`data-issue="${esc(issue)}"`)}</div>`;
  }
  function row(a,state,now = Math.floor(Date.now()/1000)) {
    const panel = state.subscriptions, item = panel?.items[a.id];
    const error = state.subscriptionErrors?.get(a.id);
    const info = display(error ? {...item,failure:"unconfirmed"} : item,now);
    const schedule = item?.schedule || {mode:"off"};
    const task = state.subscriptionBusy?.get(a.id);
    const busy = !!task, queued = task?.phase === "queued";
    const manualQueue = queued && task.owner === "manual";
    const recheck = state.subscriptionRechecks?.[a.id];
    const wait = validStamp(recheck) && recheck > now ? plannedTime(recheck,now)+" 重新核对" :
      waitReasons[state.subscriptionWait];
    const activity = queued ? (manualQueue ? "手动排队 · 第 "+task.position+" 位" : wait || "自动排队中") :
      task?.phase==="preparing" ? "准备刷新" : task?.phase==="saving" ? "正在保存结果" :
      task?.phase==="sending" ? "正在提交手动刷新" : refreshing;
    const auto = schedule.mode !== "off", follow = schedule.mode === "follow";
    const denied = !authorized(a,now) || item?.pause === "authorization";
    const paused = denied || item?.pause || panel?.proxyBlocked || panel?.unavailable;
    const refresh = canRefresh(a,state,now);
    const damaged = item?.pause === "damaged";
    const disabled = damaged || state.readOnly || panel?.unavailable || state.busy || state.sessionBusy || (denied && !auto);
    const pauseReason = denied ? "账号授权不可用" : panel?.proxyBlocked ? "请重新设置订阅代理" :
      item?.pause === "expiry" ? "下次计划前授权将到期" :
      item?.pause === "plan" ? "套餐未勾选" : item?.pause === "global" ? "全局自动刷新已关闭" : "";
    const label = damaged ? "自动已暂停" : !auto ? "已关闭" : paused ? (follow ? "跟随已暂停" : "自定义已暂停") :
      (follow ? "跟随全局 · " + interval(panel.minutes) : "自定义 · " + interval(schedule.minutes));
    const planned = auto && !paused && !busy && validStamp(item?.nextAt);
    const dueText = planned && item.nextAt <= now ? wait || "准备刷新" : "";
    const scheduleTip = busy ? activity : planned ? label+" · "+(dueText ||
      "下次刷新 "+plannedTime(item.nextAt,now,true)) : pauseReason || label;
    const confirmed = validStamp(item?.confirmedAt) && item.confirmedAt<=now;
    const tip = validStamp(item?.until) ? "最近确认的到期时间 " + date(item.until,true) :
      confirmed ? "最近确认时间 " + date(item.confirmedAt,true) : "未获得订阅信息";
    const glyph = !busy || refresh ? "refresh" : queued ? "time" : "spinner";
    const refreshLabel = queued && refresh ? "立即提交手动刷新" : busy ? activity : damaged ? "订阅记录异常" : denied ? "请先确认账号授权" :
      panel?.proxyBlocked ? "请先重设订阅代理" : "刷新订阅信息";
    const retried = unconfirmed(item) && (item?.retrying || item?.deferred);
    const warnNext = dueText ? !!wait : retried || paused;
    let next = "";
    if (planned) {
      if (dueText) next = dueText;
      else if (retried) next = plannedTime(item.nextAt,now) + (panel.proxySet ? " 使用原代理重试" : " 自动重试");
      else next = "下次刷新 " + plannedTime(item.nextAt,now);
    } else if (auto && !busy) {
      next = pauseReason || (panel?.unavailable ? "订阅信息不可用" : "自动已暂停");
    }
    const recent = confirmed ? "最近确认 "+date(item.confirmedAt) : "暂无确认记录";
    return `<div class="gs-row" aria-busy="${!!busy}" data-phase="${esc(task?.phase || "")}">
      <div class="gs-line">
        <span class="gs-expiry ${info.tone}" title="${esc(tip)}">${icon(info.glyph || "calendar")}<b>${info.text}</b>${info.date ? `<time>${info.date}</time>` : ""}</span>
        <div class="gs-controls">
          ${btn("subscription-refresh","",glyph,"gp-icon",!refresh,`aria-label="${refreshLabel}" title="${refreshLabel}"`)}
          <button type="button" data-act="subscription-menu" class="gs-schedule" aria-haspopup="dialog" aria-expanded="false"
            data-schedule="${auto && paused ? "paused":esc(schedule.mode)}" title="${esc(scheduleTip)}"
            aria-label="订阅自动刷新，${esc(scheduleTip)}" ${disabled ? "disabled":""} ${denied ? "data-off-only":""}>
            ${icon(follow ? "globe" : auto ? "time" : "power")}<span>${esc(label)}</span>${icon("down")}
          </button>
        </div>
      </div>
      <div class="gs-meta">
        <span>${icon("time")}${recent}</span>
        ${next ? `<span class="gs-next${warnNext ? " gs-warn" : ""}">${esc(next)}</span>` : ""}
      </div>
      ${busy ? `<div class="gs-message" role="status">${esc(activity)}
        ${manualQueue && !state.readOnly ? btn("subscription-cancel","取消排队","","gp-link",false,'aria-label="取消手动刷新排队"') : ""}</div>` :
        errorNotice(a.id,item,error,confirmed,now,state.notices)}
    </div>`;
  }

  function preview(counts, enabled, selected, blocked = false) {
    let follow=0, custom=0, paused=0, invalid=0;
    for (const entry of counts) {
      const valid = entry.total - entry.invalid;
      invalid += entry.invalid;
      if (blocked) paused += valid;
      else if (entry.custom) custom += valid;
      else if (enabled && selected.has(entry.plan)) follow += valid;
      else paused += valid;
    }
    return {total:follow+custom,follow,custom,paused,invalid};
  }
  const countText = value => value.toLocaleString("zh-CN");
  function summary(counts, enabled, selected, blocked) {
    const {total,follow,custom,paused,invalid} = preview(counts,enabled,selected,blocked);
    return `<strong>${icon("device")}预计刷新 ${countText(total)} 个</strong><span>跟随 ${countText(follow)} · 自定义 ${countText(custom)}${paused ? " · 暂停 "+countText(paused):""}${invalid ? " · 授权失效 "+countText(invalid):""}</span>`;
  }
  function header() {
    return `<h2 id="gp-heading">${icon("gear")}GPT 账号设置</h2>
      <label class="gp-slot gs-search">${icon("search")}<input id="gs-search" role="searchbox" type="text" placeholder="查找 GPT 账号设置" aria-label="查找 GPT 账号设置"></label>
      ${tool("close","关闭","close")}`;
  }
  const planTotals = rows => new Map(rows?.filter(r => !r.custom).map(r => [r.plan,r.total]));
  function settings(cfg) {
    const counts = planTotals(cfg.counts);
    const checkboxes = cfg.planOptions.map(key => `<label><input type="checkbox" data-plan="${esc(key)}"
      ${cfg.plans.includes(key) ? "checked" : ""}>${esc(planLabels[key] || key)}<span>${cfg.counts ? countText(counts.get(key)||0) : "…"}</span></label>`).join("");
    return `<nav class="gs-tabs" role="tablist" aria-label="GPT 账号设置">
      ${btn("subscription-proxy","代理","","",false,'role="tab" id="gs-proxy-tab" aria-controls="gs-proxy-page"')}
      ${btn("subscription-auto","自动刷新","","",false,'role="tab" id="gs-auto-tab" aria-controls="gs-auto-page"')}
    </nav>
    <section id="gs-auto-page" role="tabpanel" aria-labelledby="gs-auto-tab">
      <div class="gs-setting" data-search="开关 启用 关闭 暂停">
        <div class="gs-pair"><div>
          <h3 id="gs-label">${icon("refresh")}全局自动刷新</h3>
          <p id="gs-enabled-note"></p></div>
          <input type="checkbox" role="switch" id="gs-enabled" aria-labelledby="gs-label" aria-describedby="gs-enabled-note" ${cfg.enabled ? "checked":""}>
        </div>
      </div>
      <div class="gs-setting" data-search="时间 频率 周期 时长">
        <div class="gs-pair"><div><h3>${icon("time")}默认刷新间隔</h3><p>仅应用于跟随全局的账号。</p></div>
          <button type="button" id="gs-period" data-act="subscription-menu" aria-label="默认刷新间隔"
            aria-haspopup="dialog" aria-expanded="false" value="${esc(cfg.minutes)}"><span>${esc(interval(cfg.minutes))}</span>${icon("down")}</button>
        </div>
      </div>
      ${window.GptSubscriptionProgress.form(cfg)}
      <div class="gs-setting" data-search="套餐类型 选择 过滤 筛选">
        <div class="gs-pair"><h3>${icon("layers")}自动刷新套餐</h3>
          <div>${btn("subscription-all","全选","","gp-link")}${btn("subscription-none","取消全选","","gp-link")}</div>
        </div>
        <p>数字为跟随全局的账号数。自定义间隔和手动刷新不受套餐筛选影响。</p>
        <div class="gs-plans" role="group" aria-label="自动刷新套餐">${checkboxes}</div>
      </div>
    </section>
    <section id="gs-proxy-page" role="tabpanel" aria-labelledby="gs-proxy-tab" hidden>
      <div class="gs-setting" data-search="网络 proxy http https">
        <h3>${icon("link")}订阅刷新代理</h3>
        <p>仅用于手动和自动刷新订阅，登录、检查 Token 和试用沿用各自的网络设置。</p>
        <div class="gp-switch gs-network" role="group" aria-label="订阅刷新网络">
          ${btn("subscription-default","默认网络")}${btn("subscription-independent","独立代理")}
        </div>
        <label class="gp-entry" id="gs-address">代理地址
          <input id="gs-url" type="password" autocomplete="new-password" spellcheck="false" maxlength="2048"
            placeholder="${cfg.proxySet && !cfg.proxyBlocked ? "已配置，留空保留原代理":"HTTP 或 HTTPS 代理地址"}">
        </label>
        <p id="gs-network-note"></p>
      </div>
    </section>
    <p id="gs-empty" hidden>未找到匹配的设置</p>`;
  }
  window.GptSubscriptionView = Object.freeze({presets,minuteValue,display,detailText,retry,authorized,changedAt,canRefresh,subscriptionIssue,row,showBusy,preview,summary,header,planTotals,countText,settings});
})();
