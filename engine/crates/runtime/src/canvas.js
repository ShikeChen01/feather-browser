// The script half of <canvas>: CanvasRenderingContext2D,
// OffscreenCanvasRenderingContext2D, CanvasGradient, CanvasPattern, Path2D,
// ImageData, TextMetrics, ImageBitmap, createImageBitmap, OffscreenCanvas,
// DOMMatrixReadOnly / DOMMatrix. Web IDL conversions are done here; `N`
// (canvas.rs) does the drawing with feather-canvas. Compiled when a page
// first touches one of these (the prelude puts lazy accessors on the
// window and on HTMLCanvasElement.prototype).
((N) => {
'use strict';
const G = globalThis;
const KEY = {};
const DOMEx = (message, name) => new DOMException(message, name);
const fail = (what, iface, n, got) =>
  new TypeError(`Failed to execute '${what}' on '${iface}': ${n} argument${n > 1 ? 's' : ''} required, but only ${got} present.`);
const isObject = (v) => (typeof v === 'object' && v !== null) || typeof v === 'function';
const num = (v) => +v; // unrestricted double (a Symbol or BigInt throws)
const finite = (v, what, iface) => {
  const n = +v;
  if (!Number.isFinite(n)) throw new TypeError(`Failed to execute '${what}' on '${iface}': The provided double value is non-finite.`);
  return n;
};
const long = (v) => (+v) | 0;
const enforceLong = (v, what, iface) => {
  const n = +v;
  if (!Number.isFinite(n)) throw new TypeError(`Failed to execute '${what}' on '${iface}': Value is not of type 'long'.`);
  const t = Math.trunc(n);
  if (t < -2147483648 || t > 2147483647) throw new TypeError(`Failed to execute '${what}' on '${iface}': Value is outside the 'long' value range.`);
  return t;
};
const enforceULong = (v, what) => {
  const n = +v;
  if (!Number.isFinite(n)) throw new TypeError(`Failed to execute '${what}': Value is not of type 'unsigned long'.`);
  const t = Math.trunc(n);
  if (t < 0 || t > 4294967295) throw new TypeError(`Failed to execute '${what}': Value is outside the 'unsigned long' value range.`);
  return t;
};
const enforceULongLong = (v, what) => {
  const n = +v;
  if (!Number.isFinite(n)) throw new TypeError(`Failed to set '${what}': Value is not of type 'unsigned long long'.`);
  const t = Math.trunc(n);
  if (t < 0 || t > Number.MAX_SAFE_INTEGER) throw new TypeError(`Failed to set '${what}': Value is outside the 'unsigned long long' value range.`);
  return t;
};
const tag = (C, name) => Object.defineProperty(C.prototype, Symbol.toStringTag, { value: name, configurable: true });
const enumerate = (C, keys) => {
  for (const key of keys) {
    const d = Object.getOwnPropertyDescriptor(C.prototype, key);
    if (d) { d.enumerable = true; Object.defineProperty(C.prototype, key, d); }
  }
};
const mixin = (C, M) => {
  for (const [k, d] of Object.entries(Object.getOwnPropertyDescriptors(M))) Object.defineProperty(C.prototype, k, d);
};

// ----- DOMMatrixReadOnly / DOMMatrix (what canvas needs, and a bit more) -----
const MS = new WeakMap();
const mOf = (m) => { const v = MS.get(m); if (!v) throw new TypeError('Illegal invocation'); return v; };
const identity = () => [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1];
// m is column-major m11 m12 m13 m14 m21 ... m44.
const mul = (a, b) => {
  const o = new Array(16);
  for (let c = 0; c < 4; c++) for (let r = 0; r < 4; r++) {
    let s = 0;
    for (let k = 0; k < 4; k++) s += a[k * 4 + r] * b[c * 4 + k];
    o[c * 4 + r] = s;
  }
  return o;
};
const fromInit = (init, what) => {
  if (init === undefined || init === null) return { m: identity(), is2D: true };
  if (!isObject(init)) throw new TypeError(`Failed to execute '${what}': parameter is not an object.`);
  const g = (k) => (init[k] === undefined ? undefined : +init[k]);
  const pick = (a, b, dflt, name) => {
    const x = g(a), y = g(b);
    if (x !== undefined && y !== undefined && !(x === y || (Number.isNaN(x) && Number.isNaN(y))))
      throw new TypeError(`Failed to execute '${what}': Property mismatch on matrix initialization (${a}/${name}).`);
    return x !== undefined ? x : y !== undefined ? y : dflt;
  };
  const a = pick('a', 'm11', 1, 'm11'), b = pick('b', 'm12', 0, 'm12');
  const c = pick('c', 'm21', 0, 'm21'), d = pick('d', 'm22', 1, 'm22');
  const e = pick('e', 'm41', 0, 'm41'), f = pick('f', 'm42', 0, 'm42');
  const z = ['m13', 'm14', 'm23', 'm24', 'm31', 'm32', 'm34', 'm43'].map((k) => g(k) ?? 0);
  const m33 = g('m33') ?? 1, m44 = g('m44') ?? 1;
  let is2D = init.is2D === undefined ? undefined : !!init.is2D;
  const flat = z.every((v) => v === 0) && m33 === 1 && m44 === 1;
  if (is2D === true && !flat) throw new TypeError(`Failed to execute '${what}': The is2D member is set to true but the input matrix is a 3d matrix.`);
  if (is2D === undefined) is2D = flat;
  return { m: [a, b, z[0], z[1], c, d, z[2], z[3], z[4], z[5], m33, z[6], e, f, z[7], m44], is2D };
};
const fromSequence = (seq, what) => {
  const l = Array.from(seq, (v) => +v);
  if (l.length === 6) return { m: [l[0], l[1], 0, 0, l[2], l[3], 0, 0, 0, 0, 1, 0, l[4], l[5], 0, 1], is2D: true };
  if (l.length === 16) return { m: l, is2D: false };
  throw new TypeError(`Failed to construct '${what}': The sequence must contain 6 elements for a 2D matrix or 16 elements for a 3D matrix.`);
};
const makeMatrix = (C, m, is2D) => { const o = Object.create(C.prototype); MS.set(o, { m, is2D }); return o; };
const f2s = (n) => String(n);
class DOMMatrixReadOnly {
  constructor(init = undefined) {
    let v;
    if (init === undefined) v = { m: identity(), is2D: true };
    else if (typeof init === 'string') {
      if (init.trim() === '' || init.trim() === 'none') v = { m: identity(), is2D: true };
      else {
        const mm = /^\s*matrix\(([^)]*)\)\s*$/.exec(init);
        if (!mm) throw DOMEx(`Failed to construct 'DOMMatrix': Failed to parse '${init}'.`, 'SyntaxError');
        v = fromSequence(mm[1].split(',').map(Number), 'DOMMatrix');
      }
    } else if (isObject(init) && typeof init[Symbol.iterator] === 'function') v = fromSequence(init, 'DOMMatrix');
    else throw new TypeError("Failed to construct 'DOMMatrix': The provided value cannot be converted to a sequence.");
    MS.set(this, v);
  }
  static fromMatrix(init) { const v = fromInit(init, 'fromMatrix'); return makeMatrix(this === DOMMatrix ? DOMMatrix : DOMMatrixReadOnly, v.m, v.is2D); }
  static fromFloat32Array(a) { const v = fromSequence(a, 'DOMMatrixReadOnly'); return makeMatrix(this === DOMMatrix ? DOMMatrix : DOMMatrixReadOnly, v.m, v.is2D); }
  static fromFloat64Array(a) { const v = fromSequence(a, 'DOMMatrixReadOnly'); return makeMatrix(this === DOMMatrix ? DOMMatrix : DOMMatrixReadOnly, v.m, v.is2D); }
  get a() { return mOf(this).m[0]; } get b() { return mOf(this).m[1]; }
  get c() { return mOf(this).m[4]; } get d() { return mOf(this).m[5]; }
  get e() { return mOf(this).m[12]; } get f() { return mOf(this).m[13]; }
  get m11() { return mOf(this).m[0]; } get m12() { return mOf(this).m[1]; } get m13() { return mOf(this).m[2]; } get m14() { return mOf(this).m[3]; }
  get m21() { return mOf(this).m[4]; } get m22() { return mOf(this).m[5]; } get m23() { return mOf(this).m[6]; } get m24() { return mOf(this).m[7]; }
  get m31() { return mOf(this).m[8]; } get m32() { return mOf(this).m[9]; } get m33() { return mOf(this).m[10]; } get m34() { return mOf(this).m[11]; }
  get m41() { return mOf(this).m[12]; } get m42() { return mOf(this).m[13]; } get m43() { return mOf(this).m[14]; } get m44() { return mOf(this).m[15]; }
  get is2D() { return mOf(this).is2D; }
  get isIdentity() { const m = mOf(this).m, i = identity(); return m.every((v, k) => v === i[k]); }
  multiply(other) { return DOMMatrix.fromMatrix(this).multiplySelf(other); }
  translate(tx = 0, ty = 0, tz = 0) { return DOMMatrix.fromMatrix(this).translateSelf(tx, ty, tz); }
  scale(sx = 1, sy = undefined, sz = 1, ox = 0, oy = 0, oz = 0) { return DOMMatrix.fromMatrix(this).scaleSelf(sx, sy, sz, ox, oy, oz); }
  rotate(rx = 0, ry = undefined, rz = undefined) { return DOMMatrix.fromMatrix(this).rotateSelf(rx, ry, rz); }
  inverse() { return DOMMatrix.fromMatrix(this).invertSelf(); }
  flipX() { return this.multiply({ a: -1 }); }
  flipY() { return this.multiply({ d: -1 }); }
  transformPoint(p = {}) {
    const m = mOf(this).m;
    const x = +(p.x ?? 0), y = +(p.y ?? 0), z = +(p.z ?? 0), w = +(p.w ?? 1);
    return new DOMPoint(m[0] * x + m[4] * y + m[8] * z + m[12] * w, m[1] * x + m[5] * y + m[9] * z + m[13] * w,
      m[2] * x + m[6] * y + m[10] * z + m[14] * w, m[3] * x + m[7] * y + m[11] * z + m[15] * w);
  }
  toFloat32Array() { return new Float32Array(mOf(this).m); }
  toFloat64Array() { return new Float64Array(mOf(this).m); }
  toJSON() {
    const o = {};
    for (const k of ['a', 'b', 'c', 'd', 'e', 'f', 'm11', 'm12', 'm13', 'm14', 'm21', 'm22', 'm23', 'm24', 'm31', 'm32', 'm33', 'm34', 'm41', 'm42', 'm43', 'm44', 'is2D', 'isIdentity']) o[k] = this[k];
    return o;
  }
  toString() {
    const v = mOf(this);
    if (!v.m.every(Number.isFinite)) throw DOMEx('Cannot be serialized with NaN or Infinity values.', 'InvalidStateError');
    if (v.is2D) return `matrix(${[v.m[0], v.m[1], v.m[4], v.m[5], v.m[12], v.m[13]].map(f2s).join(', ')})`;
    return `matrix3d(${v.m.map(f2s).join(', ')})`;
  }
}
class DOMMatrix extends DOMMatrixReadOnly {
  multiplySelf(other) { const v = mOf(this), o = fromInit(other, 'multiplySelf'); v.m = mul(v.m, o.m); v.is2D = v.is2D && o.is2D; return this; }
  preMultiplySelf(other) { const v = mOf(this), o = fromInit(other, 'preMultiplySelf'); v.m = mul(o.m, v.m); v.is2D = v.is2D && o.is2D; return this; }
  translateSelf(tx = 0, ty = 0, tz = 0) {
    const v = mOf(this); tx = +tx; ty = +ty; tz = +tz;
    v.m = mul(v.m, [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, tx, ty, tz, 1]);
    if (tz !== 0) v.is2D = false;
    return this;
  }
  scaleSelf(sx = 1, sy = undefined, sz = 1, ox = 0, oy = 0, oz = 0) {
    sx = +sx; sy = sy === undefined ? sx : +sy; sz = +sz;
    this.translateSelf(ox, oy, oz);
    const v = mOf(this);
    v.m = mul(v.m, [sx, 0, 0, 0, 0, sy, 0, 0, 0, 0, sz, 0, 0, 0, 0, 1]);
    this.translateSelf(-ox, -oy, -oz);
    if (sz !== 1 || +oz !== 0) v.is2D = false;
    return this;
  }
  rotateSelf(rx = 0, ry = undefined, rz = undefined) {
    if (ry === undefined && rz === undefined) { rz = +rx; rx = 0; ry = 0; }
    rx = +rx; ry = +(ry ?? 0); rz = +(rz ?? 0);
    const v = mOf(this);
    const rad = Math.PI / 180;
    if (rz) { const c = Math.cos(rz * rad), s = Math.sin(rz * rad); v.m = mul(v.m, [c, s, 0, 0, -s, c, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1]); }
    if (ry) { const c = Math.cos(ry * rad), s = Math.sin(ry * rad); v.m = mul(v.m, [c, 0, -s, 0, 0, 1, 0, 0, s, 0, c, 0, 0, 0, 0, 1]); v.is2D = false; }
    if (rx) { const c = Math.cos(rx * rad), s = Math.sin(rx * rad); v.m = mul(v.m, [1, 0, 0, 0, 0, c, s, 0, 0, -s, c, 0, 0, 0, 0, 1]); v.is2D = false; }
    return this;
  }
  invertSelf() {
    const v = mOf(this), m = v.m;
    if (v.is2D) {
      const det = m[0] * m[5] - m[1] * m[4];
      if (!det || !Number.isFinite(det)) { v.m = v.m.map(() => NaN); v.is2D = false; return this; }
      const [a, b, c, d, e, f] = [m[0], m[1], m[4], m[5], m[12], m[13]];
      v.m = [d / det, -b / det, 0, 0, -c / det, a / det, 0, 0, 0, 0, 1, 0, (c * f - d * e) / det, (b * e - a * f) / det, 0, 1];
      return this;
    }
    const inv = new Array(16);
    inv[0] = m[5] * m[10] * m[15] - m[5] * m[11] * m[14] - m[9] * m[6] * m[15] + m[9] * m[7] * m[14] + m[13] * m[6] * m[11] - m[13] * m[7] * m[10];
    inv[4] = -m[4] * m[10] * m[15] + m[4] * m[11] * m[14] + m[8] * m[6] * m[15] - m[8] * m[7] * m[14] - m[12] * m[6] * m[11] + m[12] * m[7] * m[10];
    inv[8] = m[4] * m[9] * m[15] - m[4] * m[11] * m[13] - m[8] * m[5] * m[15] + m[8] * m[7] * m[13] + m[12] * m[5] * m[11] - m[12] * m[7] * m[9];
    inv[12] = -m[4] * m[9] * m[14] + m[4] * m[10] * m[13] + m[8] * m[5] * m[14] - m[8] * m[6] * m[13] - m[12] * m[5] * m[10] + m[12] * m[6] * m[9];
    inv[1] = -m[1] * m[10] * m[15] + m[1] * m[11] * m[14] + m[9] * m[2] * m[15] - m[9] * m[3] * m[14] - m[13] * m[2] * m[11] + m[13] * m[3] * m[10];
    inv[5] = m[0] * m[10] * m[15] - m[0] * m[11] * m[14] - m[8] * m[2] * m[15] + m[8] * m[3] * m[14] + m[12] * m[2] * m[11] - m[12] * m[3] * m[10];
    inv[9] = -m[0] * m[9] * m[15] + m[0] * m[11] * m[13] + m[8] * m[1] * m[15] - m[8] * m[3] * m[13] - m[12] * m[1] * m[11] + m[12] * m[3] * m[9];
    inv[13] = m[0] * m[9] * m[14] - m[0] * m[10] * m[13] - m[8] * m[1] * m[14] + m[8] * m[2] * m[13] + m[12] * m[1] * m[10] - m[12] * m[2] * m[9];
    inv[2] = m[1] * m[6] * m[15] - m[1] * m[7] * m[14] - m[5] * m[2] * m[15] + m[5] * m[3] * m[14] + m[13] * m[2] * m[7] - m[13] * m[3] * m[6];
    inv[6] = -m[0] * m[6] * m[15] + m[0] * m[7] * m[14] + m[4] * m[2] * m[15] - m[4] * m[3] * m[14] - m[12] * m[2] * m[7] + m[12] * m[3] * m[6];
    inv[10] = m[0] * m[5] * m[15] - m[0] * m[7] * m[13] - m[4] * m[1] * m[15] + m[4] * m[3] * m[13] + m[12] * m[1] * m[7] - m[12] * m[3] * m[5];
    inv[14] = -m[0] * m[5] * m[14] + m[0] * m[6] * m[13] + m[4] * m[1] * m[14] - m[4] * m[2] * m[13] - m[12] * m[1] * m[6] + m[12] * m[2] * m[5];
    inv[3] = -m[1] * m[6] * m[11] + m[1] * m[7] * m[10] + m[5] * m[2] * m[11] - m[5] * m[3] * m[10] - m[9] * m[2] * m[7] + m[9] * m[3] * m[6];
    inv[7] = m[0] * m[6] * m[11] - m[0] * m[7] * m[10] - m[4] * m[2] * m[11] + m[4] * m[3] * m[10] + m[8] * m[2] * m[7] - m[8] * m[3] * m[6];
    inv[11] = -m[0] * m[5] * m[11] + m[0] * m[7] * m[9] + m[4] * m[1] * m[11] - m[4] * m[3] * m[9] - m[8] * m[1] * m[7] + m[8] * m[3] * m[5];
    inv[15] = m[0] * m[5] * m[10] - m[0] * m[6] * m[9] - m[4] * m[1] * m[10] + m[4] * m[2] * m[9] + m[8] * m[1] * m[6] - m[8] * m[2] * m[5];
    const det = m[0] * inv[0] + m[1] * inv[4] + m[2] * inv[8] + m[3] * inv[12];
    v.m = det ? inv.map((x) => x / det) : inv.map(() => NaN);
    return this;
  }
}
for (const [k, i] of [['a', 0], ['b', 1], ['c', 4], ['d', 5], ['e', 12], ['f', 13], ['m11', 0], ['m12', 1], ['m13', 2], ['m14', 3], ['m21', 4], ['m22', 5],
  ['m23', 6], ['m24', 7], ['m31', 8], ['m32', 9], ['m33', 10], ['m34', 11], ['m41', 12], ['m42', 13], ['m43', 14], ['m44', 15]]) {
  const get = Object.getOwnPropertyDescriptor(DOMMatrixReadOnly.prototype, k).get;
  Object.defineProperty(DOMMatrix.prototype, k, {
    get, set(x) { const v = mOf(this); v.m[i] = +x; if (![0, 1, 4, 5, 12, 13].includes(i) && !(i === 10 || i === 15 ? +x === 1 : +x === 0)) v.is2D = false; },
    enumerable: true, configurable: true,
  });
}
tag(DOMMatrixReadOnly, 'DOMMatrixReadOnly');
tag(DOMMatrix, 'DOMMatrix');
enumerate(DOMMatrixReadOnly, Object.getOwnPropertyNames(DOMMatrixReadOnly.prototype).filter((k) => k !== 'constructor'));
enumerate(DOMMatrix, Object.getOwnPropertyNames(DOMMatrix.prototype).filter((k) => k !== 'constructor'));

// A DOMMatrix2DInit, validated and fixed up, as [a, b, c, d, e, f].
const matrix2D = (init, what) => {
  const v = fromInit(init, what);
  if (!v.is2D) throw new TypeError(`Failed to execute '${what}': The matrix is not a 2D matrix.`);
  return [v.m[0], v.m[1], v.m[4], v.m[5], v.m[12], v.m[13]];
};

// ----- gradients and patterns -----
const GS = new WeakMap(); // gradient or pattern -> { h, v }
class CanvasGradient {
  constructor() { throw new TypeError('Illegal constructor'); }
  addColorStop(offset, color) {
    const g = GS.get(this);
    if (!g || g.pattern) throw new TypeError('Illegal invocation');
    if (arguments.length < 2) throw fail('addColorStop', 'CanvasGradient', 2, arguments.length);
    offset = finite(offset, 'addColorStop', 'CanvasGradient');
    const r = N.stop(g.h, offset, String(color));
    if (r === 1) throw DOMEx(`Failed to execute 'addColorStop' on 'CanvasGradient': The provided value (${offset}) is outside the range (0.0, 1.0).`, 'IndexSizeError');
    if (r === 2) throw DOMEx(`Failed to execute 'addColorStop' on 'CanvasGradient': The value provided ('${color}') could not be parsed as a color.`, 'SyntaxError');
    g.v++;
  }
}
class CanvasPattern {
  constructor() { throw new TypeError('Illegal constructor'); }
  setTransform(transform = undefined) {
    const g = GS.get(this);
    if (!g || !g.pattern) throw new TypeError('Illegal invocation');
    const m = matrix2D(transform, 'setTransform');
    if (!m.every(Number.isFinite)) return;
    N.patternTransform(g.h, ...m);
    g.v++;
  }
}
tag(CanvasGradient, 'CanvasGradient');
tag(CanvasPattern, 'CanvasPattern');
enumerate(CanvasGradient, ['addColorStop']);
enumerate(CanvasPattern, ['setTransform']);
const makeStyle = (C, h, pattern) => { const o = Object.create(C.prototype); GS.set(o, { h, v: 0, pattern }); return o; };

// ----- ImageData -----
const IS = new WeakMap();
const idOf = (o) => { const v = IS.get(o); if (!v) throw new TypeError('Illegal invocation'); return v; };
const colorSpaceOf = (settings, what) => {
  if (settings === undefined || settings === null) return 'srgb';
  if (!isObject(settings)) throw new TypeError(`Failed to execute '${what}': The provided value is not of type 'ImageDataSettings'.`);
  const c = settings.colorSpace;
  if (c === undefined) return 'srgb';
  const s = String(c);
  if (s !== 'srgb' && s !== 'display-p3') throw new TypeError(`Failed to execute '${what}': The provided value '${s}' is not a valid enum value of type PredefinedColorSpace.`);
  return s;
};
const MAX_IMAGE_BYTES = 2 ** 31 - 1;
class ImageData {
  constructor(a, b, c = undefined, d = undefined) {
    if (arguments.length < 2) throw new TypeError(`Failed to construct 'ImageData': 2 arguments required, but only ${arguments.length} present.`);
    let width, height, data, space;
    if (isObject(a) && ArrayBuffer.isView(a)) {
      if (!(a instanceof Uint8ClampedArray)) throw new TypeError("Failed to construct 'ImageData': parameter 1 is not of type 'Uint8ClampedArray'.");
      const len = a.length;
      if (len === 0) throw DOMEx("Failed to construct 'ImageData': The input data has zero elements.", 'InvalidStateError');
      if (len % 4) throw DOMEx("Failed to construct 'ImageData': The input data length is not a multiple of 4.", 'InvalidStateError');
      width = enforceULong(b, "construct 'ImageData'");
      if (width === 0) throw DOMEx("Failed to construct 'ImageData': The source width is zero or not a number.", 'IndexSizeError');
      const pixels = len / 4;
      if (pixels % width) throw DOMEx("Failed to construct 'ImageData': The input data length is not a multiple of (4 * width).", 'IndexSizeError');
      height = pixels / width;
      if (c !== undefined && enforceULong(c, "construct 'ImageData'") !== height)
        throw DOMEx("Failed to construct 'ImageData': The input data length is not equal to (4 * width * height).", 'IndexSizeError');
      data = a;
      space = colorSpaceOf(d, "construct 'ImageData'");
    } else {
      width = enforceULong(a, "construct 'ImageData'");
      height = enforceULong(b, "construct 'ImageData'");
      if (width === 0) throw DOMEx("Failed to construct 'ImageData': The source width is zero or not a number.", 'IndexSizeError');
      if (height === 0) throw DOMEx("Failed to construct 'ImageData': The source height is zero or not a number.", 'IndexSizeError');
      if (width * height * 4 > MAX_IMAGE_BYTES) throw new RangeError("Failed to construct 'ImageData': Out of memory at ImageData creation");
      space = colorSpaceOf(c, "construct 'ImageData'");
      data = new Uint8ClampedArray(width * height * 4);
    }
    IS.set(this, { width, height, data, space });
  }
  get width() { return idOf(this).width; }
  get height() { return idOf(this).height; }
  get data() { return idOf(this).data; }
  get colorSpace() { return idOf(this).space; }
  get pixelFormat() { idOf(this); return 'rgba-unorm8'; }
}
tag(ImageData, 'ImageData');
enumerate(ImageData, ['width', 'height', 'data', 'colorSpace', 'pixelFormat']);
const makeImageData = (width, height, data, space = 'srgb') => {
  const o = Object.create(ImageData.prototype);
  IS.set(o, { width, height, data, space });
  return o;
};

// ----- TextMetrics -----
const TS = new WeakMap();
class TextMetrics { constructor() { throw new TypeError('Illegal constructor'); } }
const METRICS = ['width', 'actualBoundingBoxLeft', 'actualBoundingBoxRight', 'fontBoundingBoxAscent', 'fontBoundingBoxDescent',
  'actualBoundingBoxAscent', 'actualBoundingBoxDescent', 'emHeightAscent', 'emHeightDescent', 'hangingBaseline', 'alphabeticBaseline', 'ideographicBaseline'];
METRICS.forEach((k, i) => Object.defineProperty(TextMetrics.prototype, k, {
  get() { const v = TS.get(this); if (!v) throw new TypeError('Illegal invocation'); return v[i]; }, enumerable: true, configurable: true,
}));
tag(TextMetrics, 'TextMetrics');

// ----- Path2D -----
const PS = new WeakMap();
class Path2D {
  constructor(path = undefined) {
    let from;
    if (path === undefined) from = undefined;
    else if (isObject(path) && PS.has(path)) from = PS.get(path).h;
    else from = String(path);
    PS.set(this, { h: N.path(from) });
  }
  addPath(path, transform = undefined) {
    const p = PS.get(this);
    if (!p) throw new TypeError('Illegal invocation');
    if (arguments.length < 1) throw fail('addPath', 'Path2D', 1, 0);
    const q = isObject(path) && PS.get(path);
    if (!q) throw new TypeError("Failed to execute 'addPath' on 'Path2D': parameter 1 is not of type 'Path2D'.");
    if (transform === undefined || transform === null) { N.addPath(p.h, q.h, false); return; }
    const m = matrix2D(transform, 'addPath');
    if (!m.every(Number.isFinite)) return;
    N.addPath(p.h, q.h, true, ...m);
  }
}
tag(Path2D, 'Path2D');

// ----- contexts -----
const S = new WeakMap(); // context -> state
const st = (o) => { const s = S.get(o); if (!s) throw new TypeError('Illegal invocation'); return s; };
const target = (o) => { const s = S.get(o) || PS.get(o); if (!s) throw new TypeError('Illegal invocation'); return s.h; };
const IFACE = (o) => (o instanceof Path2D ? 'Path2D' : S.get(o) && S.get(o).offscreen ? 'OffscreenCanvasRenderingContext2D' : 'CanvasRenderingContext2D');
const indexSize = (what, o) => DOMEx(`Failed to execute '${what}' on '${IFACE(o)}': The radius provided is negative.`, 'IndexSizeError');
const pathOp = (o, code, what, need, args, ...nums) => {
  const h = target(o);
  if (args.length < need) throw fail(what, IFACE(o), need, args.length);
  if (N.op(h, code, ...nums) === 1) throw indexSize(what, o);
};

// The path methods (CanvasPath), shared by contexts and Path2D.
const PathMethods = {
  closePath() { pathOp(this, 4, 'closePath', 0, arguments); },
  moveTo(x, y) { pathOp(this, 5, 'moveTo', 2, arguments, num(x), num(y)); },
  lineTo(x, y) { pathOp(this, 6, 'lineTo', 2, arguments, num(x), num(y)); },
  quadraticCurveTo(cpx, cpy, x, y) { pathOp(this, 7, 'quadraticCurveTo', 4, arguments, num(cpx), num(cpy), num(x), num(y)); },
  bezierCurveTo(cp1x, cp1y, cp2x, cp2y, x, y) { pathOp(this, 8, 'bezierCurveTo', 6, arguments, num(cp1x), num(cp1y), num(cp2x), num(cp2y), num(x), num(y)); },
  arcTo(x1, y1, x2, y2, radius) { pathOp(this, 9, 'arcTo', 5, arguments, num(x1), num(y1), num(x2), num(y2), num(radius)); },
  rect(x, y, w, h) { pathOp(this, 10, 'rect', 4, arguments, num(x), num(y), num(w), num(h)); },
  roundRect(x, y, w, h, radii = 0) {
    const t = target(this);
    if (arguments.length < 4) throw fail('roundRect', IFACE(this), 4, arguments.length);
    x = num(x); y = num(y); w = num(w); h = num(h);
    let list;
    if (isObject(radii) && typeof radii[Symbol.iterator] === 'function') list = Array.from(radii);
    else list = [radii];
    list = list.map((r) => (isObject(r) ? { x: +(r.x ?? 0), y: +(r.y ?? 0) } : +r));
    if (list.length < 1 || list.length > 4) throw new RangeError(`Failed to execute 'roundRect' on '${IFACE(this)}': ${list.length} radii provided. Between one and four radii are necessary.`);
    if (![x, y, w, h].every(Number.isFinite)) return;
    const r = [];
    for (const v of list) {
      if (typeof v === 'number') {
        if (!Number.isFinite(v)) return;
        if (v < 0) throw new RangeError(`Failed to execute 'roundRect' on '${IFACE(this)}': Radius value ${v} is negative.`);
        r.push(v);
      } else {
        if (!Number.isFinite(v.x) || !Number.isFinite(v.y)) return;
        if (v.x < 0 || v.y < 0) throw new RangeError(`Failed to execute 'roundRect' on '${IFACE(this)}': Y-radius value ${v.y} is negative.`);
        r.push(Math.min(v.x, v.y) === 0 ? 0 : (v.x + v.y) / 2);
      }
    }
    const [a, b, c, d] = r.length === 1 ? [r[0], r[0], r[0], r[0]] : r.length === 2 ? [r[0], r[1], r[0], r[1]]
      : r.length === 3 ? [r[0], r[1], r[2], r[1]] : r;
    N.op(t, 11, x, y, w, h, a, b, c, d);
  },
  arc(x, y, radius, startAngle, endAngle, counterclockwise = false) {
    pathOp(this, 12, 'arc', 5, arguments, num(x), num(y), num(radius), num(startAngle), num(endAngle), counterclockwise ? 1 : 0);
  },
  ellipse(x, y, radiusX, radiusY, rotation, startAngle, endAngle, counterclockwise = false) {
    pathOp(this, 13, 'ellipse', 7, arguments, num(x), num(y), num(radiusX), num(radiusY), num(rotation), num(startAngle), num(endAngle), counterclockwise ? 1 : 0);
  },
};
mixin(Path2D, PathMethods);

const ENUM = {
  globalCompositeOperation: 1, lineCap: 3, lineJoin: 4, imageSmoothingQuality: 13, textAlign: 15, textBaseline: 16, direction: 17,
  fontKerning: 20, fontStretch: 21, fontVariantCaps: 22, textRendering: 23,
};
const NUMS = { globalAlpha: 0, lineWidth: 2, miterLimit: 5, lineDashOffset: 6, shadowOffsetX: 7, shadowOffsetY: 8, shadowBlur: 9 };
const STRS = { shadowColor: 10, filter: 11, font: 14, letterSpacing: 18, wordSpacing: 19 };

// Resets the script-side mirror of the drawing state when the canvas was
// resized (which resets the context's state).
const fresh = (s) => {
  const gen = N.get(s.h, 35);
  if (s.gen !== gen) { s.gen = gen; s.fill = s.stroke = null; s.stack = []; }
};
const sync = (s) => {
  fresh(s);
  for (const [k, kv, which] of [['fill', 'fillV', 0], ['stroke', 'strokeV', 1]]) {
    const o = s[k];
    if (o) { const g = GS.get(o); if (g.v !== s[kv]) { N.setStyle(s.h, which, g.h); s[kv] = g.v; } }
  }
};
const setStyle = (s, which, v) => {
  const key = which ? 'stroke' : 'fill';
  const g = isObject(v) && GS.get(v);
  if (g) {
    if (N.setStyle(s.h, which, g.h)) { s[key] = v; s[key + 'V'] = g.v; }
    return;
  }
  if (N.setStyle(s.h, which, String(v))) s[key] = null;
};
const fillRule = (v, what, iface) => {
  const r = String(v);
  if (r !== 'nonzero' && r !== 'evenodd') throw new TypeError(`Failed to execute '${what}' on '${iface}': The provided value '${r}' is not a valid enum value of type CanvasFillRule.`);
  return r === 'evenodd';
};
// (path?, fillRule?) and (path?, x, y, fillRule?) overloads.
const pathAndRule = (args, what, iface) => {
  if (args.length > 0 && isObject(args[0]) && PS.has(args[0])) return [PS.get(args[0]).h, fillRule(args[1] === undefined ? 'nonzero' : args[1], what, iface)];
  if (args.length > 0 && isObject(args[0]) && !PS.has(args[0]) && what !== 'fill' && what !== 'clip') return [undefined, false];
  return [undefined, fillRule(args[0] === undefined ? 'nonzero' : args[0], what, iface)];
};

// A CanvasImageSource for the natives: an element, or a handle.
const OS = new WeakMap(); // OffscreenCanvas -> { w, h, ctx, type }
const BS = new WeakMap(); // ImageBitmap -> { h }
const imageSource = (image, what, iface) => {
  if (isObject(image)) {
    const o = OS.get(image);
    if (o) {
      if (o.w === 0 || o.h === 0) throw DOMEx(`Failed to execute '${what}' on '${iface}': The image argument is an OffscreenCanvas element with a width or height of 0.`, 'InvalidStateError');
      if (!o.ctx) o.blank = o.blank || N.newContext(null, o.w, o.h, true, 'srgb', false, false);
      return o.ctx ? S.get(o.ctx).h : o.blank;
    }
    const b = BS.get(image);
    if (b) return b.h;
    if (IS.has(image)) throw new TypeError(`Failed to execute '${what}' on '${iface}': The provided value is not of type '(CSSImageValue or HTMLCanvasElement or HTMLImageElement or HTMLVideoElement or ImageBitmap or OffscreenCanvas or SVGImageElement or VideoFrame)'.`);
    return image;
  }
  throw new TypeError(`Failed to execute '${what}' on '${iface}': The provided value is not of type '(CSSImageValue or HTMLCanvasElement or HTMLImageElement or HTMLVideoElement or ImageBitmap or OffscreenCanvas or SVGImageElement or VideoFrame)'.`);
};

const Context2D = {
  get canvas() { return st(this).canvas; },
  getContextAttributes() {
    const s = st(this);
    return { alpha: N.get(s.h, 30), colorSpace: N.get(s.h, 31), desynchronized: N.get(s.h, 32), willReadFrequently: N.get(s.h, 33) };
  },
  isContextLost() { st(this); return false; },
  save() {
    const s = st(this);
    fresh(s);
    const d = N.get(s.h, 34);
    N.op(s.h, 0);
    if (N.get(s.h, 34) > d) s.stack.push([s.fill, s.fillV, s.stroke, s.strokeV]);
  },
  restore() {
    const s = st(this);
    fresh(s);
    const d = N.get(s.h, 34);
    N.op(s.h, 1);
    if (N.get(s.h, 34) < d && s.stack.length) [s.fill, s.fillV, s.stroke, s.strokeV] = s.stack.pop();
  },
  reset() { const s = st(this); N.op(s.h, 2); s.fill = s.stroke = null; s.stack = []; },
  scale(x, y) { const s = st(this); if (arguments.length < 2) throw fail('scale', IFACE(this), 2, arguments.length); N.op(s.h, 14, num(x), num(y)); },
  rotate(angle) { const s = st(this); if (arguments.length < 1) throw fail('rotate', IFACE(this), 1, 0); N.op(s.h, 15, num(angle)); },
  translate(x, y) { const s = st(this); if (arguments.length < 2) throw fail('translate', IFACE(this), 2, arguments.length); N.op(s.h, 16, num(x), num(y)); },
  transform(a, b, c, d, e, f) {
    const s = st(this);
    if (arguments.length < 6) throw fail('transform', IFACE(this), 6, arguments.length);
    N.op(s.h, 17, num(a), num(b), num(c), num(d), num(e), num(f));
  },
  setTransform(a = undefined, b, c, d, e, f) {
    const s = st(this);
    if (arguments.length <= 1) {
      const m = matrix2D(a, 'setTransform');
      if (!m.every(Number.isFinite)) return;
      N.op(s.h, 18, ...m);
      return;
    }
    if (arguments.length < 6) throw new TypeError(`Failed to execute 'setTransform' on '${IFACE(this)}': Valid arities are: [0, 1, 6], but ${arguments.length} arguments provided.`);
    N.op(s.h, 18, num(a), num(b), num(c), num(d), num(e), num(f));
  },
  getTransform() { const s = st(this); const t = N.get(s.h, 27); return new DOMMatrix(t); },
  resetTransform() { N.op(st(this).h, 19); },
  get fillStyle() { const s = st(this); fresh(s); return s.fill || N.get(s.h, 24); },
  set fillStyle(v) { setStyle(st(this), 0, v); },
  get strokeStyle() { const s = st(this); fresh(s); return s.stroke || N.get(s.h, 25); },
  set strokeStyle(v) { setStyle(st(this), 1, v); },
  get imageSmoothingEnabled() { return N.get(st(this).h, 12); },
  set imageSmoothingEnabled(v) { N.set(st(this).h, 12, !!v); },
  createLinearGradient(x0, y0, x1, y1) {
    st(this);
    if (arguments.length < 4) throw fail('createLinearGradient', IFACE(this), 4, arguments.length);
    const a = [x0, y0, x1, y1].map((v) => finite(v, 'createLinearGradient', IFACE(this)));
    return makeStyle(CanvasGradient, N.gradient(0, ...a), false);
  },
  createRadialGradient(x0, y0, r0, x1, y1, r1) {
    st(this);
    if (arguments.length < 6) throw fail('createRadialGradient', IFACE(this), 6, arguments.length);
    const a = [x0, y0, r0, x1, y1, r1].map((v) => finite(v, 'createRadialGradient', IFACE(this)));
    const h = N.gradient(1, ...a);
    if (h === 1) throw DOMEx(`Failed to execute 'createRadialGradient' on '${IFACE(this)}': The ${a[2] < 0 ? 'r0' : 'r1'} provided is less than 0.`, 'IndexSizeError');
    return makeStyle(CanvasGradient, h, false);
  },
  createConicGradient(startAngle, x, y) {
    st(this);
    if (arguments.length < 3) throw fail('createConicGradient', IFACE(this), 3, arguments.length);
    const a = [startAngle, x, y].map(num);
    const h = N.gradient(2, ...a.map((v) => (Number.isFinite(v) ? v : 0)));
    return makeStyle(CanvasGradient, h, false);
  },
  createPattern(image, repetition) {
    st(this);
    if (arguments.length < 2) throw fail('createPattern', IFACE(this), 2, arguments.length);
    const src = imageSource(image, 'createPattern', IFACE(this));
    const rep = repetition === null ? 'null' : String(repetition);
    const h = N.pattern(src, rep);
    return h === null ? null : makeStyle(CanvasPattern, h, true);
  },
  clearRect(x, y, w, h) { const s = st(this); if (arguments.length < 4) throw fail('clearRect', IFACE(this), 4, arguments.length); N.op(s.h, 20, num(x), num(y), num(w), num(h)); },
  fillRect(x, y, w, h) { const s = st(this); if (arguments.length < 4) throw fail('fillRect', IFACE(this), 4, arguments.length); sync(s); N.op(s.h, 21, num(x), num(y), num(w), num(h)); },
  strokeRect(x, y, w, h) { const s = st(this); if (arguments.length < 4) throw fail('strokeRect', IFACE(this), 4, arguments.length); sync(s); N.op(s.h, 22, num(x), num(y), num(w), num(h)); },
  beginPath() { N.op(st(this).h, 3); },
  fill(...a) { const s = st(this); const [p, r] = pathAndRule(a, 'fill', IFACE(this)); sync(s); N.draw(s.h, 0, p, r); },
  stroke(path = undefined) {
    const s = st(this);
    let p;
    if (path !== undefined) { const q = isObject(path) && PS.get(path); if (!q) throw new TypeError(`Failed to execute 'stroke' on '${IFACE(this)}': parameter 1 is not of type 'Path2D'.`); p = q.h; }
    sync(s); N.draw(s.h, 1, p, false);
  },
  clip(...a) { const s = st(this); const [p, r] = pathAndRule(a, 'clip', IFACE(this)); N.draw(s.h, 2, p, r); },
  isPointInPath(...a) {
    const s = st(this);
    if (a.length > 0 && isObject(a[0]) && PS.has(a[0])) {
      if (a.length < 3) throw fail('isPointInPath', IFACE(this), 3, a.length);
      return N.hit(s.h, 0, PS.get(a[0]).h, num(a[1]), num(a[2]), fillRule(a[3] === undefined ? 'nonzero' : a[3], 'isPointInPath', IFACE(this)));
    }
    if (a.length < 2) throw fail('isPointInPath', IFACE(this), 2, a.length);
    return N.hit(s.h, 0, undefined, num(a[0]), num(a[1]), fillRule(a[2] === undefined ? 'nonzero' : a[2], 'isPointInPath', IFACE(this)));
  },
  isPointInStroke(...a) {
    const s = st(this);
    if (a.length > 0 && isObject(a[0]) && PS.has(a[0])) {
      if (a.length < 3) throw fail('isPointInStroke', IFACE(this), 3, a.length);
      return N.hit(s.h, 1, PS.get(a[0]).h, num(a[1]), num(a[2]), false);
    }
    if (a.length < 2) throw fail('isPointInStroke', IFACE(this), 2, a.length);
    return N.hit(s.h, 1, undefined, num(a[0]), num(a[1]), false);
  },
  drawFocusIfNeeded(...a) {
    st(this);
    if (a.length < 1) throw fail('drawFocusIfNeeded', IFACE(this), 1, 0);
  },
  fillText(text, x, y, maxWidth = undefined) {
    const s = st(this);
    if (arguments.length < 3) throw fail('fillText', IFACE(this), 3, arguments.length);
    text = String(text); x = num(x); y = num(y);
    const m = maxWidth === undefined ? undefined : num(maxWidth);
    if (!Number.isFinite(x) || !Number.isFinite(y) || (m !== undefined && !Number.isFinite(m) && m !== Infinity)) return;
    sync(s);
    N.text(s.h, false, text, x, y, m === Infinity ? undefined : m);
  },
  strokeText(text, x, y, maxWidth = undefined) {
    const s = st(this);
    if (arguments.length < 3) throw fail('strokeText', IFACE(this), 3, arguments.length);
    text = String(text); x = num(x); y = num(y);
    const m = maxWidth === undefined ? undefined : num(maxWidth);
    if (!Number.isFinite(x) || !Number.isFinite(y) || (m !== undefined && !Number.isFinite(m) && m !== Infinity)) return;
    sync(s);
    N.text(s.h, true, text, x, y, m === Infinity ? undefined : m);
  },
  measureText(text) {
    const s = st(this);
    if (arguments.length < 1) throw fail('measureText', IFACE(this), 1, 0);
    const o = Object.create(TextMetrics.prototype);
    TS.set(o, N.measure(s.h, String(text)));
    return o;
  },
  drawImage(image, ...a) {
    const s = st(this);
    const n = arguments.length;
    if (n < 3) throw fail('drawImage', IFACE(this), 3, n);
    const src = imageSource(image, 'drawImage', IFACE(this));
    if (n !== 3 && n !== 5 && n !== 9) throw new TypeError(`Failed to execute 'drawImage' on '${IFACE(this)}': Valid arities are: [3, 5, 9], but ${n} arguments provided.`);
    const v = a.map(num);
    const size = N.sourceSize(src);
    if (size === null) return;
    if (!v.every(Number.isFinite)) return;
    let sx = 0, sy = 0, [sw, sh] = size, dx, dy, dw, dh;
    if (n === 3) { [dx, dy] = v; dw = sw; dh = sh; }
    else if (n === 5) { [dx, dy, dw, dh] = v; }
    else { [sx, sy, sw, sh, dx, dy, dw, dh] = v; }
    if (sw === 0 || sh === 0) return;
    sync(s);
    N.drawImage(s.h, src, sx, sy, sw, sh, dx, dy, dw, dh);
  },
  createImageData(a, b = undefined, c = undefined) {
    st(this);
    if (arguments.length < 1) throw fail('createImageData', IFACE(this), 1, 0);
    if (isObject(a) && IS.has(a)) { const d = IS.get(a); return makeImageData(d.width, d.height, new Uint8ClampedArray(d.width * d.height * 4), d.space); }
    if (arguments.length < 2) throw new TypeError(`Failed to execute 'createImageData' on '${IFACE(this)}': parameter 1 is not of type 'ImageData'.`);
    let w = enforceLong(a, 'createImageData', IFACE(this)), h = enforceLong(b, 'createImageData', IFACE(this));
    if (w === 0 || h === 0) throw DOMEx(`Failed to execute 'createImageData' on '${IFACE(this)}': The source ${w === 0 ? 'width' : 'height'} is 0.`, 'IndexSizeError');
    w = Math.abs(w); h = Math.abs(h);
    if (w * h * 4 > MAX_IMAGE_BYTES) throw new RangeError(`Failed to execute 'createImageData' on '${IFACE(this)}': Out of memory at ImageData creation`);
    return makeImageData(w, h, new Uint8ClampedArray(w * h * 4), colorSpaceOf(c, 'createImageData'));
  },
  getImageData(sx, sy, sw, sh, settings = undefined) {
    const s = st(this);
    if (arguments.length < 4) throw fail('getImageData', IFACE(this), 4, arguments.length);
    const L = (v) => enforceLong(v, 'getImageData', IFACE(this));
    sx = L(sx); sy = L(sy); sw = L(sw); sh = L(sh);
    if (sw === 0) throw DOMEx(`Failed to execute 'getImageData' on '${IFACE(this)}': The source width is 0.`, 'IndexSizeError');
    if (sh === 0) throw DOMEx(`Failed to execute 'getImageData' on '${IFACE(this)}': The source height is 0.`, 'IndexSizeError');
    const space = colorSpaceOf(settings, 'getImageData');
    if (Math.abs(sw) * Math.abs(sh) * 4 > MAX_IMAGE_BYTES) throw new RangeError(`Failed to execute 'getImageData' on '${IFACE(this)}': Out of memory at ImageData creation`);
    const data = N.getImageData(s.h, sx, sy, sw, sh);
    return makeImageData(Math.abs(sw), Math.abs(sh), data, space);
  },
  putImageData(imagedata, dx, dy, dirtyX, dirtyY, dirtyWidth, dirtyHeight) {
    const s = st(this);
    const n = arguments.length;
    if (n < 3) throw fail('putImageData', IFACE(this), 3, n);
    const d = isObject(imagedata) && IS.get(imagedata);
    if (!d) throw new TypeError(`Failed to execute 'putImageData' on '${IFACE(this)}': parameter 1 is not of type 'ImageData'.`);
    if (n !== 3 && n !== 7) throw new TypeError(`Failed to execute 'putImageData' on '${IFACE(this)}': Valid arities are: [3, 7], but ${n} arguments provided.`);
    dx = long(dx); dy = long(dy);
    let x = 0, y = 0, w = d.width, h = d.height;
    if (n === 7) { x = long(dirtyX); y = long(dirtyY); w = long(dirtyWidth); h = long(dirtyHeight); }
    if (d.data.buffer.byteLength === 0 && d.data.length === 0) throw DOMEx(`Failed to execute 'putImageData' on '${IFACE(this)}': The source data has been detached.`, 'InvalidStateError');
    N.putImageData(s.h, d.data, d.width, d.height, dx, dy, x, y, w, h);
  },
  setLineDash(segments) {
    const s = st(this);
    if (arguments.length < 1) throw fail('setLineDash', IFACE(this), 1, 0);
    if (!isObject(segments) || typeof segments[Symbol.iterator] !== 'function')
      throw new TypeError(`Failed to execute 'setLineDash' on '${IFACE(this)}': The provided value cannot be converted to a sequence.`);
    N.set(s.h, 26, Array.from(segments, num));
  },
  getLineDash() { return N.get(st(this).h, 26); },
};
for (const [k, code] of Object.entries(NUMS)) {
  Object.defineProperty(Context2D, k, {
    get() { return N.get(st(this).h, code); },
    set(v) { const s = st(this); N.set(s.h, code, num(v)); },
    enumerable: true, configurable: true,
  });
}
for (const [k, code] of Object.entries(STRS)) {
  Object.defineProperty(Context2D, k, {
    get() { return N.get(st(this).h, code); },
    set(v) { const s = st(this); N.set(s.h, code, String(v)); },
    enumerable: true, configurable: true,
  });
}
for (const [k, code] of Object.entries(ENUM)) {
  Object.defineProperty(Context2D, k, {
    get() { return N.get(st(this).h, code); },
    set(v) { const s = st(this); N.set(s.h, code, String(v)); },
    enumerable: true, configurable: true,
  });
}

class CanvasRenderingContext2D { constructor() { throw new TypeError('Illegal constructor'); } }
class OffscreenCanvasRenderingContext2D { constructor() { throw new TypeError('Illegal constructor'); } }
for (const C of [CanvasRenderingContext2D, OffscreenCanvasRenderingContext2D]) {
  mixin(C, Context2D);
  mixin(C, PathMethods);
}
tag(CanvasRenderingContext2D, 'CanvasRenderingContext2D');
tag(OffscreenCanvasRenderingContext2D, 'OffscreenCanvasRenderingContext2D');
Object.defineProperty(OffscreenCanvasRenderingContext2D.prototype, 'commit', { value: function commit() { st(this); }, writable: true, configurable: true, enumerable: true });

const settingsOf = (options, what) => {
  if (options === undefined || options === null) options = {};
  else if (!isObject(options)) throw new TypeError(`Failed to execute '${what}': The provided value is not of type 'CanvasRenderingContext2DSettings'.`);
  const alpha = options.alpha === undefined ? true : !!options.alpha;
  const cs = options.colorSpace === undefined ? 'srgb' : String(options.colorSpace);
  if (cs !== 'srgb' && cs !== 'display-p3') throw new TypeError(`Failed to execute '${what}': The provided value '${cs}' is not a valid enum value of type PredefinedColorSpace.`);
  const colorType = options.colorType === undefined ? 'unorm8' : String(options.colorType);
  if (colorType !== 'unorm8' && colorType !== 'float16') throw new TypeError(`Failed to execute '${what}': The provided value '${colorType}' is not a valid enum value of type CanvasColorType.`);
  const desynchronized = !!options.desynchronized;
  const willReadFrequently = !!options.willReadFrequently;
  return [alpha, cs, desynchronized, willReadFrequently];
};
const makeContext = (C, canvas, h, offscreen) => {
  const o = Object.create(C.prototype);
  S.set(o, { h, canvas, fill: null, fillV: 0, stroke: null, strokeV: 0, stack: [], offscreen, gen: N.get(h, 35) });
  return o;
};

// ----- HTMLCanvasElement -----
const EC = new WeakMap(); // canvas element -> { type, ctx }
const getContext = (canvas, contextId, options) => {
  const type = String(contextId);
  const cur = EC.get(canvas);
  if (cur) return cur.type === type ? cur.ctx : null;
  if (type !== '2d') return null;
  const [alpha, cs, desync, willRead] = settingsOf(options, "getContext' on 'HTMLCanvasElement");
  const h = N.newContext(canvas, 0, 0, alpha, cs, desync, willRead);
  const ctx = makeContext(CanvasRenderingContext2D, canvas, h, false);
  EC.set(canvas, { type, ctx });
  return ctx;
};
const handleOf = (canvas) => { const c = EC.get(canvas); return c ? S.get(c.ctx).h : canvas; };
const toDataURL = (canvas, type, quality) => N.dataURL(handleOf(canvas), type === undefined ? 'image/png' : String(type), quality);
const toBlob = (canvas, callback, type, quality) => {
  const res = N.encode(handleOf(canvas), type === undefined ? 'image/png' : String(type), quality);
  setTimeout(() => callback(res === null ? null : new G.Blob([res[0]], { type: res[1] })), 0);
};

// ----- ImageBitmap -----
class ImageBitmap {
  constructor() { throw new TypeError('Illegal constructor'); }
  get width() { const b = BS.get(this); if (!b) throw new TypeError('Illegal invocation'); const i = N.bitmapInfo(b.h); return i ? i[0] : 0; }
  get height() { const b = BS.get(this); if (!b) throw new TypeError('Illegal invocation'); const i = N.bitmapInfo(b.h); return i ? i[1] : 0; }
  close() { const b = BS.get(this); if (!b) throw new TypeError('Illegal invocation'); N.bitmapClose(b.h); }
}
tag(ImageBitmap, 'ImageBitmap');
enumerate(ImageBitmap, ['width', 'height', 'close']);
const makeBitmap = (h) => { const o = Object.create(ImageBitmap.prototype); BS.set(o, { h }); return o; };
function createImageBitmap(image, ...rest) {
  return new Promise((resolve, reject) => {
    const n = arguments.length;
    if (n < 1) throw new TypeError(`Failed to execute 'createImageBitmap' on 'Window': 1 argument required, but only 0 present.`);
    let rect = [NaN, NaN, NaN, NaN];
    if (n >= 5) {
      rect = rest.slice(0, 4).map(long);
      if (rect[2] === 0) throw new RangeError("Failed to execute 'createImageBitmap' on 'Window': The crop rect width is 0.");
      if (rect[3] === 0) throw new RangeError("Failed to execute 'createImageBitmap' on 'Window': The crop rect height is 0.");
    } else if (n > 2 && n < 5) {
      throw new TypeError(`Failed to execute 'createImageBitmap' on 'Window': Valid arities are: [1, 2, 5, 6], but ${n} arguments provided.`);
    }
    const options = n === 2 ? rest[0] : n >= 6 ? rest[4] : undefined;
    if (options !== undefined && options !== null && isObject(options)) {
      if (options.resizeWidth !== undefined && enforceULong(options.resizeWidth, "createImageBitmap' on 'Window") === 0)
        throw DOMEx("Failed to execute 'createImageBitmap' on 'Window': The resizeWidth or/and resizeHeight is equal to 0.", 'InvalidStateError');
      if (options.resizeHeight !== undefined && enforceULong(options.resizeHeight, "createImageBitmap' on 'Window") === 0)
        throw DOMEx("Failed to execute 'createImageBitmap' on 'Window': The resizeWidth or/and resizeHeight is equal to 0.", 'InvalidStateError');
    }
    if (isObject(image) && IS.has(image)) {
      const d = IS.get(image);
      if (d.data.length === 0) throw DOMEx("Failed to execute 'createImageBitmap' on 'Window': The image data has been detached.", 'InvalidStateError');
      const h = N.bitmapFromData(d.data, d.width, d.height, ...rect);
      if (h === null) throw DOMEx("Failed to execute 'createImageBitmap' on 'Window': The source image could not be decoded.", 'InvalidStateError');
      resolve(makeBitmap(h));
      return;
    }
    if (isObject(image) && typeof G.Blob === 'function' && image instanceof G.Blob) {
      reject(DOMEx("Failed to execute 'createImageBitmap' on 'Window': The source image could not be decoded.", 'InvalidStateError'));
      return;
    }
    const src = imageSource(image, 'createImageBitmap', 'Window');
    const h = N.bitmap(src, ...rect);
    if (h === null) throw DOMEx("Failed to execute 'createImageBitmap' on 'Window': The image source is not usable.", 'InvalidStateError');
    resolve(makeBitmap(h));
  });
}

// ----- OffscreenCanvas -----
const ocOf = (o) => { const v = OS.get(o); if (!v) throw new TypeError('Illegal invocation'); return v; };
const Base = typeof G.EventTarget === 'function' ? G.EventTarget : Object;
class OffscreenCanvas extends Base {
  constructor(width, height) {
    super();
    if (arguments.length < 2) throw new TypeError(`Failed to construct 'OffscreenCanvas': 2 arguments required, but only ${arguments.length} present.`);
    OS.set(this, { w: enforceULongLong(width, 'width'), h: enforceULongLong(height, 'height'), ctx: null, type: null, blank: null });
  }
  get width() { return ocOf(this).w; }
  set width(v) { const o = ocOf(this); o.w = enforceULongLong(v, 'width'); o.blank = null; if (o.ctx) { const s = S.get(o.ctx); N.resize(s.h, o.w, o.h); s.fill = s.stroke = null; s.stack = []; } }
  get height() { return ocOf(this).h; }
  set height(v) { const o = ocOf(this); o.h = enforceULongLong(v, 'height'); o.blank = null; if (o.ctx) { const s = S.get(o.ctx); N.resize(s.h, o.w, o.h); s.fill = s.stroke = null; s.stack = []; } }
  getContext(contextId, options = undefined) {
    const o = ocOf(this);
    if (arguments.length < 1) throw fail('getContext', 'OffscreenCanvas', 1, 0);
    const type = String(contextId);
    if (!['2d', 'bitmaprenderer', 'webgl', 'webgl2', 'webgpu'].includes(type))
      throw new TypeError(`Failed to execute 'getContext' on 'OffscreenCanvas': The provided value '${type}' is not a valid enum value of type OffscreenRenderingContextType.`);
    if (o.ctx) return o.type === type ? o.ctx : null;
    if (o.type !== null && o.type !== type) return null;
    if (type !== '2d') return null;
    const [alpha, cs, desync, willRead] = settingsOf(options, "getContext' on 'OffscreenCanvas");
    const h = N.newContext(null, o.w, o.h, alpha, cs, desync, willRead);
    o.ctx = makeContext(OffscreenCanvasRenderingContext2D, this, h, true);
    o.type = type;
    return o.ctx;
  }
  transferToImageBitmap() {
    const o = ocOf(this);
    if (!o.ctx) throw DOMEx("Failed to execute 'transferToImageBitmap' on 'OffscreenCanvas': Cannot transfer an ImageBitmap from an OffscreenCanvas with no context", 'InvalidStateError');
    const s = S.get(o.ctx);
    const h = N.transfer(s.h);
    s.fill = s.stroke = null; s.stack = [];
    if (h === null) throw DOMEx("Failed to execute 'transferToImageBitmap' on 'OffscreenCanvas': ImageBitmap construction failed", 'InvalidStateError');
    return makeBitmap(h);
  }
  convertToBlob(options = undefined) {
    const o = OS.get(this);
    return new Promise((resolve, reject) => {
      if (!o) throw new TypeError('Illegal invocation');
      if (o.w === 0 || o.h === 0) throw DOMEx("Failed to execute 'convertToBlob' on 'OffscreenCanvas': The canvas has no pixels", 'IndexSizeError');
      const h = o.ctx ? S.get(o.ctx).h : N.newContext(null, o.w, o.h, true, 'srgb', false, false);
      const type = options !== undefined && options !== null && options.type !== undefined ? String(options.type) : 'image/png';
      const quality = options !== undefined && options !== null && options.quality !== undefined ? Number(options.quality) : undefined;
      const res = N.encode(h, type, quality);
      if (res === null) { reject(DOMEx('Encoding failed', 'EncodingError')); return; }
      resolve(new G.Blob([res[0]], { type: res[1] }));
    });
  }
}
tag(OffscreenCanvas, 'OffscreenCanvas');
enumerate(OffscreenCanvas, ['width', 'height', 'getContext', 'transferToImageBitmap', 'convertToBlob']);
for (const k of ['oncontextlost', 'oncontextrestored']) {
  const handlers = new WeakMap();
  Object.defineProperty(OffscreenCanvas.prototype, k, {
    get() { ocOf(this); return handlers.get(this) ?? null; },
    set(v) { ocOf(this); handlers.set(this, typeof v === 'function' || (typeof v === 'object' && v !== null) ? v : null); },
    enumerable: true, configurable: true,
  });
}

return {
  CanvasRenderingContext2D, OffscreenCanvasRenderingContext2D, CanvasGradient, CanvasPattern, Path2D, ImageData, TextMetrics,
  ImageBitmap, createImageBitmap, OffscreenCanvas, DOMMatrixReadOnly, DOMMatrix,
  getContext, toDataURL, toBlob,
};
})
