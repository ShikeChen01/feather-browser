//! The parts of the platform written in JavaScript: `DOMException`,
//! `AbortController` and `AbortSignal`, the legacy factory functions
//! (`Image`, `Option`, `Audio`), the iterable declarations of the
//! collections, and small globals (`structuredClone`, `crypto`, ...).

use feather_js::{Cx, Thrown};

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
const formValue = (v) => (typeof Blob === 'function' && v instanceof Blob) ? v : usv(v);
class FormData {
  constructor(form = undefined, submitter = null) {
    let list = [];
    if (form !== undefined) list = formEntries(form, submitter);
    formDataEntries.set(this, list);
  }
  append(name, value) {
    if (arguments.length < 2) throw new TypeError("Failed to execute 'append' on 'FormData': 2 arguments required.");
    entriesOf(this).push([usv(name), formValue(value)]);
  }
  delete(name) { const e = entriesOf(this); name = usv(name); for (let i = e.length - 1; i >= 0; i--) if (e[i][0] === name) e.splice(i, 1); }
  get(name) { name = usv(name); const f = entriesOf(this).find((x) => x[0] === name); return f ? f[1] : null; }
  getAll(name) { name = usv(name); return entriesOf(this).filter((x) => x[0] === name).map((x) => x[1]); }
  has(name) { name = usv(name); return entriesOf(this).some((x) => x[0] === name); }
  set(name, value) {
    if (arguments.length < 2) throw new TypeError("Failed to execute 'set' on 'FormData': 2 arguments required.");
    const e = entriesOf(this); name = usv(name); value = formValue(value);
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
