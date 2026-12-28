// node --test tests/card_drag.test.cjs
const test = require("node:test");
const assert = require("node:assert/strict");
const vm = require("node:vm");
const { readFileSync } = require("node:fs");
const { join } = require("node:path");
const source = readFileSync(join(__dirname, "../ui/card-drag.js"), "utf8");

function target() {
  const handlers = new Map();
  return {
    handlers,
    addEventListener(name, fn, { signal } = {}) {
      assert.ok(!handlers.has(name), "重复绑定 " + name);
      handlers.set(name, fn);
      signal?.addEventListener("abort", () => handlers.delete(name), { once: true });
    },
    removeEventListener(name, fn) {
      if (handlers.get(name) === fn) handlers.delete(name);
    },
    send(name, args) {
      handlers.get(name)?.({ type: name, isPrimary: true, pointerId: 1, button: 0, preventDefault() {}, ...args });
    },
  };
}

function fixture({ virtual = false, reduced = true } = {}) {
  const commits = [], frames = new Map(), ghosts = new Set(), motion = new Set();
  const ids = Array.from("ABCDEFGH");
  const window = { ...target(), getSelection: () => ({ isCollapsed: true }) };
  const document = { ...target(), body: { append: el => ghosts.add(el) } };
  let next = 0, time = 0, lock = "A", captured = false;
  const rect = (left, top, width, height) => ({ left, top, width, height, right: left + width, bottom: top + height });
  function classes() {
    const list = new Set();
    list.remove = list.delete;
    list.toggle = (name, yes) => yes ? list.add(name) : list.delete(name);
    return list;
  }
  const box = {
    ...target(), classList: classes(), scrollTop: 0,
    setPointerCapture() { captured = true; }, releasePointerCapture() { captured = false; },
    hasPointerCapture: () => captured,
    get firstElementChild() { return this.children[0]; },
    getBoundingClientRect: () => rect(0, 0, 210, 240),
  };
  const scroller = virtual ? { ...target(), scrollTop: 0, getBoundingClientRect: box.getBoundingClientRect } : box;
  const makeGhost = () => ({
    style: {}, attrs: new Set(["class", "id", "data-sort-id", "data-copy-raw", "data-mail", "title",
      "aria-label", "aria-description", "aria-labelledby", "href", "tabindex", "value"]),
    classList: classes(), querySelectorAll() { return this.children || []; },
    getAttributeNames() { return [...this.attrs]; }, removeAttribute(k) { this.attrs.delete(k); },
    setAttribute(k) { this.attrs.add(k); }, remove() { ghosts.delete(this); },
    getBoundingClientRect() { return rect(0, 0, 100, 90); },
  });
  function mount(first = 0, end = ids.length) {
    for (const old of box.children || []) old.parentElement = null;
    box.children = ids.slice(first, end).map((id, index) => {
      const i = first + index;
      return {
        style: {}, classList: classes(), dataset: { sortId: id }, parentElement: box,
        closest(sel) { return sel === "[data-sort-id]" ? this : null; },
        cloneNode() { return { ...makeGhost(), children: [makeGhost()] }; },
        getBoundingClientRect() {
          if (virtual) {
            const [dx, dy] = (this.style.translate || "0 0").split(" ").map(parseFloat);
            return rect(i % 2 * 110 + dx, Math.floor(i / 2) * 100 - scroller.scrollTop + dy, 100, 90);
          }
          const slot = this.style.order === "" || this.style.order === undefined ? i : +this.style.order;
          return rect(0, slot * 60 + (slot > 1 ? 50 : 0) - box.scrollTop, 210, slot === 1 ? 100 : 50);
        },
        animate() {
          const animation = { cancel() { motion.delete(this); } };
          motion.add(animation);
          return animation;
        },
      };
    });
  }
  mount(0, virtual ? 6 : ids.length);
  vm.runInNewContext(source, {
    window, document, AbortController, performance: { now: () => time }, matchMedia: () => ({ matches: reduced }),
    getComputedStyle: el => el === box
      ? { display: "grid", gridTemplateColumns: "100px 100px", columnGap: "10px", rowGap: "10px" } : el.style,
    requestAnimationFrame(fn) { frames.set(++next, fn); return next; },
    cancelAnimationFrame: id => frames.delete(id),
  });
  const api = window.CardDrag.attach(box, {
    scroller, virtual, getIds: () => ids, locked: () => lock, commit: (from, to) => commits.push([from, to]),
  });
  const point = (clientX, clientY) => ({ clientX, clientY });
  return {
    window, document, box, scroller, api, frames, ghosts, commits, ids, motion, mount,
    lock(id) { lock = id; },
    start(target = box.children[1], args) {
      box.send("pointerdown", { target, ...point(150, virtual ? 40 : 100), ...args });
    },
    move(x, y) { window.send("pointermove", point(x, y)); },
    drop(x, y) { window.send("pointerup", point(x, y)); },
    frame() {
      const callbacks = [...frames.values()];
      frames.clear();
      time += 16;
      for (const fn of callbacks) fn(time);
    },
    clean() {
      assert.equal(captured, false);
      assert.equal(frames.size + ghosts.size + window.handlers.size + document.handlers.size, 0);
      assert.ok(!scroller.handlers.has("scroll"));
      assert.ok(!box.handlers.has("lostpointercapture"));
      assert.equal(box.classList.size, 0);
      assert.ok(box.children.every(el => !el.style.order && !el.style.translate && !el.classList.size));
    },
  };
}

