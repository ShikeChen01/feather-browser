// The script half of Web Animations: AnimationTimeline, DocumentTimeline,
// AnimationEffect, KeyframeEffect, Animation, CSSAnimation, CSSTransition,
// AnimationPlaybackEvent, getAnimations() and Element.animate(). Compiled
// on first use; `N` holds the natives (anim.rs). The animations
// themselves live on feather-style's timeline: these objects only name
// them, so what they report is what styling does.
((N) => {
'use strict';
const define = (o, name, value, enumerable = false) =>
  Object.defineProperty(o, name, { value, writable: true, enumerable, configurable: true });
const tag = (C, name) => Object.defineProperty(C.prototype, Symbol.toStringTag, { value: name, configurable: true });
const enumerate = (C, keys) => {
  for (const key of keys) {
    const d = Object.getOwnPropertyDescriptor(C.prototype, key);
    if (d) { d.enumerable = true; Object.defineProperty(C.prototype, key, d); }
  }
};
const DOMEx = (message, name) => new DOMException(message, name);
const ILLEGAL = () => new TypeError('Illegal constructor');
let internal = false;

// ----- the native entry (anim.rs `entry`) -----
const E = { node: 0, pseudo: 1, kind: 2, name: 3, id: 4, start: 5, current: 6, paused: 7, duration: 8, delay: 9,
  iterations: 10, fill: 11, direction: 12, rate: 13, end: 14, progress: 15, iteration: 16 };
const PSEUDO = ['', '::before', '::after'];

// ----- timelines -----
const TL = new WeakMap();
class AnimationTimeline {
  constructor() { if (!internal) throw ILLEGAL(); TL.set(this, { origin: 0 }); }
  get currentTime() {
    const s = TL.get(this);
    if (!s) throw new TypeError('Illegal invocation');
    const t = N.time() - s.origin;
    return t;
  }
}
tag(AnimationTimeline, 'AnimationTimeline');
enumerate(AnimationTimeline, ['currentTime']);
class DocumentTimeline extends AnimationTimeline {
  constructor(options) {
    const was = internal; internal = true;
    try { super(); } finally { internal = was; }
    let origin = 0;
    if (options !== undefined && options !== null) {
      if (typeof options !== 'object') throw new TypeError("Failed to construct 'DocumentTimeline': The provided value is not of type 'DocumentTimelineOptions'.");
      origin = Number(options.originTime === undefined ? 0 : options.originTime);
      if (!Number.isFinite(origin)) throw new TypeError("Failed to construct 'DocumentTimeline': The provided double value is non-finite.");
    }
    TL.get(this).origin = origin;
  }
}
tag(DocumentTimeline, 'DocumentTimeline');
const docTimelines = new WeakMap();
const timelineOf = (doc) => {
  let t = docTimelines.get(doc);
  if (!t) { const was = internal; internal = true; try { t = new DocumentTimeline(); } finally { internal = was; } docTimelines.set(doc, t); }
  return t;
};

// ----- effects -----
const FX = new WeakMap();
class AnimationEffect {
  constructor() { if (!internal) throw ILLEGAL(); }
  getTiming() {
    const s = FX.get(this);
    if (!s) throw new TypeError('Illegal invocation');
    const t = s.timing();
    return { delay: t.delay, endDelay: 0, fill: t.fill, iterationStart: 0, iterations: t.iterations,
      duration: t.duration, direction: t.direction, easing: t.easing };
  }
  getComputedTiming() {
    const s = FX.get(this);
    if (!s) throw new TypeError('Illegal invocation');
    const t = s.timing();
    const info = s.info();
    const active = t.duration === 'auto' ? 0 : t.duration * t.iterations;
    const activeDuration = Number.isNaN(active) ? 0 : active;
    const fill = t.fill === 'auto' ? 'none' : t.fill;
    return {
      delay: t.delay, endDelay: 0, fill, iterationStart: 0, iterations: t.iterations,
      duration: t.duration === 'auto' ? 0 : t.duration, direction: t.direction, easing: t.easing,
      endTime: Math.max(t.delay + activeDuration, 0), activeDuration,
      localTime: info ? info[E.current] : null,
      progress: info ? info[E.progress] : null,
      currentIteration: info ? info[E.iteration] : null,
    };
  }
  updateTiming(timing) {
    const s = FX.get(this);
    if (!s) throw new TypeError('Illegal invocation');
    if (timing === undefined) return;
    parseTiming(timing, false);
    if (s.update) s.update(timing);
  }
}
tag(AnimationEffect, 'AnimationEffect');
class KeyframeEffect extends AnimationEffect {
  constructor(target, keyframes, options) {
    const was = internal; internal = true;
    try { super(); } finally { internal = was; }
    if (internal) return;
    if (arguments.length < 2) throw new TypeError(`Failed to construct 'KeyframeEffect': 2 arguments required, but only ${arguments.length} present.`);
    if (target instanceof KeyframeEffect && arguments.length === 1) { /* copy constructor */ }
    const timing = parseTiming(options, true);
    const frames = parseKeyframes(keyframes);
    const s = { target: target === undefined ? null : target, pseudo: timing.pseudoElement, frames, animation: null,
      own: timing, timing: () => s.own, info: () => (s.animation ? A.get(s.animation).info() : null) };
    FX.set(this, s);
  }
  get target() { const s = FX.get(this); if (!s) throw new TypeError('Illegal invocation'); return s.target; }
  set target(v) { const s = FX.get(this); if (s && !s.animation) s.target = v; }
  get pseudoElement() { const s = FX.get(this); if (!s) throw new TypeError('Illegal invocation'); return s.pseudo || null; }
  set pseudoElement(v) {
    const s = FX.get(this);
    if (!s) return;
    const code = N.pseudoCode(v);
    if (code === -2) throw DOMEx(`Failed to set the 'pseudoElement' property: '${v}' is not a valid pseudo-element selector.`, 'SyntaxError');
    if (!s.animation) s.pseudo = v === null ? null : String(v);
  }
  get composite() { return 'replace'; }
  set composite(v) {}
  get iterationComposite() { return 'replace'; }
  set iterationComposite(v) {}
  getKeyframes() {
    const s = FX.get(this);
    if (!s) throw new TypeError('Illegal invocation');
    return s.frames.map((f) => Object.assign({ offset: f.offset, computedOffset: f.computed, easing: f.easing, composite: 'auto' }, f.props));
  }
  setKeyframes(keyframes) {
    const s = FX.get(this);
    if (!s) throw new TypeError('Illegal invocation');
    s.frames = parseKeyframes(keyframes);
    if (s.restart) s.restart();
  }
}
tag(KeyframeEffect, 'KeyframeEffect');
enumerate(KeyframeEffect, ['target', 'pseudoElement', 'composite', 'iterationComposite', 'getKeyframes', 'setKeyframes']);
enumerate(AnimationEffect, ['getTiming', 'getComputedTiming', 'updateTiming']);

// ----- options and keyframes -----
const FILLS = ['none', 'forwards', 'backwards', 'both', 'auto'];
const DIRECTIONS = ['normal', 'reverse', 'alternate', 'alternate-reverse'];
function parseTiming(options, defaults) {
  const t = defaults ? { delay: 0, fill: 'auto', iterations: 1, duration: 'auto', direction: 'normal', easing: 'linear', id: '', pseudoElement: null } : {};
  if (options === undefined || options === null) return t;
  if (typeof options !== 'object' && typeof options !== 'function') {
    const d = Number(options);
    if (Number.isNaN(d) || d < 0) throw new TypeError('The duration must be a non-negative number.');
    t.duration = d;
    return t;
  }
  if ('delay' in options && options.delay !== undefined) {
    const d = Number(options.delay);
    if (!Number.isFinite(d)) throw new TypeError('The delay must be a finite number.');
    t.delay = d;
  }
  if ('duration' in options && options.duration !== undefined) {
    const v = options.duration;
    if (typeof v === 'string') {
      if (v !== 'auto') throw new TypeError(`'${v}' is not a valid duration.`);
      t.duration = 'auto';
    } else {
      const d = Number(v);
      if (Number.isNaN(d) || d < 0) throw new TypeError('The duration must be a non-negative number.');
      t.duration = d;
    }
  }
  if ('iterations' in options && options.iterations !== undefined) {
    const n = Number(options.iterations);
    if (Number.isNaN(n) || n < 0) throw new TypeError('The iteration count must be a non-negative number.');
    t.iterations = n;
  }
  if ('iterationStart' in options && options.iterationStart !== undefined) {
    const n = Number(options.iterationStart);
    if (!Number.isFinite(n) || n < 0) throw new TypeError('The iteration start must be a non-negative number.');
  }
  if ('endDelay' in options && options.endDelay !== undefined && !Number.isFinite(Number(options.endDelay))) throw new TypeError('The end delay must be a finite number.');
  if ('fill' in options && options.fill !== undefined) {
    const f = String(options.fill);
    if (!FILLS.includes(f)) throw new TypeError(`The provided value '${f}' is not a valid enum value of type FillMode.`);
    t.fill = f;
  }
  if ('direction' in options && options.direction !== undefined) {
    const d = String(options.direction);
    if (!DIRECTIONS.includes(d)) throw new TypeError(`The provided value '${d}' is not a valid enum value of type PlaybackDirection.`);
    t.direction = d;
  }
  if ('easing' in options && options.easing !== undefined) t.easing = checkEasing(options.easing);
  if (defaults) {
    if ('id' in options && options.id !== undefined) t.id = String(options.id);
    if ('pseudoElement' in options && options.pseudoElement !== undefined && options.pseudoElement !== null) {
      const p = String(options.pseudoElement);
      if (N.pseudoCode(p) === -2) throw DOMEx(`'${p}' is not a valid pseudo-element selector.`, 'SyntaxError');
      t.pseudoElement = p;
    }
  }
  return t;
}
const EASING = /^(linear|ease|ease-in|ease-out|ease-in-out|step-start|step-end|(cubic-bezier|steps|linear)\(.*\))$/;
function checkEasing(v) {
  const s = String(v).trim();
  if (!EASING.test(s)) throw new TypeError(`'${s}' is not a valid value for easing`);
  return s;
}
const kebab = (name) => {
  if (name === 'cssFloat') return 'float';
  if (name === 'cssOffset') return 'offset';
  if (name.startsWith('--')) return name;
  return name.replace(/[A-Z]/g, (c) => '-' + c.toLowerCase());
};
function parseKeyframes(input) {
  if (input === null || input === undefined) return [];
  if (typeof input !== 'object') throw new TypeError("Failed to execute 'animate': The provided value cannot be converted to a sequence.");
  let frames = [];
  if (typeof input[Symbol.iterator] === 'function') {
    for (const k of input) {
      if (k !== null && k !== undefined && typeof k !== 'object') throw new TypeError('Keyframes must be objects.');
      const f = { offset: null, easing: 'linear', props: {} };
      if (k) {
        if (k.offset !== undefined && k.offset !== null) {
          const o = Number(k.offset);
          if (Number.isNaN(o) || !Number.isFinite(o)) throw new TypeError('Offsets must be finite numbers.');
          f.offset = o;
        }
        if (k.easing !== undefined) f.easing = checkEasing(k.easing);
        for (const key of Object.keys(k)) {
          if (key === 'offset' || key === 'easing' || key === 'composite') continue;
          f.props[key] = String(k[key]);
        }
      }
      frames.push(f);
    }
    let last = -Infinity;
    for (const f of frames) {
      if (f.offset === null) continue;
      if (f.offset < 0 || f.offset > 1) throw new TypeError('Offsets must be in the range [0, 1].');
      if (f.offset < last) throw new TypeError('Offsets must be loosely sorted.');
      last = f.offset;
    }
  } else {
    const byProp = new Map();
    for (const key of Object.keys(input)) {
      if (key === 'offset' || key === 'easing' || key === 'composite') continue;
      const v = input[key];
      const list = (v !== null && typeof v === 'object' && typeof v[Symbol.iterator] === 'function') ? Array.from(v, String) : [String(v)];
      byProp.set(key, list);
    }
    for (const [prop, list] of byProp) {
      const n = list.length;
      list.forEach((value, i) => {
        const offset = n === 1 ? 1 : i / (n - 1);
        let f = frames.find((x) => x.computed === offset);
        if (!f) { f = { offset: null, computed: offset, easing: 'linear', props: {} }; frames.push(f); }
        f.props[prop] = value;
      });
    }
    frames.sort((a, b) => a.computed - b.computed);
    if (input.easing !== undefined) {
      const list = Array.isArray(input.easing) ? input.easing : [input.easing];
      list.forEach((e, i) => { if (frames[i]) frames[i].easing = checkEasing(e); });
    }
  }
  // Computed offsets: evenly spaced between the known ones.
  if (frames.length && frames[0].computed === undefined) {
    const n = frames.length;
    const known = frames.map((f) => f.offset);
    if (known[0] === null) known[0] = n === 1 ? 1 : 0;
    if (known[n - 1] === null) known[n - 1] = 1;
    let i = 0;
    while (i < n) {
      if (known[i] !== null) { i++; continue; }
      let j = i;
      while (known[j] === null) j++;
      const lo = known[i - 1], hi = known[j];
      for (let k = i; k < j; k++) known[k] = lo + (hi - lo) * (k - i + 1) / (j - i + 1);
      i = j;
    }
    frames.forEach((f, k) => { f.computed = known[k]; });
  }
  return frames;
}
const keyframesCss = (frames) => {
  let out = '';
  for (const f of frames) {
    let body = '';
    for (const p of Object.keys(f.props)) body += `${kebab(p)}: ${f.props[p]}; `;
    if (f.easing && f.easing !== 'linear') body += `animation-timing-function: ${f.easing}; `;
    out += `${(f.computed * 100)}% { ${body}} `;
  }
  return out;
};

// ----- animations -----
const A = new WeakMap();
const live = new Set();
const promiseKit = () => {
  let resolve, reject;
  const promise = new Promise((a, b) => { resolve = a; reject = b; });
  promise.catch(() => {});
  return { promise, resolve, reject };
};
class Animation extends EventTarget {
  constructor(effect, timeline) {
    super();
    if (internal) return;
    // A script-made animation: it plays once play() is called.
    const s = makeState(this, 'script', null, 0, '', 0);
    s.effect = effect === undefined ? null : effect;
    s.timeline = timeline === undefined ? timelineOf(document) : timeline;
    s.idle = true;
    if (s.effect && FX.get(s.effect)) FX.get(s.effect).animation = this;
  }
  get id() { return st(this).id; }
  set id(v) { st(this).id = String(v); }
  get effect() { return st(this).effect; }
  set effect(v) { st(this).effect = v; }
  get timeline() { return st(this).timeline; }
  set timeline(v) { st(this).timeline = v; }
  get startTime() { const i = st(this).info(); return i ? i[E.start] : null; }
  set startTime(v) {
    const s = st(this);
    if (v === null) return;
    const t = Number(v);
    const tl = N.time();
    const rate = s.info() ? s.info()[E.rate] : 1;
    if (!s.info()) start(this);
    N.control(s.node, s.pseudo, s.kindCode, s.key, 1, 0);
    N.control(s.node, s.pseudo, s.kindCode, s.key, 4, (tl - t) * rate);
  }
  get currentTime() { const i = st(this).info(); return i ? i[E.current] : null; }
  set currentTime(v) {
    const s = st(this);
    if (v === null) {
      if (s.info()) throw new TypeError("Failed to set the 'currentTime' property on 'Animation': currentTime may not be changed from resolved to unresolved");
      return;
    }
    if (!s.info()) { start(this); N.control(s.node, s.pseudo, s.kindCode, s.key, 0, 0); }
    N.control(s.node, s.pseudo, s.kindCode, s.key, 4, Number(v));
    settle(this, s);
  }
  get playbackRate() { const s = st(this); const i = s.info(); return i ? i[E.rate] : s.rate; }
  set playbackRate(v) {
    const s = st(this);
    s.rate = Number(v);
    if (s.info()) N.control(s.node, s.pseudo, s.kindCode, s.key, 5, s.rate);
  }
  get playState() { return playState(st(this)); }
  get replaceState() { return 'active'; }
  get pending() { return false; }
  get ready() { const s = st(this); if (!s.ready) s.ready = Promise.resolve(this); return s.ready; }
  get finished() {
    const s = st(this);
    if (!s.finished) {
      s.finished = promiseKit();
      if (playState(s) === 'finished') s.finished.resolve(this);
    }
    live.add(this);
    return s.finished.promise;
  }
  play() {
    const s = st(this);
    if (!s.info()) {
      start(this);
      if (s.held !== undefined) { N.control(s.node, s.pseudo, s.kindCode, s.key, 4, s.held); s.held = undefined; }
    } else N.control(s.node, s.pseudo, s.kindCode, s.key, 1, 0);
    s.wasFinished = playState(s) === 'finished';
    s.ready = undefined;
    live.add(this);
  }
  pause() {
    const s = st(this);
    if (!s.info()) {
      if (!start(this)) return;
      N.control(s.node, s.pseudo, s.kindCode, s.key, 0, 0);
      if (s.rate < 0) N.control(s.node, s.pseudo, s.kindCode, s.key, 4, s.info() ? s.info()[E.end] : 0);
      else N.control(s.node, s.pseudo, s.kindCode, s.key, 4, 0);
    } else N.control(s.node, s.pseudo, s.kindCode, s.key, 0, 0);
    live.add(this);
  }
  cancel() {
    const s = st(this);
    if (!s.info()) return;
    N.control(s.node, s.pseudo, s.kindCode, s.key, 2, 0);
    if (s.finished) { s.finished.reject(DOMEx('The user aborted a request.', 'AbortError')); s.finished = undefined; }
    s.ready = undefined;
    s.lastState = 'idle';
    s.idle = true;
    const self = this;
    Promise.resolve().then(() => self.dispatchEvent(playbackEvent('cancel', null)));
  }
  finish() {
    const s = st(this);
    const i = s.info();
    const rate = i ? i[E.rate] : s.rate;
    const end = i ? i[E.end] : Infinity;
    if (rate === 0 || (rate > 0 && end === Infinity)) throw DOMEx("Failed to execute 'finish' on 'Animation': Cannot finish Animation with a playbackRate of 0 or an infinite end time.", 'InvalidStateError');
    if (!i) start(this);
    N.control(s.node, s.pseudo, s.kindCode, s.key, 1, 0);
    N.control(s.node, s.pseudo, s.kindCode, s.key, 3, 0);
    settle(this, s, true);
  }
  reverse() {
    const s = st(this);
    const rate = this.playbackRate;
    if (!s.info()) {
      s.rate = -rate;
      if (!start(this)) return;
      return;
    }
    N.control(s.node, s.pseudo, s.kindCode, s.key, 5, -rate);
    N.control(s.node, s.pseudo, s.kindCode, s.key, 1, 0);
    live.add(this);
  }
  updatePlaybackRate(rate) { this.playbackRate = rate; }
  persist() {}
  commitStyles() {}
}
tag(Animation, 'Animation');
enumerate(Animation, ['id', 'effect', 'timeline', 'startTime', 'currentTime', 'playbackRate', 'playState', 'replaceState',
  'pending', 'ready', 'finished', 'play', 'pause', 'cancel', 'finish', 'reverse', 'updatePlaybackRate', 'persist', 'commitStyles']);
for (const name of ['finish', 'cancel', 'remove']) {
  const store = new WeakMap();
  Object.defineProperty(Animation.prototype, 'on' + name, {
    get() { const s = store.get(this); return s ? s.handler : null; },
    set(f) {
      let s = store.get(this);
      if (!s) {
        s = { handler: null };
        store.set(this, s);
        const self = this;
        EventTarget.prototype.addEventListener.call(this, name, (e) => { if (typeof s.handler === 'function') s.handler.call(self, e); });
      }
      s.handler = (typeof f === 'function' || (f !== null && typeof f === 'object')) ? f : null;
      live.add(this);
    },
    enumerable: true, configurable: true,
  });
}
class CSSAnimation extends Animation {
  constructor() { super(); if (!internal) throw ILLEGAL(); }
  get animationName() { return st(this).key; }
}
tag(CSSAnimation, 'CSSAnimation');
enumerate(CSSAnimation, ['animationName']);
class CSSTransition extends Animation {
  constructor() { super(); if (!internal) throw ILLEGAL(); }
  get transitionProperty() { return st(this).key; }
}
tag(CSSTransition, 'CSSTransition');
enumerate(CSSTransition, ['transitionProperty']);

const PE = new WeakMap();
class AnimationPlaybackEvent extends Event {
  constructor(type, init) {
    super(type, init);
    const d = init || {};
    PE.set(this, { currentTime: d.currentTime === undefined ? null : d.currentTime, timelineTime: d.timelineTime === undefined ? null : d.timelineTime });
  }
  get currentTime() { return PE.get(this).currentTime; }
  get timelineTime() { return PE.get(this).timelineTime; }
}
tag(AnimationPlaybackEvent, 'AnimationPlaybackEvent');
enumerate(AnimationPlaybackEvent, ['currentTime', 'timelineTime']);
const playbackEvent = (type, current) => new AnimationPlaybackEvent(type, { currentTime: current, timelineTime: N.time() });

function st(a) {
  const s = A.get(a);
  if (!s) throw new TypeError('Illegal invocation');
  return s;
}
function makeState(a, kind, node, pseudo, key, id) {
  const s = {
    kind, node, pseudo, key: kind === 'script' ? id : key, kindCode: kind === 'transition' ? 1 : kind === 'script' ? 2 : 0,
    id: '', rate: 1, effect: null, timeline: null, finished: undefined, ready: undefined, lastState: undefined, idle: false,
    info() { return this.idle || this.node === null ? null : N.info(this.node, this.pseudo, this.kindCode, this.key); },
  };
  A.set(a, s);
  return s;
}
function playState(s) {
  const i = s.info();
  if (!i) return s.held !== undefined ? 'paused' : 'idle';
  if (i[E.paused]) return 'paused';
  const t = i[E.current], rate = i[E.rate];
  if ((rate > 0 && t >= i[E.end]) || (rate < 0 && t <= 0)) return 'finished';
  return 'running';
}
// Starts a script animation on the style timeline from its effect.
function start(a) {
  const s = st(a);
  if (s.kind !== 'script') return false;
  const fx = s.effect && FX.get(s.effect);
  if (!fx || !fx.target || typeof fx.target !== 'object' || fx.target.nodeType !== 1) return false;
  const t = fx.timing();
  const pseudo = Math.max(0, N.pseudoCode(fx.pseudo));
  const duration = t.duration === 'auto' ? 0 : t.duration;
  const id = N.animate(fx.target, pseudo, keyframesCss(fx.frames), duration, t.delay, t.iterations, t.direction,
    t.fill === 'auto' ? 'none' : t.fill, s.rate);
  if (!id) return false;
  s.node = fx.target; s.pseudo = pseudo; s.key = id; s.idle = false;
  fx.animation = a;
  fx.update = (timing) => {
    Object.assign(fx.own, parseTiming(timing, false));
    restart(a);
  };
  fx.restart = () => restart(a);
  live.add(a);
  return true;
}
// Makes a script animation again with new timing or keyframes, at the
// same current time.
function restart(a) {
  const s = st(a);
  const i = s.info();
  if (!i) return;
  const current = i[E.current], paused = i[E.paused];
  N.control(s.node, s.pseudo, 2, s.key, 2, 0);
  s.idle = true;
  start(a);
  N.control(s.node, s.pseudo, 2, s.key, 4, current);
  if (paused) N.control(s.node, s.pseudo, 2, s.key, 0, 0);
}
function settle(a, s, now) {
  const state = playState(s);
  if (state === 'finished' && s.lastState !== 'finished') {
    if (s.finished) s.finished.resolve(a);
    const fire = () => a.dispatchEvent(playbackEvent('finish', a.currentTime));
    if (now) Promise.resolve().then(fire); else fire();
  } else if (state !== 'finished' && s.lastState === 'finished' && s.finished) {
    s.finished = undefined;
  }
  s.lastState = state;
}

// Each update of the rendering: promises and events of the animations
// script holds.
N.hook(() => {
  for (const a of Array.from(live)) {
    const s = A.get(a);
    if (!s) { live.delete(a); continue; }
    if (s.idle && s.lastState === 'idle') { live.delete(a); continue; }
    const state = playState(s);
    if (state === 'idle' && s.lastState !== 'idle' && !s.idle) {
      // Gone with its element (or its name): cancelled.
      if (s.finished) { s.finished.reject(DOMEx('The user aborted a request.', 'AbortError')); s.finished = undefined; }
      s.idle = true;
      s.lastState = 'idle';
      live.delete(a);
      continue;
    }
    settle(a, s, false);
  }
});

// ----- getAnimations() and animate() -----
const byNode = new WeakMap();
function wrapEntry(e) {
  const node = e[E.node], kind = e[E.kind];
  const key = kind === 2 ? 's' + e[E.id] : (kind === 1 ? 't' : 'a') + e[E.pseudo] + ':' + e[E.name];
  let m = byNode.get(node);
  if (!m) byNode.set(node, (m = new Map()));
  let a = m.get(key);
  if (a && A.get(a) && !A.get(a).idle) return a;
  if (kind === 2) return null;
  internal = true;
  try {
    a = kind === 1 ? new CSSTransition() : new CSSAnimation();
    const s = makeState(a, kind === 1 ? 'transition' : 'css', node, e[E.pseudo], e[E.name], 0);
    s.timeline = timelineOf(node.ownerDocument);
    const fx = new KeyframeEffect();
    FX.set(fx, {
      target: node, pseudo: e[E.pseudo] ? PSEUDO[e[E.pseudo]] : null, frames: [], animation: a,
      timing() {
        const i = s.info() || e;
        return { delay: i[E.delay], fill: i[E.fill], iterations: i[E.iterations], duration: i[E.duration], direction: i[E.direction], easing: 'linear' };
      },
      info: () => s.info(),
    });
    s.effect = fx;
    s.lastState = playState(s);
  } finally { internal = false; }
  m.set(key, a);
  return a;
}
const ORDER = [1, 0, 2];
function getAnimations(target, subtree) {
  const entries = N.list(target, subtree);
  const out = [];
  for (const k of ORDER) {
    for (const e of entries) {
      if (e[E.kind] !== k) continue;
      if (k === 2) {
        const m = byNode.get(e[E.node]);
        const a = m && m.get('s' + e[E.id]);
        if (!a) continue;
        // Finished ones count while they fill forwards.
        const fill = e[E.fill];
        if (playState(A.get(a)) !== 'finished' || fill === 'forwards' || fill === 'both') out.push(a);
        continue;
      }
      const a = wrapEntry(e);
      if (!a) continue;
      if (k === 1 && playState(A.get(a)) === 'finished') continue;
      out.push(a);
    }
  }
  return out;
}
function animate(el, keyframes, options) {
  const timing = parseTiming(options, true);
  const frames = parseKeyframes(keyframes);
  internal = true;
  let a, fx;
  try {
    a = new Animation();
    fx = new KeyframeEffect();
  } finally { internal = false; }
  const s = makeState(a, 'script', null, 0, '', 0);
  s.idle = true;
  s.id = timing.id;
  s.timeline = timelineOf(el.ownerDocument || document);
  FX.set(fx, { target: el, pseudo: timing.pseudoElement, frames, animation: a, own: timing, timing: () => fx_own(fx), info: () => s.info() });
  s.effect = fx;
  if (start(a)) {
    let m = byNode.get(el);
    if (!m) byNode.set(el, (m = new Map()));
    m.set('s' + s.key, a);
    s.lastState = playState(s);
  }
  return a;
}
const fx_own = (fx) => FX.get(fx).own;

return {
  AnimationTimeline, DocumentTimeline, AnimationEffect, KeyframeEffect, Animation, CSSAnimation, CSSTransition,
  AnimationPlaybackEvent, getAnimations, animate, timelineOf,
};
})
