// The script half of the network and file interfaces: TextEncoder,
// TextDecoder, Blob, File, FileReader, blob: URLs, Headers, ReadableStream,
// Request, Response, fetch(), XMLHttpRequest, WebSocket, EventSource.
// Compiled when a page first uses one of them; `N` holds the natives
// (net.rs), `P` what the prelude shares (FormData's entries, ...).
((N, P) => {
'use strict';
const G = globalThis;
const define = (o, name, value, enumerable = false) =>
  Object.defineProperty(o, name, { value, writable: true, enumerable, configurable: true });
const tag = (C, name) => Object.defineProperty(C.prototype, Symbol.toStringTag, { value: name, configurable: true });
const enumerate = (C, keys) => {
  for (const key of keys) {
    const d = Object.getOwnPropertyDescriptor(C.prototype, key);
    if (d) { d.enumerable = true; Object.defineProperty(C.prototype, key, d); }
  }
};
const needs = (n, got, where) => {
  if (got < n) throw new TypeError(`Failed to execute '${where}': ${n} argument${n > 1 ? 's' : ''} required, but only ${got} present.`);
};
const DOMEx = (message, name) => new DOMException(message, name);
const usv = (v) => String(v).replace(/[\uD800-\uDFFF]/g, (c, i, s) => {
  const code = c.charCodeAt(0);
  if (code <= 0xDBFF) { const n = s.charCodeAt(i + 1); if (n >= 0xDC00 && n <= 0xDFFF) return c; }
  else { const p = s.charCodeAt(i - 1); if (p >= 0xD800 && p <= 0xDBFF) return c; }
  return '�';
});
const byteString = (v) => {
  const s = String(v);
  for (let i = 0; i < s.length; i++) if (s.charCodeAt(i) > 255) throw new TypeError('Value is not a valid ByteString.');
  return s;
};
const isBufferSource = (v) => v instanceof ArrayBuffer || ArrayBuffer.isView(v) ||
  (typeof SharedArrayBuffer === 'function' && v instanceof SharedArrayBuffer);
const copyBytes = (v) => {
  if (v instanceof ArrayBuffer) return new Uint8Array(v.slice(0));
  if (ArrayBuffer.isView(v)) return new Uint8Array(v.buffer.slice(v.byteOffset, v.byteOffset + v.byteLength));
  return new Uint8Array(0);
};
const utf8 = (s) => N.encode(s);
const utf8Decode = (bytes) => N.decode('utf-8', bytes, false);
const concat = (chunks) => {
  let n = 0;
  for (const c of chunks) n += c.byteLength;
  const out = new Uint8Array(n);
  let at = 0;
  for (const c of chunks) { out.set(c, at); at += c.byteLength; }
  return out;
};
const isObject = (v) => (typeof v === 'object' && v !== null) || typeof v === 'function';
const lower = (s) => s.replace(/[A-Z]/g, (c) => c.toLowerCase());

// ----- TextEncoder / TextDecoder -----
class TextEncoder {
  get encoding() { return 'utf-8'; }
  encode(input = '') { return N.encode(String(input)); }
  encodeInto(source, destination) {
    needs(2, arguments.length, 'encodeInto');
    if (!(destination instanceof Uint8Array)) throw new TypeError("Failed to execute 'encodeInto': parameter 2 is not of type 'Uint8Array'.");
    source = String(source);
    let read = 0, written = 0;
    const room = destination.length;
    for (let i = 0; i < source.length; i++) {
      let c = source.charCodeAt(i);
      let units = 1;
      if (c >= 0xD800 && c <= 0xDBFF && i + 1 < source.length) {
        const d = source.charCodeAt(i + 1);
        if (d >= 0xDC00 && d <= 0xDFFF) { c = 0x10000 + ((c - 0xD800) << 10) + (d - 0xDC00); units = 2; }
        else c = 0xFFFD;
      } else if (c >= 0xD800 && c <= 0xDFFF) c = 0xFFFD;
      const size = c < 0x80 ? 1 : c < 0x800 ? 2 : c < 0x10000 ? 3 : 4;
      if (written + size > room) break;
      if (size === 1) destination[written] = c;
      else if (size === 2) { destination[written] = 0xC0 | (c >> 6); destination[written + 1] = 0x80 | (c & 63); }
      else if (size === 3) { destination[written] = 0xE0 | (c >> 12); destination[written + 1] = 0x80 | ((c >> 6) & 63); destination[written + 2] = 0x80 | (c & 63); }
      else { destination[written] = 0xF0 | (c >> 18); destination[written + 1] = 0x80 | ((c >> 12) & 63); destination[written + 2] = 0x80 | ((c >> 6) & 63); destination[written + 3] = 0x80 | (c & 63); }
      written += size; read += units; i += units - 1;
    }
    return { read, written };
  }
}
tag(TextEncoder, 'TextEncoder');
enumerate(TextEncoder, ['encoding', 'encode', 'encodeInto']);

const decoders = new WeakMap();
const decOf = (d) => { const s = decoders.get(d); if (!s) throw new TypeError('Illegal invocation'); return s; };
// How many bytes at the end of `b` may begin a sequence not yet complete.
function utf8Tail(b) {
  const n = b.length;
  for (let k = 1; k <= Math.min(3, n); k++) {
    const c = b[n - k];
    if ((c & 0xC0) === 0x80) continue;
    const need = c >= 0xF0 && c <= 0xF4 ? 4 : c >= 0xE0 ? 3 : c >= 0xC2 && c < 0xE0 ? 2 : 1;
    if (need > k) {
      // Only a valid prefix waits; anything else is decoded (as errors) now.
      if (k >= 2) {
        const s = b[n - k + 1];
        if (c === 0xE0 && s < 0xA0) return 0;
        if (c === 0xED && s > 0x9F) return 0;
        if (c === 0xF0 && s < 0x90) return 0;
        if (c === 0xF4 && s > 0x8F) return 0;
      }
      return k;
    }
    return 0;
  }
  return 0;
}
class TextDecoder {
  constructor(label = 'utf-8', options = {}) {
    const name = N.encoding(String(label));
    if (name === null) throw new RangeError(`The encoding label provided ('${label}') is invalid.`);
    options = options === null || options === undefined ? {} : options;
    decoders.set(this, { name, fatal: !!options.fatal, ignoreBOM: !!options.ignoreBOM, pending: new Uint8Array(0), bomSeen: false });
  }
  get encoding() { return decOf(this).name; }
  get fatal() { return decOf(this).fatal; }
  get ignoreBOM() { return decOf(this).ignoreBOM; }
  decode(input = undefined, options = {}) {
    const s = decOf(this);
    let bytes;
    if (input === undefined || input === null) bytes = new Uint8Array(0);
    else if (input instanceof ArrayBuffer || (typeof SharedArrayBuffer === 'function' && input instanceof SharedArrayBuffer)) bytes = new Uint8Array(input);
    else if (ArrayBuffer.isView(input)) bytes = new Uint8Array(input.buffer, input.byteOffset, input.byteLength);
    else throw new TypeError("Failed to execute 'decode' on 'TextDecoder': The provided value is not of type '(ArrayBuffer or ArrayBufferView)'.");
    const stream = !!(options && options.stream);
    if (s.pending.length) bytes = concat([s.pending, bytes]);
    else bytes = bytes.slice();
    let keep = 0;
    if (stream) {
      if (s.name === 'utf-8') keep = utf8Tail(bytes);
      else if (s.name === 'utf-16le' || s.name === 'utf-16be') {
        keep = bytes.length % 2;
        const n = bytes.length - keep;
        if (n >= 2) {
          const u = s.name === 'utf-16le' ? bytes[n - 2] | (bytes[n - 1] << 8) : (bytes[n - 2] << 8) | bytes[n - 1];
          if (u >= 0xD800 && u <= 0xDBFF) keep += 2;
        }
      } else if (/^(gbk|gb18030|big5|euc-jp|iso-2022-jp|shift_jis|euc-kr)$/.test(s.name)) {
        // A lead byte at the end waits for its trail bytes.
        let k = 0;
        while (k < bytes.length && k < 3 && bytes[bytes.length - 1 - k] >= 0x80) k++;
        keep = k % 2 === 1 ? 1 : 0;
        if (s.name === 'iso-2022-jp') keep = 0;
      }
    }
    s.pending = keep ? bytes.slice(bytes.length - keep) : new Uint8Array(0);
    let body = keep ? bytes.subarray(0, bytes.length - keep) : bytes;
    if (!s.bomSeen && body.length) {
      if (!s.ignoreBOM) {
        if (s.name === 'utf-8' && body[0] === 0xEF && body[1] === 0xBB && body[2] === 0xBF) body = body.subarray(3);
        else if (s.name === 'utf-16le' && body[0] === 0xFF && body[1] === 0xFE) body = body.subarray(2);
        else if (s.name === 'utf-16be' && body[0] === 0xFE && body[1] === 0xFF) body = body.subarray(2);
      }
      // A BOM split across chunks: wait for the rest.
      if (stream && !s.ignoreBOM && s.name === 'utf-8' && body.length < 3 && body[0] === 0xEF && (body.length < 2 || body[1] === 0xBB) && bytes.length < 3) {
        s.pending = concat([body, s.pending]);
        return '';
      }
      s.bomSeen = true;
    }
    const text = N.decode(s.name, body, s.fatal);
    if (text === null) {
      s.pending = new Uint8Array(0); s.bomSeen = false;
      throw new TypeError("Failed to execute 'decode' on 'TextDecoder': The encoded data was not valid.");
    }
    if (!stream) { s.bomSeen = false; s.pending = new Uint8Array(0); }
    return text;
  }
}
tag(TextDecoder, 'TextDecoder');
enumerate(TextDecoder, ['encoding', 'fatal', 'ignoreBOM', 'decode']);

// ----- Blob and File -----
const blobs = new WeakMap();
const blobOf = (b) => { const d = blobs.get(b); if (!d) throw new TypeError('Illegal invocation'); return d; };
const isBlob = (v) => isObject(v) && blobs.has(v);
let blobBytesLive = 0;
const BLOB_LIMIT = 512 * 1024 * 1024;
const normalizeType = (t) => {
  t = String(t);
  for (let i = 0; i < t.length; i++) { const c = t.charCodeAt(i); if (c < 0x20 || c > 0x7E) return ''; }
  return lower(t);
};
function blobParts(parts, endings) {
  const chunks = [];
  if (parts === undefined) return chunks;
  if (!isObject(parts) || typeof parts[Symbol.iterator] !== 'function') throw new TypeError("Failed to construct 'Blob': The provided value cannot be converted to a sequence.");
  for (const part of parts) {
    if (isBlob(part)) chunks.push(blobOf(part).bytes);
    else if (isBufferSource(part)) chunks.push(copyBytes(part));
    else {
      let s = usv(part);
      if (endings === 'native') s = s.replace(/\r\n|\r|\n/g, '\r\n');
      chunks.push(utf8(s));
    }
  }
  return chunks;
}
function makeBlob(proto, bytes, type) {
  const b = Object.create(proto);
  if (bytes.byteLength + blobBytesLive > BLOB_LIMIT) throw DOMEx('Blob memory limit reached.', 'QuotaExceededError');
  blobs.set(b, { bytes, type });
  return b;
}
class Blob {
  constructor(parts = undefined, options = {}) {
    options = options === null || options === undefined ? {} : options;
    if (!isObject(options)) throw new TypeError("Failed to construct 'Blob': The provided value is not of type 'BlobPropertyBag'.");
    const endings = options.endings === undefined ? 'transparent' : String(options.endings);
    if (endings !== 'transparent' && endings !== 'native') throw new TypeError(`Failed to construct 'Blob': The provided value '${endings}' is not a valid enum value of type EndingType.`);
    const bytes = concat(blobParts(parts, endings));
    const type = options.type === undefined ? '' : normalizeType(options.type);
    blobs.set(this, { bytes, type });
  }
  get size() { return blobOf(this).bytes.byteLength; }
  get type() { return blobOf(this).type; }
  slice(start = undefined, end = undefined, contentType = undefined) {
    const d = blobOf(this);
    const size = d.bytes.byteLength;
    const rel = (v, dflt) => {
      if (v === undefined) return dflt;
      v = Number(v);
      if (Number.isNaN(v)) v = 0;
      v = Math.trunc(v);
      return v < 0 ? Math.max(size + v, 0) : Math.min(v, size);
    };
    const from = rel(start, 0), to = rel(end, size);
    const span = Math.max(to - from, 0);
    const type = contentType === undefined ? '' : normalizeType(contentType);
    return makeBlob(Blob.prototype, d.bytes.subarray(from, from + span), type);
  }
  stream() { const bytes = blobOf(this).bytes; return bytesStream(bytes); }
  text() { try { return Promise.resolve(utf8Decode(blobOf(this).bytes)); } catch (e) { return Promise.reject(e); } }
  arrayBuffer() { try { return Promise.resolve(blobOf(this).bytes.slice().buffer); } catch (e) { return Promise.reject(e); } }
  bytes() { try { return Promise.resolve(blobOf(this).bytes.slice()); } catch (e) { return Promise.reject(e); } }
}
tag(Blob, 'Blob');
enumerate(Blob, ['size', 'type', 'slice', 'stream', 'text', 'arrayBuffer', 'bytes']);
const files = new WeakMap();
const fileOf = (f) => { const d = files.get(f); if (!d) throw new TypeError('Illegal invocation'); return d; };
class File extends Blob {
  constructor(bits, name, options = {}) {
    needs(2, arguments.length, "File");
    super(bits, options);
    options = options === null || options === undefined ? {} : options;
    const lm = options.lastModified === undefined ? Date.now() : Number(options.lastModified);
    files.set(this, { name: usv(name), lastModified: Number.isFinite(lm) ? Math.trunc(lm) : 0 });
  }
  get name() { return fileOf(this).name; }
  get lastModified() { return fileOf(this).lastModified; }
  get webkitRelativePath() { fileOf(this); return ''; }
}
tag(File, 'File');
enumerate(File, ['name', 'lastModified', 'webkitRelativePath']);
const makeFile = (bytes, name, type, lastModified) => {
  const f = makeBlob(File.prototype, bytes, type);
  files.set(f, { name, lastModified });
  return f;
};
const bytesOfBlob = (b) => blobOf(b).bytes;

// ----- FileReader -----
const readers = new WeakMap();
const rd = (r) => { const d = readers.get(r); if (!d) throw new TypeError('Illegal invocation'); return d; };
function base64(bytes) {
  const A = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/';
  let out = '';
  let i = 0;
  for (; i + 2 < bytes.length; i += 3) {
    const n = (bytes[i] << 16) | (bytes[i + 1] << 8) | bytes[i + 2];
    out += A[n >> 18] + A[(n >> 12) & 63] + A[(n >> 6) & 63] + A[n & 63];
  }
  if (i < bytes.length) {
    const n = (bytes[i] << 16) | ((bytes[i + 1] || 0) << 8);
    out += A[n >> 18] + A[(n >> 12) & 63] + (i + 1 < bytes.length ? A[(n >> 6) & 63] : '=') + '=';
  }
  return out;
}
const handlers = (C, names) => {
  for (const name of names) {
    const key = 'on' + name;
    const store = new WeakMap();
    Object.defineProperty(C.prototype, key, {
      get() { const s = store.get(this); return s ? s.handler : null; },
      set(f) {
        let s = store.get(this);
        if (!s) {
          s = { handler: null };
          store.set(this, s);
          const self = this;
          EventTarget.prototype.addEventListener.call(this, name, function (e) {
            const h = s.handler;
            if (typeof h === 'function') {
              const r = h.call(self, e);
              if (r === false && name !== 'error') e.preventDefault();
              return r;
            }
          });
        }
        s.handler = (typeof f === 'function' || isObject(f)) ? f : null;
      },
      enumerable: true, configurable: true,
    });
  }
};
const progress = (target, type, loaded, total, computable) => {
  const e = new ProgressEvent(type, { lengthComputable: computable, loaded, total });
  target.dispatchEvent(e);
};
const queueTask = (f) => setTimeout(f, 0);
class FileReader extends EventTarget {
  constructor() {
    super();
    readers.set(this, { state: 0, result: null, error: null, generation: 0 });
  }
  get readyState() { return rd(this).state; }
  get result() { return rd(this).result; }
  get error() { return rd(this).error; }
  readAsArrayBuffer(blob) { read(this, blob, 'buffer', arguments.length); }
  readAsBinaryString(blob) { read(this, blob, 'binary', arguments.length); }
  readAsText(blob, encoding = undefined) { read(this, blob, 'text', arguments.length, encoding); }
  readAsDataURL(blob) { read(this, blob, 'url', arguments.length); }
  abort() {
    const d = rd(this);
    if (d.state === 0 || d.state === 2) { d.result = null; return; }
    d.state = 2; d.result = null; d.generation++;
    progress(this, 'abort', 0, 0, false);
    if (d.state !== 1) progress(this, 'loadend', 0, 0, false);
  }
}
for (const [k, v] of [['EMPTY', 0], ['LOADING', 1], ['DONE', 2]]) {
  Object.defineProperty(FileReader, k, { value: v, enumerable: true });
  Object.defineProperty(FileReader.prototype, k, { value: v, enumerable: true });
}
handlers(FileReader, ['loadstart', 'progress', 'load', 'abort', 'error', 'loadend']);
tag(FileReader, 'FileReader');
enumerate(FileReader, ['readyState', 'result', 'error', 'readAsArrayBuffer', 'readAsBinaryString', 'readAsText', 'readAsDataURL', 'abort']);
function decodeWith(bytes, label, type) {
  let name = label === undefined ? null : N.encoding(String(label));
  if (name === null) {
    const m = /;\s*charset\s*=\s*"?([^";\s]+)/i.exec(type || '');
    if (m) name = N.encoding(m[1]);
  }
  if (name === null) name = 'utf-8';
  if (bytes[0] === 0xEF && bytes[1] === 0xBB && bytes[2] === 0xBF) { name = 'utf-8'; bytes = bytes.subarray(3); }
  else if (bytes[0] === 0xFF && bytes[1] === 0xFE) { name = 'utf-16le'; bytes = bytes.subarray(2); }
  else if (bytes[0] === 0xFE && bytes[1] === 0xFF) { name = 'utf-16be'; bytes = bytes.subarray(2); }
  return N.decode(name, bytes, false);
}
function read(reader, blob, kind, count, encoding) {
  needs(1, count, kind === 'buffer' ? 'readAsArrayBuffer' : kind === 'text' ? 'readAsText' : kind === 'url' ? 'readAsDataURL' : 'readAsBinaryString');
  if (!isBlob(blob)) throw new TypeError("Failed to execute on 'FileReader': parameter 1 is not of type 'Blob'.");
  const d = rd(reader);
  if (d.state === 1) throw DOMEx('The object is already busy reading Blobs.', 'InvalidStateError');
  d.state = 1; d.result = null; d.error = null;
  const generation = ++d.generation;
  const bytes = bytesOfBlob(blob);
  const type = blobOf(blob).type;
  queueTask(() => {
    if (d.generation !== generation) return;
    progress(reader, 'loadstart', 0, bytes.length, true);
    queueTask(() => {
      if (d.generation !== generation) return;
      let result;
      if (kind === 'buffer') result = bytes.slice().buffer;
      else if (kind === 'binary') { let s = ''; for (let i = 0; i < bytes.length; i += 8192) s += String.fromCharCode.apply(null, bytes.subarray(i, i + 8192)); result = s; }
      else if (kind === 'text') result = decodeWith(bytes, encoding, type);
      else result = 'data:' + (type || 'application/octet-stream') + ';base64,' + base64(bytes);
      if (bytes.length) progress(reader, 'progress', bytes.length, bytes.length, true);
      if (d.generation !== generation) return;
      d.state = 2; d.result = result;
      progress(reader, 'load', bytes.length, bytes.length, true);
      if (d.state === 2 && d.generation === generation) progress(reader, 'loadend', bytes.length, bytes.length, true);
    });
  });
}

