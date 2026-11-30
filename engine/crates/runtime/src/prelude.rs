//! The parts of the platform written in JavaScript: `DOMException`,
//! `AbortController` and `AbortSignal`, the legacy factory functions
//! (`Image`, `Option`, `Audio`), the iterable declarations of the
//! collections, and small globals (`structuredClone`, `crypto`, ...).

use feather_js::{Cx, Thrown, Value};

use crate::binding::host_opt;
use crate::ConsoleLevel;

const PRELUDE: &str = r#"(() => {
'use strict';
const define = (o, name, value, enumerable = false) =>
  Object.defineProperty(o, name, { value, writable: true, enumerable, configurable: true });

// ----- DOMException -----
const codes = { IndexSizeError: 1, DOMStringSizeError: 2, HierarchyRequestError: 3,
  WrongDocumentError: 4, InvalidCharacterError: 5, NoDataAllowedError: 6,
  NoModificationAllowedError: 7, NotFoundError: 8, NotSupportedError: 9,
  InUseAttributeError: 10, InvalidStateError: 11, SyntaxError: 12,
  InvalidModificationError: 13, NamespaceError: 14, InvalidAccessError: 15,
  ValidationError: 16, TypeMismatchError: 17, SecurityError: 18, NetworkError: 19,
  AbortError: 20, URLMismatchError: 21, QuotaExceededError: 22, TimeoutError: 23,
  InvalidNodeTypeError: 24, DataCloneError: 25 };
const constNames = ['INDEX_SIZE_ERR', 'DOMSTRING_SIZE_ERR', 'HIERARCHY_REQUEST_ERR',
  'WRONG_DOCUMENT_ERR', 'INVALID_CHARACTER_ERR', 'NO_DATA_ALLOWED_ERR',
  'NO_MODIFICATION_ALLOWED_ERR', 'NOT_FOUND_ERR', 'NOT_SUPPORTED_ERR',
  'INUSE_ATTRIBUTE_ERR', 'INVALID_STATE_ERR', 'SYNTAX_ERR', 'INVALID_MODIFICATION_ERR',
  'NAMESPACE_ERR', 'INVALID_ACCESS_ERR', 'VALIDATION_ERR', 'TYPE_MISMATCH_ERR',
  'SECURITY_ERR', 'NETWORK_ERR', 'ABORT_ERR', 'URL_MISMATCH_ERR', 'QUOTA_EXCEEDED_ERR',
  'TIMEOUT_ERR', 'INVALID_NODE_TYPE_ERR', 'DATA_CLONE_ERR'];
const exceptionData = new WeakMap();
const exceptionOf = (e) => {
  const d = exceptionData.get(e);
  if (d === undefined) throw new TypeError('Illegal invocation');
  return d;
};
class DOMException extends Error {
  constructor(message = '', name = 'Error') {
    super();
    exceptionData.set(this, { message: String(message), name: String(name) });
  }
  get name() { return exceptionOf(this).name; }
  get message() { return exceptionOf(this).message; }
  get code() { const n = exceptionOf(this).name; return Object.prototype.hasOwnProperty.call(codes, n) ? codes[n] : 0; }
}
for (const key of ['name', 'message', 'code']) {
  const d = Object.getOwnPropertyDescriptor(DOMException.prototype, key);
  d.enumerable = true;
  Object.defineProperty(DOMException.prototype, key, d);
}
constNames.forEach((name, i) => {
  const d = { value: i + 1, writable: false, enumerable: true, configurable: false };
  Object.defineProperty(DOMException, name, d);
  Object.defineProperty(DOMException.prototype, name, d);
});
Object.defineProperty(DOMException.prototype, Symbol.toStringTag, { value: 'DOMException', configurable: true });
define(globalThis, 'DOMException', DOMException);

// ----- AbortSignal and AbortController -----
const secret = {};
const signals = new WeakMap();
const signalOf = (s) => {
  const d = signals.get(s);
  if (d === undefined) throw new TypeError('Illegal invocation');
  return d;
};
const dispatch = EventTarget.prototype.dispatchEvent;
const addListener = EventTarget.prototype.addEventListener;
const removeListener = EventTarget.prototype.removeEventListener;
function signalAbort(signal, reason) {
  const d = signalOf(signal);
  if (d.aborted) return;
  d.aborted = true;
  d.reason = reason === undefined ? new DOMException('signal is aborted without reason', 'AbortError') : reason;
  const dependents = d.dependents.splice(0);
  for (const dep of dependents) {
    const target = dep.deref ? dep.deref() : dep;
    if (target !== undefined && !signalOf(target).aborted) {
      signalOf(target).aborted = true;
      signalOf(target).reason = d.reason;
    }
  }
  dispatch.call(signal, new Event('abort'));
  for (const dep of dependents) {
    const target = dep.deref ? dep.deref() : dep;
    if (target !== undefined) dispatch.call(target, new Event('abort'));
  }
}
class AbortSignal extends EventTarget {
  constructor(token) {
    if (token !== secret) throw new TypeError('Illegal constructor');
    super();
    signals.set(this, { aborted: false, reason: undefined, dependents: [], handler: null, wrapper: null });
  }
  get aborted() { return signalOf(this).aborted; }
  get reason() { return signalOf(this).reason; }
  throwIfAborted() { const d = signalOf(this); if (d.aborted) throw d.reason; }
  get onabort() { return signalOf(this).handler; }
  set onabort(f) {
    const d = signalOf(this);
    d.handler = (typeof f === 'function' || (typeof f === 'object' && f !== null)) ? f : null;
    if (d.handler !== null && d.wrapper === null) {
      d.wrapper = (e) => { const h = d.handler; if (typeof h === 'function') return h.call(this, e); };
      addListener.call(this, 'abort', d.wrapper);
    }
  }
  static abort(reason) {
    const s = new AbortSignal(secret);
    signalAbort(s, reason);
    return s;
  }
  static timeout(ms) {
    const s = new AbortSignal(secret);
    setTimeout(() => signalAbort(s, new DOMException('signal timed out', 'TimeoutError')), Number(ms) || 0);
    return s;
  }
  static any(list) {
    const s = new AbortSignal(secret);
    for (const other of list) {
      const d = signalOf(other);
      if (d.aborted) { signalAbort(s, d.reason); return s; }
    }
    for (const other of list) signalOf(other).dependents.push(s);
    return s;
  }
}
for (const key of ['aborted', 'reason', 'onabort']) {
  const d = Object.getOwnPropertyDescriptor(AbortSignal.prototype, key);
  d.enumerable = true;
  Object.defineProperty(AbortSignal.prototype, key, d);
}
Object.defineProperty(AbortSignal.prototype, Symbol.toStringTag, { value: 'AbortSignal', configurable: true });
const controllers = new WeakMap();
class AbortController {
  constructor() { controllers.set(this, new AbortSignal(secret)); }
  get signal() {
    const s = controllers.get(this);
    if (s === undefined) throw new TypeError('Illegal invocation');
    return s;
  }
  abort(reason) { signalAbort(this.signal, reason); }
}
Object.defineProperty(AbortController.prototype, Symbol.toStringTag, { value: 'AbortController', configurable: true });
define(globalThis, 'AbortSignal', AbortSignal);
define(globalThis, 'AbortController', AbortController);

