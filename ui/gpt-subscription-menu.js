// 全局与单账号共用一个按需创建的弹层。列表中只保留触发按钮，未应用的分钟数随弹层销毁。
(() => {
  "use strict";
  const {icon,esc} = window.GptView;
  const presets = [30,60,360,720,1440];
  const interval = n => n > 1440 && n % 1440 === 0 ? n/1440+" 天" : n % 60 === 0 ? n/60+" 小时" : n+" 分钟";
  function positive(value) {
    const s = String(value).trim(), n = Number(s);
    return /^\d+$/.test(s) && Number.isSafeInteger(n) && n > 0 ? n : null;
  }
  function option(value, name, selected, glyph="", hint="") {
    return `<button type="button" class="gs-choice" data-choice="${value}" aria-pressed="${selected}">
      ${glyph ? icon(glyph) : ""}${esc(name)}${hint ? `<small>${esc(hint)}</small>` : ""}${selected ? icon("check") : ""}</button>`;
  }
  function choices(current, globalMinutes, offOnly) {
    const account = globalMinutes != null;
    const n = positive(current);
    const own = n && !presets.includes(n) ? n : "";
    const follow = account ? option("follow","跟随全局",current==="follow","globe",interval(globalMinutes))+"<hr>" : "";
    const off = account ? option("off","关闭自动刷新",current==="off","power") : "";
    if (offOnly) return off;
    return follow + presets.map(p => option(p,interval(p),p===n)).join("") + `<hr>
      <div class="gs-custom">
        <label for="gs-minutes">自定义</label>
        <label class="gs-number gs-minutes"><input id="gs-minutes" inputmode="numeric" autocomplete="off"
          aria-label="自定义分钟" placeholder="例如 90" value="${own}"><span>分钟</span></label>
        <button type="button" class="gp-primary" data-choice="apply" ${own ? "" : "disabled"}>应用</button>
      </div>` + (off ? "<hr>"+off : "");
  }
  function limits(current) {
    const value = positive(current);
    const values = [2,4,8,16];
    if (value && !values.includes(value)) values.push(value);
    return values.sort((a,b)=>a-b).map(n=>option(n,n,n===value)).join("")+
      "<hr>"+option("edit","自定义",false,"","直接输入数字");
  }
  function field(id,title,n) {
    return `<div class="gs-number gs-limit-field">
      <input id="${id}" inputmode="numeric" autocomplete="off" value="${esc(n)}" aria-labelledby="${id}-title">
      <button type="button" aria-label="选择${title}" data-act="subscription-menu" data-limit="${id}"
        aria-haspopup="dialog" aria-expanded="false">${icon("down")}</button>
    </div>`;
  }
  function create(core,save,patch) {
    const {$,state,find,toast} = core;
    let opened;
    function close(focus=false) {
      if (!opened) return;
      const {anchor,popup,events,id,dirty} = opened;
      opened = null;
      events.abort();
      anchor.setAttribute("aria-expanded","false");
      anchor.removeAttribute("aria-controls");
      popup.remove();
      if (focus && anchor.isConnected) anchor.focus({preventScroll:true});
      if (dirty && state.active && anchor.isConnected) patch(id);
    }
    // 仅延后正在编辑的这一行，防止后台通知覆盖尚未应用的分钟数。
    function deferRow(id) {
      if (!opened || opened.id!==id || !opened.anchor.isConnected) return false;
      opened.dirty=true;
      return true;
    }
    function sync() {
      if (opened && (!opened.anchor.isConnected || opened.anchor.disabled)) close();
    }
    function open(anchor,account) {
      const same = opened?.anchor===anchor;
      close();
      if (same || anchor.disabled || state.readOnly) return;
      const id = account?.id, key = anchor.dataset.limit;
      const field = key && $("#"+key);
      const box = key ? anchor.parentElement : anchor;
      const schedule = state.subscriptions?.items[id]?.schedule || {mode:"off"};
      const current = id ? schedule.minutes || schedule.mode : anchor.value;
      const popup = document.createElement("div"), events = new AbortController();
      const {signal} = events;
      popup.id = "gs-choices";
      popup.className = "gs-menu"+(id ? " gs-account-menu" : "");
      popup.setAttribute("popover","manual");
      popup.setAttribute("role","dialog");
      popup.setAttribute("aria-label",id ? "订阅自动刷新" : anchor.getAttribute("aria-label"));
      popup.innerHTML = field ? limits(field.value) :
        choices(current,id ? state.subscriptions?.minutes || 60 : null,anchor.hasAttribute("data-off-only"));
      box.after(popup);
      anchor.setAttribute("aria-expanded","true");
      anchor.setAttribute("aria-controls",popup.id);
      opened = {anchor,popup,events,id};
      popup.showPopover();
      // 弹层进入顶层，避免被卡片的内容隔离或弹窗滚动区裁掉。
      const rect = box.getBoundingClientRect();
      const below = window.innerHeight - rect.bottom - 14, above = rect.top - 14;
      const up = below < popup.offsetHeight && above > below;
      popup.style.maxHeight = Math.max(64,up ? above : below)+"px";
      popup.style.left = Math.max(8,Math.min(rect.right,window.innerWidth-8)-popup.offsetWidth)+"px";
      popup.style.top = (up ? rect.top-popup.offsetHeight-6 : rect.bottom+6)+"px";

      const minutes = popup.querySelector("#gs-minutes");
      const apply = popup.querySelector("[data-choice=apply]");
      function choose(value) {
        if (field) {
          close();
          if (value!=="edit") {
            field.value=value;
            field.dispatchEvent(new Event("input",{bubbles:true}));
          }
          field.focus();
          field.select();
          return;
        }
        const n = positive(value==="apply" ? minutes.value : value);
        if (!n && value!=="follow" && value!=="off") return;
        if (!id) {
          anchor.value = String(n);
          anchor.querySelector("span").textContent = interval(n);
          close(true);
          core.dialogs.error("");
          return;
        }
        close(true);
        const a=find(id);
        if (!a || state.readOnly || state.busy || state.sessionBusy || !state.active) return;
        if (value!=="off" && !window.GptSubscriptionView.authorized(a,Math.floor(Date.now()/1000))) return;
        save(id,n ? {mode:"custom",minutes:n} : {mode:value})
          .catch(()=>toast("无法保存刷新间隔，请核对授权后重试",true));
      }
      minutes?.addEventListener("input",()=>{
        apply.disabled = !positive(minutes.value);
        minutes.setAttribute("aria-invalid",String(apply.disabled));
      });
      popup.addEventListener("click",e=>{
        const button=e.target.closest("button[data-choice]");
        if (button && !button.disabled) choose(button.dataset.choice);
      });
      const outside = e=>{
        if (!popup.contains(e.target) && !anchor.contains(e.target)) close();
      };
      document.addEventListener("pointerdown",outside,{capture:true, signal});
      document.addEventListener("focusin",outside,{capture:true, signal});
      document.addEventListener("scroll",e=>{ if (!popup.contains(e.target)) close(); },{capture:true,signal});
      window.addEventListener("resize",()=>close(),{signal});
      document.addEventListener("keydown",e=>{
        if (e.isComposing) return;
        if (e.key==="Escape") {
          e.preventDefault();
          e.stopPropagation();
          close(true);
        } else if (minutes && e.target===minutes && e.key==="Enter") {
          e.preventDefault();
          if (!apply.disabled) choose("apply");
        } else if (["ArrowUp","ArrowDown"].includes(e.key)) {
          e.preventDefault();
          const all = Array.from(popup.querySelectorAll("button:enabled,input"));
          const i = all.indexOf(e.target);
          all[(i+(e.key==="ArrowUp" ? -1 : 1)+all.length)%all.length].focus();
        }
      },{capture:true,signal});
      (popup.querySelector("[aria-pressed=true]") || (minutes?.value ? minutes : popup.querySelector("button"))).focus({preventScroll:true});
    }
    return {open,close,sync,deferRow};
  }
  window.GptSubscriptionMenu = Object.freeze({presets,interval,positive,choices,limits,field,create});
})();
