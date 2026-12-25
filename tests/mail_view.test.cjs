const test = require("node:test");
const assert = require("node:assert/strict");
const { readFileSync } = require("node:fs");
const { join } = require("node:path");
const vm = require("node:vm");

const context = vm.createContext({ window: {}, URL });
vm.runInContext(readFileSync(join(__dirname, "../ui/mail-view.js"), "utf8"), context);
const { imageResolver, hasExternal } = context.window.MailView;

test("长原文不枚举无属性节点或回写不变样式，仍处理危险属性和内嵌图片", () => {
  let scans = 0, writes = 0;
  const element = (localName, attrs = {}) => ({
    localName, namespaceURI: "http://www.w3.org/1999/xhtml", attrs,
    hasAttributes: () => !!Object.keys(attrs).length,
    getAttributeNames() { scans++; return Object.keys(attrs); },
    getAttribute: name => attrs[name],
    hasAttribute: name => name in attrs,
    setAttribute(name, value) { writes++; attrs[name] = value; },
    removeAttribute(name) { delete attrs[name]; },
  });
  const cell = element("td", { style: "padding:4px", onclick: "bad()" });
  const image = element("img", { src: "cid:photo", onerror: "bad()" });
  const background = element("span", { style: "background:url(https://example.test/pixel)" });
  const rows = [...Array.from({ length: 2000 }, () => element("tr")), cell, image, background];
  const doc = { createElement: () => ({ content: { querySelectorAll: () => rows } }) };
  const src = "data:image/png;base64,YWJj";
  const view = { window: {}, document: doc, URL };
  vm.runInNewContext(readFileSync(join(__dirname, "../ui/mail-view.js"), "utf8"), view);
  view.window.MailView.render("", [{ cid: "photo", src }], false);
  assert.deepEqual(cell.attrs, { style: "padding:4px" });
  assert.deepEqual(image.attrs, { src, referrerpolicy: "no-referrer" });
  assert.deepEqual(background.attrs, { style: "background:none" });
  assert.equal(scans, 3);
  assert.equal(writes, 3);
});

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

test("独立的邮件 HTML 文档隐藏滚动条，保留滚动与资源隔离", () => {
  const doc = { createElement: () => ({ content: { querySelectorAll: () => [] } }) };
  const page = { window: {}, document: doc, URL };
  vm.runInNewContext(readFileSync(join(__dirname, "../ui/mail-view.js"), "utf8"), page);
  const html = page.window.MailView.render("<p>长邮件</p>", [], false);
  assert.match(html, /scrollbar-width:\s*none/);
  assert.doesNotMatch(html, /overflow:\s*hidden/);
  assert.match(html, /default-src 'none'/);
});