// ----- legacy factory functions -----
function Image(width, height) {
  if (new.target === undefined) throw new TypeError("Failed to construct 'Image': Please use the 'new' operator");
  const img = document.createElement('img');
  if (width !== undefined) img.width = width;
  if (height !== undefined) img.height = height;
  return img;
}
Image.prototype = HTMLImageElement.prototype;
function Option(text, value, defaultSelected, selected) {
  if (new.target === undefined) throw new TypeError("Failed to construct 'Option': Please use the 'new' operator");
  const o = document.createElement('option');
  if (text !== undefined && text !== '') o.appendChild(document.createTextNode(String(text)));
  if (value !== undefined) o.setAttribute('value', value);
  if (defaultSelected) o.setAttribute('selected', '');
  if (selected) o.selected = true;
  return o;
}
Option.prototype = HTMLOptionElement.prototype;
function Audio(src) {
  if (new.target === undefined) throw new TypeError("Failed to construct 'Audio': Please use the 'new' operator");
  const a = document.createElement('audio');
  a.setAttribute('preload', 'auto');
  if (src !== undefined) a.setAttribute('src', src);
  return a;
}
Audio.prototype = HTMLAudioElement.prototype;
define(globalThis, 'Image', Image);
define(globalThis, 'Option', Option);
define(globalThis, 'Audio', Audio);

// ----- iterable declarations -----
const A = Array.prototype;
for (const C of [NodeList, DOMTokenList, RadioNodeList]) {
  define(C.prototype, 'forEach', A.forEach, true);
  define(C.prototype, 'entries', A.entries, true);
  define(C.prototype, 'keys', A.keys, true);
  define(C.prototype, 'values', A.values, true);
  define(C.prototype, Symbol.iterator, A.values);
}
for (const C of [HTMLCollection, NamedNodeMap, CSSStyleDeclaration]) {
  define(C.prototype, Symbol.iterator, A.values);
}

// ----- small globals -----
function clone(value, seen) {
  if (typeof value === 'function' || typeof value === 'symbol') {
    throw new DOMException('The value could not be cloned.', 'DataCloneError');
  }
  if (typeof value !== 'object' || value === null) return value;
  if (seen.has(value)) return seen.get(value);
  if (value instanceof Node || value instanceof Event) {
    throw new DOMException('The value could not be cloned.', 'DataCloneError');
  }
  let out;
  if (Array.isArray(value)) {
    out = []; seen.set(value, out);
    for (let i = 0; i < value.length; i++) out[i] = clone(value[i], seen);
    return out;
  }
  if (netExports !== null && netShared.blob.isBlob(value)) {
    const B = netShared.blob;
    out = value instanceof netExports.File ? B.makeFile(B.bytesOf(value), value.name, value.type, value.lastModified) : value.slice(0, value.size, value.type);
    seen.set(value, out);
    return out;
  }
  if (value instanceof Date) { out = new Date(value.getTime()); seen.set(value, out); return out; }
  if (value instanceof RegExp) { out = new RegExp(value.source, value.flags); seen.set(value, out); return out; }
  if (value instanceof Map) {
    out = new Map(); seen.set(value, out);
    for (const [k, v] of value) out.set(clone(k, seen), clone(v, seen));
    return out;
  }
  if (value instanceof Set) {
    out = new Set(); seen.set(value, out);
    for (const v of value) out.add(clone(v, seen));
    return out;
  }
  if (value instanceof Error) {
    out = new (globalThis[value.name] || Error)(value.message); seen.set(value, out);
    return out;
  }
  out = {}; seen.set(value, out);
  for (const k of Object.keys(value)) out[k] = clone(value[k], seen);
  return out;
}
define(globalThis, 'structuredClone', function structuredClone(value) {
  if (arguments.length === 0) throw new TypeError("Failed to execute 'structuredClone' on 'Window': 1 argument required, but only 0 present.");
  return clone(value, new Map());
});
define(globalThis, 'requestIdleCallback', function requestIdleCallback(cb) {
  return setTimeout(() => cb({ didTimeout: false, timeRemaining: () => 50 }), 1);
});
define(globalThis, 'cancelIdleCallback', function cancelIdleCallback(id) { clearTimeout(id); });
const registry = new Map();
const customElements = {
  define(name, ctor) {
    if (registry.has(name)) throw new DOMException(`'${name}' has already been defined.`, 'NotSupportedError');
    registry.set(name, ctor);
    console.warn(`custom element '${name}' is registered but not upgraded`);
  },
  get(name) { return registry.get(name); },
  getName(ctor) { for (const [n, c] of registry) if (c === ctor) return n; return null; },
  whenDefined(name) { return registry.has(name) ? Promise.resolve(registry.get(name)) : new Promise(() => {}); },
  upgrade() {},
};
define(globalThis, 'customElements', customElements);
const crypto = {
  getRandomValues(array) {
    if (!ArrayBuffer.isView(array)) throw new TypeError('The argument is not an integer typed array.');
    for (let i = 0; i < array.length; i++) array[i] = Math.floor(Math.random() * 4294967296);
    return array;
  },
  randomUUID() {
    const h = '0123456789abcdef';
    let s = '';
    for (let i = 0; i < 36; i++) {
      if (i === 8 || i === 13 || i === 18 || i === 23) s += '-';
      else if (i === 14) s += '4';
      else if (i === 19) s += h[8 + Math.floor(Math.random() * 4)];
      else s += h[Math.floor(Math.random() * 16)];
    }
    return s;
  },
};
define(globalThis, 'crypto', crypto);