test("在线卡不能拖走或被挤占，按钮、选中文本、触屏滚动和微小抖动不触发排序", () => {
  const f = fixture();
  const [online, item] = f.box.children;
  f.start(online);
  f.start({ closest: sel => sel === "[data-sort-id]" ? item : {} });
  f.start(item, { pointerType: "touch" });
  item.style.userSelect = "text";
  f.start(item);
  item.style.userSelect = "none";
  f.clean();
  f.start();
  f.move(150, 105);
  assert.equal(f.ghosts.size, 0);
  f.drop(150, 105);
  f.start();
  f.move(150, 25);
  f.frame();
  f.drop(150, 25);
  f.clean();
  assert.deepEqual(f.commits, []);
});

test("异高主邮箱仅预览让位，多次移动合并成一帧，松手后提交一次并清除临时属性", () => {
  const f = fixture();
  f.start();
  f.move(156, 100);
  assert.equal(f.ghosts.size, 1);
  const [preview] = f.ghosts;
  assert.ok(preview.inert);
  assert.deepEqual([...preview.attrs], ["class", "aria-hidden"]);
  assert.deepEqual([...preview.children[0].attrs], ["class"]);
  for (let i = 0; i < 100; i++) f.move(150, 100 + i);
  assert.equal(f.frames.size, 1);
  f.frame();
  assert.deepEqual(f.box.children.slice(0, 4).map(el => el.style.order), ["0", "2", "1", "3"]);
  assert.equal(f.commits.length, 0);
  assert.equal(f.motion.size, 0);
  f.drop(150, 199);
  f.clean();
  assert.deepEqual(f.commits, [["B", "C"]]);
});

test("尚未起拖即松开、指针中断或窗口失焦，不误提交也不截获下一次点击", () => {
  const f = fixture();
  for (const interrupt of [
    () => f.drop(150, 100), () => f.window.send("pointercancel"),
    () => f.window.send("blur"), () => f.window.send("keydown", { key: "Escape" }),
    () => f.window.send("pointermove", { buttons: 0, clientX: 150, clientY: 200 }),
    () => f.scroller.send("scroll"),
  ]) {
    f.start();
    f.move(153, 104);
    interrupt();
    f.move(150, 200);
    f.drop(150, 200);
    f.clean();
    assert.deepEqual(f.commits, []);
  }
  f.start();
  f.move(150, 200);
  f.drop(150, 200);
  assert.deepEqual(f.commits, [["B", "C"]]);
});

test("仅进入上下 32px 范围才滚动，指针离开滚动区立即停止", () => {
  const f = fixture({ virtual: true });
  f.start();
  for (const y of [32, 208]) {
    f.move(150, y);
    f.frame();
    assert.equal(f.scroller.scrollTop, 0);
    assert.equal(f.frames.size, 0);
  }
  f.move(150, 224);
  f.frame();
  assert.ok(f.scroller.scrollTop > 0);
  const last = f.scroller.scrollTop;
  f.move(150, 241);
  f.frame();
  assert.equal(f.frames.size, 0);
  assert.equal(f.scroller.scrollTop, last);
  f.move(150, 16);
  f.frame();
  assert.ok(f.scroller.scrollTop < last);
  f.api.cancel();
  f.clean();
});

test("在滚动后的非首行起拖，虚拟行重挂时清除旧动画，拖动中断不提交", () => {
  const f = fixture({ virtual: true, reduced: false });
  f.mount(2, 8);
  f.scroller.scrollTop = 100;
  f.start(); // D 的页内序号为 3，当前挂载序号为 1。
  f.move(150, 130);
  f.frame();
  assert.equal(f.box.children[3].style.translate, "-110px 0px");
  assert.ok(f.motion.size > 0);
  f.mount(2, 8);
  f.api.paint();
  f.frame();
  assert.equal(f.box.children[3].style.translate, "-110px 0px");
  assert.equal(f.motion.size, 0);
  f.window.send("pointercancel");
  f.drop(150, 130);
  assert.deepEqual(f.commits, []);
  f.clean();
});

test("虚拟列表边缘滚动卸载原卡，按整页账号标识定位，松手以最新坐标为准", () => {
  const f = fixture({ virtual: true, reduced: false });
  f.start();
  f.move(150, 225);
  f.frame();
  assert.ok(f.scroller.scrollTop > 0 && f.frames.size === 1);
  assert.ok(f.motion.size > 0);
  f.scroller.scrollTop = 200;
  f.mount(2, 8);
  f.api.paint();
  f.move(150, 130);
  f.frame();
  assert.equal(f.box.children.at(-1).style.translate, "-110px 0px");
  f.drop(30, 130);
  assert.deepEqual(f.commits, [["B", "G"]]);
  f.clean();
  f.api.destroy();
  assert.equal(f.motion.size + f.box.handlers.size, 0);
});

test("切号、页内顺序变化、离开和中断都取消，重复启动不累积监听、浮层或动画", () => {
  const f = fixture();
  const interrupt = [
    () => f.window.send("keydown", { key: "Escape" }), () => f.window.send("blur"),
    () => f.document.send("visibilitychange"), () => f.window.send("resize"),
    () => f.window.send("pointercancel"), () => f.box.send("lostpointercapture"),
    () => f.document.send("focusin", { target: { closest: selector => selector === "dialog[open]" } }),
    () => f.api.cancel(), () => f.drop(-1, 200),
    () => { f.lock("D"); f.drop(150, 200); f.lock("A"); },
    () => { f.ids.reverse(); f.drop(150, 200); f.ids.reverse(); },
  ];
  for (let i = 0; i < 100; i++) {
    f.start();
    f.move(150, 200);
    f.frame();
    interrupt[i % interrupt.length]();
    f.clean();
  }
  f.start();
  f.move(150, 200);
  f.api.destroy();
  f.clean();
  assert.deepEqual(f.commits, []);
  assert.equal(f.box.handlers.size, 0);
});
