"use strict";

const fs = require("node:fs");
const path = require("node:path");

const stableTag = /^v(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)$/;

function validate(version) {
  if (!stableTag.test("v" + version) || version.split(".").some(n => Number(n) > 65535)) {
    throw new Error("无效的 Windows 版本号：" + version);
  }
  return version;
}

function setVersion(root, version) {
  validate(version);
  const lockPath = path.join(root, "Cargo.lock");
  let lock = fs.readFileSync(lockPath, "utf8");
  for (const [dir, name] of [
    ["src-tauri", "gpt-refresh-fingerprint"],
    ["crates/guard-core", "gpt-refresh-core"],
  ]) {
    // 只替换指定的本地包，避免误改依赖项的版本。
    const entry = new RegExp('(\\[\\[?package\\]?\\]\\s+name = "' + name + '"\\s+version = )"[^"]+"');
    const update = text => {
      if (!entry.test(text)) throw new Error("缺少包版本：" + name);
      return text.replace(entry, '$1"' + version + '"');
    };
    const manifest = path.join(root, dir, "Cargo.toml");
    fs.writeFileSync(manifest, update(fs.readFileSync(manifest, "utf8")));
    lock = update(lock);
  }
  fs.writeFileSync(lockPath, lock);
  const config = path.join(root, "src-tauri/tauri.conf.json");
  const tauri = JSON.parse(fs.readFileSync(config, "utf8"));
  tauri.version = version;
  fs.writeFileSync(config, JSON.stringify(tauri, null, 2) + "\n");
}

if (require.main === module) setVersion(process.cwd(), process.env.VERSION);

module.exports = { stableTag, validate, setVersion };