// ----- Geometry interfaces (DOMPoint, DOMRect, DOMRectList, DOMQuad) -----
const num = (v) => Number(v);
const pointData = new WeakMap();
const pd = (p) => { const d = pointData.get(p); if (d === undefined) throw new TypeError('Illegal invocation'); return d; };
class DOMPointReadOnly {
  constructor(x = 0, y = 0, z = 0, w = 1) { pointData.set(this, { x: num(x), y: num(y), z: num(z), w: num(w) }); }
  static fromPoint(o = {}) { return new this(o.x ?? 0, o.y ?? 0, o.z ?? 0, o.w ?? 1); }
  get x() { return pd(this).x; }
  get y() { return pd(this).y; }
  get z() { return pd(this).z; }
  get w() { return pd(this).w; }
  matrixTransform() { return new DOMPoint(this.x, this.y, this.z, this.w); }
  toJSON() { const d = pd(this); return { x: d.x, y: d.y, z: d.z, w: d.w }; }
}
class DOMPoint extends DOMPointReadOnly {
  static fromPoint(o = {}) { return new DOMPoint(o.x ?? 0, o.y ?? 0, o.z ?? 0, o.w ?? 1); }
  get x() { return pd(this).x; } set x(v) { pd(this).x = num(v); }
  get y() { return pd(this).y; } set y(v) { pd(this).y = num(v); }
  get z() { return pd(this).z; } set z(v) { pd(this).z = num(v); }
  get w() { return pd(this).w; } set w(v) { pd(this).w = num(v); }
}
const rectData = new WeakMap();
const rd = (r) => { const d = rectData.get(r); if (d === undefined) throw new TypeError('Illegal invocation'); return d; };
const nmin = (a, b) => (Number.isNaN(a) || Number.isNaN(b)) ? NaN : Math.min(a, b);
const nmax = (a, b) => (Number.isNaN(a) || Number.isNaN(b)) ? NaN : Math.max(a, b);
class DOMRectReadOnly {
  constructor(x = 0, y = 0, width = 0, height = 0) { rectData.set(this, { x: num(x), y: num(y), width: num(width), height: num(height) }); }
  static fromRect(o = {}) { return new this(o.x ?? 0, o.y ?? 0, o.width ?? 0, o.height ?? 0); }
  get x() { return rd(this).x; }
  get y() { return rd(this).y; }
  get width() { return rd(this).width; }
  get height() { return rd(this).height; }
  get top() { const d = rd(this); return nmin(d.y, d.y + d.height); }
  get right() { const d = rd(this); return nmax(d.x, d.x + d.width); }
  get bottom() { const d = rd(this); return nmax(d.y, d.y + d.height); }
  get left() { const d = rd(this); return nmin(d.x, d.x + d.width); }
  toJSON() { const d = rd(this); return { x: d.x, y: d.y, width: d.width, height: d.height, top: this.top, right: this.right, bottom: this.bottom, left: this.left }; }
}
class DOMRect extends DOMRectReadOnly {
  static fromRect(o = {}) { return new DOMRect(o.x ?? 0, o.y ?? 0, o.width ?? 0, o.height ?? 0); }
  get x() { return rd(this).x; } set x(v) { rd(this).x = num(v); }
  get y() { return rd(this).y; } set y(v) { rd(this).y = num(v); }
  get width() { return rd(this).width; } set width(v) { rd(this).width = num(v); }
  get height() { return rd(this).height; } set height(v) { rd(this).height = num(v); }
}
const listData = new WeakMap();
class DOMRectList {
  constructor() { throw new TypeError('Illegal constructor'); }
  get length() { const d = listData.get(this); if (d === undefined) throw new TypeError('Illegal invocation'); return d.length; }
  item(i) { const d = listData.get(this); if (d === undefined) throw new TypeError('Illegal invocation'); return d[i >>> 0] ?? null; }
}
DOMRectList.prototype[Symbol.iterator] = Array.prototype[Symbol.iterator];
const makeRectList = (rects) => {
  const l = Object.create(DOMRectList.prototype);
  listData.set(l, rects);
  rects.forEach((r, i) => Object.defineProperty(l, i, { value: r, enumerable: true, configurable: true }));
  return l;
};
class DOMQuad {
  constructor(p1 = {}, p2 = {}, p3 = {}, p4 = {}) {
    this._p = [DOMPoint.fromPoint(p1), DOMPoint.fromPoint(p2), DOMPoint.fromPoint(p3), DOMPoint.fromPoint(p4)];
  }
  static fromRect(r = {}) { const x = r.x ?? 0, y = r.y ?? 0, w = r.width ?? 0, h = r.height ?? 0; return new DOMQuad({ x, y }, { x: x + w, y }, { x: x + w, y: y + h }, { x, y: y + h }); }
  static fromQuad(q = {}) { return new DOMQuad(q.p1, q.p2, q.p3, q.p4); }
  get p1() { return this._p[0]; } get p2() { return this._p[1]; } get p3() { return this._p[2]; } get p4() { return this._p[3]; }
  getBounds() {
    const xs = this._p.map((p) => p.x), ys = this._p.map((p) => p.y);
    const l = xs.reduce(nmin), t = ys.reduce(nmin);
    return new DOMRect(l, t, xs.reduce(nmax) - l, ys.reduce(nmax) - t);
  }
  toJSON() { return { p1: this.p1, p2: this.p2, p3: this.p3, p4: this.p4 }; }
}
for (const C of [DOMPointReadOnly, DOMPoint, DOMRectReadOnly, DOMRect, DOMRectList, DOMQuad]) define(globalThis, C.name, C);
Object.defineProperty(globalThis, '__featherGeometry', {
  value: { rect: (x, y, w, h) => new DOMRect(x, y, w, h), list: makeRectList },
  configurable: true, writable: true, enumerable: false,
});

