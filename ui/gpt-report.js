// 批量操作共用统计栏。只显示本批计数，错误详情由对应账号卡片展示。
(() => {
  "use strict";
  const M = window.GptModel;
  const {icon,btn,tool,esc,safeText} = window.GptView;
  const format = new Intl.NumberFormat("zh-CN").format;
  const labels = {running:"检查中",stopping:"正在停止",done:"已完成",cancelled:"已取消",interrupted:"任务中断"};
  const glyphs = {running:"time",stopping:"paused",done:"done",cancelled:"paused",interrupted:"warn"};
  const displays = new WeakMap();
  const metric = (key,name,glyph,value) =>
    `<div class="gp-figure gp-figure-${key}"><span>${icon(glyph)}${name}</span> <b data-stat="${key}">${format(value)}</b></div>`;
  const skippedDetail = r => (r.kind === "login" ? r.skipped.credentials : r.skipped.login) || 0;
  const number = (r,pending,key) => key === "pending" ? pending : key === "skip-detail" ? skippedDetail(r) : r.counts[key];

  // 稳定的统计栏只更新变化的数字，保留按钮焦点。缓存跟随节点释放，不持有批次或账号。
  function update(display,r,processed,pending,filtered,failureLabel) {
    const {button} = display;
    if (display.filtered !== filtered) {
      display.filtered = filtered;
      button.title = failureLabel;
      button.setAttribute("aria-pressed",String(filtered));
    }
    if (display.processed !== processed) {
      display.processed = processed;
      display.progress.value = processed;
      display.label.textContent = format(processed)+"/"+display.total;
    }
    if (display.remaining.hidden !== !pending) display.remaining.hidden = !pending;
    const hasDetail = !!skippedDetail(r);
    if (display.included.hidden === hasDetail) display.included.hidden = !hasDetail;
    if (button.disabled !== !r.counts.failed) button.disabled = !r.counts.failed;
    // 同样的完成数也可能收到分类修正。先比较数值，避免反复格式化和读取 DOM。
    for (const stat of display.numbers) {
      const value = number(r,pending,stat.key);
      if (stat.value === value) continue;
      stat.value = value;
      stat.el.textContent = format(value);
    }
  }
  function draw(box,state) {
    const r = state.batchReport;
    if (!r) {
      if (box.firstChild || box.innerHTML) box.replaceChildren();
      displays.delete(box);
      return;
    }
    const {counts:n,processed,pending,cancelled} = M.reportState(r);
    const running = state.busy && state.report===r;
    const phase = running ? (r.stopping ? "stopping" : "running") :
      cancelled ? "cancelled" : pending ? "interrupted" : "done";
    const filtered = !!state.failureView, trial = r.kind==="trial", login = r.kind==="login";
    const remaining = running ? "剩余" : cancelled ? "未开始" : "待确认";
    const header = login ? "批量登录" : trial ? "试用检查" : "Token 检查";
    const phaseLabel = login && phase === "running" ? "登录中" : labels[phase];
    const failureLabel = filtered ? "返回原列表" : "仅看本批失败账号";
    const problem = running ? r.stopError : r.error && safeText(r.error,state.privacy,"未能获取完整报告");
    const display = displays.get(box);
    if (display && display.root===box.firstElementChild && display.taskId===r.taskId && display.limit===r.total && display.phase===phase &&
        display.problem===problem && display.cancelled===!!n.cancelled) {
      update(display,r,processed,pending,filtered,failureLabel);
      return;
    }
    const control = running ? btn("cancel","取消","","gp-link",!!r.stopping,'aria-label="取消任务"') :
      tool("dismiss-batch","关闭批量汇总","close");
    const value = (key,v) => `<b data-stat="${key}">${format(v)}</b>`;
    const total = format(r.total);
    box.innerHTML = `<section class="gp-batch" data-kind="${r.kind}" data-phase="${phase}" aria-label="${header}汇总">
      <header><strong>${icon(login?"login":trial?"gift":"safe")}${header}</strong>
        <span class="gp-batch-phase" role="status">${icon(glyphs[phase])}${phaseLabel}</span>
        <div class="gp-batch-progress"><progress max="${r.total}" value="${processed}" aria-label="${header}进度"></progress>
          <span data-progress>${format(processed)}/${total}</span></div>${control}</header>
      <div class="gp-batch-stats">
        <div class="gp-outcomes" title="${trial || running ? "" : esc(M.planSummary(r))}">
          ${metric("yes",login?"登录成功":trial?"有资格":"Token 有效","done",n.yes)}
          ${trial ? metric("no","无资格","minus",n.no) : ""}</div>
        ${login ? "" : metric("invalid","Token 失效","warn",n.invalid)}
        ${metric("official","官方禁用","ban",n.official)}
        ${login ? metric("skip","已跳过","time",n.skip) : ""}
        <button type="button" data-act="batch-failures" aria-pressed="${filtered}" aria-controls="gp-records"
          title="${failureLabel}" ${n.failed ? "" : "disabled"}><span>${icon("alert")}失败</span>
          ${value("failed",n.failed)}${icon("funnel")}</button>
      </div>
      <div class="gp-batch-extra">
        ${login ? `<span data-included ${skippedDetail(r)?"":"hidden"}>${value("skip-detail",skippedDetail(r))} 个账号缺少登录资料，已跳过。</span>` :
          `<span>已跳过 ${value("skip",n.skip)}<span data-included ${skippedDetail(r)?"":"hidden"}>（其中需登录 ${value("skip-detail",skippedDetail(r))}）</span></span>`}
        ${n.cancelled ? `<span>已取消 ${value("cancelled",n.cancelled)}</span>` : ""}
        <span class="gp-remaining" ${pending?"":"hidden"}>${remaining} ${value("pending",pending)}</span>
      </div>${problem ? `<div class="gp-run-error" role="alert">${esc(problem)}</div>` : ""}
    </section>`;
    const root = box.firstElementChild;
    if (root) displays.set(box,{root,taskId:r.taskId,phase,filtered,problem,processed,total,limit:r.total,
      cancelled:!!n.cancelled,button:root.querySelector("[data-act=batch-failures]"),
      progress:root.querySelector("progress"),label:root.querySelector("[data-progress]"),
      remaining:root.querySelector(".gp-remaining"),included:root.querySelector("[data-included]"),
      numbers:Array.from(root.querySelectorAll("[data-stat]"),el=>({
        el,key:el.dataset.stat,value:number(r,pending,el.dataset.stat)
      }))});
  }
  window.GptBatchView = { draw };
})();
