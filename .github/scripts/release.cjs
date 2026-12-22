"use strict";

const { createHash } = require("node:crypto");
const { readFileSync } = require("node:fs");
const { join } = require("node:path");
const { stableTag, validate } = require("./set-version.cjs");

const fileTypes = {
  "gpt-refresh-fingerprint-windows-x64.exe": "application/octet-stream",
  "gpt-refresh-fingerprint-windows-x64.zip": "application/zip",
  "SHA256SUMS.txt": "text/plain",
};
const files = Object.keys(fileTypes);

function compare(a, b) {
  const left = a.slice(1).split(".").map(Number);
  const right = b.slice(1).split(".").map(Number);
  return left[0] - right[0] || left[1] - right[1] || left[2] - right[2];
}

async function tagsFor(github, repo) {
  const tags = await github.paginate(github.rest.repos.listTags, { ...repo, per_page: 100 });
  return tags.filter(t => stableTag.test(t.name)).sort((a, b) => compare(b.name, a.name));
}

async function releaseFor(github, repo, tag) {
  // 按标签查询的接口看不到草稿。发布任务具备写权限，可从列表中恢复草稿。
  const releases = await github.paginate(github.rest.repos.listReleases, { ...repo, per_page: 100 });
  const matching = releases.filter(r => r.tag_name === tag);
  if (matching.length > 1) throw new Error(tag + " 存在多个发布记录，请检查草稿");
  return matching[0];
}

function complete(release) {
  if (!release || release.draft) return false;
  if (!files.every(name => release.assets.some(a => a.name === name && a.state === "uploaded" && a.size > 0))) {
    throw new Error(release.tag_name + " 已公开但附件不完整，停止自动覆盖");
  }
  return true;
}

async function plan(github, context, commit, manualVersion) {
  if (context.eventName === "workflow_dispatch") {
    const requested = manualVersion?.trim().replace(/^v/, "");
    return validate(requested || require("../../src-tauri/tauri.conf.json").version);
  }

  const tags = await tagsFor(github, context.repo);
  const explicit = context.ref.startsWith("refs/tags/");
  const tag = explicit ? context.ref.slice("refs/tags/".length)
    : tags.find(t => t.commit.sha === commit)?.name;
  if (tag) {
    const version = validate(tag.slice(1));
    if (tags.find(t => t.name === tag)?.commit.sha !== commit) {
      throw new Error(tag + " 不存在或已指向其他提交");
    }
    return complete(await releaseFor(github, context.repo, tag)) ? "" : version;
  }

  const [major, minor, patch] = (tags[0]?.name || "v0.0.0").slice(1).split(".");
  return validate([major, minor, Number(patch) + 1].join("."));
}

function readAssets(dir) {
  const assets = files.map(name => {
    const data = readFileSync(join(dir, name));
    if (!data.length) throw new Error(name + " 是空文件");
    const digest = "sha256:" + createHash("sha256").update(data).digest("hex");
    return { name, data, digest };
  });
  const expected = assets.slice(0, -1).map(a => a.digest.slice(7) + "  " + a.name).join("\n");
  if (assets.at(-1).data.toString("ascii").replaceAll("\r\n", "\n").trimEnd() !== expected) {
    throw new Error("SHA256SUMS.txt 与下载的产物不符");
  }
  return assets;
}

function matches(remote, local) {
  return remote?.state === "uploaded" && remote.size === local.data.length && remote.digest === local.digest;
}

async function publish(github, repo, commit, version, dir) {
  const tag = "v" + validate(version);
  const { repos, git } = github.rest;
  const tags = await tagsFor(github, repo);
  const existing = tags.find(t => t.name === tag);
  if (existing && existing.commit.sha !== commit) throw new Error(tag + " 已指向其他提交");
  let release = await releaseFor(github, repo, tag);
  if (release && (!existing || (release.draft && release.target_commitish !== commit))) {
    throw new Error(tag + " 的发布记录与本次提交不匹配");
  }
  if (complete(release)) return release.html_url;

  const assets = readAssets(dir);
  // 先锁定成功构建的提交。即使后续上传失败，重跑也能找回同一个版本。
  if (!existing) await git.createRef({ ...repo, ref: "refs/tags/" + tag, sha: commit });
  if (!release) {
    const result = await repos.createRelease({
      ...repo, tag_name: tag, target_commitish: commit, name: tag,
      draft: true, generate_release_notes: true,
    });
    release = result.data;
  }
  const params = { ...repo, release_id: release.id };
  for (const asset of assets) {
    const old = release.assets.find(a => a.name === asset.name);
    if (matches(old, asset)) continue;
    if (old) await repos.deleteReleaseAsset({ ...repo, asset_id: old.id });
    await repos.uploadReleaseAsset({
      ...params, name: asset.name, data: asset.data,
      headers: { "content-type": fileTypes[asset.name], "content-length": asset.data.length },
    });
  }
  const { data: uploaded } = await repos.listReleaseAssets(params);
  if (!assets.every(a => matches(uploaded.find(u => u.name === a.name), a))) {
    throw new Error("附件校验失败，已保留 " + tag + " 草稿");
  }

  // 上传过程中标签可能被手动移动，发布前重新核对。旧任务补发不能取代新版。
  const current = await tagsFor(github, repo);
  if (current.find(t => t.name === tag)?.commit.sha !== commit) {
    throw new Error(tag + " 标签发生变化，已停止发布");
  }
  let latest = current[0].name === tag;
  if (latest) {
    const previous = await repos.getLatestRelease(repo).catch(err => {
      if (err.status !== 404) throw err;
    });
    const base = previous?.data.tag_name;
    if (base && base !== tag) {
      const diff = await repos.compareCommitsWithBasehead({ ...repo, basehead: base + "..." + commit });
      if (diff.data.status === "behind") latest = false;
    }
  }
  const result = await repos.updateRelease({ ...params, draft: false, make_latest: String(latest) });
  return result.data.html_url;
}

module.exports = { plan, publish };
