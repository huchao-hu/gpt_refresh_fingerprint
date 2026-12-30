// 弹窗只持有当前列表的临时操作凭据。关闭后仍接收账号结果，不恢复已关闭的弹窗。
window.createGptSessions = function (core, page, dialog) {
  "use strict";
  const {state,$,api,find,draw,toast} = core;
  const M = window.GptModel;
  const {address,btn,icon,rowText,safeText} = window.GptView;
  const {waiting} = window.GptSessionView;
  const unknown = "未能确认退出结果，请刷新会话列表核对。";
  const live = ctx => state.active && ctx === dialog.draft;
  const busy = () => state.readOnly || state.busy || !!state.sessionBusy;
  let sequence = 0, drawnBusy = false;

  function render(ctx,focus) {
    if (live(ctx)) window.GptSessionView.render($,ctx,focus);
  }

  function banner() {
    drawnBusy = !!state.sessionBusy;
    const box = $("#gp-session-notice");
    if (!state.logoutCount) {
      if (box.innerHTML) box.replaceChildren();
      return;
    }
    const action = state.readOnly ? "请在主窗口中处理" : btn("session-review","查看并处理","","",busy());
    box.innerHTML = `${icon("info")}<span>${state.logoutCount} 个账号的退出记录待处理</span>${action}`;
  }

  function closed(ctx,force) {
    ctx.list = ctx.queue = ctx.selection = null;
    if (force || !state.active) return;
    if (ctx.requestId && state.sessionBusy) { draw(); return; }
    if (document.activeElement?.dataset.act === "sessions" && !document.activeElement.disabled) return;
    const card = Array.from(core.root.querySelectorAll(".gp-card[data-id]")).find(el => el.dataset.id === ctx.id);
    const back = ctx.fromQueue ? $("[data-act=session-review]") : card?.querySelector("[data-act=sessions]:enabled, [data-act=login].gp-first:enabled");
    (back || $(".gp-search input:enabled") || $(".gp-toolbar select"))?.focus({preventScroll:true});
  }

  function checking({id,taskId}) {
    const ctx = dialog.draft;
    if (ctx?.type !== "sessions" || ctx.id !== id || ctx.requestId !== taskId || ctx.phase !== "submitting") return;
    ctx.phase = "checking";
    render(ctx);
  }

  // 只撤下本账号已过期的卡片提示，批量报告仍可查看原来的逐条结果。
  function supersede(id) {
    state.selected.delete(id);
    const report = state.report;
    if (!report || state.busy) return;
    if (report.batch) {
      if (report.byId.has(id)) (report.superseded ??= new Set()).add(id);
    } else if (report.ids[0] === id) state.report = null;
  }

  function accountResult(ctx,reply,cleanupOnly) {
    const blocked = reply.result === "blocked";
    const changed = reply.local === "changed";
    const a = find(ctx.id);
    const same = !a || !ctx.loginAt || a.loginAt === ctx.loginAt;
    if (same && !changed) supersede(ctx.id);
    if (blocked) {
      const restriction = reply.restriction;
      ctx.phase = "blocked";
      ctx.text = M.blocked(restriction) ? rowText("token",restriction,state.privacy) : "请重新登录 GPT 后再查看活动会话。";
      if (reply.exitUnconfirmed) ctx.text += "。本次退出结果未确认，请重新登录后核对。";
      if (same) page.restrictActions({...restriction,id:ctx.id},live(ctx));
    } else {
      ctx.phase = "loggedOut";
      ctx.cleanup = reply.local === "pending" && !!reply.operation;
      ctx.operation = reply.operation;
      ctx.text = changed ? "账号或授权已更新，旧清理操作已结束。请核对最新账号状态。" :
        ctx.cleanup ? "ChatGPT 已受理全部退出，本机授权清理未完成。" :
        "ChatGPT 已受理全部退出，本机授权已清理。";
      if (a && same && !changed && (!cleanupOnly || a.logoutUnsaved)) {
        Object.assign(a,{status:"pending",hasSession:false,expiresAt:0,renewable:false,logoutUnsaved:ctx.cleanup});
      }
    }
    if (!state.active) return;
    draw(drawnBusy ? undefined : ctx.id);
    if (live(ctx)) render(ctx,ctx.cleanup ? "session-cleanup" : "close");
    else if (ctx.generation === state.generation) toast(ctx.text,blocked || ctx.cleanup || changed);
    return page.refresh();
  }

  function finish(ctx,reply,action) {
    const cleanupOnly = action === "retrySessionCleanup";
    if (Number.isSafeInteger(reply?.logoutCount)) state.logoutCount = reply.logoutCount;
    if (reply?.result === "loggedOut" || (reply?.result === "blocked" && reply.restriction)) {
      return accountResult(ctx,reply,cleanupOnly);
    }
    if (!state.active) return;
    if (reply?.result === "replaced") {
      ctx.phase = "blocked";
      ctx.text = "这条退出记录已变化，请返回账号核对最新状态。";
      render(ctx,"close");
      return page.refresh();
    }
    const a = find(ctx.id);
    const auth = reply?.authorization;
    if (auth && a?.hasSession && (!ctx.loginAt || ctx.loginAt === a.loginAt) && M.canCheck(a,"token")) {
      a.expiresAt = auth.expiresAt;
      a.renewable = true;
      if (auth.refreshedAt) a.refreshedAt = auth.refreshedAt;
      if (state.selected.has(a.id)) state.selected.set(a.id,M.picked(a));
      if (!drawnBusy) draw(a.id);
    }
    if (drawnBusy) draw();
    else if (Number.isSafeInteger(reply?.logoutCount)) banner();
    if (!live(ctx)) {
      if (ctx.generation === state.generation && action !== "listSessions") {
        const ok = reply?.result === "listed" && !reply.retry;
        toast(ok ? reply.notice || "活动会话已更新" : cleanupOnly ? "本机清理未完成，请查看退出记录。" : "请重新打开活动会话核对结果。",!ok);
      }
      return;
    }
    if (cleanupOnly) {
      ctx.phase = "loggedOut";
      ctx.text = "本机授权清理失败，退出记录仍已保留。请重试或稍后处理。";
      return render(ctx,"session-cleanup");
    }
    if (reply?.result === "listed" && Array.isArray(reply.devices)) {
      ctx.phase = "listed";
      ctx.list = reply;
      ctx.operation = null;
      ctx.readAt = Date.now();
      const retry = reply.retry;
      render(ctx,retry ? null : "session-refresh");
      if (retry?.kind === "one") $(`.gp-dialog [data-act=session-revoke][data-row="${retry.index}"]`)?.focus();
      else if (retry?.kind === "all") $(".gp-dialog [data-act=session-all]")?.focus();
      return;
    }
    ctx.phase = "failed";
    const fallback = action === "listSessions" ? "活动会话读取失败，请刷新。" : unknown;
    ctx.text = safeText(reply?.message,ctx.privacy,fallback);
    render(ctx,"session-refresh");
  }

  async function request(ctx,action,ticket) {
    if (!live(ctx) || busy()) return;
    const local = action === "retrySessionCleanup";
    const data = {id:ctx.id};
    if (!local) data.privacy = ctx.privacy;
    if (ctx.operation && (local || action === "listSessions")) data.operation = ctx.operation;
    if (ticket) data.ticket = ticket;
    ctx.requestId = ++sequence;
    if (action === "revokeSession") data.requestId = ctx.requestId;
    const phase = local ? "cleaning" : action === "listSessions" ? "loading" : "submitting";
    ctx.selection = ctx.list = ctx.queue = null;
    state.sessionBusy = ctx.id;
    let reply;
    try {
      if (ctx.phase !== phase) {
        ctx.phase = phase;
        render(ctx);
      }
      reply = await api(action,data);
      if (local) reply = {result:"loggedOut",local:reply?.changed ? "changed" : "saved",logoutCount:reply?.logoutCount};
    } catch {
      // 通信中断时不能确定远程是否受理，禁止在原会话上重复提交。
      reply = {result:"failed"};
    } finally {
      state.sessionBusy = "";
      ctx.requestId = 0;
    }
    return finish(ctx,reply,action);
  }

  function open(a) {
    if (!M.canManageSessions(a,state)) return;
    const ctx = dialog.show("sessions","活动会话",waiting("loading"),"",{
      phase:"loading",id:a.id,loginAt:a.loginAt,who:address(a,state.privacy),privacy:state.privacy,generation:state.generation
    });
    return request(ctx,"listSessions");
  }

  // 待办与当前筛选和页码无关。读取待办、重试清理均不再向远程发出退出。
  async function review(pageNumber = 1) {
    if (busy() || !state.logoutCount) return;
    const ctx = dialog.show("sessions","退出记录",waiting("reviewing"),"",{
      phase:"reviewing",fromQueue:true,privacy:state.privacy,generation:state.generation,pageNumber
    });
    try {
      const queue = await api("sessionFollowups",{page:pageNumber});
      if (!live(ctx)) return;
      state.logoutCount = queue.total;
      banner();
      ctx.phase = "followups";
      ctx.queue = queue;
      render(ctx,queue.items.length ? "session-resolve" : "close");
    } catch {
      if (!live(ctx)) return;
      ctx.phase = "reviewFailed";
      ctx.text = "退出记录读取失败，请重试。";
      render(ctx,"session-reload");
    }
  }

  function resolve(ctx,cmd,index) {
    const {items,page,pages} = ctx.queue;
    if (cmd === "session-prev" && page > 1) return review(page-1);
    if (cmd === "session-next" && page < pages) return review(page+1);
    const row = items[index];
    if (cmd !== "session-resolve" || !row?.operation) return;
    Object.assign(ctx,{id:row.id,who:address(row,ctx.privacy),operation:row.operation,cleanup:row.accepted});
    return request(ctx,row.accepted ? "retrySessionCleanup" : "listSessions");
  }

  function back() {
    const ctx = dialog.draft;
    if (ctx?.type !== "sessions" || ctx.phase !== "confirm") return false;
    const {all,index} = ctx.selection;
    ctx.phase = "listed";
    ctx.selection = null;
    render(ctx);
    $(all ? ".gp-dialog [data-act=session-all]" : `.gp-dialog [data-act=session-revoke][data-row="${index}"]`)?.focus();
    return true;
  }

  function click(cmd,button) {
    const ctx = dialog.draft;
    if (ctx?.type !== "sessions" || busy()) return;
    const index = Number(button.dataset.row);
    if (ctx.phase === "followups") return resolve(ctx,cmd,index);
    if (cmd === "session-reload" && ctx.phase === "reviewFailed") return review(ctx.pageNumber);
    if (cmd === "session-cleanup" && ctx.phase === "loggedOut" && ctx.cleanup && ctx.operation) {
      return request(ctx,"retrySessionCleanup");
    }
    if (!ctx.id || (!ctx.fromQueue && !M.canManageSessions(find(ctx.id),state))) return;
    if (cmd === "session-back") return back();
    if (cmd === "session-refresh" && ["listed","failed"].includes(ctx.phase)) return request(ctx,"listSessions");
    if (cmd === "session-confirm" && ctx.phase === "confirm") {
      const {all,ticket} = ctx.selection;
      return request(ctx,all ? "logoutAllSessions" : "revokeSession",ticket);
    }
    if (ctx.phase !== "listed") return;
    const all = cmd === "session-all";
    const row = cmd === "session-revoke" ? ctx.list.devices[index] : null;
    const ticket = all ? ctx.list.allTicket : !row?.current && row?.ticket;
    if (!ticket) return;
    if (!all) core.listen();
    ctx.selection = {all,ticket,index};
    ctx.phase = "confirm";
    render(ctx,"session-back");
  }

  function sync() {
    const ctx = dialog.draft;
    if (!live(ctx) || ctx.fromQueue || !["listed","confirm"].includes(ctx.phase)) return;
    const a = find(ctx.id);
    if (!M.canManageSessions(a,state) || a.loginAt !== ctx.loginAt) {
      ctx.phase = "blocked";
      ctx.selection = ctx.list = null;
      ctx.text = "账号状态已变更，请返回账号核对最新状态。";
      render(ctx,"close");
    }
  }

  return {open,review,banner,checking,closed,click,back,sync,get hasResult() {
    const ctx = dialog.draft;
    return ctx?.type === "sessions" && (ctx.fromQueue || ["loggedOut","blocked"].includes(ctx.phase));
  }};
};