// ----- Selection (one range at most, as browsers keep) -----
const selections = new WeakMap();
const selectionData = new WeakMap();
const selOf = (s) => {
  const d = selectionData.get(s);
  if (d === undefined) throw new TypeError('Illegal invocation');
  return d;
};
const docRoot = (n) => { while (n.parentNode) n = n.parentNode; return n; };
class Selection {
  constructor() { throw new TypeError('Illegal constructor'); }
  get anchorNode() { const d = selOf(this); return d.range ? (d.backward ? d.range.endContainer : d.range.startContainer) : null; }
  get anchorOffset() { const d = selOf(this); return d.range ? (d.backward ? d.range.endOffset : d.range.startOffset) : 0; }
  get focusNode() { const d = selOf(this); return d.range ? (d.backward ? d.range.startContainer : d.range.endContainer) : null; }
  get focusOffset() { const d = selOf(this); return d.range ? (d.backward ? d.range.startOffset : d.range.endOffset) : 0; }
  get isCollapsed() { const d = selOf(this); return !d.range || d.range.collapsed; }
  get rangeCount() { return selOf(this).range ? 1 : 0; }
  get type() { const d = selOf(this); return !d.range ? 'None' : (d.range.collapsed ? 'Caret' : 'Range'); }
  get direction() { const d = selOf(this); return !d.range || d.range.collapsed ? 'none' : (d.backward ? 'backward' : 'forward'); }
  getRangeAt(index) {
    if (arguments.length < 1) throw new TypeError("Failed to execute 'getRangeAt' on 'Selection': 1 argument required, but only 0 present.");
    const d = selOf(this);
    index = Number(index) >>> 0;
    if (!d.range || index !== 0) throw new DOMException('The index is not in the allowed range.', 'IndexSizeError');
    return d.range;
  }
  addRange(range) {
    if (!(range instanceof Range)) throw new TypeError("Failed to execute 'addRange' on 'Selection': parameter 1 is not of type 'Range'.");
    const d = selOf(this);
    if (docRoot(range.startContainer) !== d.doc || d.range) return;
    d.range = range; d.backward = false;
  }
  removeRange(range) {
    if (!(range instanceof Range)) throw new TypeError("Failed to execute 'removeRange' on 'Selection': parameter 1 is not of type 'Range'.");
    const d = selOf(this);
    if (d.range !== range) throw new DOMException('The range is not in the selection.', 'NotFoundError');
    d.range = null;
  }
  removeAllRanges() { selOf(this).range = null; }
  empty() { selOf(this).range = null; }
  collapse(node, offset = 0) {
    const d = selOf(this);
    if (node === null) { d.range = null; return; }
    if (arguments.length < 1) throw new TypeError("Failed to execute 'collapse' on 'Selection': 1 argument required, but only 0 present.");
    if (node.nodeType === Node.DOCUMENT_TYPE_NODE) throw new DOMException('The node is a doctype.', 'InvalidNodeTypeError');
    offset = Number(offset) >>> 0;
    const len = node.nodeType === 1 || node.nodeType === 9 || node.nodeType === 11 ? node.childNodes.length : (node.length ?? node.nodeValue?.length ?? 0);
    if (offset > len) throw new DOMException('The offset is out of range.', 'IndexSizeError');
    if (docRoot(node) !== d.doc) return;
    const r = d.doc.createRange();
    r.setStart(node, offset);
    d.range = r; d.backward = false;
  }
  setPosition(node, offset = 0) { return this.collapse(node, offset); }
  collapseToStart() {
    const d = selOf(this);
    if (!d.range) throw new DOMException('There is no selection.', 'InvalidStateError');
    const r = d.doc.createRange(); r.setStart(d.range.startContainer, d.range.startOffset);
    d.range = r; d.backward = false;
  }
  collapseToEnd() {
    const d = selOf(this);
    if (!d.range) throw new DOMException('There is no selection.', 'InvalidStateError');
    const r = d.doc.createRange(); r.setStart(d.range.endContainer, d.range.endOffset);
    d.range = r; d.backward = false;
  }
  extend(node, offset = 0) {
    const d = selOf(this);
    if (!d.range) throw new DOMException('There is no selection.', 'InvalidStateError');
    if (docRoot(node) !== d.doc) return;
    const anchor = [this.anchorNode, this.anchorOffset];
    const r = d.doc.createRange();
    r.setStart(anchor[0], anchor[1]);
    const probe = d.doc.createRange();
    probe.setStart(node, offset);
    if (r.compareBoundaryPoints(Range.START_TO_START, probe) <= 0) { r.setEnd(node, offset); d.backward = false; }
    else { r.setStart(node, offset); r.setEnd(anchor[0], anchor[1]); d.backward = true; }
    d.range = r;
  }
  setBaseAndExtent(anchorNode, anchorOffset, focusNode, focusOffset) {
    if (arguments.length < 4) throw new TypeError("Failed to execute 'setBaseAndExtent' on 'Selection': 4 arguments required.");
    const d = selOf(this);
    if (docRoot(anchorNode) !== d.doc || docRoot(focusNode) !== d.doc) return;
    const r = d.doc.createRange();
    const a = d.doc.createRange(); a.setStart(anchorNode, anchorOffset);
    const f = d.doc.createRange(); f.setStart(focusNode, focusOffset);
    if (a.compareBoundaryPoints(Range.START_TO_START, f) <= 0) { r.setStart(anchorNode, anchorOffset); r.setEnd(focusNode, focusOffset); d.backward = false; }
    else { r.setStart(focusNode, focusOffset); r.setEnd(anchorNode, anchorOffset); d.backward = true; }
    d.range = r;
  }
  selectAllChildren(node) {
    const d = selOf(this);
    if (node.nodeType === Node.DOCUMENT_TYPE_NODE) throw new DOMException('The node is a doctype.', 'InvalidNodeTypeError');
    if (docRoot(node) !== d.doc) return;
    const r = d.doc.createRange(); r.selectNodeContents(node);
    d.range = r; d.backward = false;
  }
  deleteFromDocument() { const d = selOf(this); if (d.range) d.range.deleteContents(); }
  containsNode(node, allowPartial = false) {
    const d = selOf(this);
    if (!d.range || docRoot(node) !== d.doc) return false;
    const r = d.range;
    const parent = node.parentNode;
    if (!parent) return false;
    const idx = Array.prototype.indexOf.call(parent.childNodes, node);
    const len = node.nodeType === 1 || node.nodeType === 11 ? node.childNodes.length : (node.length ?? 0);
    const startsAfter = r.comparePoint(node, 0) >= 0;
    const endsBefore = r.comparePoint(node, len) <= 0;
    if (allowPartial) return r.intersectsNode(node);
    return startsAfter && endsBefore && idx >= 0;
  }
  toString() { const d = selOf(this); return d.range ? d.range.toString() : ''; }
}
Object.defineProperty(Selection.prototype, Symbol.toStringTag, { value: 'Selection', configurable: true });
define(globalThis, 'Selection', Selection);
const selectionFor = (doc) => {
  let s = selections.get(doc);
  if (s === undefined) {
    s = Object.create(Selection.prototype);
    selectionData.set(s, { doc, range: null, backward: false });
    selections.set(doc, s);
  }
  return s;
};
define(Document.prototype, 'getSelection', function getSelection() {
  if (!(this instanceof Document)) throw new TypeError('Illegal invocation');
  return this.defaultView === null ? null : selectionFor(this);
});
define(globalThis, 'getSelection', function getSelection() { return selectionFor(document); });

