// 只负责页内拖动。页面决定排序范围、固定项、最终顺序和持久化。
(() => {
  "use strict";
  const controls = "button, a, input, select, textarea, label, summary, [contenteditable], [role=button], [data-mail]";
  const motion = { duration: 160, easing: "cubic-bezier(.2,.8,.2,1)" };

  function previewOf(source, rect) {
    const preview = source.cloneNode(true);
    // 浮层只保留画面，不能带入真实账号键、复制值、操作参数或重复的元素 ID。
    for (const el of [preview, ...preview.querySelectorAll("*")]) {
      for (const attr of el.getAttributeNames()) {
        if (/^(?:data-|aria-|id$|title$|name$|value$|href$|tabindex$)/i.test(attr)) el.removeAttribute(attr);
      }
    }
    preview.inert = true;
    preview.setAttribute("aria-hidden", "true");
    preview.classList.add("card-drag-preview");
    preview.style.width = rect.width + "px";
    preview.style.height = rect.height + "px";
    (source.closest("#panel-mail") || document.body).append(preview);
    return preview;
  }

  // 以拖动前的位置命中目标，避免让位动画或不等高的卡片改变命中结果。
  function measure(box, scroller, virtual, ids) {
    const scroll = scroller.scrollTop;
    if (!virtual) {
      return Array.from(box.children, card => {
        const r = card.getBoundingClientRect();
        return { left: r.left, top: r.top + scroll, width: r.width, height: r.height };
      });
    }
    // 房卡柜和作废档案库只挂载视口附近的等高行，不能按 DOM 序号计算整页位置。
    const first = box.firstElementChild;
    const rect = first.getBoundingClientRect();
    const style = getComputedStyle(box);
    const columns = style.display === "grid" ? style.gridTemplateColumns.split(" ").length : 1;
    const dx = rect.width + (parseFloat(style.columnGap) || 0);
    const dy = rect.height + (parseFloat(style.rowGap) || 0);
    const index = ids.indexOf(first.dataset.sortId);
    const left = rect.left - index % columns * dx;
    const top = rect.top + scroll - Math.floor(index / columns) * dy;
    return ids.map((_, i) => ({
      left: left + i % columns * dx, top: top + Math.floor(i / columns) * dy,
      width: rect.width, height: rect.height,
    }));
  }

  function hit(s, scroll) {
    const { x, y, bounds } = s;
    if (x < bounds.left || x > bounds.right || y < bounds.top || y > bounds.bottom) return s.from;
    // 间隙中选择最近的格子，最后一行的空白处、在线账号上松手则取消。
    let best = 12 * 12, to = s.from;
    for (let i = 0; i < s.slots.length; i++) {
      const r = s.slots[i];
      const dx = Math.max(r.left - x, 0, x - r.left - r.width);
      const dy = Math.max(r.top - y - scroll, 0, y + scroll - r.top - r.height);
      const distance = dx * dx + dy * dy;
      if (distance < best) {
        best = distance;
        to = i;
        if (!distance) break;
      }
    }
    return s.ids[to] === s.lock ? s.from : to;
  }

  function destination(i, from, to) {
    if (i === from) return to;
    if (from < i && i <= to) return i - 1;
    if (to <= i && i < from) return i + 1;
    return i;
  }

  function attach(box, { scroller, virtual, getIds, locked = () => null, commit }) {
    let drag = null;
    const animations = new Map();

    function stopMotion(detachedOnly = false) {
      for (const [animation, el] of animations) {
        if (detachedOnly && el.parentElement === box) continue;
        animation.cancel();
        animations.delete(animation);
      }
    }
    function positions(s) {
      if (!s.animate) return null;
      const result = new Map();
      for (const el of box.children) {
        const r = el.getBoundingClientRect();
        if (r.bottom >= s.bounds.top && r.top <= s.bounds.bottom) result.set(el.dataset.sortId, r);
      }
      return result;
    }
    function slide(before, except) {
      if (!before) return;
      const moves = [];
      for (const el of box.children) {
        const id = el.dataset.sortId, old = before.get(id);
        if (!old || id === except) continue;
        const r = el.getBoundingClientRect();
        const dx = old.left - r.left, dy = old.top - r.top;
        if (Math.abs(dx) + Math.abs(dy) > .5) moves.push({ el, dx, dy });
      }
      for (const { el, dx, dy } of moves) {
        const animation = el.animate([{ transform: `translate(${dx}px,${dy}px)` }, { transform: "none" }], motion);
        animations.set(animation, el);
        animation.onfinish = animation.oncancel = () => animations.delete(animation);
      }
    }

    function arrange(s, to) {
      const changed = to !== s.to;
      if (!changed && !s.dirty) return;
      const before = changed && positions(s);
      // 虚拟滚动可在目标不变时回收旧行，只撤销已移出列表的节点动画。
      stopMotion(!changed);
      for (const el of box.children) {
        const i = s.index.get(el.dataset.sortId);
        if (i == null) return cancel();
        const next = destination(i, s.from, to);
        if (!s.dirty && next === destination(i, s.from, s.to)) continue;
        el.classList.toggle("card-drag-origin", i === s.from);
        if (virtual) {
          const a = s.slots[i], b = s.slots[next];
          el.style.translate = i === next ? "" : `${b.left - a.left}px ${b.top - a.top}px`;
        } else {
          // 网格会按这一行中最高的邮箱重新分配行高。只调整样式，不交换真实节点。
          el.style.order = String(next);
        }
      }
      s.to = to;
      s.dirty = false;
      slide(before, s.ids[s.from]);
    }

    function frame(time) {
      const s = drag;
      s.frame = 0;
      const { x, y, bounds } = s;
      const elapsed = Math.max(1, Math.min(time - s.time, 32));
      s.time = time;
      const scroll = scroller.scrollTop;
      // 仅在当前滚动区内滚动，不触碰分页栏或切换页码。
      if (x >= bounds.left && x <= bounds.right && y >= bounds.top && y <= bounds.bottom) {
        const edge = Math.min(32, bounds.height / 4);
        const speed = Math.max(0, 1 - (bounds.bottom - y) / edge) - Math.max(0, 1 - (y - bounds.top) / edge);
        if (speed) scroller.scrollTop += speed * elapsed;
      }
      const top = scroller.scrollTop;
      if (top !== scroll) schedule();
      s.preview.style.translate = `${x - s.grabX}px ${y - s.grabY}px`;
      arrange(s, hit(s, top));
    }
    function schedule() {
      if (drag?.preview && !drag.frame) drag.frame = requestAnimationFrame(frame);
    }
    function scroll() {
      // 按下后尚未起拖时滚轮已移动原卡片，废弃旧的按下坐标。
      if (!drag.preview) cancel();
      else schedule();
    }
    function paint() {
      if (!drag?.preview) return;
      drag.dirty = true;
      schedule();
    }

    function samePage(s) {
      const ids = getIds();
      return s.lock === locked() && ids.length === s.ids.length && ids.every((id, i) => id === s.ids[i]);
    }
    function move(event) {
      const s = drag;
      if (event.pointerId !== s.pointer) return;
      if (event.buttons === 0) return cancel();
      if (!s.preview) {
        if (Math.hypot(event.clientX - s.x, event.clientY - s.y) < 6) return;
        if (!samePage(s) || s.source.parentElement !== box) return cancel();
        try { box.setPointerCapture(s.pointer); } catch { return cancel(); }
        stopMotion();
        s.bounds = scroller.getBoundingClientRect();
        s.slots = measure(box, scroller, virtual, s.ids);
        if (s.slots.length !== s.ids.length) return cancel();
        const r = s.source.getBoundingClientRect();
        s.grabX = s.x - r.left;
        s.grabY = s.y - r.top;
        s.animate = !matchMedia("(prefers-reduced-motion: reduce)").matches;
        s.time = performance.now() - 16;
        s.preview = previewOf(s.source, r);
        s.preview.style.translate = `${r.left}px ${r.top}px`;
        s.dirty = true;
        box.classList.add("card-drag-active");
      }
      event.preventDefault();
      s.x = event.clientX;
      s.y = event.clientY;
      schedule();
    }
    function finish(s, to, animate) {
      drag = null;
      s.events.abort();
      if (s.frame) cancelAnimationFrame(s.frame);
      if (box.hasPointerCapture(s.pointer)) box.releasePointerCapture(s.pointer);
      if (!s.preview) return;
      const before = animate && positions(s);
      const id = s.ids[s.from];
      // 松手可能比下一次绘制更早，落位从真实指针位置开始。
      if (before) before.set(id, { left: s.x - s.grabX, top: s.y - s.grabY });
      stopMotion();
      s.preview.remove();
      box.classList.remove("card-drag-active");
      for (const el of box.children) {
        el.classList.remove("card-drag-origin");
        if (virtual) el.style.translate = "";
        else el.style.order = "";
      }
      if (to !== s.from) commit(id, s.ids[to]);
      slide(before);
    }
    function cancel() {
      if (drag) finish(drag, drag.from, false);
      stopMotion();
    }
    function release(event) {
      const s = drag;
      if (event.pointerId !== s.pointer) return;
      if (event.type !== "pointerup" || !s.preview || !samePage(s)) return cancel();
      event.preventDefault();
      s.x = event.clientX;
      s.y = event.clientY;
      finish(s, hit(s, scroller.scrollTop), true);
    }
    function escape(event) {
      if (event.key !== "Escape") return;
      event.preventDefault();
      finish(drag, drag.from, true);
    }
    function start(event) {
      if (drag || event.button !== 0 || !event.isPrimary || event.pointerType === "touch" || event.defaultPrevented) return;
      const target = event.target, source = target.closest("[data-sort-id]");
      if (!source || source.parentElement !== box || target.closest(controls) ||
          getComputedStyle(target).userSelect === "text" || window.getSelection()?.isCollapsed === false) return;
      const ids = [...getIds()], lock = locked(), from = ids.indexOf(source.dataset.sortId);
      if (from < 0 || ids[from] === lock || ids.length - Number(ids.includes(lock)) < 2) return;
      const index = new Map(ids.map((id, i) => [id, i]));
      if (index.size !== ids.length) return;
      const events = new AbortController();
      drag = { source, ids, index, lock, from, to: from, events,
        pointer: event.pointerId, x: event.clientX, y: event.clientY };
      const opts = { signal: events.signal };
      window.addEventListener("pointermove", move, opts);
      window.addEventListener("pointerup", release, opts);
      window.addEventListener("pointercancel", release, opts);
      box.addEventListener("lostpointercapture", release, opts);
      window.addEventListener("keydown", escape, opts);
      window.addEventListener("blur", cancel, opts);
      window.addEventListener("resize", cancel, opts);
      document.addEventListener("visibilitychange", cancel, opts);
      document.addEventListener("focusin", e => {
        if (e.target.closest?.("dialog[open]")) cancel();
      }, opts);
      scroller.addEventListener("scroll", scroll, opts);
    }
    box.addEventListener("pointerdown", start);
    return {
      get active() { return !!drag?.preview; },
      paint, cancel,
      destroy() {
        cancel();
        box.removeEventListener("pointerdown", start);
      },
    };
  }
  window.CardDrag = Object.freeze({ attach });
})();
