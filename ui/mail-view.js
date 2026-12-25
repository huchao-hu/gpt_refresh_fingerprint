// 来信永远不插入应用文档。template 不激活资源，输出只交给无权限的 srcdoc。
(() => {
  "use strict";
  const elements = new Set((
    "a abbr address article aside b bdi bdo big blockquote br caption center cite code col colgroup dd del details div dl dt " +
    "em figcaption figure font footer h1 h2 h3 h4 h5 h6 header hr i img ins kbd li main mark ol p picture pre q s samp section " +
    "small span strike strong style sub summary sup table tbody td tfoot th thead time tr tt u ul var wbr ruby rt rp"
  ).split(" "));
  const attributes = new Set((
    "align alt aria-label bgcolor border cellpadding cellspacing class color colspan dir face height hspace id lang " +
    "nowrap role rowspan size start style title valign vspace width"
  ).split(" "));
  const raster = /^data:image\/(?:png|jpe?g|gif|webp|bmp|avif|apng|x-icon);base64,[a-z0-9+/=\s]+$/i;

  function imageResolver(images, remote) {
    const sources = new Map();
    const names = new Map();
    for (const { cid, location, name, src } of images) {
      if (!raster.test(src)) continue;
      if (cid) sources.set("cid:" + cid.toLowerCase(), src);
      if (location) sources.set(location.replace(/^\.\//, ""), src);
      if (name) names.set(name, names.has(name) ? "" : src);
    }
    // 同一张内嵌图片可能被多次引用，限制展开后的总量。
    let remaining = 48 * 1024 * 1024;
    return value => {
      const url = value.trim();
      let key = url.replace(/^\.\//, "");
      if (/^cid:/i.test(key)) {
        try {
          key = "cid:" + decodeURIComponent(key.slice(4)).replace(/^<|>$/g, "").toLowerCase();
        } catch { return ""; }
      }
      let src = sources.get(key);
      if (!src && !/[\\/:]/.test(key)) {
        try { src = names.get(decodeURIComponent(key)); } catch { return ""; }
      }
      if (!src && raster.test(url)) src = url;
      if (!src && remote && /^(?:https:)?\/\//i.test(url)) {
        try {
          const target = new URL(url, "https://invalid.example");
          if (target.protocol === "https:" && !target.username && !target.password) src = target.href;
        } catch { return ""; }
      }
      if (!src || src.length > remaining) return "";
      remaining -= src.length;
      return src;
    };
  }

  function render(html, images, remote) {
    const resolve = imageResolver(images, remote);
    const css = value => /url\(/i.test(value) ? value.replace(/url\(\s*(['"]?)([^'"()\r\n]*)\1\s*\)/gi, (_, quote, path) => {
      const src = resolve(path);
      return src ? `url("${src.replace(/["<>\\]/g, encodeURIComponent)}")` : "none";
    }) : value;
    const template = document.createElement("template");
    template.innerHTML = html.replace(/<body(?=\s|>)/i, "<div").replace(/<\/body\s*>/i, "</div>");
    for (const node of template.content.querySelectorAll("*")) {
      const tag = node.localName;
      if (node.namespaceURI !== "http://www.w3.org/1999/xhtml" || !elements.has(tag)) {
        node.remove();
        continue;
      }
      // 长表格中多数单元格没有属性或只有排版样式。逐个校验标签，仅回写有变化的值。
      if (node.hasAttributes()) {
        for (const name of node.getAttributeNames()) {
          if (name === "style") {
            const style = node.getAttribute(name), safe = css(style);
            if (style !== safe) node.setAttribute(name, safe);
          } else if ((tag === "img" && name === "src") || name === "background") {
            const value = node.getAttribute(name), src = resolve(value);
            if (!src) node.removeAttribute(name);
            else if (src !== value) node.setAttribute(name, src);
          } else if (!attributes.has(name)) node.removeAttribute(name);
        }
      }
      if (tag === "style") {
        const style = node.textContent, safe = css(style);
        if (style !== safe) node.textContent = safe;
      }
      if (tag === "img") {
        if (!node.hasAttribute("src")) node.replaceWith(document.createTextNode(node.getAttribute("alt") || ""));
        else node.setAttribute("referrerpolicy", "no-referrer");
      }
    }
    const policy = `default-src 'none'; base-uri 'none'; form-action 'none'; style-src 'unsafe-inline'; img-src data:${remote ? " https:" : ""}`;
    return `<!doctype html><html><head><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="${policy}">
      <meta name="referrer" content="no-referrer"><style>
      *{scrollbar-width:none!important}::-webkit-scrollbar{display:none!important}
      body{margin:0;color:#202124;background:white;font:14px/1.5 Arial,sans-serif;overflow-wrap:anywhere}
      img{max-width:100%}pre{white-space:pre-wrap}a{color:#1967d2;text-decoration:underline}
      </style></head><body>${template.innerHTML}</body></html>`;
  }
  const hasExternal = html => /(?:\b(?:src|background)\s*=\s*|url\(\s*)['"]?\s*(?:https:)?\/\//i.test(html);
  window.MailView = { render, imageResolver, hasExternal };
})();