// ----- FormData (strings only; the entry list comes from the form) -----
const formEntries = globalThis.__featherFormEntries;
delete globalThis.__featherFormEntries;
const formDataEntries = new WeakMap();
const entriesOf = (f) => {
  const e = formDataEntries.get(f);
  if (e === undefined) throw new TypeError('Illegal invocation');
  return e;
};
const usv = (v) => String(v).replace(/[�-�]/g, (c, i, s) => {
  const code = c.charCodeAt(0);
  if (code <= 0xDBFF) { const n = s.charCodeAt(i + 1); if (n >= 0xDC00 && n <= 0xDFFF) return c; }
  else { const p = s.charCodeAt(i - 1); if (p >= 0xD800 && p <= 0xDBFF) return c; }
  return '�';
});
// ----- the network and file interfaces (net.js), compiled on first use -----
const netNatives = globalThis.__featherNet;
delete globalThis.__featherNet;
const netShared = { formEntriesOf: (f) => entriesOf(f) };
let netExports = null;
const NET_GLOBALS = ['TextEncoder', 'TextDecoder', 'Blob', 'File', 'FileReader', 'Headers', 'Request', 'Response',
  'fetch', 'ReadableStream', 'ReadableStreamDefaultReader', 'ReadableStreamDefaultController', 'WritableStream',
  'XMLHttpRequestEventTarget', 'XMLHttpRequestUpload', 'XMLHttpRequest', 'WebSocket', 'EventSource'];
