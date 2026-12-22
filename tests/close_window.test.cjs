const test = require("node:test");
const assert = require("node:assert/strict");
const { readFileSync } = require("node:fs");
const { join } = require("node:path");
const vm = require("node:vm");

const source = readFileSync(join(__dirname, "../ui/close-window.js"), "utf8");

async function setup({ behavior = "ask", pending = false } = {}) {
  const calls = [];
  const nodes = {};
  const events = {};
  const document = {
    getElementById(id) {
      return nodes[id] ??= {
        addEventListener(name, fn) { this[name] = fn; },
        showModal() { assert(!this.open); this.open = true; },
        close() { this.open = false; },
      };
    },
  };
  const core = {
    async invoke(command, args) {
      if (command === "read_close_state") {
        const state = { behavior, pending };
        pending = false;
        return state;
      }
      calls.push([command, args.behavior ?? args.action]);
      if (command === "save_close_behavior") {
        await core.beforeSave?.();
        behavior = args.behavior;
      }
    },
  };
  const event = { async listen(name, fn) { events[name] = fn; } };
  vm.runInNewContext(source, { document, window: { __TAURI__: { core, event } } });
  await new Promise(resolve => setImmediate(resolve));
  const request = () => {
    pending = true;
    return events["guard-close-requested"]();
  };
  return { ...nodes, calls, core, request };
}

test("启动期间的关闭请求不会丢失，重复关闭不叠加，取消不保存", async () => {
  const ui = await setup({ pending: true });
  assert.equal(ui.closeDialog.open, true);
  ui.rememberClose.checked = true;
  await ui.request();
  assert.equal(ui.rememberClose.checked, true);
  ui.cancelClose.click();
  assert.equal(ui.closeDialog.open, false);
  assert.deepEqual(ui.calls, []);
  await ui.request();
  assert.equal(ui.rememberClose.checked, false);
  await ui.closeMinimize.click();
  assert.deepEqual(ui.calls, [["apply_close_action", "minimize"]]);
  assert.equal(ui.closeBehavior.value, "ask");
});

test("记住两种操作时先保存再执行，处理中不能重复提交或取消", async () => {
  for (const [button, action] of [["closeQuit", "quit"], ["closeMinimize", "minimize"]]) {
    const ui = await setup();
    assert(!ui.closeDialog.open);
    await ui.request();
    ui.rememberClose.checked = true;
    let finish;
    ui.core.beforeSave = () => new Promise(resolve => { finish = resolve; });
    const applying = ui[button].click();
    assert(ui.closeQuit.disabled && ui.closeMinimize.disabled);
    await ui.closeQuit.click();
    let blocked = false;
    ui.closeDialog.cancel({ preventDefault() { blocked = true; } });
    assert(blocked);
    assert.deepEqual(ui.calls, [["save_close_behavior", action]]);
    finish();
    await applying;
    assert.deepEqual(ui.calls, [["save_close_behavior", action], ["apply_close_action", action]]);
    assert.equal(ui.closeBehavior.value, action);
    assert.equal(ui.closeDialog.open, false);
  }
});

test("保存失败保留弹窗和原偏好，可取消勾选后重试", async () => {
  const ui = await setup({ pending: true });
  ui.core.beforeSave = () => { throw Error("写入失败"); };
  ui.rememberClose.checked = true;
  await ui.closeQuit.click();
  assert.deepEqual(ui.calls, [["save_close_behavior", "quit"]]);
  assert.match(ui.closeError.textContent, /写入失败/);
  assert(ui.closeDialog.open && !ui.closeQuit.disabled);
  assert.equal(ui.closeBehavior.value, "ask");
  ui.rememberClose.checked = false;
  await ui.closeMinimize.click();
  assert.deepEqual(ui.calls.at(-1), ["apply_close_action", "minimize"]);
});

test("通用设置可恢复每次询问，保存失败回滚且不执行关闭", async () => {
  const ui = await setup({ behavior: "quit" });
  assert.equal(ui.closeBehavior.value, "quit");
  ui.core.beforeSave = () => { throw Error("写入失败"); };
  ui.closeBehavior.value = "ask";
  await ui.closeBehavior.change();
  assert.equal(ui.closeBehavior.value, "quit");
  assert.match(ui.closeSettingError.textContent, /写入失败/);
  ui.core.beforeSave = null;
  ui.closeBehavior.value = "ask";
  await ui.closeBehavior.change();
  assert.equal(ui.closeBehavior.value, "ask");
  assert.equal(ui.closeSettingError.textContent, "");
  assert.deepEqual(ui.calls, [["save_close_behavior", "ask"], ["save_close_behavior", "ask"]]);
});