// ----- blob: URLs -----
const blobStore = new Map();
const originOf = () => {
  const o = location.origin;
  return o === 'null' || o === undefined ? 'null' : o;
};
const createObjectURL = function createObjectURL(obj) {
  needs(1, arguments.length, 'createObjectURL');
  if (!isBlob(obj) && !(typeof MediaSource === 'function' && obj instanceof MediaSource)) throw new TypeError("Failed to execute 'createObjectURL' on 'URL': Overload resolution failed.");
  const url = 'blob:' + originOf() + '/' + N.uuid();
  blobStore.set(url, obj);
  return url;
};
const revokeObjectURL = function revokeObjectURL(url) {
  needs(1, arguments.length, 'revokeObjectURL');
  url = String(url);
  const hash = url.indexOf('#');
  blobStore.delete(hash < 0 ? url : url.slice(0, hash));
};
const resolveBlobURL = (url) => {
  const hash = url.indexOf('#');
  return blobStore.get(hash < 0 ? url : url.slice(0, hash));
};

// ----- Headers -----
const HTTP_WS = /^[\t\n\r ]+|[\t\n\r ]+$/g;
const TOKEN = /^[!#$%&'*+\-.^_`|~0-9A-Za-z]+$/;
const FORBIDDEN_REQUEST = new Set(['accept-charset', 'accept-encoding', 'access-control-request-headers',
  'access-control-request-method', 'connection', 'content-length', 'cookie', 'cookie2', 'date', 'dnt', 'expect',
  'host', 'keep-alive', 'origin', 'referer', 'set-cookie', 'te', 'trailer', 'transfer-encoding', 'upgrade', 'via']);
const forbiddenMethodOverride = (v) => v.split(',').some((m) => ['CONNECT', 'TRACE', 'TRACK'].includes(m.replace(HTTP_WS, '').toUpperCase()));
const isForbiddenRequestHeader = (name, value) => {
  const n = lower(name);
  if (FORBIDDEN_REQUEST.has(n) || n.startsWith('proxy-') || n.startsWith('sec-')) return true;
  if (['x-http-method', 'x-http-method-override', 'x-method-override'].includes(n) && forbiddenMethodOverride(value)) return true;
  return false;
};
const isForbiddenResponseHeader = (name) => { const n = lower(name); return n === 'set-cookie' || n === 'set-cookie2'; };
const NO_CORS_SAFE = new Set(['accept', 'accept-language', 'content-language', 'content-type']);
const corsSafeValue = (name, value) => {
  if (value.length > 128) return false;
  const n = lower(name);
  const bad = (s, re) => re.test(s);
  if (n === 'accept') return !bad(value, /[\x00-\x08\x0A-\x1F"():<>?@[\\\]{}\x7F]/);
  if (n === 'accept-language' || n === 'content-language') return /^[0-9A-Za-z *,\-.;=]*$/.test(value);
  if (n === 'content-type') {
    if (bad(value, /[\x00-\x08\x0A-\x1F"():<>?@[\\\]{}\x7F]/)) return false;
    const essence = lower(value.split(';')[0].replace(HTTP_WS, ''));
    return ['application/x-www-form-urlencoded', 'multipart/form-data', 'text/plain'].includes(essence);
  }
  if (n === 'range') return /^bytes=\d*-\d*$/.test(value) && value !== 'bytes=-';
  return false;
};
const headerData = new WeakMap();
const hd = (h) => { const d = headerData.get(h); if (!d) throw new TypeError('Illegal invocation'); return d; };
const normalizeValue = (v) => byteString(v).replace(HTTP_WS, '');
const validName = (n) => { if (!TOKEN.test(n)) throw new TypeError(`'${n}' is not a valid HTTP header field name.`); };
const validValue = (v) => { if (/[\0\r\n]/.test(v)) throw new TypeError(`'${v}' is not a valid HTTP header field value.`); };
function removePrivilegedNoCors(d) {
  d.list = d.list.filter(([n]) => !['range'].includes(lower(n)) || true);
}
function headersAppend(d, name, value) {
  name = byteString(name); value = normalizeValue(value);
  validName(name); validValue(value);
  if (d.guard === 'immutable') throw new TypeError("Failed to execute 'append' on 'Headers': Headers are immutable");
  if (d.guard === 'request' && isForbiddenRequestHeader(name, value)) return;
  if (d.guard === 'request-no-cors') {
    const current = headersGet(d, name);
    const temp = current === null ? value : current + ', ' + value;
    if (!NO_CORS_SAFE.has(lower(name)) || !corsSafeValue(name, temp)) return;
  }
  if (d.guard === 'response' && isForbiddenResponseHeader(name)) return;
  d.list.push([name, value]);
  removePrivilegedNoCors(d);
}
function headersGet(d, name) {
  const n = lower(name);
  const found = d.list.filter(([k]) => lower(k) === n).map(([, v]) => v);
  return found.length ? found.join(', ') : null;
}
function fill(d, init) {
  if (init === undefined || init === null) return;
  if (!isObject(init)) throw new TypeError("Failed to construct 'Headers': The provided value is not of type '(record<ByteString, ByteString> or sequence<sequence<ByteString>>)'.");
  if (typeof init[Symbol.iterator] === 'function') {
    for (const pair of init) {
      if (!isObject(pair) || typeof pair[Symbol.iterator] !== 'function') throw new TypeError("Failed to construct 'Headers': The provided value cannot be converted to a sequence.");
      const p = Array.from(pair);
      if (p.length !== 2) throw new TypeError("Failed to construct 'Headers': Invalid value");
      headersAppend(d, p[0], p[1]);
    }
  } else {
    for (const key of Reflect.ownKeys(init)) {
      const desc = Reflect.getOwnPropertyDescriptor(init, key);
      if (desc === undefined || !desc.enumerable) continue;
      if (typeof key === 'symbol') throw new TypeError('Cannot convert a Symbol value to a string');
      headersAppend(d, key, init[key]);
    }
  }
}
function sortedList(d) {
  const names = [...new Set(d.list.map(([n]) => lower(n)))].sort();
  const out = [];
  for (const n of names) {
    if (n === 'set-cookie') {
      for (const [k, v] of d.list) if (lower(k) === n) out.push([n, v]);
    } else out.push([n, headersGet(d, n)]);
  }
  return out;
}
class Headers {
  constructor(init = undefined) {
    const d = { list: [], guard: 'none' };
    headerData.set(this, d);
    fill(d, init);
  }
  append(name, value) { needs(2, arguments.length, 'append'); headersAppend(hd(this), name, value); }
  delete(name) {
    needs(1, arguments.length, 'delete');
    const d = hd(this); name = byteString(name); validName(name);
    if (d.guard === 'immutable') throw new TypeError("Failed to execute 'delete' on 'Headers': Headers are immutable");
    if (d.guard === 'request' && isForbiddenRequestHeader(name, '')) return;
    if (d.guard === 'request-no-cors' && !NO_CORS_SAFE.has(lower(name))) return;
    if (d.guard === 'response' && isForbiddenResponseHeader(name)) return;
    const n = lower(name);
    d.list = d.list.filter(([k]) => lower(k) !== n);
  }
  get(name) { needs(1, arguments.length, 'get'); name = byteString(name); validName(name); return headersGet(hd(this), name); }
  getSetCookie() { return hd(this).list.filter(([k]) => lower(k) === 'set-cookie').map(([, v]) => v); }
  has(name) { needs(1, arguments.length, 'has'); name = byteString(name); validName(name); const n = lower(name); return hd(this).list.some(([k]) => lower(k) === n); }
  set(name, value) {
    needs(2, arguments.length, 'set');
    const d = hd(this);
    name = byteString(name); value = normalizeValue(value);
    validName(name); validValue(value);
    if (d.guard === 'immutable') throw new TypeError("Failed to execute 'set' on 'Headers': Headers are immutable");
    if (d.guard === 'request' && isForbiddenRequestHeader(name, value)) return;
    if (d.guard === 'request-no-cors' && (!NO_CORS_SAFE.has(lower(name)) || !corsSafeValue(name, value))) return;
    if (d.guard === 'response' && isForbiddenResponseHeader(name)) return;
    const n = lower(name);
    const i = d.list.findIndex(([k]) => lower(k) === n);
    if (i < 0) d.list.push([name, value]);
    else { d.list[i] = [d.list[i][0], value]; d.list = d.list.filter(([k], j) => j <= i || lower(k) !== n); }
  }
  forEach(callback, thisArg = undefined) {
    if (typeof callback !== 'function') throw new TypeError("Failed to execute 'forEach' on 'Headers': The callback provided as parameter 1 is not a function.");
    for (let i = 0; ; i++) {
      const list = sortedList(hd(this));
      if (i >= list.length) break;
      callback.call(thisArg, list[i][1], list[i][0], this);
    }
  }
  *entries() { const d = hd(this); for (let i = 0; ; i++) { const l = sortedList(d); if (i >= l.length) return; yield l[i]; } }
  *keys() { for (const [k] of this.entries()) yield k; }
  *values() { for (const [, v] of this.entries()) yield v; }
}
define(Headers.prototype, Symbol.iterator, Headers.prototype.entries);
tag(Headers, 'Headers');
enumerate(Headers, ['append', 'delete', 'get', 'getSetCookie', 'has', 'set', 'forEach', 'entries', 'keys', 'values']);
const newHeaders = (guard, list) => { const h = new Headers(); const d = hd(h); d.list = list; d.guard = guard; return h; };

// ----- ReadableStream (default streams, enough for bodies) -----
const streams = new WeakMap();
const st = (s) => { const d = streams.get(s); if (!d) throw new TypeError('Illegal invocation'); return d; };
const isStream = (v) => isObject(v) && streams.has(v);
const controllers = new WeakMap();
class ReadableStreamDefaultController {
  constructor() { throw new TypeError('Illegal constructor'); }
  get desiredSize() { const d = controllers.get(this); if (!d) throw new TypeError('Illegal invocation'); return d.state === 'errored' ? null : d.state === 'closed' ? 0 : d.hwm - d.queue.length; }
  enqueue(chunk) { const d = controllers.get(this); if (!d) throw new TypeError('Illegal invocation'); enqueueStream(d, chunk); }
  close() { const d = controllers.get(this); if (!d) throw new TypeError('Illegal invocation'); if (d.closeRequested || d.state !== 'readable') throw new TypeError('The stream is not in a state that permits close'); closeStream(d); }
  error(e) { const d = controllers.get(this); if (!d) throw new TypeError('Illegal invocation'); errorStream(d, e); }
}
tag(ReadableStreamDefaultController, 'ReadableStreamDefaultController');
function enqueueStream(d, chunk) {
  if (d.closeRequested || d.state !== 'readable') throw new TypeError('The stream is not in a state that permits enqueue');
  if (d.reader && d.reader.requests.length) {
    d.reader.requests.shift().resolve({ value: chunk, done: false });
  } else d.queue.push(chunk);
  pullIfNeeded(d);
}
function closeStream(d) {
  d.closeRequested = true;
  if (d.queue.length === 0) finishClose(d);
}
function finishClose(d) {
  if (d.state !== 'readable') return;
  d.state = 'closed';
  if (d.reader) {
    for (const r of d.reader.requests.splice(0)) r.resolve({ value: undefined, done: true });
    d.reader.closedResolve();
  }
}
function errorStream(d, e) {
  if (d.state !== 'readable') return;
  d.state = 'errored'; d.error = e; d.queue = [];
  if (d.reader) {
    for (const r of d.reader.requests.splice(0)) r.reject(e);
    d.reader.closedReject(e);
  }
}
function pullIfNeeded(d) {
  if (!d.started || d.pulling || d.state !== 'readable' || d.closeRequested || !d.source.pull) return;
  const wanted = (d.reader && d.reader.requests.length > 0) || d.queue.length < d.hwm;
  if (!wanted) return;
  d.pulling = true;
  Promise.resolve().then(() => d.source.pull.call(d.underlying, d.controller)).then(() => {
    d.pulling = false;
    if (d.pullAgain) { d.pullAgain = false; pullIfNeeded(d); }
    else if (d.reader && d.reader.requests.length) pullIfNeeded(d);
  }, (e) => errorStream(d, e));
}
class ReadableStream {
  constructor(underlying = undefined, strategy = {}) {
    if (underlying !== undefined && underlying !== null && !isObject(underlying)) throw new TypeError("Failed to construct 'ReadableStream': The provided value is not of type 'UnderlyingSource'.");
    const src = underlying || {};
    if (src.type !== undefined && String(src.type) !== 'bytes') throw new TypeError(`Failed to construct 'ReadableStream': '${src.type}' is not a valid stream type.`);
    const hwm = strategy && strategy.highWaterMark !== undefined ? Number(strategy.highWaterMark) : (src.type === 'bytes' ? 0 : 1);
    if (Number.isNaN(hwm) || hwm < 0) throw new RangeError('Invalid highWaterMark');
    const pull = src.pull, start = src.start, cancel = src.cancel;
    for (const [n, f] of [['pull', pull], ['start', start], ['cancel', cancel]]) {
      if (f !== undefined && typeof f !== 'function') throw new TypeError(`Failed to construct 'ReadableStream': ${n} is not a function.`);
    }
    const d = { state: 'readable', queue: [], hwm, reader: null, disturbed: false, closeRequested: false, started: false, pulling: false,
      source: { pull, cancel }, underlying: src, error: undefined };
    const controller = Object.create(ReadableStreamDefaultController.prototype);
    controllers.set(controller, d);
    d.controller = controller;
    streams.set(this, d);
    let r;
    try { r = start ? start.call(src, controller) : undefined; } catch (e) { throw e; }
    Promise.resolve(r).then(() => { d.started = true; pullIfNeeded(d); }, (e) => errorStream(d, e));
  }
  get locked() { return st(this).reader !== null; }
  cancel(reason = undefined) {
    let d;
    try { d = st(this); } catch (e) { return Promise.reject(e); }
    if (d.reader) return Promise.reject(new TypeError('Cannot cancel a locked stream'));
    return cancelStream(d, reason);
  }
  getReader(options = {}) {
    const d = st(this);
    if (options && options.mode !== undefined && String(options.mode) !== 'byob') throw new TypeError('Invalid mode');
    if (options && options.mode === 'byob') throw new TypeError('BYOB readers are not supported');
    return newReader(this, d);
  }
  tee() {
    const d = st(this);
    const reader = newReader(this, d);
    let c1, c2;
    const s1 = new ReadableStream({ start(c) { c1 = c; } });
    const s2 = new ReadableStream({ start(c) { c2 = c; } });
    const pump = () => reader.read().then(({ value, done }) => {
      if (done) { try { c1.close(); } catch (_) {} try { c2.close(); } catch (_) {} return; }
      try { c1.enqueue(value); } catch (_) {}
      try { c2.enqueue(value); } catch (_) {}
      return pump();
    }, (e) => { try { c1.error(e); } catch (_) {} try { c2.error(e); } catch (_) {} });
    pump();
    return [s1, s2];
  }
  async pipeTo(dest, options = {}) {
    const reader = this.getReader();
    const writer = dest.getWriter();
    for (;;) {
      const { value, done } = await reader.read();
      if (done) break;
      await writer.write(value);
    }
    if (!options.preventClose) await writer.close();
  }
  pipeThrough(pair) { this.pipeTo(pair.writable); return pair.readable; }
  values(options = {}) { return asyncIterator(this, !!(options && options.preventCancel)); }
  static from(iterable) {
    const it = iterable[Symbol.asyncIterator] ? iterable[Symbol.asyncIterator]() : iterable[Symbol.iterator]();
    return new ReadableStream({
      async pull(c) { const { value, done } = await it.next(); if (done) c.close(); else c.enqueue(value); },
      async cancel(r) { if (it.return) await it.return(r); },
    }, { highWaterMark: 0 });
  }
}
function asyncIterator(stream, preventCancel) {
  const reader = stream.getReader();
  const it = {
    next() { return reader.read().then((r) => { if (r.done) reader.releaseLock(); return r; }); },
    return(value) {
      if (!preventCancel) { const p = reader.cancel(value); reader.releaseLock(); return p.then(() => ({ value, done: true })); }
      reader.releaseLock();
      return Promise.resolve({ value, done: true });
    },
    [Symbol.asyncIterator]() { return this; },
  };
  return it;
}
define(ReadableStream.prototype, Symbol.asyncIterator, ReadableStream.prototype.values);
tag(ReadableStream, 'ReadableStream');
enumerate(ReadableStream, ['locked', 'cancel', 'getReader', 'tee', 'pipeTo', 'pipeThrough', 'values']);
function cancelStream(d, reason) {
  d.disturbed = true;
  if (d.state === 'closed') return Promise.resolve(undefined);
  if (d.state === 'errored') return Promise.reject(d.error);
  d.queue = [];
  finishClose(d);
  try {
    return Promise.resolve(d.source.cancel ? d.source.cancel.call(d.underlying, reason) : undefined).then(() => undefined);
  } catch (e) { return Promise.reject(e); }
}
const readerData = new WeakMap();
class ReadableStreamDefaultReader {
  constructor(stream) {
    needs(1, arguments.length, 'ReadableStreamDefaultReader');
    const d = st(stream);
    if (d.reader) throw new TypeError('ReadableStreamDefaultReader constructor can only accept readable streams that are not yet locked to a reader');
    attachReader(this, stream, d);
  }
  get closed() { const r = readerData.get(this); if (!r) return Promise.reject(new TypeError('Illegal invocation')); return r.closed; }
  read() {
    const r = readerData.get(this);
    if (!r) return Promise.reject(new TypeError('Illegal invocation'));
    if (!r.stream) return Promise.reject(new TypeError('This readable stream reader has been released and cannot be used to read from its previous owner stream'));
    const d = r.stream;
    d.disturbed = true;
    if (d.queue.length) {
      const value = d.queue.shift();
      if (d.closeRequested && d.queue.length === 0) finishClose(d);
      else pullIfNeeded(d);
      return Promise.resolve({ value, done: false });
    }
    if (d.state === 'closed') return Promise.resolve({ value: undefined, done: true });
    if (d.state === 'errored') return Promise.reject(d.error);
    return new Promise((resolve, reject) => { r.requests.push({ resolve, reject }); pullIfNeeded(d); });
  }
  releaseLock() {
    const r = readerData.get(this);
    if (!r) throw new TypeError('Illegal invocation');
    if (!r.stream) return;
    const e = new TypeError('Reader was released');
    for (const q of r.requests.splice(0)) q.reject(e);
    if (r.stream.state === 'readable') r.closedReject(e);
    else { r.closed = Promise.reject(e); r.closed.catch(() => {}); }
    r.stream.reader = null;
    r.stream = null;
  }
  cancel(reason = undefined) {
    const r = readerData.get(this);
    if (!r) return Promise.reject(new TypeError('Illegal invocation'));
    if (!r.stream) return Promise.reject(new TypeError('This readable stream reader has been released'));
    return cancelStream(r.stream, reason);
  }
}
tag(ReadableStreamDefaultReader, 'ReadableStreamDefaultReader');
enumerate(ReadableStreamDefaultReader, ['closed', 'read', 'releaseLock', 'cancel']);
function attachReader(reader, stream, d) {
  const r = { stream: d, requests: [] };
  r.closed = new Promise((resolve, reject) => { r.closedResolve = resolve; r.closedReject = reject; });
  r.closed.catch(() => {});
  if (d.state === 'closed') r.closedResolve();
  if (d.state === 'errored') r.closedReject(d.error);
  readerData.set(reader, r);
  d.reader = r;
}
function newReader(stream, d) {
  if (d.reader) throw new TypeError('ReadableStream is locked');
  const reader = Object.create(ReadableStreamDefaultReader.prototype);
  attachReader(reader, stream, d);
  return reader;
}
// A stream over bytes already here, in chunks.
function bytesStream(bytes) {
  let at = 0;
  return new ReadableStream({
    pull(c) {
      if (at >= bytes.byteLength) { c.close(); return; }
      const n = Math.min(65536, bytes.byteLength - at);
      c.enqueue(bytes.slice(at, at + n));
      at += n;
      if (at >= bytes.byteLength) c.close();
    },
  }, { highWaterMark: 0 });
}
async function readAll(stream) {
  const reader = stream.getReader();
  const chunks = [];
  for (;;) {
    const { value, done } = await reader.read();
    if (done) break;
    if (!(value instanceof Uint8Array)) throw new TypeError('A body stream chunk is not a Uint8Array');
    chunks.push(value);
  }
  return concat(chunks);
}
class WritableStream {
  constructor(sink = {}) { this._sink = sink || {}; this._locked = false; this._closed = false; if (this._sink.start) this._sink.start({ error() {} }); }
  get locked() { return this._locked; }
  getWriter() {
    if (this._locked) throw new TypeError('WritableStream is locked');
    this._locked = true;
    const s = this;
    return {
      write(chunk) { return Promise.resolve(s._sink.write ? s._sink.write(chunk, { error() {} }) : undefined); },
      close() { s._closed = true; return Promise.resolve(s._sink.close ? s._sink.close() : undefined); },
      abort(r) { return Promise.resolve(s._sink.abort ? s._sink.abort(r) : undefined); },
      releaseLock() { s._locked = false; },
      get closed() { return Promise.resolve(); },
      get ready() { return Promise.resolve(); },
      get desiredSize() { return 1; },
    };
  }
  close() { return this.getWriter().close(); }
  abort(r) { return Promise.resolve(this._sink.abort ? this._sink.abort(r) : undefined); }
}
tag(WritableStream, 'WritableStream');

// ----- bodies -----
const FORM_BOUNDARY = () => '----FeatherFormBoundary' + N.uuid().replace(/-/g, '').slice(0, 16);
function multipart(fd, boundary) {
  const chunks = [];
  const esc = (s) => s.replace(/\r\n|\r|\n/g, '\r\n');
  const quote = (s) => s.replace(/\n/g, '%0A').replace(/\r/g, '%0D').replace(/"/g, '%22');
  for (const [name, value] of P.formEntriesOf(fd)) {
    let head = `--${boundary}\r\nContent-Disposition: form-data; name="${quote(esc(name))}"`;
    if (isBlob(value)) {
      const fname = files.has(value) ? fileOf(value).name : 'blob';
      head += `; filename="${quote(fname)}"\r\nContent-Type: ${blobOf(value).type || 'application/octet-stream'}\r\n\r\n`;
      chunks.push(utf8(head), bytesOfBlob(value), utf8('\r\n'));
    } else {
      chunks.push(utf8(head + '\r\n\r\n' + esc(value) + '\r\n'));
    }
  }
  chunks.push(utf8(`--${boundary}--\r\n`));
  return concat(chunks);
}
// "Extract a body": {bytes, stream, type}.
function extract(init, keepalive) {
  if (isStream(init)) {
    if (keepalive) throw new TypeError('keepalive requests cannot have a stream body');
    const d = st(init);
    if (d.disturbed || d.reader) throw new TypeError('The body stream is locked or disturbed');
    return { bytes: null, stream: init, type: null };
  }
  if (isBlob(init)) return { bytes: bytesOfBlob(init), stream: null, type: blobOf(init).type || null };
  if (isBufferSource(init)) return { bytes: copyBytes(init), stream: null, type: null };
  if (init instanceof FormData) {
    const boundary = FORM_BOUNDARY();
    return { bytes: multipart(init, boundary), stream: null, type: 'multipart/form-data; boundary=' + boundary };
  }
  if (init instanceof URLSearchParams) return { bytes: utf8(init.toString()), stream: null, type: 'application/x-www-form-urlencoded;charset=UTF-8' };
  return { bytes: utf8(usv(init)), stream: null, type: 'text/plain;charset=UTF-8' };
}
// A body's state: {bytes|null, stream|null, used}.
const bodies = new WeakMap();
const bodyOf = (o) => { const b = bodies.get(o); if (!b) throw new TypeError('Illegal invocation'); return b; };
function bodyStream(b) {
  if (b.stream === null && b.bytes !== null) b.stream = bytesStream(b.bytes);
  return b.stream;
}
const isUnusable = (b) => b.stream !== null && (st(b.stream).disturbed || st(b.stream).reader !== null);
function consume(o, as) {
  let b;
  try { b = bodyOf(o); } catch (e) { return Promise.reject(e); }
  if (b.used || (b.stream !== null && isUnusable(b))) return Promise.reject(new TypeError('Body has already been consumed.'));
  if (b.aborted) return Promise.reject(b.aborted);
  b.used = true;
  let p;
  if (b.stream !== null) p = readAll(b.stream);
  else p = Promise.resolve(b.bytes === null ? new Uint8Array(0) : b.bytes);
  const type = () => { const h = o.headers.get('content-type'); return h === null ? '' : h; };
  return p.then((bytes) => {
    if (as === 'text') return utf8Decode(bytes);
    if (as === 'json') return JSON.parse(utf8Decode(bytes));
    if (as === 'arrayBuffer') return bytes.slice().buffer;
    if (as === 'bytes') return bytes.slice();
    if (as === 'blob') return makeBlob(Blob.prototype, bytes.slice(), normalizeType(type()));
    if (as === 'formData') return parseFormData(bytes, type());
    throw new TypeError('unknown body type');
  });
}
function parseFormData(bytes, type) {
  const essence = lower(type.split(';')[0].trim());
  const fd = new FormData();
  if (essence === 'application/x-www-form-urlencoded') {
    for (const [k, v] of new URLSearchParams(utf8Decode(bytes))) fd.append(k, v);
    return fd;
  }
  if (essence === 'multipart/form-data') {
    const m = /boundary\s*=\s*(?:"([^"]+)"|([^;\s]+))/i.exec(type);
    if (!m) throw new TypeError('Missing boundary');
    const boundary = m[1] || m[2];
    const text = Array.prototype.map.call(bytes, (c) => String.fromCharCode(c)).join('');
    const parts = text.split('--' + boundary);
    if (parts.length < 2 || !/^--\s*$/.test(parts[parts.length - 1])) throw new TypeError('Invalid multipart body');
    for (let i = 1; i < parts.length - 1; i++) {
      let part = parts[i];
      if (!part.startsWith('\r\n')) throw new TypeError('Invalid multipart body');
      part = part.slice(2);
      const sep = part.indexOf('\r\n\r\n');
      if (sep < 0) throw new TypeError('Invalid multipart body');
      const head = part.slice(0, sep);
      let body = part.slice(sep + 4);
      if (body.endsWith('\r\n')) body = body.slice(0, -2);
      const disp = /content-disposition:\s*form-data\s*;([^\r\n]*)/i.exec(head);
      if (!disp) throw new TypeError('Invalid multipart body');
      const nm = /\bname="([^"]*)"/i.exec(disp[1]);
      const fn = /\bfilename="([^"]*)"/i.exec(disp[1]);
      const ct = /content-type:\s*([^\r\n]*)/i.exec(head);
      const raw = Uint8Array.from(body, (c) => c.charCodeAt(0));
      const name = nm ? utf8Decode(Uint8Array.from(nm[1], (c) => c.charCodeAt(0))) : '';
      if (fn) fd.append(name, makeFile(raw, utf8Decode(Uint8Array.from(fn[1], (c) => c.charCodeAt(0))), ct ? normalizeType(ct[1].trim()) : 'text/plain', Date.now()));
      else fd.append(name, utf8Decode(raw));
    }
    return fd;
  }
  throw new TypeError('Could not parse content as FormData.');
}
const bodyMixin = (C) => {
  Object.defineProperties(C.prototype, {
    body: { get() { const b = bodyOf(this); return b.bytes === null && b.stream === null ? null : bodyStream(b); }, enumerable: true, configurable: true },
    bodyUsed: { get() { const b = bodyOf(this); return b.used || (b.stream !== null && st(b.stream).disturbed); }, enumerable: true, configurable: true },
  });
  for (const as of ['arrayBuffer', 'blob', 'bytes', 'formData', 'json', 'text']) {
    define(C.prototype, as, { [as]() { return consume(this, as); } }[as], true);
  }
};

// ----- Request -----
const requests = new WeakMap();
const rq = (r) => { const d = requests.get(r); if (!d) throw new TypeError('Illegal invocation'); return d; };
const pageBase = () => document.baseURI || location.href;
const enumCheck = (v, list, what) => {
  v = String(v);
  if (!list.includes(v)) throw new TypeError(`Failed to construct 'Request': The provided value '${v}' is not a valid enum value of type ${what}.`);
  return v;
};
const normalizeMethod = (m) => {
  const u = m.toUpperCase();
  return ['DELETE', 'GET', 'HEAD', 'OPTIONS', 'POST', 'PUT'].includes(u) ? u : m;
};
const sameOrigin = (a, b) => { try { return new URL(a).origin === new URL(b).origin; } catch (_) { return false; } };
class Request {
  constructor(input, init = {}) {
    needs(1, arguments.length, 'Request');
    if (init !== undefined && init !== null && !isObject(init)) throw new TypeError("Failed to construct 'Request': The provided value is not of type 'RequestInit'.");
    init = init || {};
    let d;
    let inputBody = null;
    let fallbackMode = null;
    let signal = null;
    if (input instanceof Request) {
      const s = rq(input);
      d = { ...s, headers: null, urlList: s.urlList.slice() };
      inputBody = bodyOf(input);
      signal = s.signal;
    } else {
      let url;
      try { url = new URL(usv(input), pageBase()); } catch (_) { throw new TypeError(`Failed to construct 'Request': Invalid URL '${input}'`); }
      if (url.username || url.password) throw new TypeError(`Failed to construct 'Request': Request cannot be constructed from a URL that includes credentials: ${input}`);
      d = { method: 'GET', url: url.href, urlList: [url.href], mode: 'cors', credentials: 'same-origin', cache: 'default',
        redirect: 'follow', referrer: 'about:client', referrerPolicy: '', integrity: '', keepalive: false, destination: '',
        priority: 'auto', duplex: 'half', isReloadNavigation: false, isHistoryNavigation: false };
      fallbackMode = 'cors';
    }
    const has = (k) => init[k] !== undefined;
    const anyInit = Object.keys(init).length > 0 || ['body', 'method', 'headers', 'mode', 'credentials', 'cache', 'redirect', 'referrer', 'referrerPolicy', 'integrity', 'keepalive', 'signal', 'window', 'priority', 'duplex'].some(has);
    if (has('window') && init.window !== null) throw new TypeError("Failed to construct 'Request': 'window' can only be null.");
    if (anyInit) {
      if (d.mode === 'navigate') d.mode = 'same-origin';
      d.referrer = 'about:client';
      d.referrerPolicy = '';
      d.isReloadNavigation = false;
      d.isHistoryNavigation = false;
    }
    if (has('referrer')) {
      const r = usv(init.referrer);
      if (r === '') d.referrer = 'no-referrer';
      else {
        let parsed;
        try { parsed = new URL(r, pageBase()); } catch (_) { throw new TypeError(`Failed to construct 'Request': Referrer '${r}' is not a valid URL.`); }
        if ((parsed.protocol === 'about:' && parsed.pathname === 'client') || !sameOrigin(parsed.href, location.href)) d.referrer = 'about:client';
        else d.referrer = parsed.href;
      }
    }
    if (has('referrerPolicy')) d.referrerPolicy = enumCheck(init.referrerPolicy, ['', 'no-referrer', 'no-referrer-when-downgrade', 'same-origin', 'origin', 'strict-origin', 'origin-when-cross-origin', 'strict-origin-when-cross-origin', 'unsafe-url'], 'ReferrerPolicy');
    let mode = has('mode') ? enumCheck(init.mode, ['navigate', 'same-origin', 'no-cors', 'cors'], 'RequestMode') : fallbackMode;
    if (mode === 'navigate') throw new TypeError("Failed to construct 'Request': Cannot construct a Request with a RequestInit whose mode member is set as 'navigate'.");
    if (mode !== null) d.mode = mode;
    if (has('credentials')) d.credentials = enumCheck(init.credentials, ['omit', 'same-origin', 'include'], 'RequestCredentials');
    if (has('cache')) d.cache = enumCheck(init.cache, ['default', 'no-store', 'reload', 'no-cache', 'force-cache', 'only-if-cached'], 'RequestCache');
    if (d.cache === 'only-if-cached' && d.mode !== 'same-origin') throw new TypeError("Failed to construct 'Request': 'only-if-cached' can be set only with 'same-origin' mode");
    if (has('redirect')) d.redirect = enumCheck(init.redirect, ['follow', 'error', 'manual'], 'RequestRedirect');
    if (has('integrity')) d.integrity = String(init.integrity);
    if (has('keepalive')) d.keepalive = !!init.keepalive;
    if (has('priority')) d.priority = enumCheck(init.priority, ['high', 'low', 'auto'], 'RequestPriority');
    if (has('method')) {
      const m = byteString(init.method);
      if (!TOKEN.test(m)) throw new TypeError(`Failed to construct 'Request': '${m}' is not a valid HTTP method.`);
      if (['CONNECT', 'TRACE', 'TRACK'].includes(m.toUpperCase())) throw new TypeError(`Failed to construct 'Request': '${m}' HTTP method is unsupported.`);
      d.method = normalizeMethod(m);
    }
    if (has('signal')) {
      if (init.signal !== null && !(init.signal instanceof AbortSignal)) throw new TypeError("Failed to construct 'Request': member signal is not of type AbortSignal.");
      signal = init.signal;
    }
    if (has('duplex')) d.duplex = enumCheck(init.duplex, ['half'], 'RequestDuplex');
    // The request's own signal follows the given one.
    const controller = new AbortController();
    if (signal) {
      if (signal.aborted) controller.abort(signal.reason);
      else signal.addEventListener('abort', () => controller.abort(signal.reason), { once: true });
    }
    d.signal = controller.signal;
    requests.set(this, d);
    const headers = newHeaders('request', []);
    d.headers = headers;
    if (d.mode === 'no-cors') {
      if (!['GET', 'HEAD', 'POST'].includes(d.method)) throw new TypeError(`Failed to construct 'Request': '${d.method}' is unsupported in no-cors mode.`);
      hd(headers).guard = 'request-no-cors';
    }
    if (has('headers') || anyInit) {
      const init_ = has('headers') ? init.headers : (input instanceof Request ? hd(rq(input).headers).list.map((p) => p.slice()) : undefined);
      if (init_ instanceof Headers) for (const [k, v] of hd(init_).list) headersAppend(hd(headers), k, v);
      else fill(hd(headers), init_);
    } else if (input instanceof Request) {
      hd(headers).list = hd(rq(input).headers).list.map((p) => p.slice());
    }
    const bodyInit = has('body') ? init.body : null;
    if ((bodyInit !== null || (inputBody && (inputBody.bytes !== null || inputBody.stream !== null))) && (d.method === 'GET' || d.method === 'HEAD')) {
      throw new TypeError("Failed to construct 'Request': Request with GET/HEAD method cannot have body.");
    }
    let body = { bytes: null, stream: null, used: false };
    if (bodyInit !== null) {
      const e = extract(bodyInit, d.keepalive);
      body.bytes = e.bytes; body.stream = e.stream;
      if (e.type !== null && !hd(headers).list.some(([k]) => lower(k) === 'content-type')) headersAppend(hd(headers), 'Content-Type', e.type);
      if (e.stream !== null && d.duplex !== 'half') throw new TypeError('duplex must be half');
      if (e.stream !== null && !has('duplex')) throw new TypeError("Failed to construct 'Request': The duplex member must be specified for a request with a streaming body");
    } else if (inputBody) {
      if (inputBody.used || (inputBody.stream && isUnusable(inputBody))) throw new TypeError("Failed to construct 'Request': Cannot construct a Request with a Request object that has already been used.");
      body.bytes = inputBody.bytes; body.stream = inputBody.stream;
      if (inputBody.stream !== null || inputBody.bytes !== null) {
        // The input's body is taken over.
        if (inputBody.stream) { const [a] = [inputBody.stream]; body.stream = a; }
        inputBody.used = true;
        if (inputBody.stream) st(inputBody.stream).disturbed = true;
      }
    }
    bodies.set(this, body);
  }
  get method() { return rq(this).method; }
  get url() { return rq(this).url; }
  get headers() { return rq(this).headers; }
  get destination() { return rq(this).destination; }
  get referrer() { const r = rq(this).referrer; return r === 'no-referrer' ? '' : r === 'about:client' ? 'about:client' : r; }
  get referrerPolicy() { return rq(this).referrerPolicy; }
  get mode() { return rq(this).mode; }
  get credentials() { return rq(this).credentials; }
  get cache() { return rq(this).cache; }
  get redirect() { return rq(this).redirect; }
  get integrity() { return rq(this).integrity; }
  get keepalive() { return rq(this).keepalive; }
  get isReloadNavigation() { return rq(this).isReloadNavigation; }
  get isHistoryNavigation() { return rq(this).isHistoryNavigation; }
  get signal() { return rq(this).signal; }
  get duplex() { return rq(this).duplex; }
  clone() {
    const d = rq(this);
    const b = bodyOf(this);
    if (b.used || (b.stream && isUnusable(b))) throw new TypeError("Failed to execute 'clone' on 'Request': Request body is already used");
    const r = Object.create(Request.prototype);
    const copy = { ...d, urlList: d.urlList.slice(), headers: newHeaders(hd(d.headers).guard, hd(d.headers).list.map((p) => p.slice())) };
    const controller = new AbortController();
    if (d.signal.aborted) controller.abort(d.signal.reason);
    else d.signal.addEventListener('abort', () => controller.abort(d.signal.reason), { once: true });
    copy.signal = controller.signal;
    requests.set(r, copy);
    bodies.set(r, cloneBody(b));
    return r;
  }
}
function cloneBody(b) {
  if (b.stream !== null) {
    const [s1, s2] = b.stream.tee();
    b.stream = s1;
    return { bytes: b.bytes, stream: s2, used: false };
  }
  return { bytes: b.bytes, stream: null, used: false };
}
bodyMixin(Request);
tag(Request, 'Request');
enumerate(Request, ['method', 'url', 'headers', 'destination', 'referrer', 'referrerPolicy', 'mode', 'credentials', 'cache', 'redirect', 'integrity', 'keepalive', 'isReloadNavigation', 'isHistoryNavigation', 'signal', 'duplex', 'clone']);

// ----- Response -----
const responses = new WeakMap();
const rs = (r) => { const d = responses.get(r); if (!d) throw new TypeError('Illegal invocation'); return d; };
const nullBodyStatus = (s) => s === 101 || s === 103 || s === 204 || s === 205 || s === 304;
const REASON = /^[\t !-~\x80-\xFF]*$/;
function initResponse(r, init, body) {
  init = init === undefined || init === null ? {} : init;
  if (!isObject(init)) throw new TypeError("Failed to construct 'Response': The provided value is not of type 'ResponseInit'.");
  const status = init.status === undefined ? 200 : Number(init.status) | 0;
  if (init.status !== undefined && (Number(init.status) < 200 || Number(init.status) > 599 || !Number.isFinite(Number(init.status)))) throw new RangeError(`Failed to construct 'Response': The status provided (${init.status}) is outside the range [200, 599].`);
  const statusText = init.statusText === undefined ? '' : byteString(init.statusText);
  if (!REASON.test(statusText)) throw new TypeError("Failed to construct 'Response': Invalid statusText");
  const d = { type: 'default', url: '', urlList: [], status, statusText, headers: newHeaders('response', []) };
  responses.set(r, d);
  if (init.headers !== undefined) fill(hd(d.headers), init.headers instanceof Headers ? hd(init.headers).list.map((p) => p.slice()) : init.headers);
  const b = { bytes: null, stream: null, used: false };
  if (body !== null && body !== undefined) {
    if (nullBodyStatus(status)) throw new TypeError("Failed to construct 'Response': Response with null body status cannot have body");
    const e = extract(body, false);
    b.bytes = e.bytes; b.stream = e.stream;
    if (e.type !== null && !hd(d.headers).list.some(([k]) => lower(k) === 'content-type')) headersAppend(hd(d.headers), 'Content-Type', e.type);
  }
  bodies.set(r, b);
}
class Response {
  constructor(body = null, init = {}) {
    initResponse(this, init, body);
  }
  static error() {
    const r = Object.create(Response.prototype);
    responses.set(r, { type: 'error', url: '', urlList: [], status: 0, statusText: '', headers: newHeaders('immutable', []) });
    bodies.set(r, { bytes: null, stream: null, used: false });
    return r;
  }
  static redirect(url, status = 302) {
    needs(1, arguments.length, 'redirect');
    let parsed;
    try { parsed = new URL(usv(url), pageBase()); } catch (_) { throw new TypeError(`Failed to execute 'redirect' on 'Response': Invalid URL`); }
    status = Number(status);
    if (![301, 302, 303, 307, 308].includes(status)) throw new RangeError(`Failed to execute 'redirect' on 'Response': Invalid status code`);
    const r = Object.create(Response.prototype);
    responses.set(r, { type: 'default', url: '', urlList: [], status, statusText: '', headers: newHeaders('immutable', [['location', parsed.href]]) });
    bodies.set(r, { bytes: null, stream: null, used: false });
    return r;
  }
  static json(data, init = {}) {
    const text = JSON.stringify(data);
    if (text === undefined) throw new TypeError("Failed to execute 'json' on 'Response': The data is not JSON serializable");
    const r = Object.create(Response.prototype);
    initResponse(r, init, null);
    const d = rs(r);
    if (nullBodyStatus(d.status)) throw new TypeError("Failed to execute 'json' on 'Response': Response with null body status cannot have body");
    bodies.get(r).bytes = utf8(text);
    if (!hd(d.headers).list.some(([k]) => lower(k) === 'content-type')) headersAppend(hd(d.headers), 'Content-Type', 'application/json');
    return r;
  }
  get type() { return rs(this).type; }
  get url() { const u = rs(this).url; const h = u.indexOf('#'); return h < 0 ? u : u.slice(0, h); }
  get redirected() { return rs(this).urlList.length > 1; }
  get status() { return rs(this).status; }
  get ok() { const s = rs(this).status; return s >= 200 && s <= 299; }
  get statusText() { return rs(this).statusText; }
  get headers() { return rs(this).headers; }
  clone() {
    const d = rs(this);
    const b = bodyOf(this);
    if (b.used || (b.stream && isUnusable(b))) throw new TypeError("Failed to execute 'clone' on 'Response': Response body is already used");
    const r = Object.create(Response.prototype);
    responses.set(r, { ...d, urlList: d.urlList.slice(), headers: newHeaders(hd(d.headers).guard, hd(d.headers).list.map((p) => p.slice())) });
    bodies.set(r, cloneBody(b));
    return r;
  }
}
bodyMixin(Response);
tag(Response, 'Response');
enumerate(Response, ['type', 'url', 'redirected', 'status', 'ok', 'statusText', 'headers', 'clone']);

// ----- fetch() -----
function networkResponse(result) {
  const r = Object.create(Response.prototype);
  const list = result.headers.map((p) => [p[0], p[1]]);
  responses.set(r, { type: result.type, url: result.url, urlList: result.urlList, status: result.status, statusText: result.statusText, headers: newHeaders('immutable', list) });
  bodies.set(r, { bytes: (nullBodyStatus(result.status) || result.type === 'opaque' || result.type === 'opaqueredirect') && result.body.length === 0 ? null : result.body, stream: null, used: false });
  return r;
}
function describe(d, body, stream = false) {
  const headers = hd(d.headers).list.map((p) => [p[0], p[1]]);
  if (!headers.some(([k]) => lower(k) === 'accept')) headers.push(['Accept', '*/*']);
  if (!headers.some(([k]) => lower(k) === 'accept-language')) headers.push(['Accept-Language', 'en-US,en;q=0.9']);
  let referrer = d.referrer;
  if (referrer === 'about:client') referrer = 'client';
  return { method: d.method, url: d.url, headers, body, mode: d.mode, credentials: d.credentials, cache: d.cache,
    redirect: d.redirect, referrer, referrerPolicy: d.referrerPolicy, integrity: d.integrity, stream };
}
const abortError = (signal) => signal.reason !== undefined ? signal.reason : DOMEx('The user aborted a request.', 'AbortError');
function fetchBlob(d) {
  const blob = d.method === 'GET' ? resolveBlobURL(d.url) : undefined;
  if (!isBlob(blob)) return Promise.reject(new TypeError('Failed to fetch'));
  const bytes = bytesOfBlob(blob);
  const r = Object.create(Response.prototype);
  const list = [['content-length', String(bytes.length)]];
  if (blobOf(blob).type) list.push(['content-type', blobOf(blob).type]);
  responses.set(r, { type: 'basic', url: d.url, urlList: [d.url], status: 200, statusText: 'OK', headers: newHeaders('immutable', list) });
  bodies.set(r, { bytes, stream: null, used: false });
  return Promise.resolve(r);
}
function fetch(input, init = undefined) {
  let request;
  try {
    needs(1, arguments.length, "fetch");
    request = new Request(input, init);
  } catch (e) { return Promise.reject(e); }
  const d = rq(request);
  const signal = d.signal;
  if (signal.aborted) return Promise.reject(abortError(signal));
  const b = bodyOf(request);
  const scheme = d.url.slice(0, d.url.indexOf(':') + 1);
  if (scheme === 'blob:') return fetchBlob(d);
  if (scheme === 'about:' || scheme === 'file:' || (scheme !== 'http:' && scheme !== 'https:' && scheme !== 'data:')) return Promise.reject(new TypeError('Failed to fetch'));
  if (scheme === 'data:' && d.mode === 'same-origin') return Promise.reject(new TypeError('Failed to fetch'));
  return new Promise((resolve, reject) => {
    let done = false;
    let id = 0;
    let response = null;
    let streamCtrl = null;
    const onAbort = () => {
      if (done && response === null) return;
      if (id) { N.abort(id); id = 0; }
      const e = abortError(signal);
      if (response !== null) {
        const rb = bodies.get(response);
        if (rb) {
          rb.aborted = e;
          if (rb.stream !== null) errorStream(st(rb.stream), e);
        }
        streamCtrl = null;
        return;
      }
      done = true;
      reject(e);
    };
    signal.addEventListener('abort', onAbort, { once: true });
    const go = (bytes) => {
      if (done) return;
      if (b.bytes !== null || b.stream !== null) b.used = true;
      id = N.fetch(describe(d, bytes, true), (result) => {
        if (result.kind === 'headers') {
          if (done) return;
          done = true;
          const r = Object.create(Response.prototype);
          const list = result.headers.map((p) => [p[0], p[1]]);
          responses.set(r, { type: result.type, url: result.url, urlList: result.urlList, status: result.status, statusText: result.statusText, headers: newHeaders('immutable', list) });
          const noBody = nullBodyStatus(result.status) || result.type === 'opaque' || result.type === 'opaqueredirect' || d.method === 'HEAD';
          if (noBody) {
            bodies.set(r, { bytes: null, stream: null, used: false });
          } else {
            const stream = new ReadableStream({
              start(c) { streamCtrl = c; },
              cancel() {
                streamCtrl = null;
                if (id) { N.abort(id); id = 0; }
              },
            });
            bodies.set(r, { bytes: null, stream, used: false });
          }
          response = r;
          resolve(response);
          return;
        }
        if (result.kind === 'chunk') {
          if (streamCtrl !== null) {
            try { streamCtrl.enqueue(result.data); } catch (_) { streamCtrl = null; }
          }
          return;
        }
        if (result.kind === 'end') {
          id = 0;
          if (streamCtrl !== null) {
            const c = streamCtrl;
            streamCtrl = null;
            try { c.close(); } catch (_) {}
          }
          return;
        }
        if (result.kind === 'error') {
          id = 0;
          const err = new TypeError('Failed to fetch');
          if (!done) {
            done = true;
            reject(err);
          } else if (streamCtrl !== null) {
            const c = streamCtrl;
            streamCtrl = null;
            try { c.error(err); } catch (_) {}
          }
          return;
        }
        if (done) return;
        id = 0;
        done = true;
        if (result.error !== undefined) { reject(new TypeError('Failed to fetch')); return; }
        response = networkResponse(result);
        resolve(response);
      });
    };
    if (b.stream !== null) readAll(b.stream).then(go, (e) => { done = true; reject(new TypeError('Failed to fetch')); });
    else go(b.bytes === null ? undefined : b.bytes);
  });
}

// ----- XMLHttpRequest -----
const xhrs = new WeakMap();
const xd = (x) => { const d = xhrs.get(x); if (!d) throw new TypeError('Illegal invocation'); return d; };
class XMLHttpRequestEventTarget extends EventTarget {
  constructor() { if (new.target === XMLHttpRequestEventTarget) throw new TypeError('Illegal constructor'); super(); }
}
handlers(XMLHttpRequestEventTarget, ['loadstart', 'progress', 'abort', 'error', 'load', 'timeout', 'loadend']);
tag(XMLHttpRequestEventTarget, 'XMLHttpRequestEventTarget');
const uploadToken = {};
class XMLHttpRequestUpload extends XMLHttpRequestEventTarget {
  constructor(token) { if (token !== uploadToken) throw new TypeError('Illegal constructor'); super(); }
}
tag(XMLHttpRequestUpload, 'XMLHttpRequestUpload');
const listened = new WeakMap();
const origAdd = EventTarget.prototype.addEventListener;
const XHR_STATES = [['UNSENT', 0], ['OPENED', 1], ['HEADERS_RECEIVED', 2], ['LOADING', 3], ['DONE', 4]];
function parseMime(t) {
  if (t === null || t === undefined) return null;
  const m = /^\s*([^\s\/;]+)\/([^\s;]+)\s*(;.*)?$/.exec(t);
  if (!m) return null;
  const params = {};
  if (m[3]) for (const p of m[3].split(';')) { const [k, ...v] = p.split('='); if (k && k.trim() && v.length) params[lower(k.trim())] = v.join('=').trim().replace(/^"|"$/g, ''); }
  return { essence: lower(m[1] + '/' + m[2]), params };
}
class XMLHttpRequest extends XMLHttpRequestEventTarget {
  constructor() {
    super();
    const upload = new XMLHttpRequestUpload(uploadToken);
    xhrs.set(this, { state: 0, send: false, method: 'GET', url: null, async: true, headers: [], timeout: 0, credentials: false,
      upload, uploadListener: false, uploadComplete: true, response: null, responseType: '', received: new Uint8Array(0),
      error: false, id: 0, override: null, generation: 0, cache: undefined, timer: null, timedOut: false, user: null, pass: null });
    const d = xhrs.get(this);
    upload.addEventListener = function (...a) { d.uploadListener = true; return origAdd.apply(this, a); };
    for (const name of ['onloadstart', 'onprogress', 'onabort', 'onerror', 'onload', 'ontimeout', 'onloadend']) {
      const proto = Object.getOwnPropertyDescriptor(XMLHttpRequestEventTarget.prototype, name);
      Object.defineProperty(upload, name, { get() { return proto.get.call(this); }, set(v) { d.uploadListener = true; proto.set.call(this, v); }, configurable: true });
    }
  }
  get readyState() { return xd(this).state; }
  get timeout() { return xd(this).timeout; }
  set timeout(v) {
    const d = xd(this);
    if (!d.async && d.state === 1 && typeof document !== 'undefined') throw DOMEx('Timeouts cannot be set for synchronous requests made from a document.', 'InvalidAccessError');
    d.timeout = Number(v) >>> 0;
    if (d.send && d.timeout > 0 && d.started !== undefined) armTimeout(this, d);
  }
  get withCredentials() { return xd(this).credentials; }
  set withCredentials(v) {
    const d = xd(this);
    if ((d.state !== 0 && d.state !== 1) || d.send) throw DOMEx('The value may only be set if the object\'s state is UNSENT or OPENED.', 'InvalidStateError');
    d.credentials = !!v;
  }
  get upload() { return xd(this).upload; }
  open(method, url, async = true, user = null, password = null) {
    needs(2, arguments.length, 'open');
    const d = xd(this);
    method = byteString(method);
    if (!TOKEN.test(method)) throw DOMEx(`'${method}' is not a valid HTTP method.`, 'SyntaxError');
    if (['CONNECT', 'TRACE', 'TRACK'].includes(method.toUpperCase())) throw DOMEx(`'${method}' HTTP method is unsupported.`, 'SecurityError');
    method = normalizeMethod(method);
    let parsed;
    try { parsed = new URL(usv(url), pageBase()); } catch (_) { throw DOMEx(`Invalid URL`, 'SyntaxError'); }
    if (arguments.length < 3) async = true;
    async = !!async;
    if (arguments.length > 3 && parsed.host) {
      if (user !== null && user !== undefined) parsed.username = usv(user);
      if (arguments.length > 4 && password !== null && password !== undefined) parsed.password = usv(password);
    }
    if (!async && d.timeout !== 0 && typeof document !== 'undefined') throw DOMEx('Synchronous requests must not set a timeout.', 'InvalidAccessError');
    if (!async && d.responseType !== '' && typeof document !== 'undefined') throw DOMEx("Synchronous requests from a document must not set a response type.", 'InvalidAccessError');
    terminate(d);
    d.send = false; d.method = method; d.url = parsed.href; d.async = async; d.headers = [];
    d.response = null; d.received = new Uint8Array(0); d.error = false; d.cache = undefined; d.timedOut = false;
    if (d.state !== 1) { d.state = 1; this.dispatchEvent(new Event('readystatechange')); }
  }
  setRequestHeader(name, value) {
    needs(2, arguments.length, 'setRequestHeader');
    const d = xd(this);
    if (d.state !== 1) throw DOMEx("The object's state must be OPENED.", 'InvalidStateError');
    if (d.send) throw DOMEx('The send() flag is set.', 'InvalidStateError');
    name = byteString(name); value = normalizeValue(value);
    if (!TOKEN.test(name)) throw DOMEx(`'${name}' is not a valid HTTP header field name.`, 'SyntaxError');
    if (/[\0\r\n]/.test(value)) throw DOMEx(`'${value}' is not a valid HTTP header field value.`, 'SyntaxError');
    if (isForbiddenRequestHeader(name, value)) return;
    const n = lower(name);
    const at = d.headers.findIndex(([k]) => lower(k) === n);
    if (at >= 0) d.headers[at][1] += ', ' + value;
    else d.headers.push([name, value]);
  }
  send(body = null) {
    const d = xd(this);
    if (d.state !== 1) throw DOMEx("The object's state must be OPENED.", 'InvalidStateError');
    if (d.send) throw DOMEx('The send() flag is set.', 'InvalidStateError');
    if (d.method === 'GET' || d.method === 'HEAD') body = null;
    let bytes, type = null;
    if (body !== null && body !== undefined) {
      if (body instanceof Document) {
        type = body instanceof XMLDocument || body.contentType !== 'text/html' ? 'application/xml;charset=UTF-8' : 'text/html;charset=UTF-8';
        bytes = utf8(usv(body instanceof XMLDocument || body.contentType !== 'text/html' ? new XMLSerializer().serializeToString(body) : body.documentElement ? body.documentElement.outerHTML : ''));
      } else {
        const e = extract(body, false);
        if (e.stream) throw new TypeError('A stream body is not supported for XMLHttpRequest');
        bytes = e.bytes; type = e.type;
      }
      const at = d.headers.findIndex(([k]) => lower(k) === 'content-type');
      if (at < 0) { if (type !== null) d.headers.push(['Content-Type', type]); }
      else if ((typeof body === 'string' || body instanceof Document) && /;\s*charset=/i.test(d.headers[at][1])) {
        d.headers[at][1] = d.headers[at][1].replace(/(;\s*charset=)("[^"]*"|[^;]*)/gi, (m, p) => (/^"?utf-8"?$/i.test(m.slice(p.length)) ? m : p + 'UTF-8'));
      }
    }
    d.uploadComplete = bytes === undefined || bytes.length === 0;
    d.send = true;
    const generation = ++d.generation;
    const desc = { method: d.method, url: d.url, headers: d.headers.map((p) => p.slice()), body: bytes,
      mode: 'cors', credentials: d.credentials ? 'include' : 'same-origin', cache: 'default', redirect: 'follow',
      referrer: 'client', referrerPolicy: '', integrity: '' };
    if (!desc.headers.some(([k]) => lower(k) === 'accept')) desc.headers.push(['Accept', '*/*']);
    if (!desc.headers.some(([k]) => lower(k) === 'accept-language')) desc.headers.push(['Accept-Language', 'en-US,en;q=0.9']);
    const scheme = d.url.slice(0, d.url.indexOf(':') + 1);
    if (!d.async) {
      let result;
      if (scheme === 'blob:') result = blobResult(d);
      else if (scheme !== 'http:' && scheme !== 'https:' && scheme !== 'data:') result = { error: 'unsupported scheme' };
      else result = N.fetchSync(desc);
      if (result.error !== undefined) { requestError(this, d, 'error', 'NetworkError'); return; }
      accept(this, d, result, true);
      return;
    }
    progress(this, 'loadstart', 0, 0, false);
    if (!d.uploadComplete && d.uploadListener) progress(d.upload, 'loadstart', 0, bytes.length, true);
    if (d.state !== 1 || !d.send || d.generation !== generation) return;
    d.started = performance.now();
    if (d.timeout > 0) armTimeout(this, d);
    const self = this;
    const deliver = (result) => {
      if (d.generation !== generation || !d.send) return;
      if (d.timer !== null) { clearTimeout(d.timer); d.timer = null; }
      if (result.error !== undefined) { requestError(self, d, 'error', 'NetworkError'); return; }
      if (!d.uploadComplete) {
        d.uploadComplete = true;
        if (d.uploadListener) {
          progress(d.upload, 'progress', bytes.length, bytes.length, true);
          progress(d.upload, 'load', bytes.length, bytes.length, true);
          progress(d.upload, 'loadend', bytes.length, bytes.length, true);
        }
        if (d.generation !== generation) return;
      }
      accept(self, d, result, false);
    };
    if (scheme === 'blob:') { setTimeout(() => deliver(blobResult(d)), 0); return; }
    if (scheme !== 'http:' && scheme !== 'https:' && scheme !== 'data:') { setTimeout(() => deliver({ error: 'unsupported scheme' }), 0); return; }
    d.id = N.fetch(desc, deliver);
  }
  abort() {
    const d = xd(this);
    terminate(d);
    if ((d.state === 1 && d.send) || d.state === 2 || d.state === 3) {
      requestError(this, d, 'abort', 'AbortError', true);
    }
    if (d.state === 4) { d.state = 0; d.response = null; }
  }
  get responseURL() { const d = xd(this); const u = d.response ? d.response.url : ''; const h = u.indexOf('#'); return h < 0 ? u : u.slice(0, h); }
  get status() { const d = xd(this); return d.response && !d.error ? d.response.status : 0; }
  get statusText() { const d = xd(this); return d.response && !d.error ? d.response.statusText : ''; }
  getResponseHeader(name) {
    needs(1, arguments.length, 'getResponseHeader');
    const d = xd(this);
    if (!d.response || d.error) return null;
    const n = lower(byteString(name));
    const found = d.response.headers.filter(([k]) => k === n).map(([, v]) => v);
    return found.length ? found.join(', ') : null;
  }
  getAllResponseHeaders() {
    const d = xd(this);
    if (!d.response || d.error) return '';
    const names = [...new Set(d.response.headers.map(([k]) => k))].sort((a, b) => (a.toUpperCase() < b.toUpperCase() ? -1 : a.toUpperCase() > b.toUpperCase() ? 1 : 0));
    return names.map((n) => n + ': ' + d.response.headers.filter(([k]) => k === n).map(([, v]) => v).join(', ') + '\r\n').join('');
  }
  overrideMimeType(mime) {
    needs(1, arguments.length, 'overrideMimeType');
    const d = xd(this);
    if (d.state === 3 || d.state === 4) throw DOMEx("The object's state must not be LOADING or DONE.", 'InvalidStateError');
    d.override = parseMime(String(mime)) || { essence: 'application/octet-stream', params: {} };
  }
  get responseType() { return xd(this).responseType; }
  set responseType(v) {
    const d = xd(this);
    v = String(v);
    if (!['', 'arraybuffer', 'blob', 'document', 'json', 'text'].includes(v)) return;
    if (v === 'document' && typeof document === 'undefined') return;
    if (d.state === 3 || d.state === 4) throw DOMEx("The response type cannot be set if the object's state is LOADING or DONE.", 'InvalidStateError');
    if (!d.async && d.state === 1 && typeof document !== 'undefined') throw DOMEx('The response type cannot be changed for synchronous requests made from a document.', 'InvalidAccessError');
    d.responseType = v;
  }
  get response() {
    const d = xd(this);
    if (d.responseType === '' || d.responseType === 'text') return this.responseText;
    if (d.state !== 4 || d.error) return null;
    if (d.cache !== undefined) return d.cache;
    const bytes = d.received;
    if (d.responseType === 'arraybuffer') d.cache = bytes.slice().buffer;
    else if (d.responseType === 'blob') d.cache = makeBlob(Blob.prototype, bytes.slice(), finalMime(d).essence === 'application/octet-stream' && !contentType(d) && !d.override ? '' : finalMimeText(d));
    else if (d.responseType === 'document') d.cache = responseDocument(d);
    else if (d.responseType === 'json') {
      try { d.cache = JSON.parse(N.decode('utf-8', stripBom(bytes), false)); } catch (_) { d.cache = null; }
    }
    return d.cache;
  }
  get responseText() {
    const d = xd(this);
    if (d.responseType !== '' && d.responseType !== 'text') throw DOMEx("The value is only accessible if the object's 'responseType' is '' or 'text'.", 'InvalidStateError');
    if (d.state !== 3 && d.state !== 4) return '';
    if (d.error) return '';
    return textOf(d);
  }
  get responseXML() {
    const d = xd(this);
    if (d.responseType !== '' && d.responseType !== 'document') throw DOMEx("The value is only accessible if the object's 'responseType' is '' or 'document'.", 'InvalidStateError');
    if (d.state !== 4 || d.error) return null;
    if (d.cache === undefined) d.cache = responseDocument(d);
    return d.cache;
  }
}
for (const [k, v] of XHR_STATES) {
  Object.defineProperty(XMLHttpRequest, k, { value: v, enumerable: true });
  Object.defineProperty(XMLHttpRequest.prototype, k, { value: v, enumerable: true });
}
handlers(XMLHttpRequest, ['readystatechange']);
tag(XMLHttpRequest, 'XMLHttpRequest');
enumerate(XMLHttpRequest, ['readyState', 'timeout', 'withCredentials', 'upload', 'open', 'setRequestHeader', 'send', 'abort', 'responseURL', 'status', 'statusText', 'getResponseHeader', 'getAllResponseHeaders', 'overrideMimeType', 'responseType', 'response', 'responseText', 'responseXML']);
function stripBom(b) { return b[0] === 0xEF && b[1] === 0xBB && b[2] === 0xBF ? b.subarray(3) : b; }
const contentType = (d) => { const f = d.response.headers.filter(([k]) => k === 'content-type'); return f.length ? f.map(([, v]) => v).join(', ') : null; };
function finalMime(d) {
  if (d.override) return d.override;
  return parseMime(contentType(d)) || { essence: 'text/xml', params: {} };
}
function finalMimeText(d) {
  const m = finalMime(d);
  if (d.override) return m.essence + Object.entries(m.params).map(([k, v]) => `;${k}=${v}`).join('');
  return lower(contentType(d) || '');
}
function charsetOf(d) {
  const m = finalMime(d);
  return m.params.charset ? N.encoding(m.params.charset) : null;
}
function textOf(d) {
  let bytes = d.received;
  let name = charsetOf(d);
  if (bytes[0] === 0xEF && bytes[1] === 0xBB && bytes[2] === 0xBF) { name = 'utf-8'; bytes = bytes.subarray(3); }
  else if (bytes[0] === 0xFF && bytes[1] === 0xFE) { name = 'utf-16le'; bytes = bytes.subarray(2); }
  else if (bytes[0] === 0xFE && bytes[1] === 0xFF) { name = 'utf-16be'; bytes = bytes.subarray(2); }
  if (name === null && d.responseType === '') {
    const m = finalMime(d);
    if (m.essence === 'text/html' || m.essence.endsWith('+xml') || m.essence === 'text/xml' || m.essence === 'application/xml') {
      const head = N.decode('windows-1252', bytes.subarray(0, 1024), false);
      const meta = m.essence === 'text/html' ? /<meta[^>]+charset\s*=\s*["']?([\w-]+)/i.exec(head) : /<\?xml[^>]+encoding\s*=\s*["']([\w-]+)/i.exec(head);
      if (meta) name = N.encoding(meta[1]);
    }
  }
  return N.decode(name || 'utf-8', bytes, false);
}
function responseDocument(d) {
  const m = finalMime(d);
  const html = m.essence === 'text/html';
  const xml = m.essence === 'text/xml' || m.essence === 'application/xml' || m.essence.endsWith('+xml');
  if (!html && !xml) return null;
  if (html && d.responseType === '') return null;
  const text = textOf(d);
  let doc;
  try { doc = new DOMParser().parseFromString(text, html ? 'text/html' : 'application/xml'); } catch (_) { return null; }
  if (!html && doc.documentElement && doc.documentElement.localName === 'parsererror') return null;
  return doc;
}
function blobResult(d) {
  const blob = d.method === 'GET' ? resolveBlobURL(d.url) : undefined;
  if (!isBlob(blob)) return { error: 'no blob' };
  const bytes = bytesOfBlob(blob);
  const headers = [['content-length', String(bytes.length)]];
  if (blobOf(blob).type) headers.push(['content-type', blobOf(blob).type]);
  return { type: 'basic', status: 200, statusText: 'OK', url: d.url, urlList: [d.url], headers, body: bytes.slice() };
}
function terminate(d) {
  if (d.id) { N.abort(d.id); d.id = 0; }
  if (d.timer !== null) { clearTimeout(d.timer); d.timer = null; }
  d.generation++;
}
function armTimeout(xhr, d) {
  if (d.timer !== null) clearTimeout(d.timer);
  const left = Math.max(0, d.timeout - (performance.now() - d.started));
  const generation = d.generation;
  d.timer = setTimeout(() => {
    d.timer = null;
    if (d.generation !== generation || !d.send) return;
    terminate(d);
    d.timedOut = true;
    requestError(xhr, d, 'timeout', 'TimeoutError');
  }, left);
}
function requestError(xhr, d, event, name, fromAbort = false) {
  d.state = 4; d.send = false; d.error = true; d.response = d.response || null;
  if (!d.async && !fromAbort) {
    xhr.dispatchEvent(new Event('readystatechange'));
    throw DOMEx(event === 'timeout' ? 'The request timed out.' : 'Failed to execute \'send\' on \'XMLHttpRequest\': A network error occurred.', name);
  }
  xhr.dispatchEvent(new Event('readystatechange'));
  if (!d.uploadComplete) {
    d.uploadComplete = true;
    if (d.uploadListener) {
      progress(d.upload, event, 0, 0, false);
      progress(d.upload, 'loadend', 0, 0, false);
    }
  }
  progress(xhr, event, 0, 0, false);
  progress(xhr, 'loadend', 0, 0, false);
}
function accept(xhr, d, result, sync) {
  const generation = d.generation;
  d.response = { status: result.status, statusText: result.statusText, url: result.url, headers: result.headers.map((p) => [p[0], p[1]]) };
  if (result.type === 'opaque' || result.type === 'opaqueredirect') { requestError(xhr, d, 'error', 'NetworkError'); return; }
  const body = result.body;
  const length = Number(d.response.headers.find(([k]) => k === 'content-length')?.[1]);
  const computable = Number.isFinite(length) && length >= 0;
  const total = computable ? length : 0;
  if (sync) {
    d.received = body;
    d.state = 4; d.send = false;
    xhr.dispatchEvent(new Event('readystatechange'));
    progress(xhr, 'load', body.length, total, computable);
    progress(xhr, 'loadend', body.length, total, computable);
    return;
  }
  d.state = 2;
  xhr.dispatchEvent(new Event('readystatechange'));
  if (d.generation !== generation || d.state !== 2) return;
  if (body.length > 0 && d.method !== 'HEAD') {
    d.received = body;
    d.state = 3;
    xhr.dispatchEvent(new Event('readystatechange'));
    if (d.generation !== generation) return;
    progress(xhr, 'progress', body.length, total, computable);
    if (d.generation !== generation) return;
  }
  d.received = body;
  d.state = 4; d.send = false;
  xhr.dispatchEvent(new Event('readystatechange'));
  if (d.generation !== generation) return;
  progress(xhr, 'load', body.length, total, computable);
  if (d.generation !== generation) return;
  progress(xhr, 'loadend', body.length, total, computable);
}

// ----- WebSocket -----
const sockets = new WeakMap();
const ws = (s) => { const d = sockets.get(s); if (!d) throw new TypeError('Illegal invocation'); return d; };
class WebSocket extends EventTarget {
  constructor(url, protocols = []) {
    needs(1, arguments.length, 'WebSocket');
    super();
    let parsed;
    try { parsed = new URL(usv(url), pageBase()); } catch (_) { throw DOMEx(`Failed to construct 'WebSocket': The URL '${url}' is invalid.`, 'SyntaxError'); }
    if (parsed.protocol === 'http:') parsed.protocol = 'ws:';
    else if (parsed.protocol === 'https:') parsed.protocol = 'wss:';
    if (parsed.protocol !== 'ws:' && parsed.protocol !== 'wss:') throw DOMEx(`Failed to construct 'WebSocket': The URL's scheme must be either 'http', 'https', 'ws', or 'wss'. '${parsed.protocol}' is not allowed.`, 'SyntaxError');
    if (parsed.hash) throw DOMEx(`Failed to construct 'WebSocket': The URL contains a fragment identifier ('${parsed.hash}'). Fragment identifiers are not allowed in WebSocket URLs.`, 'SyntaxError');
    if (typeof protocols === 'string') protocols = [protocols];
    else if (isObject(protocols) && typeof protocols[Symbol.iterator] === 'function') protocols = Array.from(protocols, String);
    else protocols = [String(protocols)];
    const seen = new Set();
    for (const p of protocols) {
      if (!TOKEN.test(p) || seen.has(lower(p))) throw DOMEx(`Failed to construct 'WebSocket': The subprotocol '${p}' is invalid.`, 'SyntaxError');
      seen.add(lower(p));
    }
    const d = { url: parsed.href, state: 0, protocol: '', extensions: '', binaryType: 'blob', buffered: 0, id: 0 };
    sockets.set(this, d);
    const self = this;
    d.id = N.wsOpen(d.url, protocols, (e) => socketEvent(self, d, e));
  }
  get url() { return ws(this).url; }
  get readyState() { return ws(this).state; }
  get bufferedAmount() { return ws(this).buffered; }
  get extensions() { return ws(this).extensions; }
  get protocol() { return ws(this).protocol; }
  get binaryType() { return ws(this).binaryType; }
  set binaryType(v) { v = String(v); if (v === 'blob' || v === 'arraybuffer') ws(this).binaryType = v; }
  send(data) {
    needs(1, arguments.length, 'send');
    const d = ws(this);
    if (d.state === 0) throw DOMEx("Failed to execute 'send' on 'WebSocket': Still in CONNECTING state.", 'InvalidStateError');
    let payload, size;
    if (isBlob(data)) { payload = bytesOfBlob(data).slice(); size = payload.length; }
    else if (isBufferSource(data)) { payload = copyBytes(data); size = payload.length; }
    else { payload = usv(data); size = utf8(payload).length; }
    if (d.state !== 1) { d.buffered += size; return; }
    d.buffered += size;
    N.wsSend(d.id, payload);
    queueMicrotask(() => { d.buffered = Math.max(0, d.buffered - size); });
  }
  close(code = undefined, reason = undefined) {
    const d = ws(this);
    if (code !== undefined) {
      code = Number(code);
      if (!Number.isInteger(code) || (code !== 1000 && (code < 3000 || code > 4999))) throw DOMEx(`Failed to execute 'close' on 'WebSocket': The close code must be either 1000, or between 3000 and 4999. ${code} is neither.`, 'InvalidAccessError');
    }
    let r = '';
    if (reason !== undefined) {
      r = usv(reason);
      if (utf8(r).length > 123) throw DOMEx("Failed to execute 'close' on 'WebSocket': The close reason must not be greater than 123 UTF-8 bytes.", 'SyntaxError');
    }
    if (d.state === 2 || d.state === 3) return;
    if (d.state === 0) {
      d.state = 2;
      N.abort(d.id);
      const self = this;
      setTimeout(() => {
        d.state = 3;
        self.dispatchEvent(new Event('error'));
        self.dispatchEvent(new CloseEvent('close', { wasClean: false, code: 1006, reason: '' }));
      }, 0);
      return;
    }
    d.state = 2;
    N.wsClose(d.id, code === undefined ? 0 : code, r);
  }
}
for (const [k, v] of [['CONNECTING', 0], ['OPEN', 1], ['CLOSING', 2], ['CLOSED', 3]]) {
  Object.defineProperty(WebSocket, k, { value: v, enumerable: true });
  Object.defineProperty(WebSocket.prototype, k, { value: v, enumerable: true });
}
handlers(WebSocket, ['open', 'error', 'close', 'message']);
tag(WebSocket, 'WebSocket');
enumerate(WebSocket, ['url', 'readyState', 'bufferedAmount', 'extensions', 'protocol', 'binaryType', 'send', 'close']);
function socketEvent(target, d, e) {
  if (d.state === 3) return;
  if (e.type === 'open') {
    if (d.state !== 0) return;
    d.state = 1; d.protocol = e.protocol; d.extensions = e.extensions;
    target.dispatchEvent(new Event('open'));
  } else if (e.type === 'text' || e.type === 'binary') {
    if (d.state !== 1) return;
    let data = e.data;
    if (e.type === 'binary') data = d.binaryType === 'arraybuffer' ? data.buffer : makeBlob(Blob.prototype, data, '');
    target.dispatchEvent(new MessageEvent('message', { data, origin: new URL(d.url).origin }));
  } else if (e.type === 'error') {
    d.failed = true;
  } else if (e.type === 'close') {
    const wasOpen = d.state;
    d.state = 3;
    if (d.failed || (!e.clean && wasOpen === 0)) target.dispatchEvent(new Event('error'));
    target.dispatchEvent(new CloseEvent('close', { wasClean: e.clean, code: e.code, reason: e.reason }));
  }
}

// ----- EventSource -----
const sources = new WeakMap();
const es = (s) => { const d = sources.get(s); if (!d) throw new TypeError('Illegal invocation'); return d; };
class EventSource extends EventTarget {
  constructor(url, init = {}) {
    needs(1, arguments.length, 'EventSource');
    super();
    let parsed;
    try { parsed = new URL(usv(url), pageBase()); } catch (_) { throw DOMEx(`Failed to construct 'EventSource': Cannot open an EventSource to '${url}'. The URL is invalid.`, 'SyntaxError'); }
    const d = { url: parsed.href, state: 0, credentials: !!(init && init.withCredentials), lastId: '', retry: 3000, id: 0, timer: null };
    sources.set(this, d);
    connect(this, d);
  }
  get url() { return es(this).url; }
  get withCredentials() { return es(this).credentials; }
  get readyState() { return es(this).state; }
  close() {
    const d = es(this);
    d.state = 2;
    if (d.id) { N.abort(d.id); d.id = 0; }
    if (d.timer !== null) { clearTimeout(d.timer); d.timer = null; }
  }
}
for (const [k, v] of [['CONNECTING', 0], ['OPEN', 1], ['CLOSED', 2]]) {
  Object.defineProperty(EventSource, k, { value: v, enumerable: true });
  Object.defineProperty(EventSource.prototype, k, { value: v, enumerable: true });
}
handlers(EventSource, ['open', 'message', 'error']);
tag(EventSource, 'EventSource');
enumerate(EventSource, ['url', 'withCredentials', 'readyState', 'close']);
function connect(target, d) {
  const headers = [['Accept', 'text/event-stream'], ['Cache-Control', 'no-cache']];
  if (d.lastId) headers.push(['Last-Event-ID', d.lastId]);
  const desc = { method: 'GET', url: d.url, headers, mode: 'cors', credentials: d.credentials ? 'include' : 'same-origin', cache: 'no-store', redirect: 'follow', referrer: 'client', referrerPolicy: '', integrity: '' };
  d.id = N.fetch(desc, (result) => {
    d.id = 0;
    if (d.state === 2) return;
    const fail = () => { d.state = 2; target.dispatchEvent(new Event('error')); };
    if (result.error !== undefined) { reconnect(target, d); return; }
    const type = (result.headers.find(([k]) => k === 'content-type') || [, ''])[1];
    if (result.status !== 200 || lower(type.split(';')[0].trim()) !== 'text/event-stream') { fail(); return; }
    d.state = 1;
    target.dispatchEvent(new Event('open'));
    const out = N.eventStream(result.body, d.lastId);
    if (out.retry !== null) d.retry = out.retry;
    const origin = new URL(result.url || d.url).origin;
    for (const ev of out.events) {
      if (d.state !== 1) return;
      d.lastId = ev.lastEventId;
      target.dispatchEvent(new MessageEvent(ev.type, { data: ev.data, origin, lastEventId: ev.lastEventId }));
    }
    d.lastId = out.lastEventId;
    if (d.state === 1) reconnect(target, d);
  });
}
function reconnect(target, d) {
  if (d.state === 2) return;
  d.state = 0;
  target.dispatchEvent(new Event('error'));
  if (d.state === 2) return;
  d.timer = setTimeout(() => { d.timer = null; if (d.state === 0) connect(target, d); }, d.retry);
}

// ----- install -----
P.blob = { isBlob, bytesOf: bytesOfBlob, makeFile, typeOf: (b) => blobOf(b).type, nameOf: (b) => (files.has(b) ? fileOf(b).name : 'blob') };
const out = { TextEncoder, TextDecoder, Blob, File, FileReader, Headers, Request, Response, fetch, ReadableStream,
  ReadableStreamDefaultReader, ReadableStreamDefaultController, WritableStream, XMLHttpRequestEventTarget,
  XMLHttpRequestUpload, XMLHttpRequest, WebSocket, EventSource, createObjectURL, revokeObjectURL };
return out;
})