const loadNet = () => {
  if (netExports === null) {
    netExports = netNatives.load()(netNatives, netShared);
    for (const name of NET_GLOBALS) {
      const d = Object.getOwnPropertyDescriptor(globalThis, name);
      if (d && d.get && d.get.featherLazy) define(globalThis, name, netExports[name]);
    }
    for (const name of ['createObjectURL', 'revokeObjectURL']) {
      const d = Object.getOwnPropertyDescriptor(URL, name);
      if (d && d.get && d.get.featherLazy) define(URL, name, netExports[name], true);
    }
  }
  return netExports;
};
const lazy = (o, name, enumerable) => {
  const get = function () { return loadNet()[name]; };
  get.featherLazy = true;
  Object.defineProperty(o, name, {
    get, set(v) { define(this, name, v, enumerable); }, enumerable, configurable: true,
  });
};
if (netNatives) {
  for (const name of NET_GLOBALS) lazy(globalThis, name, false);
  if (typeof URL === 'function') { lazy(URL, 'createObjectURL', true); lazy(URL, 'revokeObjectURL', true); }
}
// ----- <canvas> (canvas.js), compiled on first use -----
const canvasNatives = globalThis.__featherCanvas;
delete globalThis.__featherCanvas;
let canvasExports = null;
const CANVAS_GLOBALS = ['CanvasRenderingContext2D', 'OffscreenCanvasRenderingContext2D', 'CanvasGradient', 'CanvasPattern',
  'Path2D', 'ImageData', 'TextMetrics', 'ImageBitmap', 'createImageBitmap', 'OffscreenCanvas', 'DOMMatrixReadOnly', 'DOMMatrix'];
const loadCanvas = () => {
  if (canvasExports === null) {
    canvasExports = canvasNatives.load()(canvasNatives);
    for (const name of CANVAS_GLOBALS) {
      const d = Object.getOwnPropertyDescriptor(globalThis, name);
      if (d && d.get && d.get.featherLazy) define(globalThis, name, canvasExports[name]);
    }
  }
  return canvasExports;
};
if (canvasNatives && typeof HTMLCanvasElement === 'function') {
  for (const name of CANVAS_GLOBALS) {
    const get = function () { return loadCanvas()[name]; };
    get.featherLazy = true;
    Object.defineProperty(globalThis, name, {
      get, set(v) { define(this, name, v); }, enumerable: false, configurable: true,
    });
  }
  const CP = HTMLCanvasElement.prototype;
  const brand = (o, what) => {
    if (!canvasNatives.isCanvas(o)) throw new TypeError(`Failed to execute '${what}' on 'HTMLCanvasElement': Illegal invocation`);
  };
  define(CP, 'getContext', function getContext(contextId, options = undefined) {
    brand(this, 'getContext');
    if (arguments.length < 1) throw new TypeError("Failed to execute 'getContext' on 'HTMLCanvasElement': 1 argument required, but only 0 present.");
    return loadCanvas().getContext(this, contextId, options);
  }, true);
  define(CP, 'toDataURL', function toDataURL(type = undefined, quality = undefined) {
    brand(this, 'toDataURL');
    return loadCanvas().toDataURL(this, type, quality);
  }, true);
  define(CP, 'toBlob', function toBlob(callback, type = undefined, quality = undefined) {
    brand(this, 'toBlob');
    if (arguments.length < 1) throw new TypeError("Failed to execute 'toBlob' on 'HTMLCanvasElement': 1 argument required, but only 0 present.");
    if (typeof callback !== 'function') throw new TypeError("Failed to execute 'toBlob' on 'HTMLCanvasElement': parameter 1 is not of type 'BlobCallback'.");
    loadCanvas().toBlob(this, callback, type, quality);
  }, true);
}
// ----- the CSSOM sheet model (cssom.js), compiled on first use -----
const cssNatives = globalThis.__featherCss;
delete globalThis.__featherCss;
let cssExports = null;
const CSS_GLOBALS = ['StyleSheet', 'CSSStyleSheet', 'StyleSheetList', 'MediaList', 'CSSRuleList', 'CSSRule', 'CSSStyleRule',
  'CSSGroupingRule', 'CSSConditionRule', 'CSSMediaRule', 'CSSSupportsRule', 'CSSContainerRule', 'CSSImportRule', 'CSSFontFaceRule',
  'CSSPageRule', 'CSSKeyframesRule', 'CSSKeyframeRule', 'CSSNamespaceRule', 'CSSLayerBlockRule', 'CSSLayerStatementRule',
  'CSSCounterStyleRule', 'CSSPropertyRule', 'CSSFontPaletteValuesRule', 'CSSStartingStyleRule', 'CSSScopeRule',
  'CSSNestedDeclarations', 'CSSMarginRule'];
const loadCss = () => {
  if (cssExports === null) {
    cssExports = cssNatives.load()(cssNatives);
    for (const name of CSS_GLOBALS) {
      const d = Object.getOwnPropertyDescriptor(globalThis, name);
      if (d && d.get && d.get.featherLazy) define(globalThis, name, cssExports[name]);
    }
  }
  return cssExports;
};
if (cssNatives && typeof Document === 'function') {
  for (const name of CSS_GLOBALS) {
    const get = function () { return loadCss()[name]; };
    get.featherLazy = true;
    Object.defineProperty(globalThis, name, {
      get, set(v) { define(this, name, v); }, enumerable: false, configurable: true,
    });
  }
  const accessor = (o, name, get, set) => Object.defineProperty(o, name, { get, set, enumerable: true, configurable: true });
  const isDoc = (o) => { try { return Object.prototype.toString.call(o).endsWith('Document]') && o.nodeType === 9; } catch (e) { return false; } };
  accessor(Document.prototype, 'styleSheets', function styleSheets() {
    if (!isDoc(this)) throw new TypeError('Illegal invocation');
    return loadCss().styleSheets(this);
  });
  accessor(Document.prototype, 'adoptedStyleSheets', function adoptedStyleSheets() {
    if (!isDoc(this)) throw new TypeError('Illegal invocation');
    return loadCss().getAdopted(this);
  }, function adoptedStyleSheets(v) {
    if (!isDoc(this)) throw new TypeError('Illegal invocation');
    loadCss().setAdopted(this, v);
  });
  const sheetGetter = function sheet() { return loadCss().sheetOf(this); };
  if (typeof HTMLStyleElement === 'function') {
    accessor(HTMLStyleElement.prototype, 'sheet', sheetGetter);
    accessor(HTMLStyleElement.prototype, 'disabled', function disabled() { return loadCss().styleDisabled(this); },
      function disabled(v) { loadCss().setStyleDisabled(this, !!v); });
  }
  if (typeof HTMLLinkElement === 'function') accessor(HTMLLinkElement.prototype, 'sheet', sheetGetter);
}
// ----- Web Animations (anim.js), compiled on first use -----
const animNatives = globalThis.__featherAnim;
delete globalThis.__featherAnim;
let animExports = null;
const ANIM_GLOBALS = ['AnimationTimeline', 'DocumentTimeline', 'AnimationEffect', 'KeyframeEffect', 'Animation',
  'CSSAnimation', 'CSSTransition', 'AnimationPlaybackEvent'];
