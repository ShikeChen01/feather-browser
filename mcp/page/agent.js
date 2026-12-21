/*
 * In-page helper for feather-mcp-server.
 *
 * The server evaluates this file inside the page through CDP Runtime.evaluate.
 * It installs window.__fmcp once per document; after that the server calls
 * window.__fmcp.call(name, args), which always returns a JSON string.
 *
 * Plain ES5 on purpose so nothing here depends on a build step.
 *
 * The server scrolls before measuring and verifies pointer targets with a
 * real hover (see probe) before dispatching pointer clicks.
 */
(function () {
  var VERSION = 13;
  if (window.__fmcp && window.__fmcp.v === VERSION) return "ok";

  var S = {
    v: VERSION,
    next: 1,
    byRef: {},
    ids: typeof WeakMap === "function" ? new WeakMap() : null,
    frameOf: typeof WeakMap === "function" ? new WeakMap() : null,
    pending: {},
    nextPending: 1,
    /* Tells one loaded document from the next, even at the same address. */
    doc: String(new Date().getTime()) + "-" + String(Math.random()).slice(2, 10),
    hover: null,
    hoverOn: false,
    hoverWins: []
  };

  var SKIP = { SCRIPT: 1, STYLE: 1, NOSCRIPT: 1, TEMPLATE: 1, HEAD: 1, META: 1, LINK: 1, TITLE: 1, BASE: 1, PARAM: 1, SOURCE: 1, TRACK: 1, OPTION: 1, OPTGROUP: 1, DATALIST: 1 };
  var BLOCK = { ADDRESS: 1, ARTICLE: 1, ASIDE: 1, BLOCKQUOTE: 1, BODY: 1, CAPTION: 1, DD: 1, DETAILS: 1, DIALOG: 1, DIV: 1, DL: 1, DT: 1, FIELDSET: 1, FIGCAPTION: 1, FIGURE: 1, FOOTER: 1, FORM: 1, H1: 1, H2: 1, H3: 1, H4: 1, H5: 1, H6: 1, HEADER: 1, HR: 1, HTML: 1, LEGEND: 1, LI: 1, MAIN: 1, NAV: 1, OL: 1, P: 1, SECTION: 1, SUMMARY: 1, TABLE: 1, TBODY: 1, TFOOT: 1, THEAD: 1, TR: 1, UL: 1 };
  var LANDMARK_TAG = { NAV: "navigation", MAIN: "main", HEADER: "banner", FOOTER: "contentinfo", ASIDE: "complementary", FORM: "form", DIALOG: "dialog" };
  var LANDMARK_ROLE = { navigation: 1, main: 1, banner: 1, contentinfo: 1, complementary: 1, search: 1, form: 1, dialog: 1, alertdialog: 1, alert: 1 };
  var ACTION_ROLE = { button: 1, link: 1, checkbox: 1, radio: 1, tab: 1, menuitem: 1, menuitemcheckbox: 1, menuitemradio: 1, option: 1, "switch": 1, combobox: 1, textbox: 1, searchbox: 1, slider: 1, spinbutton: 1, treeitem: 1 };
  var BUTTON_INPUT = { button: 1, submit: 1, reset: 1, image: 1 };
  var TOGGLE = { checkbox: 1, radio: 1, "switch": 1, menuitemcheckbox: 1, menuitemradio: 1 };
  var MAX_LABEL = 100;

  function norm(s) {
    return String(s === null || s === undefined ? "" : s).replace(/\s+/g, " ").replace(/^ | $/g, "");
  }
  function clip(s, n) {
    s = norm(s);
    return s.length > n ? s.slice(0, n - 1) + "\u2026" : s;
  }
  function attr(el, name) {
    if (!el || !el.getAttribute) return "";
    var v = el.getAttribute(name);
    return v === null || v === undefined ? "" : String(v);
  }
  function tagOf(el) {
    return String((el && (el.tagName || el.nodeName)) || "").toUpperCase();
  }
  function bracketSafe(s) {
    return String(s).replace(/\[/g, "(").replace(/\]/g, ")");
  }

  /*
   * Style reads are the one costly thing this file does, so each helper call
   * gets a time allowance for them. Once it is used up, only an element's own
   * attributes say whether it is hidden; the result then carries styleLimited
   * so the caller can say that hidden parts may have slipped through.
   */
  var STYLE_ALLOWANCE_MS = 3000;
  var budget = { until: 0, reads: 0, spent: false };

  function isHidden(el, tag) {
    if (el.hasAttribute && el.hasAttribute("hidden")) return true;
    if (attr(el, "aria-hidden").toLowerCase() === "true") return true;
    if (tag === "INPUT" && attr(el, "type").toLowerCase() === "hidden") return true;
    if (!budget.spent && (++budget.reads & 15) === 0 && new Date().getTime() > budget.until) budget.spent = true;
    if (budget.spent) return /(^|;)\s*(display\s*:\s*none|visibility\s*:\s*(hidden|collapse))/i.test(attr(el, "style"));
    try {
      var w = ownerWin(el);
      var cs = w && w.getComputedStyle ? w.getComputedStyle(el) : (window.getComputedStyle ? window.getComputedStyle(el) : null);
      if (cs && (cs.display === "none" || cs.visibility === "hidden" || cs.visibility === "collapse")) return true;
    } catch (e) { /* treat as visible */ }
    return false;
  }

  /*
   * While a CSS animation is running, Feather restyles the whole page for
   * every getComputedStyle or getBoundingClientRect: one pulsing dot on a
   * large page made each read take 70 ms, and a page outline half a minute.
   * So running animations are held still for the length of one helper call
   * and released before it returns, from where they stopped.
   */
  function holdAnimations() {
    var held = [];
    try {
      var all = document.getAnimations ? document.getAnimations() : [];
      for (var i = 0; i < all.length; i++) {
        if (all[i].playState === "running") {
          all[i].pause();
          held.push(all[i]);
        }
      }
    } catch (e) { /* no animations API: nothing to hold */ }
    return held;
  }
  function releaseAnimations(held) {
    for (var i = 0; i < held.length; i++) {
      try { held[i].play(); } catch (e) { /* ignore */ }
    }
  }

  /* What an element is to an agent: a control kind, or "" for plain content. */
  function kindOf(el, tag) {
    var role = attr(el, "role").toLowerCase().replace(/^\s+|\s+$/g, "");
    if (tag === "A") {
      if (el.hasAttribute && el.hasAttribute("href")) return role && ACTION_ROLE[role] ? role : "link";
    } else if (tag === "BUTTON") {
      return role && ACTION_ROLE[role] ? role : "button";
    } else if (tag === "INPUT") {
      var t = (attr(el, "type") || "text").toLowerCase();
      if (BUTTON_INPUT[t]) return "button";
      if (t === "checkbox") return role === "switch" ? "switch" : "checkbox";
      if (t === "radio") return "radio";
      if (t === "file") return "file";
      if (t === "range") return "slider";
      return "textbox";
    } else if (tag === "TEXTAREA") {
      return "textbox";
    } else if (tag === "SELECT") {
      return "select";
    } else if (tag === "SUMMARY") {
      return "button";
    }
    if (role && ACTION_ROLE[role]) return role;
    var ce = attr(el, "contenteditable").toLowerCase();
    if (el.hasAttribute && el.hasAttribute("contenteditable") && ce !== "false") return "textbox";
    if (el.hasAttribute && el.hasAttribute("onclick")) return "clickable";
    if (el.hasAttribute && el.hasAttribute("tabindex") && tag !== "BODY" && tag !== "HTML") {
      var ti = parseInt(attr(el, "tabindex"), 10);
      if (!isNaN(ti) && ti >= 0) return "clickable";
    }
    return "";
  }

  function textOfIds(ids, doc) {
    var d = doc || document;
    var parts = String(ids).split(/\s+/), out = [];
    for (var i = 0; i < parts.length; i++) {
      if (!parts[i]) continue;
      var n = d.getElementById ? d.getElementById(parts[i]) : null;
      if (n) out.push(norm(n.textContent));
    }
    return out.join(" ");
  }

  function labelFor(el, tag, kind) {
    var doc = (el && el.ownerDocument) || document;
    var v = norm(attr(el, "aria-label"));
    if (v) return clip(v, MAX_LABEL);
    v = attr(el, "aria-labelledby");
    if (v) {
      v = textOfIds(v, doc);
      if (v) return clip(v, MAX_LABEL);
    }
    if (tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT") {
      if (tag === "INPUT" && BUTTON_INPUT[(attr(el, "type") || "").toLowerCase()]) {
        v = norm(el.value || attr(el, "value") || attr(el, "alt") || attr(el, "title"));
        return clip(v || (attr(el, "type") || "button"), MAX_LABEL);
      }
      var id = attr(el, "id");
      if (id) {
        try {
          var labels = doc.getElementsByTagName("label");
          for (var i = 0; i < labels.length; i++) {
            if (attr(labels[i], "for") === id) {
              v = norm(labels[i].textContent);
              if (v) return clip(v, MAX_LABEL);
            }
          }
        } catch (e) { /* ignore */ }
      }
      var p = el.parentNode, hops = 0;
      while (p && hops < 4) {
        if (tagOf(p) === "LABEL") {
          v = norm(p.textContent);
          if (v) return clip(v, MAX_LABEL);
        }
        p = p.parentNode;
        hops++;
      }
      v = norm(attr(el, "placeholder") || attr(el, "title") || attr(el, "name") || attr(el, "id"));
      return clip(v, MAX_LABEL);
    }
    v = norm(el.textContent);
    if (v) return clip(v, MAX_LABEL);
    try {
      var img = el.querySelector ? el.querySelector("img[alt], svg[aria-label], [title]") : null;
      if (img) {
        v = norm(attr(img, "alt") || attr(img, "aria-label") || attr(img, "title"));
        if (v) return clip(v, MAX_LABEL);
      }
    } catch (e2) { /* ignore */ }
    v = norm(attr(el, "title") || attr(el, "value") || attr(el, "name"));
    if (v) return clip(v, MAX_LABEL);
    if (kind === "link") {
      v = attr(el, "href").replace(/[?#].*$/, "").replace(/\/+$/, "");
      v = v.slice(v.lastIndexOf("/") + 1);
      if (v) return clip(v, MAX_LABEL);
    }
    return "";
  }

  function setFrameOwner(el, frame) {
    if (!el || !frame) return;
    if (S.frameOf) S.frameOf.set(el, frame);
    else { try { el.__fmcpFrame = frame; } catch (e) { /* ignore */ } }
  }
  function frameOwnerOf(el) {
    if (!el) return null;
    if (S.frameOf) return S.frameOf.get(el) || null;
    return el.__fmcpFrame || null;
  }
  function ownerWin(el) {
    try { return (el && el.ownerDocument && el.ownerDocument.defaultView) || window; } catch (e) { return window; }
  }
  function safeFrameDoc(frame) {
    try {
      var d = frame.contentDocument || (frame.contentWindow && frame.contentWindow.document) || null;
      return d && (d.body || d.documentElement) ? d : null;
    } catch (e) { return null; }
  }
  function sameOriginFrames() {
    var list = [], els = [];
    try { els = document.querySelectorAll("iframe, frame"); } catch (e) { return list; }
    for (var i = 0; i < els.length; i++) {
      var d = safeFrameDoc(els[i]);
      if (d) list.push({ frame: els[i], doc: d });
    }
    return list;
  }

  function isAttached(el) {
    if (!el) return false;
    var f = frameOwnerOf(el);
    if (f && !isAttached(f)) return false;
    if (typeof el.isConnected === "boolean") return el.isConnected;
    try {
      var doc = el.ownerDocument || document;
      return doc.documentElement ? doc.documentElement.contains(el) : true;
    } catch (e) { return true; }
  }

  function refFor(el) {
    var id = S.ids ? S.ids.get(el) : el.__fmcpRef;
    if (!id) {
      id = "e" + S.next++;
      if (S.ids) S.ids.set(el, id);
      else { try { el.__fmcpRef = id; } catch (e) { /* ignore */ } }
    }
    S.byRef[id] = el;
    return id;
  }

  /* Forget refs whose elements have left the page, so the table cannot grow without bound. */
  function pruneRefs() {
    var keep = {};
    for (var id in S.byRef) {
      if (Object.prototype.hasOwnProperty.call(S.byRef, id) && isAttached(S.byRef[id])) keep[id] = S.byRef[id];
    }
    S.byRef = keep;
  }

  function currentValue(el, tag) {
    if (tag === "SELECT") {
      try {
        var idx = el.selectedIndex;
        if (idx >= 0 && el.options && el.options[idx]) return norm(el.options[idx].textContent || el.options[idx].value);
      } catch (e) { /* ignore */ }
      return norm(el.value);
    }
    if (tag === "INPUT" || tag === "TEXTAREA") {
      var v = el.value === undefined || el.value === null ? attr(el, "value") : String(el.value);
      if (tag === "INPUT" && (attr(el, "type") || "").toLowerCase() === "password") {
        return v ? "\u2022\u2022\u2022\u2022" : "";
      }
      return v;
    }
    return norm(el.textContent);
  }

  function isChecked(el) {
    if (el.checked === true) return true;
    var a = attr(el, "aria-checked").toLowerCase();
    if (a === "true") return true;
    return attr(el, "aria-selected").toLowerCase() === "true" || attr(el, "aria-pressed").toLowerCase() === "true";
  }
  function isDisabled(el) {
    return el.disabled === true || attr(el, "aria-disabled").toLowerCase() === "true";
  }

  /* One control, described for an agent. */
  function describe(el) {
    var tag = tagOf(el), kind = kindOf(el, tag) || "element";
    var d = { ref: refFor(el), kind: kind, label: labelFor(el, tag, kind), tag: tag.toLowerCase() };
    if (kind === "textbox" || kind === "select" || kind === "slider" || kind === "spinbutton" || kind === "combobox" || kind === "searchbox") {
      d.value = clip(currentValue(el, tag), 200);
      if (tag === "INPUT") {
        var t = (attr(el, "type") || "text").toLowerCase();
        if (t !== "text") d.type = t;
      }
    }
    if (TOGGLE[kind] || kind === "tab" || kind === "option") d.checked = isChecked(el);
    if (isDisabled(el)) d.disabled = true;
    if (kind === "link") {
      try { d.href = String(el.href || attr(el, "href")); } catch (e) { d.href = attr(el, "href"); }
    }
    if (kind === "select") {
      var opts = [];
      try {
        for (var i = 0; i < el.options.length && i < 30; i++) opts.push(clip(el.options[i].textContent || el.options[i].value, 60));
        if (el.options.length > 30) opts.push("\u2026 " + (el.options.length - 30) + " more");
      } catch (e2) { /* ignore */ }
      d.options = opts;
    }
    return d;
  }

  function summary(d) {
    var s = d.kind + ' "' + d.label + '"';
    if (d.value !== undefined && d.value !== "") s += ' = "' + d.value + '"';
    if (d.checked === true) s += " (checked)";
    if (d.disabled) s += " (disabled)";
    return s;
  }

  /* Inline marker used in the page outline, e.g. [Sign in](e4). */
  function token(d) {
    var label = bracketSafe(d.label || "");
    var body;
    if (d.kind === "link") {
      body = label || "link";
    } else {
      var k = d.type ? d.kind + "(" + d.type + ")" : d.kind;
      body = k + (label ? ": " + label : "");
      if (d.value !== undefined && d.value !== "") body += ' = "' + bracketSafe(d.value) + '"';
      if (d.checked === true) body += " (checked)";
      else if (d.checked === false && TOGGLE[d.kind]) body += " (unchecked)";
    }
    if (d.disabled) body += " (disabled)";
    return "[" + body + "](" + d.ref + ")";
  }

  function hasNestedControls(el) {
    try {
      return !!(el.querySelector && el.querySelector("a[href], button, input, select, textarea"));
    } catch (e) {
      return false;
    }
  }

  function pageInfo() {
    var de = document.documentElement || {};
    var body = document.body || {};
    return {
      title: String(document.title || ""),
      url: String(location.href),
      doc: S.doc,
      readyState: String(document.readyState || ""),
      scrollX: Math.round(window.scrollX || window.pageXOffset || 0),
      scrollY: Math.round(window.scrollY || window.pageYOffset || 0),
      scrollHeight: Math.round(Math.max(de.scrollHeight || 0, body.scrollHeight || 0)),
      scrollWidth: Math.round(Math.max(de.scrollWidth || 0, body.scrollWidth || 0)),
      viewportWidth: Math.round(window.innerWidth || de.clientWidth || 0),
      viewportHeight: Math.round(window.innerHeight || de.clientHeight || 0)
    };
  }

  /*
   * Page outline: readable text in document order, with every control marked
   * inline as [label](eN). Iterative walk; never recurses.
   */
  function snapshot(args) {
    args = args || {};
    var maxElements = args.maxElements || 30000;
    var maxChars = args.maxChars || 400000;
    var root = document.body || document.documentElement;
    if (args.selector) {
      try { root = document.querySelector(args.selector); } catch (e) { return { error: "invalid_selector", message: "Invalid CSS selector: " + args.selector }; }
      if (!root) return { error: "no_match", message: "No element matches selector " + args.selector };
    }
    if (!root) return { error: "no_document", message: "The page has no document yet." };
    pruneRefs();
    var lines = [], controls = [], buf = "", chars = 0, visited = 0, truncated = false;
    var listDepth = 0, rows = [], prefixNext = "", tokenEnd = -1;

    function emit(line) {
      if (!line) return;
      lines.push(line);
      chars += line.length + 1;
    }
    function rowLine(row) {
      if (row.cell) { row.cells.push(row.cell); row.cell = ""; }
      var kept = [];
      for (var i = 0; i < row.cells.length; i++) if (row.cells[i]) kept.push(row.cells[i]);
      row.cells = [];
      return kept.length ? "| " + kept.join(" | ") + " |" : "";
    }
    /* Adds a control's marker; two markers with nothing between them get a space. */
    function addToken(tok) {
      if (buf.length === tokenEnd) buf += " ";
      buf += tok;
      tokenEnd = buf.length;
    }
    function flush() {
      var t = norm(buf);
      buf = "";
      tokenEnd = -1;
      if (!t) return;
      if (rows.length) {
        var row = rows[rows.length - 1];
        row.cell += (row.cell ? " " : "") + prefixNext + t;
      } else {
        emit(prefixNext + t);
      }
      prefixNext = "";
    }

    var stack = [{ n: root, close: false, frame: null }];
    while (stack.length) {
      if (visited > maxElements || chars > maxChars) { truncated = true; break; }
      var item = stack.pop(), node = item.n, curFrame = item.frame || null;
      if (item.close) {
        var ctag = item.tag;
        if (ctag === "TD" || ctag === "TH") {
          flush();
          if (rows.length) { var cr = rows[rows.length - 1]; cr.cells.push(cr.cell); cr.cell = ""; }
        } else if (ctag === "TR") {
          flush();
          var done = rows.pop();
          if (done) emit(rowLine(done));
        } else if (ctag === "UL" || ctag === "OL") {
          flush();
          listDepth = listDepth > 0 ? listDepth - 1 : 0;
        } else if (/^H[1-6]$/.test(ctag)) {
          var ht = norm(buf);
          buf = "";
          tokenEnd = -1;
          prefixNext = "";
          if (ht) emit(new Array(Number(ctag.charAt(1)) + 1).join("#") + " " + ht);
        } else {
          flush();
        }
        continue;
      }
      var nt = node.nodeType;
      if (nt === 3) {
        buf += String(node.nodeValue || node.textContent || "");
        continue;
      }
      if (nt !== 1) continue;
      if (curFrame) setFrameOwner(node, curFrame);
      visited++;
      var tag = tagOf(node);
      if (SKIP[tag]) continue;
      if (node !== root && isHidden(node, tag)) continue;
      if (tag === "BR") { flush(); continue; }
      if (tag === "HR") { flush(); emit("---"); continue; }
      if (tag === "IMG") {
        var alt = norm(attr(node, "alt"));
        if (alt) buf += " ![" + bracketSafe(clip(alt, 80)) + "] ";
        continue;
      }
      if (tag === "SVG" || tag === "CANVAS" || tag === "VIDEO" || tag === "AUDIO" || tag === "OBJECT" || tag === "EMBED" || tag === "MATH") {
        var al = norm(attr(node, "aria-label") || attr(node, "title"));
        if (al) buf += " ![" + bracketSafe(clip(al, 80)) + "] ";
        continue;
      }
      if (tag === "IFRAME" || tag === "FRAME") {
        flush();
        var fdoc = safeFrameDoc(node);
        var flabel = clip(attr(node, "title") || (fdoc && fdoc.title) || attr(node, "src") || "embedded frame", 160);
        if (fdoc && !curFrame) {
          emit("--- iframe: " + flabel + " ---");
          stack.push({ n: node, close: true, tag: "IFRAME", frame: null });
          stack.push({ n: fdoc.body || fdoc.documentElement, close: false, frame: node });
        } else {
          emit("[iframe: " + flabel + "] (cross-origin contents not included)");
        }
        continue;
      }
      if (tag === "PRE") {
        flush();
        var code = String(node.textContent || "").replace(/\r/g, "");
        if (code.length > 4000) code = code.slice(0, 4000) + "\n\u2026 (" + (code.length - 4000) + " more characters)";
        if (norm(code)) emit("```\n" + code.replace(/\n+$/, "") + "\n```");
        continue;
      }

      var kind = kindOf(node, tag);
      if (kind) {
        var d = describe(node);
        controls.push(d);
        addToken(token(d));
        if (!(kind === "clickable" && hasNestedControls(node))) continue;
      }

      var isBlock = !!BLOCK[tag];
      var role = attr(node, "role").toLowerCase();
      var landmark = LANDMARK_TAG[tag] || (LANDMARK_ROLE[role] ? role : "");
      if (isBlock || landmark || tag === "TD" || tag === "TH") flush();
      if (tag === "TR") {
        /* A row inside a row is a layout table: finish what the outer row has so far, then start afresh. */
        if (rows.length) emit(rowLine(rows[rows.length - 1]));
        rows.push({ cells: [], cell: "" });
      }
      if (landmark && node !== root) {
        if (rows.length) emit(rowLine(rows[rows.length - 1]));
        var lname = norm(attr(node, "aria-label"));
        emit("--- " + landmark + (lname ? ": " + clip(lname, 80) : "") + " ---");
      }
      if (tag === "UL" || tag === "OL") listDepth++;
      if (tag === "LI") prefixNext = new Array(listDepth > 1 ? listDepth : 1).join("  ") + "- ";
      if (tag === "BLOCKQUOTE") prefixNext = "> ";
      if (tag === "DD") prefixNext = "  ";

      if (isBlock || tag === "TD" || tag === "TH") stack.push({ n: node, close: true, tag: tag, frame: curFrame });
      var kids = node.childNodes;
      if (kids) for (var i = kids.length - 1; i >= 0; i--) stack.push({ n: kids[i], close: false, frame: curFrame });
    }
    flush();
    while (rows.length) emit(rowLine(rows.pop()));

    var out = pageInfo();
    out.lines = lines;
    out.controls = controls;
    out.truncated = truncated;
    out.styleLimited = budget.spent;
    return out;
  }

  function contains(list, item) {
    for (var i = 0; i < list.length; i++) if (list[i] === item) return true;
    return false;
  }

  /* The form field a <label> belongs to, if any. */
  function fieldOf(label) {
    var field = null;
    try { field = label.control || null; } catch (e) { /* ignore */ }
    if (!field) {
      var id = attr(label, "for");
      if (id) field = document.getElementById(id);
    }
    if (!field) {
      try { field = label.querySelector("input, select, textarea, button"); } catch (e2) { /* ignore */ }
    }
    return field || null;
  }

  /* Finds the element a tool call points at: {ref} | {selector} | {label}. */
  function resolve(target) {
    target = target || {};
    if (target.ref) {
      var el = S.byRef[String(target.ref)];
      if (!el) return { error: "unknown_ref", message: "No element has ref " + target.ref + " on this page." };
      if (!isAttached(el)) return { error: "stale_ref", message: "The element with ref " + target.ref + " is no longer on the page." };
      return { el: el };
    }
    if (target.selector) {
      var found;
      try { found = document.querySelector(String(target.selector)); } catch (e) { return { error: "invalid_selector", message: "Invalid CSS selector: " + target.selector }; }
      if (!found) {
        var frames = sameOriginFrames();
        for (var fi = 0; fi < frames.length; fi++) {
          try { found = frames[fi].doc.querySelector(String(target.selector)); } catch (e0) { found = null; }
          if (found) { setFrameOwner(found, frames[fi].frame); break; }
        }
      }
      if (!found) return { error: "no_match", message: "No element matches selector " + target.selector };
      return { el: found };
    }
    if (target.label) {
      var want = norm(target.label).toLowerCase();
      var exact = [], partial = [];
      var scopes = [{ doc: document, frame: null }].concat(sameOriginFrames());
      for (var si = 0; si < scopes.length; si++) {
        var sc = scopes[si], all = [];
        try { all = sc.doc.querySelectorAll("a[href], button, input, select, textarea, summary, [role], [onclick], [tabindex], [contenteditable], label"); } catch (e2) { all = []; }
        for (var i = 0; i < all.length; i++) {
          var c = all[i], ctag = tagOf(c), ck = kindOf(c, ctag);
          if (!ck && ctag !== "LABEL") continue;
          if (isHidden(c, ctag)) continue;
          var lab = (ctag === "LABEL" ? norm(c.textContent) : labelFor(c, ctag, ck)).toLowerCase();
          if (!lab) continue;
          if (ctag === "LABEL") {
            /* A label stands for its field, unless the field is hidden behind a styled stand-in: then the label is the thing to press. */
            var field = fieldOf(c);
            if (field && !isHidden(field, tagOf(field))) c = field;
          }
          if (sc.frame) setFrameOwner(c, sc.frame);
          var into = lab === want ? exact : lab.indexOf(want) >= 0 ? partial : null;
          if (into && !contains(into, c)) into.push(c);
        }
      }
      var pool = exact.length ? exact : partial;
      if (!pool.length) return { error: "no_match", message: 'No link, button or field is labelled "' + target.label + '".' };
      return { el: pool[0], matches: pool.length };
    }
    return { error: "no_target", message: "Give one of ref, selector or label." };
  }

  function boxOf(el) {
    var r = null;
    try {
      /* A link that wraps over two lines has a bounding box whose centre can miss it: prefer its first line box. */
      var rects = el.getClientRects ? el.getClientRects() : null;
      if (rects && rects.length > 1 && rects[0].width > 0 && rects[0].height > 0) r = rects[0];
    } catch (e) { /* ignore */ }
    try { if (!r) r = el.getBoundingClientRect(); } catch (e2) { /* ignore */ }
    if (!r) return { left: 0, top: 0, width: 0, height: 0 };
    var left = Number(r.left) || 0, top = Number(r.top) || 0;
    var f = frameOwnerOf(el);
    if (f) {
      try {
        var fr = f.getBoundingClientRect();
        left += Number(fr.left) || 0;
        top += Number(fr.top) || 0;
      } catch (e3) { /* ignore */ }
    }
    return { left: left, top: top, width: Number(r.width) || 0, height: Number(r.height) || 0 };
  }

  function watchHover(el) {
    S.hover = null;
    if (!S.hoverOn) {
      S.hoverOn = true;
      try { window.addEventListener("mousemove", function (e) { S.hover = e.target || null; }, true); } catch (e) { /* ignore */ }
    }
    var w = ownerWin(el);
    if (w && w !== window && !contains(S.hoverWins, w)) {
      S.hoverWins.push(w);
      try { w.addEventListener("mousemove", function (e) { S.hover = e.target || null; }, true); } catch (e2) { /* ignore */ }
    }
  }

  function labelAbove(node) {
    for (var hops = 0; node && hops < 6; hops++, node = node.parentNode) if (tagOf(node) === "LABEL") return node;
    return null;
  }

  /*
   * After the server has moved the real pointer to where locate() put the
   * target: did the engine find the target there? This is the engine's own
   * hit test, so it holds even when script geometry and paint disagree.
   */
  function probe(args) {
    var res = resolve(args);
    if (res.error) return res;
    var el = res.el, top = S.hover;
    S.hover = null;
    var out = { hit: false };
    if (!top) return out;
    if (top.nodeType === 3) top = top.parentNode;
    if (top === el || (el.contains && el.contains(top))) { out.hit = true; return out; }
    var label = labelAbove(top);
    if (label && fieldOf(label) === el) { out.hit = true; return out; }
    out.under = tagOf(top).toLowerCase() + (attr(top, "id") ? "#" + attr(top, "id") : "");
    return out;
  }

  /* Where script geometry puts the target right now. Also arms the hover probe. */
  function locate(args) {
    var res = resolve(args);
    if (res.error) return res;
    var el = res.el;
    var vw = window.innerWidth || 0, vh = window.innerHeight || 0;
    var r = boxOf(el);
    var x = r.left + r.width / 2, y = r.top + r.height / 2;
    var out = { desc: summary(describe(el)), ref: refFor(el), x: x, y: y, width: r.width, height: r.height, viewportWidth: vw, viewportHeight: vh, matches: res.matches };
    out.sized = r.width > 0 && r.height > 0;
    out.inView = out.sized && x >= 1 && y >= 1 && x <= vw - 1 && y <= vh - 1;
    if (isDisabled(el)) out.disabled = true;
    watchHover(el);
    return out;
  }

  function fire(el, type) {
    try {
      var ev;
      if (typeof Event === "function") ev = new Event(type, { bubbles: true, cancelable: true });
      else { ev = document.createEvent("Event"); ev.initEvent(type, true, true); }
      el.dispatchEvent(ev);
    } catch (e) { /* ignore */ }
  }

  function setValue(el, value) {
    var tag = tagOf(el);
    if (tag === "INPUT" || tag === "TEXTAREA") {
      var done = false;
      try {
        /* The prototype setter, so frameworks that wrap the instance property still see the change. */
        var proto = tag === "INPUT" ? window.HTMLInputElement && window.HTMLInputElement.prototype : window.HTMLTextAreaElement && window.HTMLTextAreaElement.prototype;
        var desc = proto && Object.getOwnPropertyDescriptor ? Object.getOwnPropertyDescriptor(proto, "value") : null;
        if (desc && desc.set) { desc.set.call(el, value); done = true; }
      } catch (e) { /* fall through */ }
      if (!done) el.value = value;
    } else {
      el.textContent = value;
    }
  }

  function rawValue(el) {
    var tag = tagOf(el);
    if (tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT") return String(el.value === undefined || el.value === null ? "" : el.value);
    return String(el.textContent || "");
  }

  function mouse(el, type, ctor, init) {
    try {
      var E = window[ctor] || window.MouseEvent;
      el.dispatchEvent(new E(type, init));
    } catch (e) { /* the engine lacks this event type: skip it */ }
  }

  /*
   * A click delivered to exactly this element from script, for targets the
   * real pointer cannot be trusted to reach. Sends the press sequence pages
   * listen for, then click() for the default action (follow the link, submit
   * the form, tick the box).
   */
  function jsClick(args) {
    var res = resolve(args);
    if (res.error) return res;
    var el = res.el, times = args.double ? 2 : 1;
    /* Measured with animations held; released again before any of the page's own handlers run. */
    var held = holdAnimations(), r = boxOf(el);
    releaseAnimations(held);
    var init = { bubbles: true, cancelable: true, view: window, button: 0, buttons: 1, clientX: r.left + r.width / 2, clientY: r.top + r.height / 2, detail: 1, pointerId: 1, pointerType: "mouse", isPrimary: true };
    try {
      for (var n = 1; n <= times; n++) {
        init.detail = n;
        init.buttons = 1;
        mouse(el, "pointerdown", "PointerEvent", init);
        mouse(el, "mousedown", "MouseEvent", init);
        try { if (el.focus && document.activeElement !== el) el.focus(); } catch (e0) { /* ignore */ }
        init.buttons = 0;
        mouse(el, "pointerup", "PointerEvent", init);
        mouse(el, "mouseup", "MouseEvent", init);
        if (el.click) el.click();
        else mouse(el, "click", "MouseEvent", init);
      }
      if (times === 2) mouse(el, "dblclick", "MouseEvent", init);
    } catch (e) {
      return { error: "click_failed", message: String(e && e.message || e) };
    }
    /* The engine says nothing when a page opened this way fails to load, so tell the server where a link was meant to lead. */
    var out = { ok: true, doc: S.doc };
    for (var hops = 0, a = el; a && hops < 6; hops++, a = a.parentNode) {
      if (tagOf(a) !== "A" || !a.hasAttribute || !a.hasAttribute("href")) continue;
      var href = "";
      try { href = String(a.href || ""); } catch (e1) { /* ignore */ }
      if (/^https?:\/\//i.test(href) && href.replace(/#.*$/, "") !== String(location.href).replace(/#.*$/, "")) out.href = href;
      break;
    }
    return out;
  }

  /* Focuses a field (and optionally empties it) ahead of typed input. */
  function prepareInput(args) {
    var res = resolve(args);
    if (res.error) return res;
    var el = res.el, tag = tagOf(el), kind = kindOf(el, tag);
    if (kind !== "textbox" && kind !== "searchbox" && kind !== "combobox" && kind !== "spinbutton") {
      return { error: "not_editable", message: summary(describe(el)) + " is not a text field." };
    }
    if (isDisabled(el) || el.readOnly === true) return { error: "not_editable", message: summary(describe(el)) + " is disabled or read-only." };
    /* probe: only answer whether text can go here, before anything is clicked or focused. */
    if (args.probe) return { ok: true, focused: document.activeElement === el, before: rawValue(el) };
    try { if (document.activeElement !== el && el.focus) el.focus(); } catch (e) { /* ignore */ }
    if (args.clear && rawValue(el) !== "") {
      setValue(el, "");
      fire(el, "input");
    } else if (!args.clear && el.setSelectionRange) {
      try {
        var len = rawValue(el).length;
        el.setSelectionRange(len, len);
      } catch (e2) { /* non-selectable input types */ }
    }
    return { ok: true, focused: document.activeElement === el, before: rawValue(el) };
  }

  /* Reads a field back; sets it directly when typed input did not land. */
  function finishInput(args) {
    var res = resolve(args);
    if (res.error) return res;
    var el = res.el, now = rawValue(el), forced = false;
    if (now !== args.expected) {
      setValue(el, args.expected);
      fire(el, "input");
      now = rawValue(el);
      forced = true;
    }
    fire(el, "change");
    return { ok: now === args.expected, forced: forced, desc: summary(describe(el)) };
  }

  function selectOption(args) {
    var res = resolve(args);
    if (res.error) return res;
    var el = res.el;
    if (tagOf(el) !== "SELECT") return { error: "not_select", message: summary(describe(el)) + " is not a <select> list." };
    if (isDisabled(el)) return { error: "not_select", message: summary(describe(el)) + " is disabled." };
    var opts = el.options || [], pick = -1, i;
    var wantText = args.option === undefined || args.option === null ? "" : norm(args.option).toLowerCase();
    if (typeof args.index === "number") pick = args.index;
    if (pick < 0 && wantText) for (i = 0; i < opts.length; i++) if (norm(opts[i].textContent).toLowerCase() === wantText) { pick = i; break; }
    if (pick < 0 && args.option !== undefined) for (i = 0; i < opts.length; i++) if (String(opts[i].value) === String(args.option)) { pick = i; break; }
    if (pick < 0 && wantText) for (i = 0; i < opts.length; i++) if (norm(opts[i].textContent).toLowerCase().indexOf(wantText) >= 0) { pick = i; break; }
    if (pick < 0 || pick >= opts.length) {
      var names = [];
      for (i = 0; i < opts.length && i < 40; i++) names.push(clip(opts[i].textContent || opts[i].value, 60));
      return { error: "no_option", message: "No such option. Available: " + names.join(" | ") };
    }
    el.selectedIndex = pick;
    try { opts[pick].selected = true; } catch (e2) { /* ignore */ }
    fire(el, "input");
    fire(el, "change");
    return { ok: true, desc: summary(describe(el)) };
  }

  function describeControl(args) {
    var res = resolve(args);
    if (res.error) return res;
    var el = res.el, tag = tagOf(el), kind = kindOf(el, tag) || "element";
    var d = describe(el);
    return {
      ok: true,
      ref: d.ref,
      kind: kind,
      tag: tag.toLowerCase(),
      type: tag === "INPUT" ? (attr(el, "type") || "text").toLowerCase() : "",
      desc: summary(d),
      checked: !!d.checked,
      disabled: !!d.disabled,
      multiple: !!(el.multiple || (el.hasAttribute && el.hasAttribute("multiple")))
    };
  }

  function setChecked(args) {
    var res = resolve(args);
    if (res.error) return res;
    var el = res.el, tag = tagOf(el), kind = kindOf(el, tag);
    if (!TOGGLE[kind]) return { error: "not_toggle", message: summary(describe(el)) + " is not a checkbox, radio or switch." };
    if (isDisabled(el)) return { error: "not_toggle", message: summary(describe(el)) + " is disabled." };
    var want = !!args.checked;
    var before = isChecked(el);
    if (before !== want) {
      if (tag === "INPUT") {
        el.checked = want;
        fire(el, "input");
        fire(el, "change");
      } else {
        if (el.click) el.click();
        else fire(el, "click");
      }
    }
    return { ok: true, changed: before !== want, checked: isChecked(el), desc: summary(describe(el)) };
  }

  function jsHover(args) {
    var res = resolve(args);
    if (res.error) return res;
    var el = res.el, w = ownerWin(el);
    var held = holdAnimations(), r = boxOf(el);
    releaseAnimations(held);
    var init = { bubbles: true, cancelable: true, view: w, clientX: r.left + r.width / 2, clientY: r.top + r.height / 2, pointerId: 1, pointerType: "mouse", isPrimary: true };
    mouse(el, "pointerover", "PointerEvent", init);
    mouse(el, "mouseover", "MouseEvent", init);
    var noBubble = { bubbles: false, cancelable: false, view: w, clientX: init.clientX, clientY: init.clientY, pointerId: 1, pointerType: "mouse", isPrimary: true };
    mouse(el, "pointerenter", "PointerEvent", noBubble);
    mouse(el, "mouseenter", "MouseEvent", noBubble);
    mouse(el, "mousemove", "MouseEvent", init);
    return { ok: true, desc: summary(describe(el)), ref: refFor(el) };
  }

  function makeDataTransfer() {
    var store = {};
    return {
      dropEffect: "move",
      effectAllowed: "all",
      files: [],
      types: [],
      setData: function (type, val) {
        var k = String(type || "text/plain");
        store[k] = String(val === undefined || val === null ? "" : val);
        if (!contains(this.types, k)) this.types.push(k);
      },
      getData: function (type) {
        var k = String(type || "text/plain");
        return Object.prototype.hasOwnProperty.call(store, k) ? store[k] : "";
      },
      clearData: function (type) {
        if (type === undefined) { store = {}; this.types = []; return; }
        var k = String(type);
        delete store[k];
        var next = [];
        for (var i = 0; i < this.types.length; i++) if (this.types[i] !== k) next.push(this.types[i]);
        this.types = next;
      }
    };
  }

  function dispatchDrag(el, type, dt, x, y) {
    try {
      var w = ownerWin(el);
      var ev;
      if (typeof w.DragEvent === "function") {
        ev = new w.DragEvent(type, { bubbles: true, cancelable: true, clientX: x, clientY: y });
      } else if (typeof w.MouseEvent === "function") {
        ev = new w.MouseEvent(type, { bubbles: true, cancelable: true, clientX: x, clientY: y });
      } else {
        ev = new Event(type, { bubbles: true, cancelable: true });
      }
      try { Object.defineProperty(ev, "dataTransfer", { value: dt, configurable: true }); } catch (e0) { try { ev.dataTransfer = dt; } catch (e1) { /* ignore */ } }
      el.dispatchEvent(ev);
    } catch (e) { /* ignore */ }
  }

  function jsDrag(args) {
    var srcRes = resolve({ ref: args.sourceRef });
    if (srcRes.error) return srcRes;
    var dstRes = resolve({ ref: args.targetRef });
    if (dstRes.error) return dstRes;
    var src = srcRes.el, dst = dstRes.el;
    var held = holdAnimations(), sr = boxOf(src), dr = boxOf(dst);
    releaseAnimations(held);
    var sx = sr.left + sr.width / 2, sy = sr.top + sr.height / 2;
    var dx = dr.left + dr.width / 2, dy = dr.top + dr.height / 2;
    if (args.syntheticPointer) {
      var w = ownerWin(src);
      mouse(src, "pointerdown", "PointerEvent", { bubbles: true, cancelable: true, view: w, button: 0, buttons: 1, clientX: sx, clientY: sy, pointerId: 1, pointerType: "mouse", isPrimary: true });
      mouse(src, "mousedown", "MouseEvent", { bubbles: true, cancelable: true, view: w, button: 0, buttons: 1, clientX: sx, clientY: sy });
      mouse(dst, "pointermove", "PointerEvent", { bubbles: true, cancelable: true, view: w, button: 0, buttons: 1, clientX: dx, clientY: dy, pointerId: 1, pointerType: "mouse", isPrimary: true });
      mouse(dst, "mousemove", "MouseEvent", { bubbles: true, cancelable: true, view: w, button: 0, buttons: 1, clientX: dx, clientY: dy });
    }
    var dt = makeDataTransfer();
    dispatchDrag(src, "dragstart", dt, sx, sy);
    dispatchDrag(dst, "dragenter", dt, dx, dy);
    dispatchDrag(dst, "dragover", dt, dx, dy);
    dispatchDrag(dst, "drop", dt, dx, dy);
    dispatchDrag(src, "dragend", dt, dx, dy);
    if (args.syntheticPointer) {
      var w2 = ownerWin(dst);
      mouse(dst, "pointerup", "PointerEvent", { bubbles: true, cancelable: true, view: w2, button: 0, buttons: 0, clientX: dx, clientY: dy, pointerId: 1, pointerType: "mouse", isPrimary: true });
      mouse(dst, "mouseup", "MouseEvent", { bubbles: true, cancelable: true, view: w2, button: 0, buttons: 0, clientX: dx, clientY: dy });
    }
    return { ok: true, sourceDesc: summary(describe(src)), targetDesc: summary(describe(dst)) };
  }

  function decodeBase64Bytes(b64) {
    var bin = typeof atob === "function" ? atob(b64) : "";
    var arr = new Uint8Array(bin.length);
    for (var i = 0; i < bin.length; i++) arr[i] = bin.charCodeAt(i);
    return arr;
  }

  function setFiles(args) {
    var res = resolve(args.target || args);
    if (res.error) return res;
    var el = res.el, tag = tagOf(el);
    if (tag !== "INPUT" || (attr(el, "type") || "").toLowerCase() !== "file") {
      return { error: "not_file_input", message: summary(describe(el)) + ' is not an <input type="file"> element.' };
    }
    if (isDisabled(el)) return { error: "not_file_input", message: summary(describe(el)) + " is disabled." };
    var incoming = args.files || [];
    if (incoming.length > 1 && !el.multiple && !(el.hasAttribute && el.hasAttribute("multiple"))) {
      return { error: "single_file_only", message: summary(describe(el)) + " accepts only one file (missing multiple attribute)." };
    }
    var w = ownerWin(el);
    var FileCtor = w.File || window.File;
    var list = [], names = [];
    for (var i = 0; i < incoming.length; i++) {
      var f = incoming[i];
      var bytes = decodeBase64Bytes(String(f.base64 || ""));
      var mime = String(f.mimeType || "application/octet-stream");
      var fileObj;
      if (typeof FileCtor === "function") {
        fileObj = new FileCtor([bytes], String(f.name), { type: mime, lastModified: Number(f.lastModified) || Date.now() });
      } else {
        fileObj = { name: String(f.name), type: mime, size: bytes.length, lastModified: Number(f.lastModified) || Date.now() };
      }
      list.push(fileObj);
      names.push(String(f.name));
    }
    var fileList = {
      length: list.length,
      item: function (idx) { return idx >= 0 && idx < list.length ? list[idx] : null; }
    };
    for (var j = 0; j < list.length; j++) fileList[j] = list[j];
    if (typeof Symbol === "function" && Symbol.iterator) {
      fileList[Symbol.iterator] = function () {
        var idx = 0;
        return { next: function () { return idx < list.length ? { value: list[idx++], done: false } : { value: undefined, done: true }; } };
      };
    }
    try {
      Object.defineProperty(el, "files", { value: fileList, configurable: true, enumerable: true });
    } catch (e0) {
      return { error: "file_attach_failed", message: "Could not attach files to " + summary(describe(el)) + ": " + String(e0) };
    }
    var fakePath = names.length ? "C:\\fakepath\\" + names[0] : "";
    try {
      Object.defineProperty(el, "value", {
        get: function () { return fakePath; },
        set: function (v) { if (v === "") fakePath = ""; },
        configurable: true
      });
    } catch (e1) { /* ignore if non-configurable */ }
    fire(el, "input");
    fire(el, "change");
    return { ok: true, count: names.length, names: names, desc: summary(describe(el)), ref: refFor(el) };
  }

  /* The text a reader could see (including same-origin iframes), lower-cased, with single spaces. */
  function visibleText() {
    var roots = [];
    var mainRoot = document.body || document.documentElement;
    if (mainRoot) roots.push(mainRoot);
    var frames = sameOriginFrames();
    for (var fi = 0; fi < frames.length; fi++) {
      var fr = frames[fi].doc.body || frames[fi].doc.documentElement;
      if (fr) roots.push(fr);
    }
    if (!roots.length) return "";
    var parts = [], stack = [], visited = 0;
    for (var ri = roots.length - 1; ri >= 0; ri--) stack.push(roots[ri]);
    while (stack.length && visited < 60000) {
      var node = stack.pop();
      if (node === 0) { parts.push(" "); continue; }
      var nt = node.nodeType;
      if (nt === 3) { parts.push(String(node.nodeValue || "")); continue; }
      if (nt !== 1) continue;
      visited++;
      var tag = tagOf(node);
      if (SKIP[tag] || isHidden(node, tag)) continue;
      if (tag === "INPUT" || tag === "TEXTAREA") {
        if (attr(node, "type").toLowerCase() !== "password") parts.push(" " + String(node.value || "") + " ");
        continue;
      }
      /* Words in neighbouring blocks and cells are separate words. */
      var apart = BLOCK[tag] || tag === "BR" || tag === "TD" || tag === "TH";
      if (apart) { parts.push(" "); stack.push(0); }
      var kids = node.childNodes;
      if (kids) for (var i = kids.length - 1; i >= 0; i--) stack.push(kids[i]);
    }
    return norm(parts.join("")).toLowerCase();
  }

  function waitCheck(args) {
    var out = { found: false };
    if (args.selector) {
      try {
        out.found = !!document.querySelector(args.selector);
      } catch (e) {
        return { error: "invalid_selector", message: "Invalid CSS selector: " + args.selector };
      }
      if (!out.found) {
        var frames = sameOriginFrames();
        for (var fi = 0; fi < frames.length; fi++) {
          try { if (frames[fi].doc.querySelector(args.selector)) { out.found = true; break; } } catch (e2) { /* ignore */ }
        }
      }
    } else {
      var wanted = norm(args.text || args.textGone || "").toLowerCase();
      if (!wanted) return out;
      /* Cheap first: text that is nowhere in the markup cannot be on screen. Only then pay for the visibility walk. */
      var raw = String((document.body && document.body.textContent) || "");
      var frms = sameOriginFrames();
      for (var fj = 0; fj < frms.length; fj++) {
        var fb = frms[fj].doc.body;
        if (fb) raw += " " + String(fb.textContent || "");
      }
      raw = raw.toLowerCase().replace(/\s+/g, "");
      var present = raw.indexOf(wanted.replace(/\s+/g, "")) >= 0 && visibleText().indexOf(wanted) >= 0;
      out.found = args.text ? present : !present;
    }
    return out;
  }

  /* A cheap fingerprint of the page (including same-origin iframes); the server compares two to tell when it has stopped changing. */
  function signature() {
    var b = document.body;
    var n = 0, t = 0;
    try { n = b ? b.getElementsByTagName("*").length : 0; } catch (e) { /* ignore */ }
    try { t = b ? String(b.textContent || "").length : 0; } catch (e2) { /* ignore */ }
    var frames = sameOriginFrames();
    for (var fi = 0; fi < frames.length; fi++) {
      var fb = frames[fi].doc.body;
      try { if (fb) n += fb.getElementsByTagName("*").length; } catch (e3) { /* ignore */ }
      try { if (fb) t += String(fb.textContent || "").length; } catch (e4) { /* ignore */ }
    }
    return { sig: String(location.href) + "|" + String(document.title || "") + "|" + n + "|" + t + "|" + frames.length };
  }

  function holdsNodes(v) {
    try {
      for (var i = 0; i < v.length && i < 50; i++) {
        var item = v[i];
        if (item && typeof item === "object" && typeof item.nodeType === "number") return true;
      }
    } catch (e) { /* ignore */ }
    return false;
  }

  /* Encodes any JS value for the trip back to the server. */
  function encode(v, depth) {
    var t = typeof v;
    if (v === null) return { t: "null" };
    if (t === "undefined") return { t: "undefined" };
    if (t === "string") return { t: "string", v: v };
    if (t === "number") return isFinite(v) ? { t: "number", v: v } : { t: "other", s: String(v) };
    if (t === "boolean") return { t: "boolean", v: v };
    if (t === "function") return { t: "other", s: String(v).slice(0, 200) };
    if (t === "bigint" || t === "symbol") return { t: "other", s: String(v) };
    if (typeof v.then === "function") return { t: "other", s: "[Promise]" };
    if (v.nodeType === 1) return { t: "element", s: summary(describe(v)), ref: refFor(v) };
    if (typeof v.nodeType === "number") return { t: "other", s: String(v.nodeName) + ": " + clip(v.textContent, 200) };
    if (v instanceof Error) return { t: "other", s: String(v.name || "Error") + ": " + String(v.message || "") };
    var listLike = false;
    try { listLike = typeof v.length === "number" && v.length >= 0 && t !== "function"; } catch (e0) { /* ignore */ }
    if (listLike && !depth && holdsNodes(v)) {
      var arr = [];
      for (var i = 0; i < v.length && i < 200; i++) arr.push(encode(v[i], 1));
      return { t: "list", items: arr, total: v.length };
    }
    try {
      var json = JSON.stringify(v);
      if (json !== undefined) return { t: "json", j: json };
    } catch (e) { /* cyclic or exotic: fall through */ }
    return { t: "other", s: String(v) };
  }

  /* Runs caller-supplied code; a returned promise is parked and polled with `settled`. */
  function evaluate(args) {
    var value;
    try {
      value = (0, eval)(String(args.code));
    } catch (e) {
      return { thrown: String(e && e.name ? e.name + ": " + e.message : e) };
    }
    if (value && typeof value.then === "function") {
      var id = "p" + S.nextPending++;
      var slot = { done: false };
      S.pending[id] = slot;
      try {
        value.then(function (r) { slot.done = true; slot.value = encode(r); }, function (err) { slot.done = true; slot.thrown = String(err && err.name ? err.name + ": " + err.message : err); });
      } catch (e2) {
        delete S.pending[id];
        return { thrown: String(e2) };
      }
      return { pending: id };
    }
    return { value: encode(value) };
  }

  function settled(args) {
    var slot = S.pending[args.id];
    if (!slot) return { thrown: "The pending result was lost because the page changed." };
    if (!slot.done) return { pending: args.id };
    delete S.pending[args.id];
    return slot.thrown !== undefined ? { thrown: slot.thrown } : { value: slot.value };
  }

  function abandon(args) {
    delete S.pending[args.id];
    return { ok: true };
  }

  var DEFAULT_STYLE_PROPS = [
    "display", "position", "visibility", "opacity", "z-index",
    "width", "height", "min-width", "max-width", "min-height", "max-height",
    "margin-top", "margin-right", "margin-bottom", "margin-left",
    "padding-top", "padding-right", "padding-bottom", "padding-left",
    "border-top-width", "border-top-style", "border-top-color", "border-radius",
    "box-sizing", "overflow", "overflow-x", "overflow-y",
    "flex-direction", "justify-content", "align-items", "gap", "grid-template-columns",
    "color", "background-color", "font-family", "font-size", "font-weight",
    "line-height", "text-align", "text-decoration-line",
    "cursor", "pointer-events", "transform", "top", "right", "bottom", "left",
    "box-shadow", "white-space", "user-select"
  ];

  function toKebab(name) {
    return String(name).replace(/([a-z0-9])([A-Z])/g, "$1-$2").toLowerCase();
  }

  function getStyles(args) {
    var res = resolve(args);
    if (res.error) return res;
    var el = res.el;
    var w = ownerWin(el);
    var cs = w && w.getComputedStyle ? w.getComputedStyle(el) : (window.getComputedStyle ? window.getComputedStyle(el) : null);
    if (!cs) return { error: "no_styles", message: "Computed styles are not available for this element." };
    var styles = {};
    var requested = Array.isArray(args.properties) && args.properties.length > 0 ? args.properties : null;
    if (requested) {
      for (var i = 0; i < requested.length; i++) {
        var rawProp = String(requested[i]).trim();
        if (!rawProp) continue;
        var prop = toKebab(rawProp);
        styles[prop] = cs.getPropertyValue(prop);
      }
    } else if (args.all) {
      for (var j = 0; j < cs.length; j++) {
        var p = cs[j];
        var val = cs.getPropertyValue(p);
        if (val !== "") styles[p] = val;
      }
    } else {
      for (var k = 0; k < DEFAULT_STYLE_PROPS.length; k++) {
        var dp = DEFAULT_STYLE_PROPS[k];
        var dv = cs.getPropertyValue(dp);
        if (dv !== "") styles[dp] = dv;
      }
    }
    var r = boxOf(el);
    return {
      desc: summary(describe(el)),
      ref: refFor(el),
      tag: tagOf(el).toLowerCase(),
      rect: {
        x: Math.round(r.left * 100) / 100,
        y: Math.round(r.top * 100) / 100,
        width: Math.round(r.width * 100) / 100,
        height: Math.round(r.height * 100) / 100
      },
      styles: styles,
      totalProperties: cs.length || Object.keys(styles).length
    };
  }

  function cssEscapeIdent(str) {
    if (window.CSS && typeof window.CSS.escape === "function") return window.CSS.escape(str);
    return String(str).replace(/([^\w-])/g, "\\$1");
  }

  function cssEscapeAttr(str) {
    return String(str).replace(/\\/g, "\\\\").replace(/"/g, '\\"');
  }

  function isUniqueSelector(doc, sel, el) {
    try {
      var list = doc.querySelectorAll(sel);
      return list.length === 1 && list[0] === el;
    } catch (e) {
      return false;
    }
  }

  function buildCssSelector(el) {
    var doc = (el && el.ownerDocument) || document;
    var id = attr(el, "id");
    if (id) {
      var byId = "#" + cssEscapeIdent(id);
      if (isUniqueSelector(doc, byId, el)) return byId;
    }
    var testId = attr(el, "data-testid") || attr(el, "data-test") || attr(el, "data-cy");
    if (testId) {
      var testAttr = attr(el, "data-testid") ? "data-testid" : attr(el, "data-test") ? "data-test" : "data-cy";
      var byTest = "[" + testAttr + '="' + cssEscapeAttr(testId) + '"]';
      if (isUniqueSelector(doc, byTest, el)) return byTest;
    }
    var tag = tagOf(el).toLowerCase();
    var name = attr(el, "name");
    if (name) {
      var byName = tag + '[name="' + cssEscapeAttr(name) + '"]';
      if (isUniqueSelector(doc, byName, el)) return byName;
    }
    var aria = norm(attr(el, "aria-label"));
    if (aria) {
      var byAria = tag + '[aria-label="' + cssEscapeAttr(aria) + '"]';
      if (isUniqueSelector(doc, byAria, el)) return byAria;
    }
    var parts = [];
    var cur = el;
    while (cur && cur.nodeType === 1 && tagOf(cur) !== "HTML") {
      var ctag = tagOf(cur).toLowerCase();
      var cid = attr(cur, "id");
      if (cid) {
        var idSeg = "#" + cssEscapeIdent(cid);
        parts.unshift(idSeg);
        var joined = parts.join(" > ");
        if (isUniqueSelector(doc, joined, el)) return joined;
        break;
      }
      var idx = 1, sib = cur.previousElementSibling;
      while (sib) {
        if (tagOf(sib).toLowerCase() === ctag) idx++;
        sib = sib.previousElementSibling;
      }
      var sameTag = false;
      var nextSib = cur.nextElementSibling;
      while (nextSib) {
        if (tagOf(nextSib).toLowerCase() === ctag) { sameTag = true; break; }
        nextSib = nextSib.nextElementSibling;
      }
      parts.unshift(idx > 1 || sameTag ? ctag + ":nth-of-type(" + idx + ")" : ctag);
      var candidate = parts.join(" > ");
      if (isUniqueSelector(doc, candidate, el)) return candidate;
      cur = cur.parentElement;
    }
    return parts.join(" > ") || tag;
  }

  function buildPlaywrightLocator(el, cssSel) {
    var tag = tagOf(el), kind = kindOf(el, tag);
    var label = labelFor(el, tag, kind);
    var testId = attr(el, "data-testid");
    if (testId) return "getByTestId(" + JSON.stringify(testId) + ")";
    var roleMap = {
      button: "button", link: "link", textbox: "textbox", searchbox: "searchbox",
      checkbox: "checkbox", radio: "radio", "switch": "switch", select: "combobox",
      combobox: "combobox", slider: "slider", tab: "tab", menuitem: "menuitem", option: "option"
    };
    var role = attr(el, "role").toLowerCase() || roleMap[kind] || (/^H[1-6]$/.test(tag) ? "heading" : "");
    if (role && label) return "getByRole(" + JSON.stringify(role) + ", { name: " + JSON.stringify(label) + " })";
    if (label && (tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT")) return "getByLabel(" + JSON.stringify(label) + ")";
    var placeholder = norm(attr(el, "placeholder"));
    if (placeholder) return "getByPlaceholder(" + JSON.stringify(placeholder) + ")";
    return "locator(" + JSON.stringify(cssSel) + ")";
  }

  function isElementVisible(el) {
    if (!el || !isAttached(el)) return false;
    var cur = el;
    while (cur && cur.nodeType === 1) {
      if (isHidden(cur, tagOf(cur))) return false;
      try {
        var w = ownerWin(cur);
        var cs = w && w.getComputedStyle ? w.getComputedStyle(cur) : null;
        if (cs && cs.opacity === "0") return false;
      } catch (e) { /* ignore */ }
      cur = cur.parentElement;
    }
    var r = boxOf(el);
    return r.width > 0 && r.height > 0;
  }

  function elementRole(el) {
    var role = attr(el, "role").toLowerCase().trim();
    if (role) return role;
    var tag = tagOf(el);
    if (/^H[1-6]$/.test(tag)) return "heading";
    if (tag === "UL" || tag === "OL") return "list";
    if (tag === "LI") return "listitem";
    if (tag === "TABLE") return "table";
    if (tag === "IMG") return "img";
    if (tag === "NAV") return "navigation";
    if (tag === "MAIN") return "main";
    if (tag === "FORM") return "form";
    if (tag === "DIALOG") return "dialog";
    var k = kindOf(el, tag);
    if (k === "select") return "combobox";
    return k;
  }

  function verifyElement(args) {
    var el = null;
    if (args.ref || args.selector || args.label) {
      var res = resolve(args);
      if (res.error) return { passed: false, detail: res.message || res.error };
      el = res.el;
    } else if (args.role || args.accessibleName) {
      var wantRole = norm(args.role || "").toLowerCase();
      var wantName = norm(args.accessibleName || "").toLowerCase();
      var scopes = [{ doc: document, frame: null }].concat(sameOriginFrames());
      var matched = null;
      for (var si = 0; si < scopes.length && !matched; si++) {
        var sc = scopes[si], all = [];
        try { all = sc.doc.querySelectorAll("*"); } catch (e) { all = []; }
        for (var i = 0; i < all.length; i++) {
          var cand = all[i], ctag = tagOf(cand);
          if (SKIP[ctag]) continue;
          if (wantRole && elementRole(cand) !== wantRole) continue;
          if (wantName) {
            var cname = (labelFor(cand, ctag, kindOf(cand, ctag)) || norm(cand.textContent)).toLowerCase();
            if (cname !== wantName && cname.indexOf(wantName) < 0) continue;
          }
          if (sc.frame) setFrameOwner(cand, sc.frame);
          if (isElementVisible(cand)) { matched = cand; break; }
          if (!el) el = cand;
        }
      }
      if (matched) el = matched;
      if (!el) {
        return {
          passed: false,
          detail: "No element matching" + (wantRole ? ' role="' + wantRole + '"' : "") + (wantName ? ' name="' + args.accessibleName + '"' : "") + " was found."
        };
      }
    } else {
      return { error: "no_target", message: "Give ref, selector, label, or role/accessibleName to verify." };
    }
    var visible = isElementVisible(el);
    var cssSel = buildCssSelector(el);
    var desc = summary(describe(el));
    var ref = refFor(el);
    return {
      passed: visible,
      ref: ref,
      desc: desc,
      cssSelector: cssSel,
      detail: visible ? desc + " (" + ref + ") is visible." : desc + " (" + ref + ") exists but is not visible."
    };
  }

  function visibleTextIn(rootEl) {
    var root = rootEl || document.body || document.documentElement;
    if (!root) return "";
    var parts = [], stack = [root];
    while (stack.length) {
      var node = stack.pop();
      if (node.nodeType === 3) { parts.push(String(node.nodeValue || "")); continue; }
      if (node.nodeType !== 1) continue;
      var tag = tagOf(node);
      if (SKIP[tag] || isHidden(node, tag)) continue;
      if (tag === "IFRAME" || tag === "FRAME") {
        var fdoc = safeFrameDoc(node);
        if (fdoc && (fdoc.body || fdoc.documentElement)) stack.push(fdoc.body || fdoc.documentElement);
        continue;
      }
      if (BLOCK[tag]) parts.push(" ");
      var kids = node.childNodes;
      if (kids) for (var i = kids.length - 1; i >= 0; i--) stack.push(kids[i]);
    }
    return norm(parts.join("")).toLowerCase();
  }

  function verifyText(args) {
    var wanted = norm(args.text || "");
    if (!wanted) return { error: "no_target", message: "Provide non-empty text to verify." };
    var hay = visibleText();
    var ok = hay.indexOf(wanted.toLowerCase()) >= 0;
    return {
      passed: ok,
      detail: ok ? 'Text "' + wanted + '" is visible on the page.' : 'Text "' + wanted + '" is NOT visible on the page.'
    };
  }

  function verifyList(args) {
    var items = Array.isArray(args.items) ? args.items : [];
    if (items.length === 0) return { error: "no_target", message: "Provide at least one item in items to verify." };
    var root = document.body || document.documentElement;
    if (args.ref || args.selector || args.label) {
      var res = resolve(args);
      if (res.error) return { passed: false, found: [], missing: items, detail: res.message || res.error };
      if (!isElementVisible(res.el)) return { passed: false, found: [], missing: items, detail: summary(describe(res.el)) + " is not visible." };
      root = res.el;
    }
    var hay = visibleTextIn(root);
    var found = [], missing = [];
    for (var i = 0; i < items.length; i++) {
      var item = norm(items[i]);
      if (item && hay.indexOf(item.toLowerCase()) >= 0) found.push(items[i]);
      else missing.push(items[i]);
    }
    var ok = missing.length === 0;
    return {
      passed: ok,
      found: found,
      missing: missing,
      detail: ok
        ? "All " + found.length + " list item(s) are visible."
        : "Missing " + missing.length + " of " + items.length + " list item(s): " + missing.join(", ")
    };
  }

  function verifyValue(args) {
    var res = resolve(args);
    if (res.error) return { passed: false, actual: "", expected: String(args.expectedValue || ""), detail: res.message || res.error };
    var el = res.el, tag = tagOf(el), kind = kindOf(el, tag);
    var expected = String(args.expectedValue === undefined || args.expectedValue === null ? "" : args.expectedValue);
    var actual = "";
    var passed = false;
    if (TOGGLE[kind] || args.type === "checkbox" || args.type === "radio") {
      actual = String(isChecked(el));
      passed = actual === expected.trim().toLowerCase();
    } else if (tag === "SELECT") {
      var rawVal = String(el.value || "");
      var selText = currentValue(el, tag);
      actual = rawVal;
      passed = rawVal === expected || selText === expected || selText.toLowerCase() === expected.toLowerCase();
      if (!passed && selText && selText !== rawVal) actual = rawVal + ' ("' + selText + '")';
    } else {
      actual = rawValue(el);
      passed = actual === expected;
    }
    var desc = summary(describe(el));
    var ref = refFor(el);
    return {
      passed: passed,
      ref: ref,
      desc: desc,
      actual: actual,
      expected: expected,
      detail: passed
        ? desc + ' (' + ref + ') has expected value "' + expected + '".'
        : desc + ' (' + ref + ') has value "' + actual + '", expected "' + expected + '".'
    };
  }

  function generateLocator(args) {
    var res = resolve(args);
    if (res.error) return res;
    var el = res.el;
    var cssSel = buildCssSelector(el);
    var pw = buildPlaywrightLocator(el, cssSel);
    return {
      passed: true,
      ref: refFor(el),
      desc: summary(describe(el)),
      cssSelector: cssSel,
      playwrightLocator: pw
    };
  }

  var API = { snapshot: snapshot, info: pageInfo, locate: locate, probe: probe, jsClick: jsClick, jsHover: jsHover, jsDrag: jsDrag, setFiles: setFiles, describeControl: describeControl, setChecked: setChecked, prepareInput: prepareInput, finishInput: finishInput, selectOption: selectOption, waitCheck: waitCheck, signature: signature, evaluate: evaluate, settled: settled, abandon: abandon, getStyles: getStyles, verifyElement: verifyElement, verifyText: verifyText, verifyList: verifyList, verifyValue: verifyValue, generateLocator: generateLocator };

  /* Helpers that read styles or geometry and run none of the page's own code. */
  var MEASURES = { snapshot: 1, info: 1, locate: 1, describeControl: 1, prepareInput: 1, finishInput: 1, selectOption: 1, waitCheck: 1, getStyles: 1, verifyElement: 1, verifyText: 1, verifyList: 1, verifyValue: 1, generateLocator: 1 };

  S.call = function (name, args) {
    var out, held = null;
    budget = { until: new Date().getTime() + STYLE_ALLOWANCE_MS, reads: 0, spent: false };
    try {
      var fn = API[name];
      if (fn && MEASURES[name]) held = holdAnimations();
      out = fn ? fn(args || {}) : { error: "unknown_call", message: "No page helper named " + name };
    } catch (e) {
      out = { error: "page_error", message: String(e && e.message || e) };
    }
    if (held) releaseAnimations(held);
    try {
      return JSON.stringify(out === undefined ? null : out);
    } catch (e2) {
      return JSON.stringify({ error: "page_error", message: "The result could not be serialized." });
    }
  };

  window.__fmcp = S;
  return "ok";
})()
