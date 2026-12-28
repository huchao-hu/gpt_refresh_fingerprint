// 排序只保存各页的稳定标识，不改动后台快照、邮箱归属或实际档案。
(() => {
  "use strict";
  const keys = { accounts: "accountKey", retired: "folderName", mail_master: "id" };
  const validId = id => typeof id === "string" && id.length > 0;

  // 服务端将已移除项放在末尾。首次拖动前，按包含隐藏项的创建顺序还原其位置。
  function creationOrder(a, b) {
    return a.createdAt - b.createdAt || (a.id < b.id ? -1 : a.id > b.id ? 1 : 0);
  }

  class CardOrder {
    constructor(kind, read, save) {
      this.kind = kind;
      this.field = keys[kind];
      this.key = "cg_" + kind + "_order_v1";
      this.save = save;
      this.locked = null;
      let data;
      try { data = JSON.parse(read(this.key)); } catch { /* 旧配置或损坏的偏好按默认顺序展示。 */ }
      this.ids = Array.isArray(data?.ids) && data.ids.every(validId) ? [...new Set(data.ids)] : [];
      this.transition = validId(data?.transition) ? data.transition : "";
    }

    persist() {
      this.save(this.key, JSON.stringify({ ids: this.ids, transition: this.transition || undefined }));
    }

    isOlder(id) {
      if (!validId(id) || !this.transition || id === this.transition) return false;
      const [session, seq] = id.split(":");
      const [lastSession, lastSeq] = this.transition.split(":");
      return session === lastSession && Number(seq) < Number(lastSeq);
    }

    // 仅在收到新数据时合并。所有搜索、翻页和视图切换复用同一份投影。
    update(rows, change) {
      const byId = new Map();
      for (const row of rows) byId.set(row[this.field], row);
      const online = this.kind === "accounts" ? rows.filter(row => row.isOnline) : [];
      this.locked = online[0]?.accountKey ?? null;
      this.valid = online.length <= 1 && byId.size === rows.length && rows.every(row => validId(row[this.field]));
      if (!this.valid) {
        this.items = rows;
        return;
      }
      // 首次打开且无需调整时直接复用快照，拖动时才生成有序副本。
      const switched = this.locked && change?.current === this.locked &&
        validId(change.previous) && change.previous !== this.locked &&
        validId(change.id) && change.id !== this.transition && !this.isOlder(change.id);
      if (!this.ids.length && !switched && (!this.locked || rows[0].isOnline) &&
          !(this.kind === "mail_master" && rows.some(row => row.deletedAt))) {
        this.ids = Array.from(byId.keys());
        this.items = rows;
        return;
      }
      const keep = this.ids.filter(id => byId.has(id));
      const seen = new Set(keep);
      const added = rows.filter(row => !seen.has(row[this.field]));
      if (this.kind === "mail_master" && added.some(row => row.deletedAt) &&
          added.every(row => Number.isFinite(row.createdAt))) added.sort(creationOrder);
      const ids = added.map(row => row[this.field]);
      this.ids = this.kind === "retired" ? ids.concat(keep) : keep.concat(ids);

      // 只在后台确实切号时提升上一账号一次。第二位随后仍能手动移动。
      if (this.locked) {
        const first = [this.locked];
        if (switched && byId.has(change.previous)) first.push(change.previous);
        this.ids = first.concat(this.ids.filter(id => !first.includes(id)));
      }
      this.items = this.ids.map(id => byId.get(id));
      if (switched) {
        this.transition = change.id;
        this.persist();
      }
    }

    // 以当前页的可动项为准，只回填这些位置，隐藏项和其他页的次序不变。
    move(pageIds, from, to) {
      if (!this.valid || !this.items || from === to || from === this.locked || to === this.locked) return false;
      const slots = pageIds.filter(id => id !== this.locked);
      const start = slots.indexOf(from), end = slots.indexOf(to);
      if (start < 0 || end < 0) return false;
      const selected = new Set(slots);
      const onPage = row => selected.has(row[this.field]);
      const visible = this.items.filter(onPage);
      if (visible.length !== slots.length || visible.some((row, i) => row[this.field] !== slots[i])) return false;
      visible.splice(end, 0, visible.splice(start, 1)[0]);
      let index = 0;
      this.items = this.items.map(row => onPage(row) ? visible[index++] : row);
      this.ids = this.items.map(row => row[this.field]);
      this.persist();
      return true;
    }
  }
  window.CardOrder = CardOrder;
})();