const loadAnim = () => {
  if (animExports === null) {
    animExports = animNatives.load()(animNatives);
    for (const name of ANIM_GLOBALS) {
      const d = Object.getOwnPropertyDescriptor(globalThis, name);
      if (d && d.get && d.get.featherLazy) define(globalThis, name, animExports[name]);
    }
  }
  return animExports;
};
if (animNatives && typeof Document === 'function') {
  for (const name of ANIM_GLOBALS) {
    const get = function () { return loadAnim()[name]; };
    get.featherLazy = true;
    Object.defineProperty(globalThis, name, {
      get, set(v) { define(this, name, v); }, enumerable: false, configurable: true,
    });
  }
  const isNode = (o, type) => { try { return o !== null && typeof o === 'object' && o.nodeType === type && o instanceof Node; } catch (e) { return false; } };
  define(Document.prototype, 'getAnimations', function getAnimations() {
    if (!isNode(this, 9)) throw new TypeError('Illegal invocation');
    return loadAnim().getAnimations(this, true);
  }, true);
  Object.defineProperty(Document.prototype, 'timeline', {
    get: function timeline() {
      if (!isNode(this, 9)) throw new TypeError('Illegal invocation');
      return loadAnim().timelineOf(this);
    }, enumerable: true, configurable: true,
  });
  define(Element.prototype, 'getAnimations', function getAnimations(options) {
    if (!isNode(this, 1)) throw new TypeError('Illegal invocation');
    return loadAnim().getAnimations(this, !!(options && options.subtree));
  }, true);
  define(Element.prototype, 'animate', function animate(keyframes, options) {
    if (!isNode(this, 1)) throw new TypeError('Illegal invocation');
    return loadAnim().animate(this, keyframes, options);
  }, true);
}
// ----- <video> and <audio>: play promises, MediaError, TimeRanges -----
const mediaNatives = globalThis.__featherMedia;
delete globalThis.__featherMedia;
if (mediaNatives && typeof HTMLMediaElement === 'function') {
  const MP = HTMLMediaElement.prototype;
  const nativePlay = MP.play;
  const errorCode = Object.getOwnPropertyDescriptor(MP, 'error').get;
  const waiting = new WeakMap();
  mediaNatives.hook((el, how, upto) => {
    const all = waiting.get(el);
    if (!all || !all.length) return;
    const list = all.filter((p) => p.batch <= upto);
    waiting.set(el, all.filter((p) => p.batch > upto));
    for (const p of list) {
      if (how === 0) p.resolve(undefined);
      else if (how === 1) p.reject(new DOMException('The play() request was interrupted by a call to pause().', 'AbortError'));
      else p.reject(new DOMException('The element has no supported sources.', 'NotSupportedError'));
    }
  });
  define(MP, 'play', function play() {
    const r = nativePlay.call(this);
    return new Promise((resolve, reject) => {
      if (r === -1) { reject(new DOMException('The element has no supported sources.', 'NotSupportedError')); return; }
      let list = waiting.get(this);
      if (!list) waiting.set(this, (list = []));
      list.push({ resolve, reject, batch: r });
    });
  }, true);
  const KEY = {};
  class MediaError {
    constructor(key, code) {
      if (key !== KEY) throw new TypeError('Illegal constructor');
      define(this, '__code', code);
    }
  }
  const codeOf = (o) => { if (!(o instanceof MediaError)) throw new TypeError('Illegal invocation'); return o.__code; };
  Object.defineProperty(MediaError.prototype, 'code', { get() { return codeOf(this); }, enumerable: true, configurable: true });
  Object.defineProperty(MediaError.prototype, 'message', { get() { codeOf(this); return ''; }, enumerable: true, configurable: true });
  [['MEDIA_ERR_ABORTED', 1], ['MEDIA_ERR_NETWORK', 2], ['MEDIA_ERR_DECODE', 3], ['MEDIA_ERR_SRC_NOT_SUPPORTED', 4]].forEach(([k, v]) => {
    Object.defineProperty(MediaError, k, { value: v, enumerable: true });
    Object.defineProperty(MediaError.prototype, k, { value: v, enumerable: true });
  });
  Object.defineProperty(MediaError.prototype, Symbol.toStringTag, { value: 'MediaError', configurable: true });
  define(globalThis, 'MediaError', MediaError);
  const errors = new WeakMap();
  Object.defineProperty(MP, 'error', {
    get: function error() {
      const code = errorCode.call(this);
      if (code === null) { errors.delete(this); return null; }
      const cur = errors.get(this);
      if (cur && cur.__code === code) return cur;
      const e = new MediaError(KEY, code);
      errors.set(this, e);
      return e;
    },
    enumerable: true, configurable: true,
  });
  const RS = new WeakMap();
  class TimeRanges {
    constructor(key, list) {
      if (key !== KEY) throw new TypeError('Illegal constructor');
      RS.set(this, list);
    }
    get length() { const l = RS.get(this); if (!l) throw new TypeError('Illegal invocation'); return l.length / 2; }
    start(i) {
      const l = RS.get(this); if (!l) throw new TypeError('Illegal invocation');
      i = i >>> 0;
      if (i >= l.length / 2) throw new DOMException(`Failed to execute 'start' on 'TimeRanges': The index provided (${i}) is greater than or equal to the maximum bound (${l.length / 2}).`, 'IndexSizeError');
      return l[i * 2];
    }
    end(i) {
      const l = RS.get(this); if (!l) throw new TypeError('Illegal invocation');
      i = i >>> 0;
      if (i >= l.length / 2) throw new DOMException(`Failed to execute 'end' on 'TimeRanges': The index provided (${i}) is greater than or equal to the maximum bound (${l.length / 2}).`, 'IndexSizeError');
      return l[i * 2 + 1];
    }
  }
  Object.defineProperty(TimeRanges.prototype, Symbol.toStringTag, { value: 'TimeRanges', configurable: true });
  define(globalThis, 'TimeRanges', TimeRanges);
  [['buffered', 0], ['seekable', 1], ['played', 2]].forEach(([k, which]) => {
    Object.defineProperty(MP, k, {
      get() { return new TimeRanges(KEY, mediaNatives.ranges(this, which)); },
      enumerable: true, configurable: true,
    });
  });
}
const formValue = (v, filename, count) => {
  if (netExports === null || !netShared.blob.isBlob(v)) return usv(v);
  const B = netShared.blob;
  const isFile = v instanceof netExports.File;
  if (count < 3 && isFile) return v;
  const name = count >= 3 ? usv(filename) : isFile ? v.name : 'blob';
  return B.makeFile(B.bytesOf(v), name, B.typeOf(v), isFile ? v.lastModified : Date.now());
};
class FormData {
  constructor(form = undefined, submitter = null) {
    let list = [];
    if (form !== undefined) list = formEntries(form, submitter);
    formDataEntries.set(this, list);
  }
  append(name, value, filename = undefined) {
    if (arguments.length < 2) throw new TypeError("Failed to execute 'append' on 'FormData': 2 arguments required.");
    entriesOf(this).push([usv(name), formValue(value, filename, arguments.length)]);
  }
  delete(name) { const e = entriesOf(this); name = usv(name); for (let i = e.length - 1; i >= 0; i--) if (e[i][0] === name) e.splice(i, 1); }
  get(name) { name = usv(name); const f = entriesOf(this).find((x) => x[0] === name); return f ? f[1] : null; }
  getAll(name) { name = usv(name); return entriesOf(this).filter((x) => x[0] === name).map((x) => x[1]); }
  has(name) { name = usv(name); return entriesOf(this).some((x) => x[0] === name); }
  set(name, value, filename = undefined) {
    if (arguments.length < 2) throw new TypeError("Failed to execute 'set' on 'FormData': 2 arguments required.");
    const e = entriesOf(this); name = usv(name); value = formValue(value, filename, arguments.length);
    const i = e.findIndex((x) => x[0] === name);
    if (i < 0) { e.push([name, value]); return; }
    e[i] = [name, value];
    for (let j = e.length - 1; j > i; j--) if (e[j][0] === name) e.splice(j, 1);
  }
  forEach(cb, thisArg) { for (const [k, v] of entriesOf(this).slice()) cb.call(thisArg, v, k, this); }
  *entries() { const e = entriesOf(this); for (let i = 0; i < e.length; i++) yield [e[i][0], e[i][1]]; }
  *keys() { for (const [k] of this.entries()) yield k; }
  *values() { for (const [, v] of this.entries()) yield v; }
}
Object.defineProperty(FormData.prototype, Symbol.iterator, { value: FormData.prototype.entries, writable: true, configurable: true });
Object.defineProperty(FormData.prototype, Symbol.toStringTag, { value: 'FormData', configurable: true });
define(globalThis, 'FormData', FormData);
return DOMException;
})()"#;

