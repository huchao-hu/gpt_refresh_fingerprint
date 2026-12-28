const test = require("node:test");
const assert = require("node:assert/strict");
const { readFileSync } = require("node:fs");
const { join } = require("node:path");
const vm = require("node:vm");

const source = ["card-order.js", "app.js"].map(name => readFileSync(join(__dirname, "../ui", name), "utf8")).join("\n");

function toolbar() {
  const requests = [], messages = [];
  const page = vm.createContext({
    localStorage: { getItem: () => null },
    document: { addEventListener() {} },
    window: { __TAURI__: { core: {
      invoke(...args) {
        return new Promise((resolve, reject) => requests.push({ args, resolve, reject }));
      },
    } } },
  });
  vm.runInContext(source, page);
  page.showToast = (message, kind = "ok") => messages.push({ message, kind });
  const button = {
    disabled: false,
    setAttribute(key, value) { this[key] = value; },
    removeAttribute(key) { delete this[key]; },
  };
  const click = () => page.openCodexApp({ currentTarget: button });
  return { page, button, click, requests, messages };
}

test("顶部只发一次无参数打开请求，面板当前账号变化也不触发其他命令", async () => {
  const { page, button, click, requests, messages } = toolbar();
  vm.runInContext('uiState.snapshot = { accounts: [{ accountKey: "A", isOnline: true }] }', page);
  const pending = click();
  assert.equal(button.disabled, true);
  assert.equal(button["aria-busy"], "true");
  vm.runInContext('uiState.snapshot = { accounts: [{ accountKey: "B", isOnline: true }] }', page);
  await click();
  assert.equal(requests.length, 1);
  assert.deepEqual(requests[0].args, ["launch_codex_app_cmd"]);
  assert.deepEqual(messages, []);
  requests[0].resolve("foreground");
  await pending;
  assert.equal(requests.length, 1);
  assert.deepEqual(messages, [{ message: "已打开 Codex App", kind: "ok" }]);
  assert.equal(vm.runInContext("uiState.snapshot.accounts[0].accountKey", page), "B");
  assert.equal(button.disabled, false);
  assert.equal(button["aria-busy"], undefined);
});

test("未确认窗口在前台时不提示成功，也不自动重试", async () => {
  for (const [result, expected] of [
    ["background", /任务栏/],
    ["noWindow", /未找到可显示的窗口/],
    ["unconfirmed", /尚未确认/],
  ]) {
    const { button, click, requests, messages } = toolbar();
    const pending = click();
    requests[0].resolve(result);
    await pending;
    assert.equal(requests.length, 1);
    assert.equal(messages[0].kind, "info");
    assert.match(messages[0].message, expected);
    assert.equal(button.disabled, false);
  }
});

test("打开失败后按钮可用，等待用户下一次点击", async () => {
  const { button, click, requests, messages } = toolbar();
  const pending = click();
  requests[0].reject("未找到 Codex App");
  await pending;
  assert.deepEqual(messages, [{ message: "未找到 Codex App", kind: "err" }]);
  assert.equal(button.disabled, false);
  assert.equal(button["aria-busy"], undefined);
  assert.equal(requests.length, 1);
  const retry = click();
  assert.deepEqual(requests[1].args, ["launch_codex_app_cmd"]);
  requests[1].resolve("foreground");
  await retry;
  assert.equal(messages[1].kind, "ok");
});
