// 会话视图只接收已脱敏的展示资料。操作凭据始终留在控制器里。
window.GptSessionView = (() => {
  "use strict";
  const {address,btn,esc,icon,tool} = window.GptView;
  const {validStamp} = window.GptModel;
  const clock = new Intl.DateTimeFormat("zh-CN",{dateStyle:"medium",timeStyle:"short"});
  const updated = new Intl.DateTimeFormat("zh-CN",{hour:"2-digit",minute:"2-digit",hour12:false});
  // 一次排版一组设备，保持所有行可搜索、可用键盘聚焦。
  const groupSize = 4;
  const symbols = {mobile:icon("phone"),desktop:icon("device")};
  const pending = {
    loading:"正在读取活动会话…", submitting:"正在处理退出…", checking:"退出请求超时，正在核对设备…",
    cleaning:"正在清理本机授权…", reviewing:"正在读取本机退出记录…"
  };
  const close = () => btn("close","关闭");
  const danger = (action,text) => btn(action,text,"","gp-session-danger");
  const label = (text,role = "status",symbol = "") =>
    `<div class="gp-session-state" role="${role}" ${symbol === "spinner" ? 'aria-busy="true"' : ""}>${symbol ? icon(symbol) : ""}${esc(text)}</div>`;

  const waiting = phase => label(pending[phase],"status","spinner");

  function header(ctx) {
    const listed = ctx.phase === "listed";
    const count = listed ? `<span class="gp-session-count" id="gp-session-count">${ctx.list.devices.length} 个会话</span>` : "";
    const subtitle = ctx.who ? `<small>${esc(ctx.who)}</small>` : "";
    return `<span class="gp-session-mark">${icon("devices")}</span>
      <div class="gp-session-title"><h2 id="gp-heading">${ctx.who ? "活动会话" : "退出记录"}${count}</h2>${subtitle}</div>
      ${listed ? btn("session-refresh","刷新","refresh") : ""}${tool("close","关闭","close")}`;
  }

  function description(row,privacy) {
    const mobile = /android|ios|ipad/i.test(row.platform || "");
    const stamp = validStamp(row.lastLoginAt) ? clock.format(row.lastLoginAt*1000) : "时间未知";
    const detail = [row.platform,!privacy && row.location,"最近登录 " + stamp].filter(Boolean).join(" · ");
    return `<span class="gp-session-symbol">${mobile ? symbols.mobile : symbols.desktop}</span>` +
      `<div class="gp-session-description"><strong>${esc(row.name || "登录设备")}</strong><small>${esc(detail)}</small></div>`;
  }

  function device(devices,index,privacy,retry) {
    const row = devices[index];
    const failed = retry?.kind === "one" && retry.index === index && !!row.ticket && !row.current;
    const text = failed ? retry.timeout ? "再次退出" : "重试退出" : "退出会话";
    const error = failed && (retry.timeout ? "请求超时，已核对到该设备仍在列表中。" : "退出失败，请确认后重试。");
    const action = row.current ? '<span class="gp-session-current">当前会话</span>' :
      btn("session-revoke",text,"",failed ? "gp-session-danger" : "",!row.ticket,
        `data-row="${index}" aria-label="${text} · ${esc(row.name || "登录设备")} ${esc(row.platform)}"`);
    const state = row.current ? " current" : failed ? " failed" : "";
    return `<div class="gp-session-device${state}" role="listitem" aria-posinset="${index+1}" aria-setsize="${devices.length}">` +
      description(row,privacy) + action + (failed ? `<p role="alert">${error}</p>` : "") + "</div>";
  }

  function deviceList(devices,privacy,retry) {
    if (!devices.length) return label("当前没有活动会话","status","device");
    // 先收集片段再一次合并，降低 WebView2 连续打开弹窗时的临时内存占用。
    const parts = [`<div class="gp-session-list" role="list" aria-label="已登录设备" aria-describedby="gp-session-count" style="--group-rows:${groupSize}">`];
    for (let from = 0; from < devices.length; from += groupSize) {
      const end = Math.min(from + groupSize,devices.length);
      parts.push('<div class="gp-session-group" role="none">');
      for (let i = from; i < end; i++) parts.push(device(devices,i,privacy,retry));
      parts.push("</div>");
    }
    parts.push("</div>");
    return parts.join("");
  }

  function list(ctx) {
    const {devices,currentKnown,notice,retry,allTicket} = ctx.list;
    const info = notice ? `<p class="gp-session-notice" role="status">${esc(notice)}</p>` : "";
    const hint = devices.length && !currentKnown ? '<p role="status">会话信息不完整，暂时无法单独退出。</p>' : "";
    const rows = deviceList(devices,ctx.privacy,retry);
    const failed = retry?.kind === "all";
    const when = `<small>更新于 ${updated.format(ctx.readAt)}</small>`;
    const action = allTicket && devices.length ? `<div class="gp-session-all">
      ${failed ? '<p role="alert">全部退出失败，可重新确认。</p>' : ""}<span>包含当前会话</span>
      ${danger("session-all",failed ? "重试全部退出" : "全部退出")}</div>` : close();
    return {body:info + hint + rows,footer:`<div class="gp-left">${when}</div>${action}`};
  }

  function confirm(ctx) {
    const {all,index} = ctx.selection;
    const row = !all && ctx.list.devices[index];
    const detail = all ? "所有设备都将退出，包括此账号在本应用中的会话。重新使用时需要登录，全部生效最多可能需要 30 分钟。" :
      "仅退出以下设备，其他会话不受影响。";
    const body = `<section class="gp-session-confirm">
      <h3>${icon("warn")}${all ? "确认退出所有会话？" : "确认退出这个会话？"}</h3>
      <p>${detail}</p>${row ? `<div class="gp-session-device">${description(row,ctx.privacy)}</div>` : ""}</section>`;
    return {body,footer:btn("session-back","取消") + danger("session-confirm",all ? "确认全部退出" : "确认退出")};
  }

  function followups(ctx) {
    const {items,total,page,pages} = ctx.queue;
    const rows = items.map((item,index) => {
      const reason = item.accepted ? "已退出，待清理本机授权" : "上次退出结果待核对";
      const stamp = validStamp(item.at) ? " · " + clock.format(item.at * 1000) : "";
      const action = btn("session-resolve",item.accepted ? "重试本机清理" : "刷新核对","","",false,`data-row="${index}"`);
      return `<li class="gp-session-device"><span class="gp-session-symbol">${icon(item.accepted ? "device" : "time")}</span>
        <div class="gp-session-description"><strong>${esc(address(item,ctx.privacy))}</strong><small>${reason}${stamp}</small></div>${action}</li>`;
    }).join("");
    const body = rows ? `<ul class="gp-session-list">${rows}</ul>` : label("没有待处理的退出记录","status","done");
    const nav = pages > 1 ? btn("session-prev","上一页","","",page <= 1) + `<span>${page} / ${pages}</span>` +
      btn("session-next","下一页","","",page >= pages) : "";
    return {body,footer:`<small class="gp-left">共 ${total} 条</small>${nav}` + btn("close","稍后处理")};
  }

  function content(ctx) {
    switch (ctx.phase) {
      case "listed": return list(ctx);
      case "confirm": return confirm(ctx);
      case "followups": return followups(ctx);
      case "blocked": return {body:label(ctx.text,"alert","warn"),footer:btn("close","返回账号","","gp-primary")};
      case "loggedOut": return {
        body:ctx.cleanup ? label(ctx.text,"alert","warn") : label(ctx.text,"status","done"),
        footer:ctx.cleanup ? btn("close","稍后处理") + btn("session-cleanup","重试本机清理","refresh","gp-primary") : close()
      };
      case "failed": return {body:label(ctx.text,"alert","warn"),footer:btn("session-refresh","刷新列表","refresh","gp-primary")};
      case "reviewFailed": return {body:label(ctx.text,"alert","warn"),footer:btn("session-reload","重新读取","refresh")};
      default: return {body:waiting(ctx.phase),footer:""};
    }
  }

  function render($,ctx,focus) {
    const {body,footer} = content(ctx);
    const main = $(".gp-dialog .gp-body");
    $(".gp-dialog header").innerHTML = header(ctx);
    main.innerHTML = body + '<p id="gp-error" role="alert" hidden></p>';
    $(".gp-dialog footer").innerHTML = footer;
    if (focus) $(`.gp-dialog [data-act="${focus}"]`)?.focus();
  }
  return {header,waiting,render};
})();