/// Runs the prelude in the current realm and keeps `DOMException`.
pub(crate) fn run(cx: &mut Cx<'_>) {
    let realm = cx.current_realm();
    match cx.eval_script_nested(PRELUDE, realm) {
        Ok(ctor) => {
            if let Some(h) = host_opt(cx) {
                h.realm.dom_exception = ctor;
            }
            // The geometry helpers, taken off the global.
            let global = cx.global_object();
            if let Ok(helpers) = cx.get_named(global, "__featherGeometry")
                && let Some(o) = helpers.as_object()
            {
                let rect = cx.get_named(o, "rect").unwrap_or(Value::UNDEFINED);
                let list = cx.get_named(o, "list").unwrap_or(Value::UNDEFINED);
                if let Some(h) = host_opt(cx) {
                    h.realm.make_rect = rect;
                    h.realm.make_rect_list = list;
                }
                let key = cx.key("__featherGeometry");
                let _ = cx.delete(global, key);
            }
        }
        Err(Thrown::Exception) => {
            let e = cx.take_exception();
            let (name, message) = cx.describe_exception(e);
            if let Some(h) = host_opt(cx) {
                h.log(ConsoleLevel::Error, format!("prelude failed: {name}: {message}"));
            }
        }
        Err(Thrown::Terminate) => {}
    }
}
