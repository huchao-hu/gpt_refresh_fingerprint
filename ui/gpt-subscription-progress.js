// 设置窗的并发草稿与运行快照相互独立。这里只展示匿名汇总，不读取账号或发起订阅查询。
(() => {
  "use strict";
  const {icon, btn, esc} = window.GptView;
  const number = n => n.toLocaleString("zh-CN");
  const natural = n => Number.isSafeInteger(n) && n >= 0;
  const percent = (n,total) => {
    if (n === total) return "100%";
    const rounded = Math.round(n * 10000 / total) / 100;
    return rounded === 100 ? ">99.99%" : n && !rounded ? "<0.01%" : rounded + "%";
  };
  const {positive:limit,field} = window.GptSubscriptionMenu;
  function form({concurrency,manualConcurrency,batchCheckConcurrency=3}) {
    const row = (id,title,glyph,value,description) => `
      <div class="gs-pair gs-limit-row">
        <div><h3 id="${id}-title">${icon(glyph)}${title}</h3><p>${description}</p></div>
        ${field(id,title,value)}
      </div>`;
    return `<div class="gs-setting" id="gs-limit-setting" data-search="并发 上限 同时 运行 进度 成功 确认 积压 逾期 排队 剩余任务 待写入 写入保护 内存">
      ${row("gs-limit","自动刷新并发数","speed",concurrency,"跟随全局和单独设置间隔的账号共用。")}
      ${row("gs-manual-limit","手动刷新并发数","hand",manualConcurrency,"与自动刷新分开计算，满额后按点击顺序排队。")}
      ${row("gs-batch-check-limit","批量操作并发数","safe",batchCheckConcurrency,"批量登录、Token 检查和试用资格检查共用。")}
      <div class="gs-monitor">
        <div class="gs-pair gs-status-line">
          <div id="gs-running" role="status">${header(null,{saved:concurrency,manualSaved:manualConcurrency},"正在读取")}</div>
          <div class="gs-monitor-actions">
            <select id="gs-window" aria-label="查看刷新周期" hidden></select>
            ${btn("subscription-detail","查看进度","","gp-link",false,'aria-expanded="false" aria-controls="gs-details" hidden')}
            ${btn("subscription-retry-progress","重新统计","","gp-link",false,"hidden")}
          </div>
        </div>
        <div id="gs-overview" role="group" aria-label="全部刷新任务">${overview({})}</div>
        <div id="gs-coverage"></div>
        <div id="gs-details" hidden></div>
        <div id="gs-limit-note" hidden></div>
      </div>
    </div>`;
  }

  function validate(snapshot) {
    const {at,capacity:c,groups} = snapshot;
    if (!natural(at) || !at || !limit(c.saved) || !limit(c.manualSaved) ||
        !natural(c.pendingWrites) || (c.estimatedPerHour!==null && !natural(c.estimatedPerHour)) ||
        !Array.isArray(groups)) throw Error("进度不可用");
    for (const g of groups) {
      if (![g.minutes,g.total,g.confirmed,g.automatic,g.manualOnly,g.noPaid,g.queued,g.waiting].every(natural) ||
          !g.total || !g.minutes || g.confirmed>g.total || g.automatic>g.total ||
          g.noPaid>g.confirmed || g.manualOnly>g.confirmed || g.queued+g.waiting>g.total ||
          g.queued && (!natural(g.oldestAt) || g.oldestAt>at)) throw Error("进度不可用");
    }
  }
  function duration(s) {
    if (s < 60) return s+" 秒";
    const m = Math.floor(s/60);
    if (m < 60) return m+" 分 "+s%60+" 秒";
    return Math.floor(m/60)+" 小时 "+m%60+" 分";
  }
  function header(activity,c,unknown="进度暂不可用") {
    const {automatic:a,manual:m}=activity || {};
    const running = a?.running || m?.running;
    const paused = c.reason && c.reason!=="foreground";
    const status = running ? "刷新中" : paused ? "已暂停" : activity?.preparing ? "准备中" :
      activity?.saving ? "保存中" : a?.queued || m?.queued ? "等待中" : activity ? "空闲" : unknown;
    const lane = (label,glyph,info,saved)=>`<span class="gs-lane">
      <span>${icon(glyph)}${label} <b>${count(info?.running)} / ${count(saved)}</b></span>
      <span class="gs-queued${info?.queued>0 ? " gs-warn":""}">${label}排队 ${count(info?.queued)}</span></span>`;
    return `<strong class="gs-status ${running?"active":paused?"paused":""}">${status}</strong>
      ${lane("自动","refresh",a,c.saved)}${lane("手动","hand",m,c.manualSaved)}`;
  }
  const count = value => natural(value) ? number(value) : "—";
  function memory(bytes) {
    if (!natural(bytes)) return "—";
    if (bytes===0) return "0 B";
    if (bytes<1024) return bytes+" B";
    if (bytes<1048576) return Math.floor(bytes/1024)+" KiB";
    // 小于阈值时不向上舍入到 8 MiB。
    return Math.floor(bytes/1048576*100)/100+" MiB";
  }
  function overview({progress,activity,deferrals}) {
    const writes=activity?.writes, auto=writes?.automatic, manual=writes?.manual;
    const available=typeof auto?.protected==="boolean" && typeof manual?.protected==="boolean";
    const limited=auto?.protected || manual?.protected;
    const protection=!available ? "—" : !limited ? "正常" :
      (auto.protected && manual.protected ? "两组" : auto.protected ? "自动" : "手动")+"暂停补位";
    // 总数使用同一时刻的数据库和队列快照，不把实时执行数加到过时的未领取数上。
    const known=natural(progress?.remaining) && natural(progress?.unclaimed);
    const older=!activity || deferrals>0 || activity?.revision>progress?.activity?.revision;
    const stamp=known ? (older ? "上次统计 " : "截至 ")+new Date(progress.at*1000).toLocaleTimeString("zh-CN",{hour12:false}) : "";
    const left=known ? count(progress.remaining) : deferrals ? "统计中" : "—";
    const backlog=known ? "未领取 "+count(progress.unclaimed)+" · 已领取 "+count(progress.activity.outstanding) :
      natural(activity?.outstanding) ? "已领取 "+count(activity.outstanding) : "全部刷新周期";
    return `<div class="gs-stat" title="各周期已到期未领取的账号，加上排队、准备、查询及待写入的账号。同一账号只计一次。">
        <span>${icon("layers")}剩余任务</span><strong>${left}</strong><small>${backlog}</small>
      </div>
      <div class="gs-stat">
        <span>${icon("time")}待写入</span><strong>${count(activity?.saving)}</strong>
        <small>自动 ${count(auto?.pending)} · 手动 ${count(manual?.pending)}</small>
      </div>
      <div class="gs-stat gs-guard${limited?" is-limited":available?" is-ok":""}" title="每组分别计算待写入内存。达到阈值暂停补位，低于阈值自动恢复。">
        <span>${icon("safe")}写入保护 · 每组 ${memory(writes?.limitBytes)}</span><strong>${protection}</strong>
        <small>自动 ${memory(auto?.bytes)} · 手动 ${memory(manual?.bytes)}</small>
      </div>
      <div class="gs-scope">${stamp || (deferrals ? "正在等待写入完成，再统计剩余任务" : "")}</div>`;
  }
  function note({capacity:c,activity}) {
    if (activity?.spillError) return "临时队列读取失败，排队记录已保留。请检查临时目录空间，系统将自动重试。";
    if (c.reason === "storage") return "上次写入失败，已暂停领取任务。存储恢复后将重新核对进度。";
    if (c.reason === "proxy") return "订阅代理不可用，请先修复代理设置。";
    if (c.reason === "inactive") return "订阅调度暂不可用，请在主窗口重试。";
    if (c.reason === "foreground") return "前台任务优先，暂缓启动新的自动刷新。";
    if (activity?.writes?.automatic?.protected || activity?.writes?.manual?.protected)
      return "待写入数据已达到保护阈值。已开始的查询继续执行，积压减少后自动补位。";
    if (activity?.automatic?.running>c.saved || activity?.manual?.running>c.manualSaved)
      return "已调低并发数。正在查询的账号会继续执行，空出名额后再开始新的查询。";
    return "";
  }
  function view(data,g) {
    const {capacity:c,at,activity}=data;
    const head=header(activity,c);
    if (!g) return {head,coverage:"",detail:"",message:note(data)};
    const {minutes:mins,confirmed,total,automatic,manualOnly,noPaid,queued,oldestAt,waiting} = g;
    const coverage = `<div class="gs-pair"><span>最近 ${number(mins)} 分钟已确认</span>
      <strong>${number(confirmed)} / ${number(total)} <em>${esc(percent(confirmed,total))}</em></strong></div>
      <progress aria-label="订阅确认覆盖率" max="${total}" value="${confirmed}"></progress>`;
    const metric = (title,n) => `<div>${title}<strong>${number(n)}</strong></div>`;
    const estimate = c.estimatedPerHour == null ? "暂无估算" : `约 ${number(c.estimatedPerHour)} 次/小时`;
    const detail = `<div class="gs-numbers">${metric("自动成功",automatic)}${metric("仅手动确认",manualOnly)}
        ${metric("未确认",total-confirmed)}</div>
      <div class="gs-breakdown"><span>已确认中无付费订阅 <b>${number(noPaid)}</b></span>
        <span>自动覆盖率 <b>${esc(percent(automatic,total))}</b></span></div>
      <div class="gs-breakdown"><span>已到期未领取 <b>${number(queued)}</b></span>
        <span>等待下周期 <b>${number(waiting)}</b></span>
        <span>最久逾期 <b>${queued ? duration(at-oldestAt) : "—"}</b></span></div>
      <div class="gs-pair"><span title="按近 5 个完整分钟已保存的自动成功次数折算，至少需要 5 次成功。重复账号按次数计。">全局自动成功量 · ${estimate}</span>
        <span><span id="gs-preparing">准备中 ${activity?.preparing ?? "—"}</span> · <span id="gs-writing">待写入 ${activity?.saving ?? c.pendingWrites}</span> · 更新于 ${new Date(at*1000).toTimeString().slice(0,8)}</span></div>`;
    return {head,coverage,detail,message:note(data)};
  }

  function create(core,modal) {
    const {state,$,api} = core;
    let timer, statusTimer;
    const action = name => $("#gs-limit-setting [data-act=subscription-"+name+"]");
    const visible = ctx => ctx?.type==="settings" && modal.draft===ctx && ctx.tab==="auto" &&
      state.active && !document.hidden && !$("#gs-limit-setting").hidden;
    function edit() {
      const read = id => {
        const field = $(id), n = limit(field.value);
        field.setAttribute("aria-invalid",String(!n));
        return n;
      };
      const concurrency=read("#gs-limit"), manualConcurrency=read("#gs-manual-limit");
      const batchCheckConcurrency=read("#gs-batch-check-limit");
      const valid=!!concurrency && !!manualConcurrency && !!batchCheckConcurrency;
      $(".gp-dialog button[type=submit]").disabled=!valid;
      return valid ? {concurrency,manualConcurrency,batchCheckConcurrency} : null;
    }
    function renderOverview(ctx) {
      const html=overview(ctx);
      if (ctx.overview!==html) $("#gs-overview").innerHTML=ctx.overview=html;
    }
    // 其他页的任务也可能触发保护。没有新事件时只读队列计数，不重扫订阅名单。
    function monitor(ctx) {
      clearTimeout(statusTimer);
      const last=ctx.activity;
      if (!visible(ctx) || ctx.saving || !last?.outstanding || Object.keys(last.items || {}).length) return;
      statusTimer=setTimeout(async()=>{
        if (!visible(ctx) || ctx.saving || ctx.activity!==last) return;
        try {
          const status=await api("subscriptionActivity",{ids:[]});
          if (visible(ctx) && ctx.activity===last) accept(status);
        } catch {
          if (visible(ctx) && ctx.activity===last) unavailable();
        }
      },2000);
      statusTimer.unref?.();
    }
    function accept(activity) {
      const ctx=modal.draft;
      if (!visible(ctx) || ctx.saving || !natural(activity?.revision) ||
          activity.revision < (ctx.activity?.revision ?? 0)) return;
      const drained=ctx.activity?.outstanding>0 && activity.outstanding===0;
      ctx.activity=activity;
      monitor(ctx);
      if (drained && !ctx.loadingProgress) schedule(ctx,600);
      renderOverview(ctx);
      const capacity = ctx.progress?.capacity || {saved:ctx.config.concurrency,manualSaved:ctx.config.manualConcurrency};
      const el=$("#gs-running"), html=header(activity,capacity);
      if (ctx.head!==html) el.innerHTML=ctx.head=html;
      if (ctx.expanded && ctx.progress) {
        const preparing=$("#gs-preparing"), writing=$("#gs-writing");
        if (preparing) preparing.textContent="准备中 "+activity.preparing;
        if (writing) writing.textContent="待写入 "+activity.saving;
      }
      const message=note({capacity,activity});
      $("#gs-limit-note").hidden=!message;
      $("#gs-limit-note").textContent=message;
    }
    function unavailable() {
      const ctx=modal.draft;
      if (!visible(ctx)) return;
      ctx.activity=null;
      clearTimeout(statusTimer);
      renderOverview(ctx);
      $("#gs-limit-note").hidden=false;
      $("#gs-limit-note").textContent="暂时无法获取队列状态，稍后自动更新。";
      $("#gs-running").innerHTML=ctx.head=header(null,{saved:ctx.config.concurrency,manualSaved:ctx.config.manualConcurrency});
    }
    function render(ctx) {
      renderOverview(ctx);
      const data=ctx.progress, groups=data?.groups || [];
      const period=$("#gs-window"), detail=action("detail");
      const g = groups.find(o=>o.minutes===ctx.windowMinutes) || groups.find(o=>o.minutes===60) || groups[0];
      period.hidden = groups.length<2;
      if (!period.hidden) {
        const choices=groups.map(o=>o.minutes).join(",");
        if (ctx.choices!==choices) {
          ctx.choices=choices;
          period.innerHTML=groups.map(o=>`<option value="${o.minutes}">${o.minutes} 分钟组</option>`).join("");
        }
        period.value=String(g.minutes);
      }
      const {head,coverage,detail:body,message}=data ? view({...data,activity:ctx.activity},g) :
        {head:header(ctx.activity,{saved:ctx.config.concurrency,manualSaved:ctx.config.manualConcurrency}),coverage:"",detail:"",message:"请重新统计。若设置已变化，请重新打开设置。"};
      $("#gs-running").innerHTML=ctx.head=head;
      $("#gs-coverage").innerHTML=coverage;
      action("retry-progress").hidden=!!data;
      detail.hidden=!g;
      detail.textContent=ctx.expanded ? "收起进度" : "查看进度";
      detail.setAttribute("aria-expanded",String(!!ctx.expanded));
      $("#gs-details").hidden=!g || !ctx.expanded;
      $("#gs-details").innerHTML=ctx.expanded ? body : "";
      $("#gs-limit-note").hidden=!message;
      $("#gs-limit-note").textContent=message;
    }
    function close() { clearTimeout(timer); clearTimeout(statusTimer); timer=statusTimer=null; }
    function schedule(ctx,delay=ctx.expanded ? 10000 : 15000) {
      clearTimeout(timer);
      if (!visible(ctx) || ctx.saving) return;
      timer=setTimeout(refresh,delay);
      timer.unref?.();
    }
    function visibility() {
      const ctx=modal.draft;
      if (!visible(ctx)) {
        close();
        if (ctx?.type==="settings") ctx.monitorVisible=false;
      } else if (!ctx.monitorVisible) {
        ctx.monitorVisible=true;
        refresh();
      }
    }
    async function refresh() {
      clearTimeout(timer);
      const ctx=modal.draft;
      if (!visible(ctx) || ctx.loadingProgress || ctx.saving) return;
      ctx.loadingProgress=true;
      const retry=action("retry-progress");
      retry.disabled=true;
      try {
        const data=await api("subscriptionProgress",{version:ctx.config.version});
        if (!visible(ctx)) return;
        if (data?.deferred === true) {
          // 写入不属于统计失败。前两次快速重读，仍在写入则保留原快照并恢复正常轮询。
          ctx.deferrals=Math.min(3,(ctx.deferrals || 0)+1);
          accept(data.activity);
          renderOverview(ctx);
          if (ctx.deferrals<=2) schedule(ctx,600);
          else schedule(ctx);
          return;
        }
        validate(data);
        ctx.progress=data;
        ctx.deferrals=0;
        accept(data.activity);
      } catch {
        if (!visible(ctx)) return;
        ctx.progress=null;
        ctx.activity=null;
        clearTimeout(statusTimer);
      } finally {
        ctx.loadingProgress=false;
        if (modal.draft===ctx) retry.disabled=false;
      }
      if (!visible(ctx) || ctx.saving) return;
      ctx.deferrals=0;
      render(ctx);
      if (ctx.progress) schedule(ctx);
    }
    function click(cmd) {
      if (cmd==="subscription-retry-progress") return refresh();
      if (cmd==="subscription-detail") {
        const ctx=modal.draft;
        ctx.expanded=!ctx.expanded;
        if (!ctx.loadingProgress && (!ctx.deferrals || ctx.deferrals>2) && ctx.progress) schedule(ctx);
        return render(ctx);
      }
    }
    return {edit,click,refresh,visibility,render,close,accept,unavailable};
  }
  window.GptSubscriptionProgress=Object.freeze({form,create,limit,validate,view,percent,header});
})();
