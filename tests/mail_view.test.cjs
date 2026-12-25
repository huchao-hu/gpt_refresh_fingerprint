const test = require("node:test");
const assert = require("node:assert/strict");
const { readFileSync } = require("node:fs");
const { join } = require("node:path");
const vm = require("node:vm");

const context = vm.createContext({ window: {}, URL });
vm.runInContext(readFileSync(join(__dirname, "../ui/mail-view.js"), "utf8"), context);
const { imageResolver, hasExternal } = context.window.MailView;

test("正文按 CID 和 Content-Location 匹配原图，外链和脚本默认不加载", () => {
  const src = "data:image/png;base64,YWJj";
  const images = [{ cid: "Logo@example.test", location: "https://img.test/logo.png", src },
                  { cid: "Logo2", location: "banner.png", src }];
  for (const allow of [true,false]) {
    const resolve = imageResolver(images,allow);
    assert.equal(resolve("cid:logo%40example.test"),src);
    assert.equal(resolve("CID:%3CLogo@example.test%3E"),src);
    assert.equal(resolve("https://img.test/logo.png"),src);
    assert.equal(resolve("./banner.png"),src);
    assert.equal(resolve("https://img.test/other"),allow ? "https://img.test/other" : "");
    assert.equal(resolve("//img.test/other"),allow ? "https://img.test/other" : "");
    for (const value of ["data:image/svg+xml;base64,YWJj","http://img.test","file:///local","javascript:alert(1)",
                         "https://username:pw@img.test/","cid:%zz","tauri://localhost",""]) assert.equal(resolve(value),"");
  }
});

test("仅图片和 CSS 中可加载的外部资源提示确认", () => {
  assert.equal(hasExternal('<a href="https://example.test/">链接</a>'),false);
  assert.equal(hasExternal('<img src="cid:photo">'),false);
  assert.equal(hasExternal('<img src="https://example.test/icon.png">'),true);
  assert.equal(hasExternal("<style>td{background-image:url('//img.test/pic')}</style>"),true);
});

test("没有 CID 时按唯一附件名匹配本地图片，重名时不猜测", () => {
  const src = "data:image/png;base64,YWJj";
  const resolve = imageResolver([
    { name: "图 1.png", src }, { name: "same.png", src }, { name: "same.png", src },
  ], false);
  assert.equal(resolve("./%E5%9B%BE%201.png"), src);
  assert.equal(resolve("same.png"), "");
  assert.equal(resolve("https://example.test/图 1.png"), "");
});
