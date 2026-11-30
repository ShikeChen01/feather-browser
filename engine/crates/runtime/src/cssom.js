// The script half of the CSSOM sheet model: StyleSheet, CSSStyleSheet
// (constructable, replace / replaceSync), StyleSheetList, MediaList,
// CSSRuleList and the CSSRule interfaces, `document.styleSheets`,
// `adoptedStyleSheets`, and the `sheet` of style and link elements.
// `N` (sheets.rs) parses, validates and serializes with feather-style and
// takes changed sheets back as text, which styling then uses. Compiled
// when a page first touches one of these (the prelude puts lazy
// accessors on the window and the prototypes).
((N) => {
'use strict';
const G = globalThis;
const DOMEx = (message, name) => new DOMException(message, name);
const getter = (C, name, get, set) => Object.defineProperty(C.prototype, name, { get, set, enumerable: true, configurable: true });
const method = (C, name, fn) => Object.defineProperty(C.prototype, name, { value: fn, writable: true, enumerable: true, configurable: true });
const tag = (C, name) => Object.defineProperty(C.prototype, Symbol.toStringTag, { value: name, configurable: true });
const need = (n, got, what, iface) => {
  if (got < n) throw new TypeError(`Failed to execute '${what}' on '${iface}': ${n} argument${n > 1 ? 's' : ''} required, but only ${got} present.`);
};
const ulong = (v) => { const n = +v; return Number.isFinite(n) ? (Math.trunc(n) % 4294967296 + 4294967296) % 4294967296 : 0; };
const illegal = () => { throw new TypeError('Illegal constructor'); };

// ----- state -----
const SS = new WeakMap();   // CSSStyleSheet -> sheet state
const RS = new WeakMap();   // CSSRule -> rule state
const LS = new WeakMap();   // CSSRuleList / MediaList / StyleSheetList proxy -> its source
const owned = new WeakMap(); // owner element -> its CSSStyleSheet

const ssOf = (o) => { const s = SS.get(o); if (!s) throw new TypeError('Illegal invocation'); return s; };
const rsOf = (o) => { const s = RS.get(o); if (!s) throw new TypeError('Illegal invocation'); return s; };

// ----- serialization -----
const isIdent = (s) => /^(-?[_a-zA-Z\u0080-￿]|--)[-_a-zA-Z0-9\u0080-￿]*$/.test(s);
const cssString = (s) => '"' + String(s).replace(/[\\"]/g, (c) => '\\' + c).replace(/[\x01-\x1f\x7f]/g, (c) => '\\' + c.charCodeAt(0).toString(16) + ' ').replace(/\0/g, '�') + '"';
const nameText = (s) => (isIdent(s) && !/^(none|initial|inherit|unset|default|revert|revert-layer)$/i.test(s) ? s : cssString(s));
const declsText = (list) => list.map(([n, v, i]) => `${n}: ${v}${i ? ' !important' : ''};`).join(' ');
const declsOf = (rs) => (rs.style ? JSON.parse(N.blockDecls(rs.style) || '[]') : rs.decls || []);
const blockText = (rs) => { const t = declsText(declsOf(rs)); return t ? `{ ${t} }` : '{ }'; };
const groupText = (head, rs) => {
  const list = rulesOf(rs);
  let s = `${head} {`;
  for (const r of list) s += '\n  ' + ruleText(RS.get(r));
  return s + '\n}';
};
const ruleText = (rs) => {
  switch (rs.kind) {
    case 'style': {
      const kids = rulesOf(rs);
      if (!kids.length) return `${rs.sel} ${blockText(rs)}`;
      const d = declsText(declsOf(rs));
      let s = `${rs.sel} {`;
      if (d) s += '\n  ' + d;
      for (const r of kids) s += '\n  ' + ruleText(RS.get(r));
      return s + '\n}';
    }
    case 'import': {
      let s = `@import url(${cssString(rs.href)})`;
      if (rs.layer === '') s += ' layer';
      else if (rs.layer !== null) s += ` layer(${rs.layer})`;
      if (rs.supports !== null) s += ` supports(${rs.supports})`;
      const m = rs.media.join(', ');
      if (m) s += ' ' + m;
      return s + ';';
    }
    case 'media': return groupText('@media ' + rs.media.join(', '), rs);
    case 'supports': return groupText('@supports ' + rs.cond, rs);
    case 'container': return groupText('@container ' + rs.cond, rs);
    case 'scope': return groupText(rs.cond ? '@scope ' + rs.cond : '@scope', rs);
    case 'layer-block': return groupText(rs.name ? '@layer ' + rs.name : '@layer', rs);
    case 'starting-style': return groupText('@starting-style', rs);
    case 'layer-statement': return `@layer ${rs.names.join(', ')};`;
    case 'font-face': return `@font-face ${blockText(rs)}`;
    case 'page': return `@page ${rs.sel ? rs.sel + ' ' : ''}${blockText(rs)}`;
    case 'counter-style': return `@counter-style ${rs.name} ${blockText(rs)}`;
    case 'property': return `@property ${rs.name} ${blockText(rs)}`;
    case 'font-palette-values': return `@font-palette-values ${rs.name} ${blockText(rs)}`;
    case 'nested-declarations': return declsText(declsOf(rs));
    case 'namespace': return `@namespace ${rs.prefix ? rs.prefix + ' ' : ''}url(${cssString(rs.uri)});`;
    case 'keyframe': return `${rs.key} ${blockText(rs)}`;
    case 'keyframes': {
      let s = `@keyframes ${nameText(rs.name)} {`;
      for (const r of rulesOf(rs)) s += '\n  ' + ruleText(RS.get(r));
      return s + '\n}';
    }
    default: return '';
  }
};
const sheetText = (st) => listOf(st).map((r) => ruleText(RS.get(r))).join('\n');

// ----- making rules -----
class CSSRule {
  constructor() { illegal(); }
  get cssText() { return ruleText(rsOf(this)); }
  set cssText(v) { rsOf(this); }
  get parentRule() { return rsOf(this).parent; }
  get parentStyleSheet() { return rsOf(this).sheet; }
  get type() { return TYPES[rsOf(this).kind] || 0; }
}
const TYPES = { style: 1, import: 3, media: 4, 'font-face': 5, page: 6, keyframes: 7, keyframe: 8, namespace: 10, 'counter-style': 11, supports: 12 };
[['STYLE_RULE', 1], ['CHARSET_RULE', 2], ['IMPORT_RULE', 3], ['MEDIA_RULE', 4], ['FONT_FACE_RULE', 5], ['PAGE_RULE', 6], ['KEYFRAMES_RULE', 7],
  ['KEYFRAME_RULE', 8], ['MARGIN_RULE', 9], ['NAMESPACE_RULE', 10], ['COUNTER_STYLE_RULE', 11], ['SUPPORTS_RULE', 12], ['FONT_FEATURE_VALUES_RULE', 14]].forEach(([k, v]) => {
  Object.defineProperty(CSSRule, k, { value: v, enumerable: true });
  Object.defineProperty(CSSRule.prototype, k, { value: v, enumerable: true });
});
for (const k of ['cssText', 'parentRule', 'parentStyleSheet', 'type']) {
  const d = Object.getOwnPropertyDescriptor(CSSRule.prototype, k); d.enumerable = true; Object.defineProperty(CSSRule.prototype, k, d);
}
tag(CSSRule, 'CSSRule');

const sub = (Base, name) => {
  const C = { [name]: class extends Base { constructor() { illegal(); super(); } } }[name];
  tag(C, name);
  return C;
};
const CSSGroupingRule = sub(CSSRule, 'CSSGroupingRule');
const CSSConditionRule = sub(CSSGroupingRule, 'CSSConditionRule');
const CSSStyleRule = sub(CSSGroupingRule, 'CSSStyleRule');
const CSSMediaRule = sub(CSSConditionRule, 'CSSMediaRule');
const CSSSupportsRule = sub(CSSConditionRule, 'CSSSupportsRule');
const CSSContainerRule = sub(CSSConditionRule, 'CSSContainerRule');
const CSSLayerBlockRule = sub(CSSGroupingRule, 'CSSLayerBlockRule');
const CSSStartingStyleRule = sub(CSSGroupingRule, 'CSSStartingStyleRule');
const CSSScopeRule = sub(CSSGroupingRule, 'CSSScopeRule');
const CSSPageRule = sub(CSSGroupingRule, 'CSSPageRule');
const CSSImportRule = sub(CSSRule, 'CSSImportRule');
const CSSFontFaceRule = sub(CSSRule, 'CSSFontFaceRule');
const CSSKeyframesRule = sub(CSSRule, 'CSSKeyframesRule');
const CSSKeyframeRule = sub(CSSRule, 'CSSKeyframeRule');
const CSSNamespaceRule = sub(CSSRule, 'CSSNamespaceRule');
const CSSLayerStatementRule = sub(CSSRule, 'CSSLayerStatementRule');
const CSSCounterStyleRule = sub(CSSRule, 'CSSCounterStyleRule');
const CSSPropertyRule = sub(CSSRule, 'CSSPropertyRule');
const CSSFontPaletteValuesRule = sub(CSSRule, 'CSSFontPaletteValuesRule');
const CSSNestedDeclarations = sub(CSSRule, 'CSSNestedDeclarations');
const CSSMarginRule = sub(CSSRule, 'CSSMarginRule');
const CLASS = {
  style: CSSStyleRule, import: CSSImportRule, media: CSSMediaRule, supports: CSSSupportsRule, container: CSSContainerRule,
  'layer-block': CSSLayerBlockRule, 'layer-statement': CSSLayerStatementRule, 'starting-style': CSSStartingStyleRule,
  scope: CSSScopeRule, page: CSSPageRule, 'font-face': CSSFontFaceRule, keyframes: CSSKeyframesRule, keyframe: CSSKeyframeRule,
  namespace: CSSNamespaceRule, 'counter-style': CSSCounterStyleRule, property: CSSPropertyRule,
  'font-palette-values': CSSFontPaletteValuesRule, 'nested-declarations': CSSNestedDeclarations,
};

// A rule from its JSON array (sheets.rs `json_rule`).
const makeRule = (a, sheet, parent) => {
  const kind = a[0];
  const rs = { kind, sheet, parent, kids: null, list: null };
  switch (kind) {
    case 'style': rs.sel = a[1]; rs.decls = a[2]; rs.kids = a[3]; break;
    case 'import': rs.href = a[1]; rs.layer = a[2]; rs.supports = a[3]; rs.media = a[4]; rs.child = undefined; break;
    case 'media': rs.media = a[1]; rs.kids = a[2]; break;
    case 'supports': case 'container': case 'scope': rs.cond = a[1]; rs.kids = a[2]; break;
    case 'layer-block': rs.name = a[1]; rs.kids = a[2]; break;
    case 'layer-statement': rs.names = a[1]; break;
    case 'starting-style': rs.kids = a[1]; break;
    case 'font-face': case 'nested-declarations': rs.decls = a[1]; break;
    case 'page': rs.sel = a[1]; rs.decls = a[2]; break;
    case 'counter-style': case 'property': case 'font-palette-values': rs.name = a[1]; rs.decls = a[2]; break;
    case 'keyframes': rs.name = a[1]; rs.kids = a[2].map((k) => ['keyframe', k[0], k[1]]); break;
    case 'keyframe': rs.key = a[1]; rs.decls = a[2]; break;
    case 'namespace': rs.prefix = a[1]; rs.uri = a[2]; break;
    default: break;
  }
  let o = Object.create((CLASS[kind] || CSSRule).prototype);
  if (kind === 'keyframes') {
    const t = o;
    LS.set(t, { items: () => rulesOf(rs) });
    o = new Proxy(t, listHandler);
    RS.set(t, rs);
  }
  rs.obj = o;
  RS.set(o, rs);
  return o;
};
// The child rules of a rule, made on first use.
const rulesOf = (rs) => {
  if (rs.list === null) {
    rs.list = (rs.kids || []).map((a) => makeRule(a, rs.sheet, rs.obj));
    rs.kids = null;
  }
  return rs.list;
};
const styleOf = (rs, descriptors) => {
  if (!rs.style) {
    rs.style = N.block(JSON.stringify(rs.decls || []), rs.obj, descriptors);
    rs.decls = null;
  }
  return rs.style;
};

// A sheet changed: styling takes it as text from now on.
const changed = (sheet) => {
  if (!sheet) return;
  let st = SS.get(sheet);
  while (st && st.ownerRule) {
    const r = RS.get(st.ownerRule);
    if (!r || !r.sheet) return;
    st = SS.get(r.sheet);
  }
  if (!st) return;
  st.dirty = true;
  push(st);
};
const push = (st) => {
  if (st.ownerNode) N.commit(st.ownerNode, st.dirty ? sheetText(st) : null, st.disabled, st.mediaDirty ? st.media.join(', ') : null);
  else if (st.constructed) for (const d of st.docs) readopt(d);
};
N.hook((rule) => { const rs = RS.get(rule); if (rs) changed(rs.sheet); });

// ----- lists -----
const listHandler = {
  get(t, k, r) {
    if (typeof k === 'string' && /^(0|[1-9][0-9]*)$/.test(k)) {
      const items = LS.get(t).items();
      const i = +k;
      return i < items.length ? items[i] : undefined;
    }
    return Reflect.get(t, k, r);
  },
  has(t, k) {
    if (typeof k === 'string' && /^(0|[1-9][0-9]*)$/.test(k)) return +k < LS.get(t).items().length;
    return Reflect.has(t, k);
  },
  getOwnPropertyDescriptor(t, k) {
    if (typeof k === 'string' && /^(0|[1-9][0-9]*)$/.test(k)) {
      const items = LS.get(t).items();
      return +k < items.length ? { value: items[+k], writable: false, enumerable: true, configurable: true } : undefined;
    }
    return Reflect.getOwnPropertyDescriptor(t, k);
  },
  ownKeys(t) {
    const n = LS.get(t).items().length;
    const keys = [];
    for (let i = 0; i < n; i++) keys.push(String(i));
    return keys.concat(Reflect.ownKeys(t));
  },
  set(t, k, v, r) {
    if (typeof k === 'string' && /^(0|[1-9][0-9]*)$/.test(k)) return true;
    return Reflect.set(t, k, v, r);
  },
  defineProperty(t, k, d) {
    if (typeof k === 'string' && /^(0|[1-9][0-9]*)$/.test(k)) return false;
    return Reflect.defineProperty(t, k, d);
  },
  deleteProperty(t, k) {
    if (typeof k === 'string' && /^(0|[1-9][0-9]*)$/.test(k)) return !(+k < LS.get(t).items().length);
    return Reflect.deleteProperty(t, k);
  },
};
const makeList = (C, source) => {
  const target = Object.create(C.prototype);
  const p = new Proxy(target, listHandler);
  LS.set(p, source);
  LS.set(target, source);
  return p;
};
const lsOf = (o) => { const s = LS.get(o); if (!s) throw new TypeError('Illegal invocation'); return s; };

class CSSRuleList {
  constructor() { illegal(); }
  get length() { return lsOf(this).items().length; }
  item(index) { need(1, arguments.length, 'item', 'CSSRuleList'); const l = lsOf(this).items(); const i = ulong(index); return i < l.length ? l[i] : null; }
  [Symbol.iterator]() { return lsOf(this).items()[Symbol.iterator](); }
}
tag(CSSRuleList, 'CSSRuleList');
const ruleListOf = (holder, items) => holder.ruleList || (holder.ruleList = makeList(CSSRuleList, { items }));

class StyleSheetList {
  constructor() { illegal(); }
  get length() { return lsOf(this).items().length; }
  item(index) { need(1, arguments.length, 'item', 'StyleSheetList'); const l = lsOf(this).items(); const i = ulong(index); return i < l.length ? l[i] : null; }
  [Symbol.iterator]() { return lsOf(this).items()[Symbol.iterator](); }
}
tag(StyleSheetList, 'StyleSheetList');

// MediaList over `holder.media` (an array of serialized queries).
class MediaList {
  constructor() { illegal(); }
  get mediaText() { return lsOf(this).holder.media.join(', '); }
  set mediaText(v) {
    const s = lsOf(this);
    s.holder.media = v === null ? [] : JSON.parse(N.media(String(v)));
    s.touched();
  }
  get length() { return lsOf(this).holder.media.length; }
  item(index) { need(1, arguments.length, 'item', 'MediaList'); const l = lsOf(this).holder.media; const i = ulong(index); return i < l.length ? l[i] : null; }
  appendMedium(medium) {
    need(1, arguments.length, 'appendMedium', 'MediaList');
    const s = lsOf(this);
    const parsed = JSON.parse(N.media(String(medium)));
    if (parsed.length !== 1 || parsed[0] === 'not all' && !/^\s*not\s+all\s*$/i.test(String(medium))) return;
    if (s.holder.media.includes(parsed[0])) return;
    s.holder.media.push(parsed[0]);
    s.touched();
  }
  deleteMedium(medium) {
    need(1, arguments.length, 'deleteMedium', 'MediaList');
    const s = lsOf(this);
    const parsed = JSON.parse(N.media(String(medium)));
    const before = s.holder.media.length;
    s.holder.media = s.holder.media.filter((m) => !parsed.includes(m));
    if (s.holder.media.length === before) throw DOMEx("Failed to execute 'deleteMedium' on 'MediaList': Failed to delete the given medium.", 'NotFoundError');
    s.touched();
  }
  toString() { return this.mediaText; }
  [Symbol.iterator]() { return lsOf(this).holder.media.slice()[Symbol.iterator](); }
}
tag(MediaList, 'MediaList');
const mediaListOf = (holder, touched) => {
  if (!holder.mediaList) {
    holder.mediaList = makeList(MediaList, { holder, touched, items: () => holder.media });
  }
  return holder.mediaList;
};

// ----- sheets -----
const nsString = (st) => {
  const parts = [];
  for (const r of listOf(st)) {
    const rs = RS.get(r);
    if (rs.kind === 'namespace') parts.push(rs.prefix, rs.uri);
  }
  return parts.join('\0');
};
const listOf = (st) => {
  if (st.list === null) {
    let json = st.json;
    st.json = null;
    if (json === null && st.ownerNode) json = N.ownerRules(st.ownerNode);
    st.list = JSON.parse(json || '[]').map((a) => makeRule(a, st.obj, null));
  }
  return st.list;
};
const newSheet = (fields) => {
  const o = Object.create(CSSStyleSheet.prototype);
  const st = {
    obj: o, ownerNode: null, ownerRule: null, href: null, title: null, alternate: false, media: [], disabled: false,
    constructed: false, docs: new Set(), list: null, json: null, dirty: false, mediaDirty: false, key: null,
    disallowModify: false, baseURL: null, ruleList: null, mediaList: null, constructorDocument: null,
  };
  Object.assign(st, fields);
  SS.set(o, st);
  return o;
};

class StyleSheet {
  constructor() { illegal(); }
  get type() { ssOf(this); return 'text/css'; }
  get href() { return ssOf(this).href; }
  get ownerNode() { return attached(ssOf(this)).ownerNode; }
  get parentStyleSheet() { const st = ssOf(this); return st.ownerRule ? (RS.get(st.ownerRule).sheet || null) : null; }
  get title() { const t = ssOf(this).title; return t === null || t === '' ? null : t; }
  get media() {
    const st = ssOf(this);
    return mediaListOf(st, () => { st.mediaDirty = true; push(st); });
  }
  set media(v) { this.media.mediaText = v; }
  get disabled() { return ssOf(this).disabled; }
  set disabled(v) {
    const st = ssOf(this);
    v = !!v;
    if (st.disabled === v) return;
    st.disabled = v;
    push(st);
  }
}
for (const k of ['type', 'href', 'ownerNode', 'parentStyleSheet', 'title', 'media', 'disabled']) {
  const d = Object.getOwnPropertyDescriptor(StyleSheet.prototype, k); d.enumerable = true; Object.defineProperty(StyleSheet.prototype, k, d);
}
tag(StyleSheet, 'StyleSheet');

// A sheet whose owner left the document (or got a new sheet) has no
// owner any more.
const attached = (st) => {
  const el = st.ownerNode;
  if (el && owned.get(el) === st.obj) {
    const info = N.ownerInfo(el);
    if (info === null || JSON.parse(info).key !== st.key) { st.ownerNode = null; owned.delete(el); }
  } else if (el) {
    st.ownerNode = null;
  }
  return st;
};
const checkModify = (st) => {
  if (st.disallowModify) throw DOMEx("Failed to execute on 'CSSStyleSheet': Cannot modify a style sheet while replace() is pending.", 'NotAllowedError');
};
const isImport = (r) => RS.get(r).kind === 'import';
const isNamespace = (r) => RS.get(r).kind === 'namespace';
const isLayerStatement = (r) => RS.get(r).kind === 'layer-statement';

// CSSOM "insert a CSS rule" into `list` of a sheet or group rule.
const insertInto = (list, text, index, context, ns, sheet, parent, constructed) => {
  if (index > list.length) throw DOMEx(`Failed to execute 'insertRule': The index provided (${index}) is larger than the maximum index (${list.length}).`, 'IndexSizeError');
  text = String(text);
  const json = N.parseRule(text, context, ns);
  if (json === null) {
    if (context !== 0 && /^\s*@(import|namespace)\b/i.test(text)) throw DOMEx("Failed to execute 'insertRule': Failed to insert the rule.", 'HierarchyRequestError');
    throw DOMEx(`Failed to execute 'insertRule': Failed to parse the rule '${text}'.`, 'SyntaxError');
  }
  const a = JSON.parse(json);
  const kind = a[0];
  if (kind === 'import' && constructed) throw DOMEx("Failed to execute 'insertRule': Can't insert @import rules into a constructed stylesheet.", 'SyntaxError');
  if (context === 0) {
    const before = list.slice(0, index), after = list.slice(index);
    if (kind === 'import') {
      if (before.some((r) => !isImport(r) && !isLayerStatement(r))) throw DOMEx("Failed to execute 'insertRule': Failed to insert the rule.", 'HierarchyRequestError');
    } else if (kind === 'namespace') {
      if (list.some((r) => !isImport(r) && !isNamespace(r))) throw DOMEx("Failed to execute 'insertRule': Failed to insert the rule.", 'InvalidStateError');
      if (after.some((r) => isImport(r)) || before.some((r) => !isImport(r) && !isNamespace(r))) throw DOMEx("Failed to execute 'insertRule': Failed to insert the rule.", 'HierarchyRequestError');
    } else if (kind !== 'layer-statement' && after.some((r) => isImport(r) || isNamespace(r))) {
      throw DOMEx("Failed to execute 'insertRule': Failed to insert the rule.", 'HierarchyRequestError');
    }
  }
  const rule = makeRule(a, sheet, parent);
  list.splice(index, 0, rule);
  return index;
};
const removeFrom = (list, index, topLevel) => {
  if (index >= list.length) throw DOMEx(`Failed to execute 'deleteRule': The index provided (${index}) is larger than the maximum index (${list.length - 1}).`, 'IndexSizeError');
  const r = list[index];
  if (topLevel && isNamespace(r) && list.some((x) => !isImport(x) && !isNamespace(x))) {
    throw DOMEx("Failed to execute 'deleteRule': Failed to delete rule.", 'InvalidStateError');
  }
  list.splice(index, 1);
  const rs = RS.get(r);
  rs.sheet = null;
  rs.parent = null;
};

class CSSStyleSheet extends StyleSheet {
  constructor(options = undefined) {
    if (options !== undefined && options !== null && typeof options !== 'object') throw new TypeError("Failed to construct 'CSSStyleSheet': The provided value is not of type 'CSSStyleSheetInit'.");
    const o = options || {};
    const doc = G.document;
    let media = [];
    if (o.media !== undefined) {
      media = typeof o.media === 'string' ? JSON.parse(N.media(o.media)) : JSON.parse(N.media(String(o.media && o.media.mediaText !== undefined ? o.media.mediaText : o.media)));
    }
    const s = newSheet({ constructed: true, media, disabled: !!o.disabled, json: '[]', constructorDocument: doc,
      baseURL: o.baseURL !== undefined ? N.resolve(String(o.baseURL), null) : null });
    return s;
  }
  get ownerRule() { return ssOf(this).ownerRule; }
  get cssRules() { const st = ssOf(this); return ruleListOf(st, () => listOf(st)); }
  get rules() { return this.cssRules; }
  insertRule(rule, index = 0) {
    need(1, arguments.length, 'insertRule', 'CSSStyleSheet');
    const st = ssOf(this);
    checkModify(st);
    const i = insertInto(listOf(st), rule, ulong(index), 0, nsString(st), this, null, st.constructed);
    changed(this);
    return i;
  }
  deleteRule(index) {
    need(1, arguments.length, 'deleteRule', 'CSSStyleSheet');
    const st = ssOf(this);
    checkModify(st);
    removeFrom(listOf(st), ulong(index), true);
    changed(this);
  }
  addRule(selector = 'undefined', style = 'undefined', index = undefined) {
    const st = ssOf(this);
    const list = listOf(st);
    let text = `${selector} { ${style} }`;
    if (String(style) === '') text = `${selector} { }`;
    this.insertRule(text, index === undefined ? list.length : index);
    return -1;
  }
  removeRule(index = 0) { this.deleteRule(index); }
  replace(text) {
    const st = SS.get(this);
    return new Promise((resolve, reject) => {
      if (!st) { reject(new TypeError('Illegal invocation')); return; }
      if (!st.constructed) { reject(DOMEx("Failed to execute 'replace' on 'CSSStyleSheet': Can't call replace on non-constructed CSSStyleSheets.", 'NotAllowedError')); return; }
      if (st.disallowModify) { reject(DOMEx("Failed to execute 'replace' on 'CSSStyleSheet': Cannot replace while another replace is pending.", 'NotAllowedError')); return; }
      st.disallowModify = true;
      const json = N.parse(String(text));
      Promise.resolve().then(() => {
        replaceRules(st, json);
        st.disallowModify = false;
        resolve(this);
      });
    });
  }
  replaceSync(text) {
    need(1, arguments.length, 'replaceSync', 'CSSStyleSheet');
    const st = ssOf(this);
    if (!st.constructed) throw DOMEx("Failed to execute 'replaceSync' on 'CSSStyleSheet': Can't call replaceSync on non-constructed CSSStyleSheets.", 'NotAllowedError');
    checkModify(st);
    replaceRules(st, N.parse(String(text)));
  }
}
const replaceRules = (st, json) => {
  for (const r of st.list || []) { const rs = RS.get(r); rs.sheet = null; rs.parent = null; }
  st.list = JSON.parse(json).filter((a) => a[0] !== 'import').map((a) => makeRule(a, st.obj, null));
  st.json = null;
  changed(st.obj);
};
for (const k of ['ownerRule', 'cssRules', 'rules']) {
  const d = Object.getOwnPropertyDescriptor(CSSStyleSheet.prototype, k); d.enumerable = true; Object.defineProperty(CSSStyleSheet.prototype, k, d);
}
for (const k of ['insertRule', 'deleteRule', 'addRule', 'removeRule', 'replace', 'replaceSync']) {
  const d = Object.getOwnPropertyDescriptor(CSSStyleSheet.prototype, k); d.enumerable = true; Object.defineProperty(CSSStyleSheet.prototype, k, d);
}
tag(CSSStyleSheet, 'CSSStyleSheet');

// The sheet of an owner element: the same object while its text (or
// address) is the same.
const sheetOf = (el) => {
  const info = N.ownerInfo(el);
  if (info === null) { owned.delete(el); return null; }
  const i = JSON.parse(info);
  const known = owned.get(el);
  if (known && SS.get(known).key === i.key) return known;
  const s = newSheet({ ownerNode: el, key: i.key, href: i.href, title: i.title, alternate: i.alternate,
    media: i.media === null ? [] : JSON.parse(N.media(i.media)) });
  owned.set(el, s);
  return s;
};

// ----- the rule interfaces -----
const groupInsert = function insertRule(rule, index = 0) {
  need(1, arguments.length, 'insertRule', 'CSSGroupingRule');
  const rs = rsOf(this);
  const st = rs.sheet ? SS.get(rs.sheet) : null;
  if (st) checkModify(st);
  const nested = rs.kind === 'style' || isNestedRule(rs);
  const i = insertInto(rulesOf(rs), rule, ulong(index), nested ? 2 : 1, st ? nsString(st) : '', rs.sheet, this, false);
  changed(rs.sheet);
  return i;
};
const isNestedRule = (rs) => {
  for (let p = rs.parent; p; p = RS.get(p).parent) if (RS.get(p).kind === 'style') return true;
  return false;
};
const groupDelete = function deleteRule(index) {
  need(1, arguments.length, 'deleteRule', 'CSSGroupingRule');
  const rs = rsOf(this);
  const st = rs.sheet ? SS.get(rs.sheet) : null;
  if (st) checkModify(st);
  removeFrom(rulesOf(rs), ulong(index), false);
  changed(rs.sheet);
};
getter(CSSGroupingRule, 'cssRules', function () { const rs = rsOf(this); return ruleListOf(rs, () => rulesOf(rs)); });
method(CSSGroupingRule, 'insertRule', groupInsert);
method(CSSGroupingRule, 'deleteRule', groupDelete);
getter(CSSConditionRule, 'conditionText', function () {
  const rs = rsOf(this);
  return rs.kind === 'media' ? rs.media.join(', ') : rs.cond;
});
getter(CSSMediaRule, 'media', function () { const rs = rsOf(this); return mediaListOf(rs, () => changed(rs.sheet)); }, function (v) { this.media.mediaText = v; });
getter(CSSContainerRule, 'containerName', function () { const c = rsOf(this).cond; const m = /^([-_a-zA-Z][-_a-zA-Z0-9]*)\s/.exec(c); return m && !/^(not|style)$/i.test(m[1]) ? m[1] : ''; });
getter(CSSContainerRule, 'containerQuery', function () { const c = rsOf(this).cond; const n = this.containerName; return n ? c.slice(n.length).trim() : c; });
getter(CSSLayerBlockRule, 'name', function () { return rsOf(this).name; });
getter(CSSScopeRule, 'start', function () { const m = /^\(([^)]*)\)/.exec(rsOf(this).cond || ''); return m ? m[1].trim() : null; });
getter(CSSScopeRule, 'end', function () { const m = /to\s*\(([^)]*)\)/.exec(rsOf(this).cond || ''); return m ? m[1].trim() : null; });

// selectorText
const selectorGet = function () { return rsOf(this).sel; };
const selectorSet = function (v) {
  const rs = rsOf(this);
  const st = rs.sheet ? SS.get(rs.sheet) : null;
  let sel;
  if (isNestedRule(rs)) {
    const json = N.parseRule(String(v) + ' {}', 2, st ? nsString(st) : '');
    sel = json === null ? null : JSON.parse(json)[1];
  } else {
    sel = N.selector(String(v), st ? nsString(st) : '');
  }
  if (sel === null) return;
  rs.sel = sel;
  changed(rs.sheet);
};
getter(CSSStyleRule, 'selectorText', selectorGet, selectorSet);
const styleGetter = (descriptors) => function () { return styleOf(rsOf(this), descriptors); };
const styleSetter = function (v) { this.style.cssText = v; };
getter(CSSStyleRule, 'style', styleGetter(false), styleSetter);
getter(CSSNestedDeclarations, 'style', styleGetter(false), styleSetter);
getter(CSSFontFaceRule, 'style', styleGetter(true), styleSetter);
getter(CSSPageRule, 'style', styleGetter(false), styleSetter);
getter(CSSPageRule, 'selectorText', function () { return rsOf(this).sel; }, function (v) {
  const rs = rsOf(this);
  const t = String(v).trim();
  if (t !== '' && !/^([-_a-zA-Z][-_a-zA-Z0-9]*)?(:(first|left|right|blank))*$/i.test(t)) return;
  rs.sel = t.replace(/:(first|left|right|blank)/gi, (m) => m.toLowerCase());
  changed(rs.sheet);
});
getter(CSSKeyframeRule, 'style', styleGetter(false), styleSetter);
getter(CSSKeyframeRule, 'keyText', function () { return rsOf(this).key; }, function (v) {
  const rs = rsOf(this);
  const k = N.keyframeKey(String(v));
  if (k === null) throw DOMEx("Failed to set the 'keyText' property on 'CSSKeyframeRule': The key '" + v + "' is invalid and cannot be parsed", 'SyntaxError');
  rs.key = k;
  changed(rs.sheet);
});
getter(CSSKeyframesRule, 'name', function () { return rsOf(this).name; }, function (v) {
  const rs = rsOf(this); rs.name = String(v); changed(rs.sheet);
});
getter(CSSKeyframesRule, 'cssRules', function () { const rs = rsOf(this); return ruleListOf(rs, () => rulesOf(rs)); });
getter(CSSKeyframesRule, 'length', function () { return rulesOf(rsOf(this)).length; });
method(CSSKeyframesRule, 'appendRule', function appendRule(rule) {
  need(1, arguments.length, 'appendRule', 'CSSKeyframesRule');
  const rs = rsOf(this);
  const m = /^\s*([^{]*)\{([\s\S]*)\}\s*$/.exec(String(rule));
  if (!m) return;
  const key = N.keyframeKey(m[1]);
  if (key === null) return;
  const decls = JSON.parse(N.declarations(m[2], false)).filter((d) => !d[2]);
  rulesOf(rs).push(makeRule(['keyframe', key, decls], rs.sheet, this));
  changed(rs.sheet);
});
const findIndex = (rs, select) => {
  const key = N.keyframeKey(String(select));
  if (key === null) return -1;
  const list = rulesOf(rs);
  for (let i = list.length - 1; i >= 0; i--) if (RS.get(list[i]).key === key) return i;
  return -1;
};
method(CSSKeyframesRule, 'deleteRule', function deleteRule(select) {
  need(1, arguments.length, 'deleteRule', 'CSSKeyframesRule');
  const rs = rsOf(this);
  const i = findIndex(rs, select);
  if (i >= 0) { const r = rulesOf(rs)[i]; rulesOf(rs).splice(i, 1); RS.get(r).parent = null; RS.get(r).sheet = null; changed(rs.sheet); }
});
method(CSSKeyframesRule, 'findRule', function findRule(select) {
  need(1, arguments.length, 'findRule', 'CSSKeyframesRule');
  const rs = rsOf(this);
  const i = findIndex(rs, select);
  return i >= 0 ? rulesOf(rs)[i] : null;
});
getter(CSSImportRule, 'href', function () { return rsOf(this).href; });
getter(CSSImportRule, 'media', function () { const rs = rsOf(this); return mediaListOf(rs, () => changed(rs.sheet)); }, function (v) { this.media.mediaText = v; });
getter(CSSImportRule, 'layerName', function () { return rsOf(this).layer; });
getter(CSSImportRule, 'supportsText', function () { return rsOf(this).supports; });
getter(CSSImportRule, 'styleSheet', function () {
  const rs = rsOf(this);
  if (rs.child === undefined) {
    const parent = rs.sheet ? SS.get(rs.sheet) : null;
    const base = parent ? (parent.href || parent.baseURL) : null;
    const href = N.resolve(rs.href, base);
    const json = href === null ? null : N.importRules(href);
    rs.child = json === null ? null : newSheet({ ownerRule: this, href, json, media: rs.media });
  }
  return rs.child;
});
getter(CSSNamespaceRule, 'namespaceURI', function () { return rsOf(this).uri; });
getter(CSSNamespaceRule, 'prefix', function () { return rsOf(this).prefix; });
getter(CSSLayerStatementRule, 'nameList', function () {
  const rs = rsOf(this);
  return rs.frozen || (rs.frozen = Object.freeze(rs.names.slice()));
});
const descriptor = (C, prop, css) => getter(C, prop, function () {
  const d = declsOf(rsOf(this)).find((x) => x[0] === css);
  return d ? d[1] : '';
}, function (v) {
  const rs = rsOf(this);
  const list = declsOf(rs).filter((x) => x[0] !== css);
  if (String(v) !== '') list.push([css, String(v), false]);
  if (rs.style) N.setBlockDecls(rs.style, JSON.stringify(list)); else rs.decls = list;
  changed(rs.sheet);
});
getter(CSSCounterStyleRule, 'name', function () { return rsOf(this).name; }, function (v) {
  const rs = rsOf(this);
  const t = String(v);
  if (!isIdent(t) || /^(none|decimal|disc|inherit|initial|unset)$/i.test(t)) return;
  rs.name = t;
  changed(rs.sheet);
});
for (const [p, c] of [['system', 'system'], ['symbols', 'symbols'], ['additiveSymbols', 'additive-symbols'], ['negative', 'negative'],
  ['prefix', 'prefix'], ['suffix', 'suffix'], ['range', 'range'], ['pad', 'pad'], ['speakAs', 'speak-as'], ['fallback', 'fallback']]) {
  descriptor(CSSCounterStyleRule, p, c);
}
getter(CSSPropertyRule, 'name', function () { return rsOf(this).name; });
getter(CSSPropertyRule, 'syntax', function () { const d = declsOf(rsOf(this)).find((x) => x[0] === 'syntax'); return d ? d[1].replace(/^"(.*)"$/, '$1') : ''; });
getter(CSSPropertyRule, 'inherits', function () { const d = declsOf(rsOf(this)).find((x) => x[0] === 'inherits'); return !!d && d[1] === 'true'; });
getter(CSSPropertyRule, 'initialValue', function () { const d = declsOf(rsOf(this)).find((x) => x[0] === 'initial-value'); return d ? d[1] : null; });
getter(CSSFontPaletteValuesRule, 'name', function () { return rsOf(this).name; });
for (const [p, c] of [['fontFamily', 'font-family'], ['basePalette', 'base-palette'], ['overrideColors', 'override-colors']]) {
  getter(CSSFontPaletteValuesRule, p, function () { const d = declsOf(rsOf(this)).find((x) => x[0] === c); return d ? d[1] : ''; });
}

// ----- documents -----
const docLists = new WeakMap();
const styleSheets = (doc) => {
  let l = docLists.get(doc);
  if (!l) {
    l = makeList(StyleSheetList, { items: () => {
      const owners = N.owners(doc);
      const out = [];
      for (const el of owners) { const s = sheetOf(el); if (s) out.push(s); }
      return out;
    } });
    docLists.set(doc, l);
  }
  return l;
};

const adoptedState = new WeakMap();
const readopt = (doc) => {
  const a = adoptedState.get(doc);
  const parts = [];
  if (a) {
    for (const s of a.list) {
      const st = SS.get(s);
      if (!st || st.disabled) continue;
      parts.push(sheetText(st), st.media.join(', '));
    }
  }
  N.adopt(doc, parts.join('\0'));
};
const checkAdoptable = (doc, list) => {
  for (const s of list) {
    const st = SS.get(s);
    if (!st) throw new TypeError("Failed to set the 'adoptedStyleSheets' property on 'Document': Failed to convert value to 'CSSStyleSheet'.");
    if (!st.constructed) throw DOMEx("Failed to set the 'adoptedStyleSheets' property on 'Document': Can't adopt non-constructed stylesheets.", 'NotAllowedError');
    if (st.constructorDocument !== doc && st.constructorDocument !== null) {
      throw DOMEx("Failed to set the 'adoptedStyleSheets' property on 'Document': Sharing constructed stylesheets in multiple documents is not allowed", 'NotAllowedError');
    }
  }
};
const adoptedOf = (doc) => {
  let a = adoptedState.get(doc);
  if (!a) {
    const list = [];
    const sync = () => {
      const old = a.sheets;
      for (const s of old) if (!list.includes(s)) { const st = SS.get(s); if (st) st.docs.delete(doc); }
      for (const s of list) { const st = SS.get(s); if (st) st.docs.add(doc); }
      a.sheets = list.slice();
      readopt(doc);
    };
    const proxy = new Proxy(list, {
      set(t, k, v, r) {
        if (typeof k === 'string' && /^(0|[1-9][0-9]*)$/.test(k)) checkAdoptable(doc, [v]);
        const ok = Reflect.set(t, k, v, r === proxy ? t : r);
        sync();
        return ok;
      },
      defineProperty(t, k, d) {
        if (typeof k === 'string' && /^(0|[1-9][0-9]*)$/.test(k) && 'value' in d) checkAdoptable(doc, [d.value]);
        const ok = Reflect.defineProperty(t, k, d);
        sync();
        return ok;
      },
      deleteProperty(t, k) { const ok = Reflect.deleteProperty(t, k); sync(); return ok; },
    });
    a = { list, proxy, sheets: [] };
    adoptedState.set(doc, a);
  }
  return a;
};
const getAdopted = (doc) => adoptedOf(doc).proxy;
const setAdopted = (doc, value) => {
  if (value === null || typeof value !== 'object' || typeof value[Symbol.iterator] !== 'function') {
    throw new TypeError("Failed to set the 'adoptedStyleSheets' property on 'Document': The provided value cannot be converted to a sequence.");
  }
  const items = Array.from(value);
  checkAdoptable(doc, items);
  const a = adoptedOf(doc);
  a.list.length = 0;
  for (const s of items) a.list.push(s);
  for (const s of a.sheets) if (!a.list.includes(s)) { const st = SS.get(s); if (st) st.docs.delete(doc); }
  for (const s of a.list) { const st = SS.get(s); if (st) st.docs.add(doc); }
  a.sheets = a.list.slice();
  readopt(doc);
};

const styleDisabled = (el) => { const s = sheetOf(el); return s ? SS.get(s).disabled : false; };
const setStyleDisabled = (el, v) => { const s = sheetOf(el); if (s) s.disabled = v; };

return {
  StyleSheet, CSSStyleSheet, StyleSheetList, MediaList, CSSRuleList, CSSRule, CSSStyleRule, CSSGroupingRule, CSSConditionRule,
  CSSMediaRule, CSSSupportsRule, CSSContainerRule, CSSImportRule, CSSFontFaceRule, CSSPageRule, CSSKeyframesRule, CSSKeyframeRule,
  CSSNamespaceRule, CSSLayerBlockRule, CSSLayerStatementRule, CSSCounterStyleRule, CSSPropertyRule, CSSFontPaletteValuesRule,
  CSSStartingStyleRule, CSSScopeRule, CSSNestedDeclarations, CSSMarginRule,
  sheetOf, styleSheets, getAdopted, setAdopted, styleDisabled, setStyleDisabled,
};
})
