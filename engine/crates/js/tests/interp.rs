//! The compiler and the machine on small programs: every program runs
//! once normally and once with a collection at every allocation, and
//! must give the same answer. Then the limits, the realms and the native
//! interface.

use feather_js::{
    ATTR_HIDDEN, Agent, Args, Cx, Failure, Host, JsResult, Limits, NativeSpec, NoHost, Termination,
    Value, compile_script,
};
use std::any::Any;
use std::sync::atomic::Ordering;

/// Runs `source` in a new agent and realm and gives the completion value
/// as a string, or `!Name: message` for an exception, or `!!reason` for a
/// termination.
fn run_with(source: &str, limits: Limits, stress: bool) -> String {
    run_in(source, limits, stress, false)
}

fn run_in(source: &str, limits: Limits, stress: bool, incremental: bool) -> String {
    let mut agent = Agent::new(limits);
    agent.set_gc_stress(stress);
    agent.set_gc_stress_incremental(incremental);
    let mut host = NoHost;
    let mut cx = agent.cx(&mut host);
    let realm = cx.create_realm();
    match cx.eval_script(source, realm) {
        Ok(value) => match cx.to_rust_string(value) {
            Ok(text) => text,
            Err(_) => "!cannot be shown".to_string(),
        },
        Err(Failure::Thrown(value)) => {
            let (name, message) = cx.describe_exception(value);
            format!("!{name}: {message}")
        }
        Err(Failure::Terminated(why)) => format!("!!{why}"),
    }
}

fn run(source: &str) -> String {
    run_with(source, Limits::default(), false)
}

/// Programs and their completion values.
const PROGRAMS: &[(&str, &str)] = &[
    // Values and operators.
    ("1 + 2 * 3", "7"),
    ("'a' + 1 + 2", "a12"),
    ("1 + 2 + 'a'", "3a"),
    ("7 % 3 + 2 ** 10 + (7 / 2 | 0)", "1028"),
    ("-0 - 0 === 0 && 1 / (-0 - 0) === -Infinity", "true"),
    ("0.1 + 0.2", "0.30000000000000004"),
    ("2147483647 + 1", "2147483648"),
    (
        "(-2147483648) - 1 + ' ' + (1 << 31) + ' ' + (-1 >>> 0) + ' ' + (5 >> 1)",
        "-2147483649 -2147483648 4294967295 2",
    ),
    (
        "typeof undefined + typeof null + typeof 1 + typeof 'a' + typeof {} + typeof function () {} + typeof Symbol()",
        "undefinedobjectnumberstringobjectfunctionsymbol",
    ),
    ("typeof notDeclared", "undefined"),
    (
        "null == undefined && null !== undefined && NaN != NaN && '1' == 1 && 0 == '' && !(null == 0)",
        "true",
    ),
    (
        "'b' > 'a' && 'a' < 'ab' && 2 < 10 && '2' > '10' && !(undefined < 1)",
        "true",
    ),
    (
        "var a = 5; a += 2; a *= 3; a -= 1; a /= 4; a %= 3; a **= 2; a <<= 2; a |= 1; a",
        "17",
    ),
    (
        "var x = null; x ??= 4; var y = 0; y ||= 7; var z = 1; z &&= 9; '' + x + y + z",
        "479",
    ),
    (
        "var o = { a: { b: 1 } }; '' + o?.a?.b + o.c?.d + o.f?.() + o?.['a'].b",
        "1undefinedundefined1",
    ),
    ("var i = 1; var j = i++ + ++i; '' + i + j", "34"),
    (
        "void 0 === undefined && (1, 2) === 2 && (true ? 1 : 2) === 1",
        "true",
    ),
    (
        "'x' in { x: 1 } && !('y' in { x: 1 }) && [] instanceof Array && !({} instanceof Array)",
        "true",
    ),
    (
        "var o = { a: 1 }; delete o.a && !('a' in o) && delete o.nothing",
        "true",
    ),
    ("`a${1 + 1}b${'c'}` + `` + `\\n`.length", "a2bc1"),
    // Statements.
    (
        "var s = 0; for (var i = 0; i < 10; i++) { if (i % 2) continue; s += i; } s",
        "20",
    ),
    (
        "var s = ''; outer: for (var i = 0; i < 3; i++) { for (var j = 0; j < 3; j++) { if (j == 2) continue outer; if (i == 2) break outer; s += i + '' + j + ' '; } } s",
        "00 01 10 11 ",
    ),
    (
        "var n = 0; while (true) { if (++n > 4) break; } do { n += 10; } while (n < 30); n",
        "35",
    ),
    (
        "var s = ''; for (var k in { a: 1, b: 2, 3: 0 }) s += k; s",
        "3ab",
    ),
    (
        "var s = 0; for (var v of [1, 2, 3]) s += v; for (var c of 'ab') s += c; s",
        "6ab",
    ),
    (
        "function f(x) { switch (x) { case 1: return 'one'; case 2: case 3: return 'few'; default: return 'many'; } } f(1) + f(3) + f(9)",
        "onefewmany",
    ),
    (
        "var s = ''; switch (2) { default: s += 'd'; case 1: s += '1'; break; case 2: s += '2'; case 3: s += '3'; } s",
        "23",
    ),
    (
        "var r = ''; try { throw new TypeError('t'); } catch (e) { r += e.name + e.message; } finally { r += '!'; } r",
        "TypeErrort!",
    ),
    (
        "function f() { try { return 'try'; } finally { g = 'finally'; } } var g; f() + g",
        "tryfinally",
    ),
    (
        "function f() { for (var i = 0; i < 3; i++) { try { continue; } finally { if (i == 1) return 'out' + i; } } } f()",
        "out1",
    ),
    (
        "var o = { x: 1 }; with (o) { x = 2; var y = x + 1; } o.x + y",
        "5",
    ),
    ("var a = 1; { let a = 2; { const a = 3; } } a", "1"),
    (
        "try { x; let x = 1; } catch (e) { e.name }",
        "ReferenceError",
    ),
    (
        "try { const c = 1; c = 2; } catch (e) { e.name }",
        "TypeError",
    ),
    (
        "var fs = []; for (let i = 0; i < 3; i++) fs.push(function () { return i; }); fs[0]() + fs[1]() + fs[2]()",
        "3",
    ),
    ("1; if (false) 2;", "undefined"),
    ("1; var x; ;", "1"),
    ("eval('1; do { 2; break; } while (false)')", "2"),
    // Functions.
    (
        "function f(a, b) { return a + b; } f(1, 2) + f.length + f.name",
        "5f",
    ),
    (
        "function fib(n) { return n < 2 ? n : fib(n - 1) + fib(n - 2); } fib(20)",
        "6765",
    ),
    (
        "function f(a, b = a + 1, ...rest) { return a + b + rest.length; } f(1) + f(1, 5, 0, 0)",
        "11",
    ),
    (
        "var add = (a, b) => a + b; var id = x => x; add(id(1), 2)",
        "3",
    ),
    (
        "function counter() { var n = 0; return function () { return ++n; }; } var c = counter(); c(); c(); c()",
        "3",
    ),
    (
        "function f() { return arguments.length + arguments[1]; } f(1, 2, 3)",
        "5",
    ),
    (
        "function f(a) { arguments[0] = 9; return a; } function g(a) { 'use strict'; arguments[0] = 9; return a; } '' + f(1) + g(1)",
        "91",
    ),
    (
        "function f() { return this; } f() === globalThis && (function () { 'use strict'; return this; })() === undefined",
        "true",
    ),
    (
        "var o = { m() { return this.v; }, v: 7 }; var m = o.m; o.m() + typeof m()",
        "7undefined",
    ),
    (
        "function F(x) { this.x = x; } F.prototype.get = function () { return this.x; }; new F(4).get() + (new F(1) instanceof F)",
        "5",
    ),
    (
        "function F() { return new.target === F; } new F() instanceof F ? F() : 'x'",
        "false",
    ),
    (
        "function f() { return [].slice.call(arguments).join(); } f.call(null, 1, 2) + f.apply(null, [3, 4]) + f.bind(null, 5)(6)",
        "1,23,45,6",
    ),
    (
        "var f = function g() { return typeof g; }; f() + typeof g",
        "functionundefined",
    ),
    (
        "(function () { return typeof h; function h() {} })()",
        "function",
    ),
    ("{ function blockFn() { return 1; } } blockFn()", "1"),
    (
        "var o = { get x() { return this._x * 2; }, set x(v) { this._x = v; } }; o.x = 4; o.x",
        "8",
    ),
    (
        "var k = 'key'; var o = { [k + 1]: 1, [Symbol.iterator]: 2, 'quoted name': 3, 10: 4 }; Object.keys(o).join()",
        "10,key1,quoted name",
    ),
    (
        "var a = [1, 2]; var b = [0, ...a, 3]; var o = { ...{ p: 1 }, q: 2 }; Math.max(...b) + b.length + Object.keys(o).length",
        "9",
    ),
    (
        "var [a, , b = 5, ...c] = [1, 2, undefined, 4, 5]; var { x, y: { z = 3 } = {}, w } = { x: 1, w: 2 }; '' + a + b + c + x + z + w",
        "154,5132",
    ),
    ("var a = 1, b = 2; [a, b] = [b, a]; '' + a + b", "21"),
    (
        "var { a, ...others } = { a: 1, b: 2, c: 3 }; var k = 'b'; var { [k]: picked, ...left } = others; a + picked + Object.keys(others).join() + Object.keys(left)",
        "3b,cc",
    ),
    (
        "function tag(strings, ...values) { return strings.raw.join('_') + values.join() + strings.length + Object.isFrozen(strings); } function site() { return (s => s)`x`; } tag`a${1}\n${2}` + (site() === site())",
        "a_\n_1,23truetrue",
    ),
    // eval and scopes.
    (
        "var x = 1; function f() { var x = 2; return eval('x') + (0, eval)('x'); } f()",
        "3",
    ),
    (
        "function f() { eval('var v = 5'); return v; } f() + typeof v",
        "5undefined",
    ),
    (
        "function f() { 'use strict'; eval('var v = 5'); return typeof v; } f()",
        "undefined",
    ),
    ("eval('var top = 3'); delete top && typeof top", "undefined"),
    ("new Function('a', 'b', 'return a * b')(6, 7)", "42"),
    (
        "try { eval('let q = 1; let q = 2'); } catch (e) { e.name }",
        "SyntaxError",
    ),
    // Objects and arrays.
    (
        "var o = {}; Object.defineProperty(o, 'x', { value: 1 }); o.x = 2; o.x + Object.keys(o).length",
        "1",
    ),
    (
        "'use strict'; var o = Object.freeze({ x: 1 }); try { o.x = 2; } catch (e) { e.name }",
        "TypeError",
    ),
    (
        "var p = { inherited: 1 }; var o = Object.create(p); o.own = 2; var s = ''; for (var k in o) s += k; s + o.hasOwnProperty('inherited')",
        "owninheritedfalse",
    ),
    (
        "var a = [1, 2, 3]; a.length = 1; a[3] = 4; a.length + ':' + a.join() + ':' + (2 in a)",
        "4:1,,,4:false",
    ),
    (
        "var a = []; a[100000] = 1; a.length + ' ' + Object.keys(a).length",
        "100001 1",
    ),
    (
        "[3, 1, 2].map(function (x) { return x * 2; }).filter(function (x) { return x > 2; }).reduce(function (a, b) { return a + b; }, 0)",
        "10",
    ),
    (
        "var a = [1, 2, 3]; a.push(4); a.unshift(0); a.pop(); a.shift(); a.reverse().concat([9]).indexOf(9)",
        "3",
    ),
    (
        "JSON.stringify({ a: [1, 'x', null, undefined, { b: true }], c: undefined, d: 'q\"' })",
        "{\"a\":[1,\"x\",null,null,{\"b\":true}],\"d\":\"q\\\"\"}",
    ),
    (
        "var s = Symbol('d'); var o = { [s]: 1 }; s.toString() + o[s] + Object.getOwnPropertySymbols(o).length + typeof Symbol.iterator",
        "Symbol(d)11symbol",
    ),
    (
        "'abc'.length + 'abc'.charAt(1) + 'abc'[2] + 'abc'.indexOf('c') + 'aXb'.toLowerCase() + ' t '.trim() + 'abcdef'.slice(2, 4) + 'abc'.substring(1)",
        "3bc2axbtcdbc",
    ),
    (
        "(255).toString(16) + (0.5).toFixed(2) + parseInt('12px') + parseFloat('1.5e1') + Number('0x10') + isNaN('x') + (1e21).toString()",
        "ff0.50121516true1e+21",
    ),
    (
        "Math.max(1, 3, 2) + Math.floor(-0.5) + Math.abs(-2) + Math.round(2.5) + Math.sqrt(16) + Math.pow(2, 3)",
        "19",
    ),
    (
        "var o = { valueOf() { return 40; }, toString() { return 'str'; } }; o + 2 + `${o}` + [o]",
        "42strstr",
    ),
    (
        "var e = new RangeError('m', { cause: 1 }); e instanceof Error && e.cause === 1 && String(e)",
        "RangeError: m",
    ),
    (
        "try { null.x; } catch (e) { e instanceof TypeError }",
        "true",
    ),
    (
        "try { undefinedFunction(); } catch (e) { e instanceof ReferenceError }",
        "true",
    ),
    (
        "try { (void 0)(); } catch (e) { e.constructor === TypeError }",
        "true",
    ),
    ("throw new Error('boom')", "!Error: boom"),
    ("throw 42", "!: 42"),
    ("var x = ;", "!SyntaxError: Unexpected token ;"),
    // The stage 1b library: Array, Object, Error.
    // sort: stable
    (
        "var a = []; for (var i = 0; i < 300; i++) a.push({ k: i % 7, i: i }); a.sort(function (x, y) { return x.k - y.k; }); var ok = true; for (var i = 1; i < a.length; i++) if (a[i - 1].k > a[i].k || (a[i - 1].k === a[i].k && a[i - 1].i > a[i].i)) ok = false; ok + ' ' + a[0].i + ' ' + a[299].i",
        "true 0 293",
    ),
    // sort: the comparator changes the array; the collected values are what is sorted
    (
        "var c = [5, 1, 4, 2, 3]; c.sort(function (x, y) { c.length = 0; c.push('x', 'y'); c[9] = 'z'; return x - y; }); c.join() + ' ' + c.length",
        "1,2,3,4,5,,,,,z 10",
    ),
    // sort: comparators that are inconsistent, throw, or answer NaN
    (
        "var r = [3, 1, 2].sort(function () { return 1; }).length; var t; try { [3, 2, 1].sort(function () { throw new RangeError('stop'); }); } catch (e) { t = e.message; } var n = [1, 2, 3, 4, 5, 6, 7, 8, 9].sort(function () { return NaN; }).join(''); var u; try { [1, 2].sort(null); } catch (e) { u = e instanceof TypeError; } r + t + n + u",
        "3stop123456789true",
    ),
    // sort: by strings; undefined last, then the holes
    (
        "var s = [10, 9, 1, 'b', undefined, 'a', , null, true].sort(); s.join() + ' ' + s.length + ' ' + (7 in s) + ' ' + (8 in s) + ' ' + [{ toString() { return 'b'; } }, 'c', { toString() { return 'a'; } }].sort().join('')",
        "1,10,9,a,b,,true,, 9 true false abc",
    ),
    // sort: an array-like object with a hole
    (
        "var o = { length: 4, 0: 'd', 2: 'a', 3: 'c' }; Array.prototype.sort.call(o); JSON.stringify(o)",
        "{\"0\":\"a\",\"1\":\"c\",\"2\":\"d\",\"length\":4}",
    ),
    // sort: many elements, both orders, with the garbage of the comparator
    (
        "var a = []; for (var i = 0; i < 2000; i++) a.push((i * 7919) % 2003); a.sort(function (x, y) { return [x - y][0]; }); var up = true; for (var i = 1; i < a.length; i++) if (a[i - 1] > a[i]) up = false; a.sort(function (x, y) { return y - x; }); up + ' ' + a[0] + ' ' + a[1999] + ' ' + [3, 20, 100].sort().join()",
        "true 2002 0 100,20,3",
    ),
    // toSorted reads holes as undefined and leaves the source alone
    (
        "var a = [3, , 1]; var b = a.toSorted(); b.join() + ' ' + b.length + ' ' + (2 in b) + ' ' + a.join() + ' ' + [2, 1, 3].toSorted(function (x, y) { return y - x; }).join('')",
        "1,3, 3 true 3,,1 321",
    ),
    // splice
    (
        "var a = [1, 2, 3, 4, 5]; var r = a.splice(1, 2, 'a', 'b', 'c'); var b = [1, 2, 3]; var r2 = b.splice(-1); var c = [1, 2, 3]; c.splice(1, 0, 9); var d = [1, 2, 3]; var r4 = d.splice(1); var o = { length: 3, 0: 'x', 2: 'z' }; var r3 = Array.prototype.splice.call(o, 0, 1); [a.join(), r.join(), b.join(), r2.join(), c.join(), d.join(), r4.join(), JSON.stringify(o), r3.join(), [1, 2].splice().length].join('|')",
        "1,a,b,c,4,5|2,3|1,2|3|1,9,2,3|1|2,3|{\"1\":\"z\",\"length\":2}|x|0",
    ),
    // splice near 2^53 - 1: keys that are not array indices
    (
        "var o = { length: 2 ** 53 - 1, '9007199254740989': 'p' }; var r = Array.prototype.splice.call(o, 2 ** 53 - 3, 2, 'a'); var t; try { Array.prototype.splice.call({ length: 2 ** 53 - 1 }, 0, 0, 1); } catch (e) { t = e instanceof TypeError; } r.length + ' ' + r[0] + ' ' + o.length + ' ' + o['9007199254740989'] + ' ' + t",
        "2 p 9007199254740990 a true",
    ),
    // flat and flatMap
    (
        "[1, [2, [3, [4, [5]]]], , 6].flat().length + ' ' + [1, [2, [3, [4, [5]]]]].flat(Infinity).join() + ' ' + [1, 2, 3].flatMap(function (x, i) { return i ? [x, [x * 2]] : x; }).length + ' ' + [[1], [2]].flat(-1).length",
        "4 1,2,3,4,5 5 2",
    ),
    (
        "var r = []; r[0] = r; try { r.flat(Infinity); } catch (e) { e instanceof RangeError }",
        "true",
    ),
    // Array.from: iterables (closed when the mapper throws), strings, array-likes, constructors
    (
        "var closed = 0; var it = { [Symbol.iterator]() { var i = 0; return { next() { return { value: i++, done: i > 5 }; }, return() { closed++; return {}; } }; } }; var a = Array.from(it, function (v, k) { return v * 10 + k; }); try { Array.from(it, function (v) { if (v === 2) throw new Error('x'); return v; }); } catch (e) {} a.join() + ' ' + closed + ' ' + Array.from('a\\u{1F600}b').length + ' ' + Array.from({ length: 2, 0: 'x' }).join() + ' ' + Array.from.call(function (n) { this.n = arguments.length ? n : 'none'; }, { length: 1, 0: 'q' }).n",
        "0,11,22,33,44 1 3 x, 1",
    ),
    // the smaller methods
    (
        "[[1, 2, 3, 4, 5].copyWithin(1, 0, 3).join(''), [1, 2, 3, 4, 5].copyWithin(0, 2).join(''), [1, 2, 3].fill(0, -2).join(''), [5, 6, 7].find(function (x) { return x > 5; }), [5, 6, 7].findIndex(function (x) { return x > 7; }), [5, 6, 7].findLast(function (x) { return x < 7; }), [5, 6, 7].findLastIndex(function (x) { return x < 7; }), [1, 2, 3].at(-1), [1, 2, 3].with(-1, 9).join(''), [1, 2, 3, 4].toSpliced(1, 2, 'x').join(''), [1, , 3].toReversed().join('-'), ['a', 'b', 'c'].reduceRight(function (acc, x) { return acc + x; }), [1, null, 'x', undefined].toLocaleString(), Object.keys(Array.prototype[Symbol.unscopables]).length].join(' ')",
        "11235 34545 100 6 -1 6 1 3 129 1x4 3--1 cba 1,,x, 16",
    ),
    (
        "var t = []; try { [1].with(1, 0); } catch (e) { t.push(e instanceof RangeError); } try { [].reduceRight(function () {}); } catch (e) { t.push(e instanceof TypeError); } try { Array.prototype.toReversed.call({ length: 2 ** 32 }); } catch (e) { t.push(e instanceof RangeError); } with ([]) { t.push(typeof flat, typeof concat); } t.join()",
        "true,true,true,undefined,function",
    ),
    // Object.fromEntries, Object.groupBy, the legacy accessor methods, Error.isError
    (
        "var o = Object.fromEntries([['a', 1], ['b', 2]]); var g = Object.groupBy([1, 2, 3, 4, 5], function (x) { return x % 2 ? 'odd' : 'even'; }); JSON.stringify(o) + JSON.stringify(g) + Object.getPrototypeOf(g)",
        "{\"a\":1,\"b\":2}{\"odd\":[1,3,5],\"even\":[2,4]}null",
    ),
    (
        "var o = {}; o.__defineGetter__('x', function () { return 7; }); o.__defineSetter__('x', function (v) { this.y = v; }); o.x = 3; o.x + ' ' + o.y + ' ' + typeof o.__lookupGetter__('x') + ' ' + typeof Object.create(o).__lookupSetter__('x') + ' ' + o.__lookupGetter__('y') + ' ' + Error.isError(new TypeError('x')) + ' ' + Error.isError({ __proto__: Error.prototype })",
        "7 3 function function undefined true false",
    ),
    // a native error made for another constructor without a prototype
    (
        "function F() {} F.prototype = null; Object.getPrototypeOf(Reflect.construct(RangeError, ['m'], F)) === RangeError.prototype",
        "true",
    ),
    // a mapped argument made read-only takes the value first
    (
        "(function (a) { Object.defineProperty(arguments, '0', { value: 20, writable: false }); var r = a; a = 30; return r + ' ' + arguments[0]; })(1)",
        "20 20",
    ),
    // Stage 1b: JSON, Math, String, global URI/escape functions.
    (
        "var o = JSON.parse('{\"a\":1,\"b\":[true,null,\"x\"]}', function (k, v) { return k === 'a' ? v * 10 : v; }); var raw = JSON.rawJSON('9007199254740993'); var src; JSON.parse('1.50', function (k, v, ctx) { src = ctx.source; return v; }); JSON.stringify({ o: o, r: raw }) + ' ' + JSON.isRawJSON(raw) + ' ' + JSON.isRawJSON({}) + ' ' + src",
        "{\"o\":{\"a\":10,\"b\":[true,null,\"x\"]},\"r\":9007199254740993} true false 1.50",
    ),
    (
        "[Math.sumPrecise([1e20, 1, -1e20]), 1 / Math.sumPrecise([]), Math.f16round(1.337), Math.hypot(3, 4), Math.hypot(NaN, Infinity), Math.round(0.5 - Number.EPSILON / 4), Math.clz32(1), Math.imul(0xffffffff, 5)].join(' ')",
        "1 -Infinity 1.3369140625 5 Infinity 0 31 -5",
    ),
    (
        "['e\\u0301'.normalize('NFC').length, '\\u00e9'.normalize('NFD').length, 'abc'.padStart(6, '01'), 'ab'.repeat(3), 'hello'.startsWith('he'), 'hello'.endsWith('lo'), 'hello'.includes('ell'), 'a\\u{1F600}b'.at(-1), 'a\\u{1F600}'.codePointAt(1), String.fromCodePoint(0x1f600) === '\\u{1F600}', String.raw`a\\n${1}`, '\\ud800'.isWellFormed(), '\\ud800'.toWellFormed() === '\\ufffd', 'ΟΔΥΣΣΕΥΣ'.toLowerCase(), String.prototype.trimStart === String.prototype.trimLeft, 'abc'.substr(-2, 1), 'x'.link('a\"b')].join('|')",
        "1|2|010abc|ababab|true|true|true|b|128512|true|a\\n1|false|true|οδυσσευς|true|b|<a href=\"a&quot;b\">x</a>",
    ),
    (
        "[encodeURI('https://a.test/x y?z=1'), decodeURI('https://a.test/x%20y?z=1'), encodeURIComponent('a&b=c/d'), decodeURIComponent('a%26b%3Dc%2Fd'), escape('a b+c'), unescape('a%20b%2Bc')].join('|')",
        "https://a.test/x%20y?z=1|https://a.test/x y?z=1|a%26b%3Dc%2Fd|a&b=c/d|a%20b+c|a b+c",
    ),
    // RegExp and String RegExp protocol.
    (
        "var r = /(?<w>[a-z]+)(\\d+)/dg; var m = r.exec('foo12 bar34'); var m2 = r.exec('foo12 bar34'); [m[0], m.groups.w, m[2], m.indices[0].join('-'), m.indices.groups.w.join('-'), m2[0], r.flags, r.hasIndices, r.global, RegExp.lastMatch, RegExp.$1].join('|')",
        "foo12|foo|12|0-5|0-3|bar34|dg|true|true|bar34|bar",
    ),
    (
        "[RegExp.escape('a.b+c?'), 'a1b2c3'.match(/\\d/g).join(','), Array.from('a1b2'.matchAll(/(\\d)/g), function (m) { return m[1] + '@' + m.index; }).join(','), 'a1b2'.replace(/(\\d)/g, '[$1:$`]'), 'a1b1c'.replaceAll('1', 'X'), 'abc123'.search(/\\d+/), 'a1b2c'.split(/(\\d)/).join('/')].join('|')",
        "\\x61\\.b\\+c\\?|1,2,3|1@1,2@3|a[1:a]b[2:a1b]|aXbXc|3|a/1/b/2/c",
    ),
    // BigInt: literals, property keys, operators, comparisons, built-in methods.
    (
        "var o = { 0xffn: 'hex', 1_000n: 'k' }; var x = 10n; x++; var y = ++x; [typeof 0n, o[255], o['1000'], 2n ** 100n, (-7n) / 2n, (-7n) % 2n, ~0n, (1n << 64n) >> 60n, (0xf0n & 0x3cn) | 1n, 5n ^ 3n, x, y, Boolean(0n), Boolean(1n)].join('|')",
        "bigint|hex|k|1267650600228229401496703205376|-3|-1|-1|16|49|6|12|12|false|true",
    ),
    (
        "[9007199254740993n > 9007199254740992, 0n == -0, 0n === -0, ' 0x10 ' == 16n, Number(42n), BigInt('0xff'), BigInt.asIntN(4, 15n), BigInt.asUintN(4, -1n), (-255n).toString(16), Object(7n).valueOf()].join('|')",
        "true|true|false|true|42|255|-1|15|-ff|7",
    ),
    (
        "var errs = []; for (var fn of [function () { return 1n + 1; }, function () { return +1n; }, function () { return 1n >>> 1n; }, function () { return 1n / 0n; }, function () { return 2n ** -1n; }, function () { return new BigInt(1); }, function () { return JSON.stringify(1n); }, function () { return JSON.stringify(Object(1n)); }]) { try { fn(); errs.push('ok'); } catch (e) { errs.push(e.name); } } errs.join(',')",
        "TypeError,TypeError,TypeError,RangeError,RangeError,TypeError,TypeError,TypeError",
    ),
    // Date: UTC, parse, setters, formatting, Symbol.toPrimitive, Annex B.
    (
        "var d = new Date(Date.UTC(2025, 2, 15, 10, 20, 30, 456)); var d2 = new Date(d); d2.setUTCFullYear(2026, 0, 2); d2.setUTCHours(3, 4, 5, 6); [d.toISOString(), d.toUTCString(), Date.prototype.toGMTString === Date.prototype.toUTCString, Date.parse('2025-03-15T10:20:30.456Z') === d.getTime(), d2.toISOString(), d2.toJSON(), String(new Date(NaN).toJSON()), d[Symbol.toPrimitive]('number') === d.getTime(), typeof d[Symbol.toPrimitive]('default'), Object.prototype.toString.call(d)].join('|')",
        "2025-03-15T10:20:30.456Z|Sat, 15 Mar 2025 10:20:30 GMT|true|true|2026-01-02T03:04:05.006Z|2026-01-02T03:04:05.006Z|null|true|string|[object Date]",
    ),
    (
        "var inv = new Date(NaN); var r = inv.setUTCDate({ valueOf() { inv.setTime(0); return 5; } }); var isoErr; try { new Date(NaN).toISOString(); } catch (e) { isoErr = e.name; } String(r) + '|' + inv.getTime() + '|' + isoErr",
        "NaN|0|RangeError",
    ),
    // Classes, super, private elements, static blocks, built-in subclassing.
    ("class C {} typeof C + '|' + C.name", "function|C"),
    (
        "class A { static method() {} static name() {} static length() {} } Object.getOwnPropertyNames(A).join(',')",
        "length,name,prototype,method",
    ),
    (
        "class B { #x = 1; constructor(v) { this.v = v; } get #g() { return this.#x; } set #g(n) { this.#x = n; } inc() { this.#g += 10; return this.#g; } static has(o) { return #x in o; } } class D extends B { #x = 100; static log = []; static { this.log.push(this.name); } static s = this.log.push('field'); constructor(v) { super(v + 1); } sum() { return super.inc() + this.#x + this.v; } } var d = new D(5); [d.sum(), B.has(d), B.has({}), D.log.join(',')].join('|')",
        "117|true|false|D,field",
    ),
    (
        "class MyArr extends Array { sum() { return this.reduce((a, b) => a + b, 0); } } var a = new MyArr(1, 2, 3); [a instanceof MyArr, a instanceof Array, Array.isArray(a), a.length, a.sum()].join('|')",
        "true|true|true|3|6",
    ),
    (
        "var p = { x: 10, m() { return this.x; } }; var o = { __proto__: p, x: 20, m() { return super.m() + super.x; } }; o.m()",
        "30",
    ),
    // Generators, yield, yield*, GeneratorFunction, GeneratorPrototype.
    (
        "function* g(a) { var b = yield a + 1; var c = yield b * 2; return c + 3; } var it = g(10); var r1 = it.next(999); var r2 = it.next(5); var r3 = it.next(7); var r4 = it.next(1); [r1.value, r1.done, r2.value, r2.done, r3.value, r3.done, String(r4.value), r4.done].join(',')",
        "11,false,10,false,10,true,undefined,true",
    ),
    (
        "var log = []; function* g(x = (log.push('param'), g.prototype = Object.assign(Object.create(g.prototype), { tag: 7 }), 1)) { log.push('body:' + x); yield 1; } var desc = Object.getOwnPropertyDescriptor(g, 'prototype'); var it = g(); var pre = log.join(','); var r = it.next(); [pre, desc.writable, desc.enumerable, desc.configurable, it.tag, r.value, log.join(',')].join('|')",
        "param|true|false|false|7|1|param,body:1",
    ),
    (
        "var err = ''; function* g(x = (() => { throw new RangeError('sync'); })()) { yield x; } try { g(); } catch (e) { err = e.name + ':' + e.message; } var ctorErr = ''; try { new g(); } catch (e) { ctorErr = e.name; } err + '|' + ctorErr",
        "RangeError:sync|TypeError",
    ),
    (
        "var ran = false; function* g() { ran = true; yield 1; } var a = g(); var ra = a.return(42); var ra2 = a.next(); var b = g(); var threw = ''; try { b.throw('boom'); } catch (e) { threw = e; } var rb = b.next(); [ran, ra.value, ra.done, String(ra2.value), ra2.done, threw, String(rb.value), rb.done].join(',')",
        "false,42,true,undefined,true,boom,undefined,true",
    ),
    (
        "var log = []; function* g() { try { try { yield 1; } catch (e) { log.push('catch:' + e); } finally { log.push('fin1'); var v = yield 2; log.push('after2:' + v); } } finally { log.push('fin2'); } } var it = g(); var r1 = it.next(); var r2 = it.return(99); var r3 = it.next('ok'); [r1.value, r2.value, r2.done, r3.value, r3.done, log.join(',')].join('|')",
        "1|2|false|99|true|fin1,after2:ok,fin2",
    ),
    (
        "var log = []; function* g() { try { yield 1; } finally { yield 2; } } var a = g(); a.next(); a.return(10); var ra = a.return(20); var b = g(); b.next(); b.return(10); var tb = ''; try { b.throw('err'); } catch (e) { tb = e; } function* h() { while (true) { try { yield 1; } finally { break; } } yield 2; } var c = h(); c.next(); var rc = c.return(5); [ra.value, ra.done, tb, rc.value, rc.done].join(',')",
        "20,true,err,2,false",
    ),
    (
        "var log = []; var outer = { [Symbol.iterator]() { return { next() { return { value: 1, done: false }; }, return() { log.push('closed'); throw 'closeErr'; } }; } }; function* g() { for (var x of outer) { try { yield x; } catch (e) { log.push('innerCatch:' + e); } } } var it = g(); it.next(); var caught = ''; try { it.return(7); } catch (e) { caught = e; } log.join(',') + '|' + caught",
        "closed|closeErr",
    ),
    (
        "var closed = 0; var iter = { [Symbol.iterator]() { return { next() { return { value: undefined, done: false }; }, return() { closed++; return {}; } }; } }; function* g() { let [a = yield 1, b] = iter; } var it = g(); it.next(); var r = it.return(55); [closed, r.value, r.done].join(',')",
        "1,55,true",
    ),
    (
        "function* inner() { try { var x = yield 'a'; return 'done:' + x; } catch (e) { yield 'caught:' + e; return 'afterCatch'; } finally { log.push('innerFin'); } } var log = []; function* outer() { var res = yield* inner(); return res + '!'; } var it = outer(); var r1 = it.next(); var r2 = it.throw('E'); var r3 = it.next(); [r1.value, r2.value, r3.value, r3.done, log.join(',')].join('|')",
        "a|caught:E|afterCatch!|true|innerFin",
    ),
    (
        "var log = []; var rawObj = { value: 1, done: false, extra: 77 }; var custom = { [Symbol.iterator]() { return { next(a) { log.push('next:' + arguments.length + ':' + a); return rawObj; }, return() { log.push('ret:' + arguments.length); return {}; } }; } }; function* g() { try { yield* custom; } catch (e) { log.push('err:' + e.name); } } var it = g(); var r1 = it.next(); var same = r1 === rawObj; it.throw('boom'); [same, r1.extra, log.join(',')].join('|')",
        "true|77|next:1:undefined,ret:0,err:TypeError",
    ),
    (
        "var log = []; var noRet = { [Symbol.iterator]() { return { next() { return { value: 5, done: false }; } }; } }; function* g() { try { yield* noRet; } finally { log.push('outerFin'); } } var it = g(); var r1 = it.next(); var r2 = it.return(88); [r1.value, r2.value, r2.done, log.join(',')].join('|')",
        "5|88|true|outerFin",
    ),
    (
        "var g; function* f() { try { g.next(); } catch (e) { yield e.name; } try { g.return(1); } catch (e) { yield e.name; } try { g.throw(1); } catch (e) { yield e.name; } } g = f(); [...g].join(',')",
        "TypeError,TypeError,TypeError",
    ),
    (
        "class Base { m() { return 10; } } class Sub extends Base { *g(x) { yield super.m() + x; } static *sg() { yield 20; } *#pg() { yield 30; } run() { return [...this.#pg()][0]; } } var s = new Sub(); var o = { *om() { yield 40; } }; [ [...s.g(5)][0], [...Sub.sg()][0], s.run(), [...o.om()][0], Object.getOwnPropertyNames(Sub.prototype.g.prototype).length ].join(',')",
        "15,20,30,40,0",
    ),
    (
        "var GF = Object.getPrototypeOf(function* () {}).constructor; var GFP = GF.prototype; var GP = GFP.prototype; var f = GF('a', 'yield a * 2'); class SubGF extends GF {} var sf = new SubGF('yield 9'); [GF.name, GF.length, Object.getPrototypeOf(GF) === Function, typeof GFP, GFP.constructor === GF, GP.constructor === GFP, Object.getPrototypeOf(GP) === Object.getPrototypeOf(Object.getPrototypeOf([][Symbol.iterator]())), Object.prototype.toString.call(f), Object.prototype.toString.call(f(3)), f.name, f.length, f(3).next().value, sf instanceof SubGF, sf().next().value].join('|')",
        "GeneratorFunction|1|true|object|true|true|true|[object GeneratorFunction]|[object Generator]|anonymous|1|6|true|9",
    ),
    // Async generators and `using`.
    (
        "async function* f() { yield 1; } var it = f(); [typeof it.next, Object.prototype.toString.call(it)].join()",
        "function,[object AsyncGenerator]",
    ),
    (
        "var log = []; { using a = { [Symbol.dispose]() { log.push('a'); } }; using b = { [Symbol.dispose]() { log.push('b'); } }; log.push('body'); } log.join()",
        "body,b,a",
    ),
    (
        "try { using a = { [Symbol.dispose]() { throw 2; } }; throw 1; } catch (e) { [e.constructor.name, e.error, e.suppressed].join() }",
        "SuppressedError,2,1",
    ),
    // The dense shortcuts of push, pop, indexOf, includes and splice.
    (
        "var a = [1, 2, 3]; a.push(4, 5); var p = a.pop(); var s = a.splice(1, 2, 'x', 'y', 'z');
         [a.join(), p, s.join(), a.indexOf('y'), a.includes(4), [1, , 3].includes(undefined), [1, , 3].indexOf(undefined),
          [NaN].includes(NaN), [NaN].indexOf(NaN), [0].includes(-0), a.indexOf(1, -10), a.indexOf(4, 10)].join('|')",
        "1,x,y,z,4|5|2,3|2|true|true|-1|true|-1|true|0|-1",
    ),
    (
        "Array.prototype[1] = 'P'; var h = [0, , 2]; var r = [h.indexOf('P'), h.includes('P'), h.pop(), h.pop(), h.length];
         delete Array.prototype[1]; r.join()",
        "1,true,2,P,1",
    ),
    (
        "var f = Object.freeze([1]); var e = []; try { f.push(2); } catch (x) { e.push(x.constructor.name); }
         try { f.pop(); } catch (x) { e.push(x.constructor.name); } e.join() + f.length",
        "TypeError,TypeError1",
    ),
    (
        "class A extends Array {} var a = A.from([1, 2, 3]); var r = a.splice(0, 1);
         var b = [1, , 3, 4]; var q = b.splice(0, 2); var c = [1, 2]; c.splice(1, 0, 'a', 'b', 'c');
         [r instanceof A, r.length, a.length, b.length, q.length, 1 in q, b.join(), c.join()].join('|')",
        "true|1|2|2|2|false|3,4|1,a,b,c,2",
    ),
    (
        "var o = { length: 2, 0: 'a', 1: 'b' }; Array.prototype.push.call(o, 'c');
         [o.length, o[2], Array.prototype.indexOf.call(o, 'b'), Array.prototype.pop.call(o), o.length].join()",
        "3,c,1,c,2",
    ),
    // Inline caches: each site runs warm, then what it cached changes.
    (
        "function P() { this.x = 1; } P.prototype.m = function () { return 'a'; };
         function call(o) { return o.m(); } var p = new P(), out = [];
         for (var i = 0; i < 50; i++) call(p); out.push(call(p));
         P.prototype.m = function () { return 'b'; }; out.push(call(p));
         p.m = function () { return 'own'; }; out.push(call(p));
         delete p.m; out.push(call(p));
         Object.setPrototypeOf(p, { m: function () { return 'other'; } }); out.push(call(p));
         out.join()",
        "a,b,own,b,other",
    ),
    (
        "function mk() { var o = {}; o.v = 1; return o; } for (var i = 0; i < 50; i++) mk();
         Object.defineProperty(Object.prototype, 'v', { set: function (x) { this.w = x * 10; }, configurable: true });
         var o = mk(); var r = [o.hasOwnProperty('v'), o.w]; delete Object.prototype.v;
         var q = mk(); r.push(q.hasOwnProperty('v'), q.v); r.join()",
        "false,10,true,1",
    ),
    (
        "function mk(proto) { var o = Object.create(proto); o.k = 5; return o; } var base = {};
         for (var i = 0; i < 50; i++) mk(base);
         Object.defineProperty(base, 'k', { value: 1, writable: false });
         var o = mk(base); [o.hasOwnProperty('k'), o.k].join()",
        "false,1",
    ),
    (
        "function set(o, v) { o.a = v; } var r = [];
         for (var i = 0; i < 50; i++) set({}, i);
         var f = Object.freeze({}); set(f, 1); r.push(f.a);
         var n = Object.preventExtensions({}); set(n, 2); r.push(n.a);
         var ro = Object.defineProperty({}, 'a', { value: 3, writable: false }); set(ro, 4); r.push(ro.a);
         r.join()",
        ",,3",
    ),
    (
        "function get(o) { return o.x; } var shapes = [{x: 1}, {y: 0, x: 2}, {z: 0, y: 0, x: 3}, {w: 0, x: 4}], s = 0;
         for (var i = 0; i < 400; i++) s += get(shapes[i & 3]);
         var d = {x: 5}; for (var j = 0; j < 40; j++) d['p' + j] = j;
         for (var i = 0; i < 50; i++) s += get(d); delete d.x; s += get(d) === undefined ? 1 : 1000;
         d.x = 7; s += get(d); s",
        "1258",
    ),
    (
        "function len(o) { return o.length; } var r = [];
         for (var i = 0; i < 50; i++) len({length: i});
         r.push(len([1, 2, 3]), len('abcd'), len(function (a, b) {}), len({length: 9}));
         var a = [1]; for (var i = 0; i < 50; i++) len(a); a.push(2); r.push(len(a)); r.join()",
        "3,4,2,9,2",
    ),
    (
        "function name(f) { return f.name; } var r = [];
         for (var i = 0; i < 50; i++) name(function g() {});
         r.push(name(function h() {}), name(function k() {})); r.join()",
        "h,k",
    ),
    (
        "class A { get v() { return 'getter'; } } class B extends A {} var b = new B();
         function get(o) { return o.v; } for (var i = 0; i < 50; i++) get(b); var r = [get(b)];
         Object.defineProperty(A.prototype, 'v', { value: 'data', writable: true }); r.push(get(b));
         B.prototype.v = 'near'; r.push(get(b)); r.join()",
        "getter,data,near",
    ),
    (
        "var proto = { m: 1 }; function get(o) { return o.m; }
         var objs = []; for (var i = 0; i < 50; i++) objs.push(Object.create(proto));
         var s = 0; for (var i = 0; i < 50; i++) s += get(objs[i]);
         objs = null; proto = null;
         var t = []; for (var i = 0; i < 2000; i++) t.push({ ['k' + i]: i });
         var p2 = { m: 100 }; var o2 = Object.create(p2); s += get(o2); s",
        "150",
    ),
];

#[test]
fn programs() {
    let mut wrong = Vec::new();
    for &(source, expected) in PROGRAMS {
        let got = run(source);
        let matches = if expected == "!SyntaxError: Unexpected token ;" {
            got.starts_with("!SyntaxError")
        } else {
            got == expected
        };
        if !matches {
            wrong.push(format!("{source}\n  expected {expected}\n  got      {got}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn programs_with_a_collection_at_every_allocation() {
    let mut wrong = Vec::new();
    for &(source, _) in PROGRAMS {
        let normal = run(source);
        let stressed = run_with(source, Limits::default(), true);
        if normal != stressed {
            wrong.push(format!(
                "{source}\n  normal   {normal}\n  stressed {stressed}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn programs_with_incremental_marking_at_every_allocation() {
    let mut wrong = Vec::new();
    for &(source, _) in PROGRAMS.iter().chain(CHURN) {
        let normal = run(source);
        let sliced = run_in(source, Limits::default(), true, true);
        if normal != sliced {
            wrong.push(format!("{source}
  normal {normal}
  sliced {sliced}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("
"));
}

/// Programs that allocate in every way the heap has, checked against a
/// sum that depends on everything staying alive that should.
const CHURN: &[(&str, &str)] = &[
    (
        "var keep = []; for (var i = 0; i < 300; i++) { keep.push({ i: i, s: 'v' + i, a: [i, [i + 1]] }); var junk = { big: new Array(20).join('x') + i }; }
         var sum = 0; for (var i = 0; i < keep.length; i++) sum += keep[i].i + keep[i].a[1][0] + keep[i].s.length; sum",
        "91090",
    ),
    (
        "function make(n) { var x = 'c' + n; return function () { return x + n; }; } var fs = []; for (var i = 0; i < 200; i++) fs.push(make(i));
         var s = 0; for (var i = 0; i < fs.length; i++) s += fs[i]().length; s",
        "1180",
    ),
    (
        "var s = ''; for (var i = 0; i < 400; i++) { s += String.fromCharCode(97 + i % 26); } var t = ''; for (var i = 0; i < 400; i++) t = s.charAt(i) + t; s.length + t.length + (s.slice(0, 3) + t.slice(-3))",
        "800abccba",
    ),
    (
        "var o = {}; for (var i = 0; i < 200; i++) o['k' + i] = { v: i }; for (var i = 0; i < 200; i += 2) delete o['k' + i]; var n = 0; for (var k in o) n += o[k].v; n",
        "10000",
    ),
    (
        "var syms = []; for (var i = 0; i < 50; i++) syms.push(Symbol('s' + i)); var o = {}; for (var i = 0; i < 50; i++) o[syms[i]] = i; var t = 0; for (var i = 0; i < 50; i++) t += o[syms[i]]; t + syms[49].toString()",
        "1225Symbol(s49)",
    ),
    (
        "function deep(n) { if (n == 0) return []; var inner = deep(n - 1); return [inner, { n: n, t: 't' + n }]; } var d = deep(60); var c = 0; while (d.length) { c += d[1].n; d = d[0]; } c",
        "1830",
    ),
    (
        "var r = []; for (var i = 0; i < 100; i++) { try { throw new Error('e' + i); } catch (e) { r.push(e); } } var m = ''; for (var i = 0; i < r.length; i += 25) m += r[i].message; m",
        "e0e25e50e75",
    ),
    (
        "var a = [5, 3, 8].map(function (x) { return { x: x, twice: [x, x] }; }); var b = a.concat(a).filter(function (o) { return o.x > 3; }); JSON.stringify(b.map(function (o) { return o.twice.join('') + ({}).toString.call(o); }))",
        "[\"55[object Object]\",\"88[object Object]\",\"55[object Object]\",\"88[object Object]\"]",
    ),
    (
        "var o = { a: 1 }; var bound = function (p, q) { return this.a + p + q.length; }.bind(o, 2); var acc = 0; for (var i = 0; i < 100; i++) acc += bound('s' + i); acc",
        "590",
    ),
    (
        "function* inner(base, label) { var obj = { label: label, arr: [base, base + 1] }; var x = yield obj; yield { sum: obj.arr[0] + obj.arr[1] + x, tag: obj.label + '!' }; }
         function* outer(n) { var cap = { n: n }; var fn = () => cap.n; yield* inner(fn(), 'g' + n); return fn() * 10; }
         var gens = []; for (var i = 0; i < 60; i++) { var g = outer(i); gens.push(g); var junk = { s: 'junk' + i, a: [i, i + 1, i + 2] }; }
         var total = 0;
         for (var i = 0; i < gens.length; i++) { var r1 = gens[i].next(); total += r1.value.arr[0] + r1.value.label.length; }
         for (var i = 0; i < gens.length; i++) { var r2 = gens[i].next(i); total += r2.value.sum + r2.value.tag.length; }
         for (var i = 0; i < gens.length; i++) { var r3 = gens[i].next(); total += r3.value; }
         total",
        "25240",
    ),
    (
        "function A(i) { this.i = i; this.list = [i]; } A.prototype.sum = function () { return this.i + this.list.length; }; var t = 0; for (var i = 0; i < 300; i++) t += new A(i).sum(); t",
        "45150",
    ),
    (
        "var parts = []; for (var i = 0; i < 100; i++) parts.push(eval('(function () { return \"p\" + ' + i + '; })')()); parts.join('').length",
        "290",
    ),
    (
        "function f() { return arguments; } var all = []; for (var i = 0; i < 100; i++) all.push(f(i, 'x' + i, {})); var s = 0; for (var i = 0; i < 100; i++) s += all[i][0] + all[i][1].length + all[i].length; s",
        "5540",
    ),
    (
        "var acc = 0n; var dates = []; for (var i = 0; i < 120; i++) { var b = BigInt(i) * (1n << 70n) + 1n; acc += b & 0xffn; var m = /(?<n>\\d+)/d.exec('item' + i); acc += BigInt(m.groups.n); dates.push(new Date(Date.UTC(2025, 0, 1) + i * 1000)); } acc.toString() + '|' + dates[119].getUTCSeconds()",
        "7260|59",
    ),
];

#[test]
fn collector_under_stress() {
    for &(source, expected) in CHURN {
        assert_eq!(run(source), expected, "{source}");
        assert_eq!(
            run_with(source, Limits::default(), true),
            expected,
            "stressed: {source}"
        );
    }
}

#[test]
fn collector_frees_what_is_dropped() {
    let mut agent = Agent::new(Limits::default());
    let mut host = NoHost;
    let realm = agent.cx(&mut host).create_realm();
    let source = "var keep = []; for (var i = 0; i < 20000; i++) { var junk = { a: [i, i], s: 'junk' + i }; if (i % 1000 == 0) keep.push(junk); } keep.length";
    let value = agent.cx(&mut host).eval_script(source, realm);
    assert!(value.is_ok());
    // What the heap holds (its tables, free records included) stays
    // near the size at which collections start, far below what the
    // loop allocated in all.
    let held = agent.heap_bytes();
    assert!(held < 3_000_000, "{held} bytes held");
    // A long-running loop that only makes garbage stays small.
    let source = "var last; for (var i = 0; i < 300000; i++) last = { n: i, s: 's' + i }; last.n";
    let mut cx = agent.cx(&mut host);
    let value = cx
        .eval_script(source, realm)
        .ok()
        .map(|v| cx.to_rust_string(v));
    assert_eq!(value, Some(Ok("299999".to_string())));
    assert!(agent.collections() > 0);
    assert!(
        agent.heap_bytes() < 3_000_000,
        "{} bytes held",
        agent.heap_bytes()
    );
    let before = agent.collections();
    agent.cx(&mut host).collect();
    assert_eq!(agent.collections(), before + 1);
    assert!(agent.last_gc().objects_freed > 0);
}

#[test]
fn persistent_handles_and_host_roots_survive() {
    struct Holder {
        held: Vec<Value>,
    }
    impl Host for Holder {
        fn as_any(&mut self) -> &mut dyn Any {
            self
        }
        fn trace(&mut self, mark: &mut dyn FnMut(Value)) {
            for &value in &self.held {
                mark(value);
            }
        }
    }
    let mut agent = Agent::new(Limits::default());
    agent.set_gc_stress(true);
    let mut host = Holder { held: Vec::new() };
    let realm = agent.cx(&mut host).create_realm();
    let made = agent
        .cx(&mut host)
        .eval_script("({ tag: 'kept by the host' })", realm);
    let Ok(object) = made else {
        panic!("the object was not made");
    };
    host.held.push(object);
    let made = agent
        .cx(&mut host)
        .eval_script("({ tag: 'kept by a handle' })", realm);
    let Ok(other) = made else {
        panic!("the object was not made");
    };
    let handle = agent.persist(other);
    // Plenty of allocation, each one a collection.
    let churn = "var t = 0; for (var i = 0; i < 200; i++) t += ({ a: 'x' + i }).a.length; t";
    assert!(agent.cx(&mut host).eval_script(churn, realm).is_ok());
    let mut cx = agent.cx(&mut host);
    let global = cx.global_object();
    cx.define_value(global, "fromHost", object, ATTR_HIDDEN);
    let again = cx.persistent(handle);
    cx.define_value(global, "fromHandle", again, ATTR_HIDDEN);
    let text = cx
        .eval_script("fromHost.tag + ', ' + fromHandle.tag", realm)
        .ok()
        .map(|v| cx.to_rust_string(v));
    assert_eq!(
        text,
        Some(Ok("kept by the host, kept by a handle".to_string()))
    );
    agent.release(handle);
}

// ----- limits -----

#[test]
fn deep_recursion_is_a_range_error() {
    assert_eq!(
        run("function f() { return f(); } try { f(); } catch (e) { e instanceof RangeError }"),
        "true"
    );
    // Also through native code: a getter, a callback, `toString`.
    assert_eq!(
        run(
            "var o = { get x() { return o.x; } }; try { o.x; } catch (e) { e instanceof RangeError }"
        ),
        "true"
    );
    assert_eq!(
        run(
            "function f() { return [1].map(f); } try { f(); } catch (e) { e instanceof RangeError }"
        ),
        "true"
    );
    assert_eq!(
        run(
            "var o = { toString: function () { return '' + o; } }; try { '' + o; } catch (e) { e instanceof RangeError }"
        ),
        "true"
    );
    // The machine is usable afterwards.
    assert_eq!(
        run(
            "function f() { return f(); } try { f(); } catch (e) {} function g(n) { return n ? g(n - 1) + 1 : 0; } g(500)"
        ),
        "500"
    );
    // Uncaught, it is reported like any exception.
    assert!(run("function f() { return f(); } f()").starts_with("!RangeError"));
}

#[test]
fn deep_structures_do_not_overflow_native_code() {
    let nested = "var x = []; for (var i = 0; i < 100000; i++) x = [x]; ";
    assert_eq!(
        run(&format!(
            "{nested} try {{ JSON.stringify(x); }} catch (e) {{ e.name }}"
        )),
        "RangeError"
    );
    assert_eq!(
        run(&format!(
            "{nested} try {{ String(x); }} catch (e) {{ e.name }}"
        )),
        "RangeError"
    );
    assert_eq!(
        run("var f = function () { return 7; }; Object.defineProperty(f, 'name', { value: '' });
             for (var i = 0; i < 20000; i++) { f = f.bind(null); Object.defineProperty(f, 'name', { value: '' }); }
             var r; try { r = {} instanceof f; } catch (e) { r = e.name; } r + ' ' + f()"),
        "RangeError 7"
    );
    // Long chains that are walked, not recursed into.
    assert_eq!(
        run(
            "var o = {}; for (var i = 0; i < 100000; i++) o = Object.create(o); '' + o.missing + ('x' in o)"
        ),
        "undefinedfalse"
    );
    assert_eq!(
        run(
            "var s = ''; for (var i = 0; i < 100000; i++) s += 'ab'; var t = ''; for (var i = 0; i < 100000; i++) t = 'ab' + t; s === t && s.charAt(199999)"
        ),
        "b"
    );
    assert_eq!(
        run(
            "var o = {}; for (var i = 0; i < 200000; i++) o = { next: o }; o = null; var junk = []; for (var i = 0; i < 100000; i++) junk.push({}); junk.length"
        ),
        "100000"
    );
}

#[test]
fn deep_syntax_is_a_syntax_error() {
    let source = format!("{}1{}", "(".repeat(100_000), ")".repeat(100_000));
    assert!(run(&source).starts_with("!SyntaxError"));
    let source = format!(
        "try {{ eval('{}1{}'); }} catch (e) {{ e.name }}",
        "[".repeat(100_000),
        "]".repeat(100_000)
    );
    assert_eq!(run(&source), "SyntaxError");
}

#[test]
fn long_strings_are_a_range_error() {
    assert_eq!(
        run(
            "var s = 'x'; try { for (;;) s += s; } catch (e) { e instanceof RangeError && s.length }"
        ),
        "268435456"
    );
    let limits = Limits {
        max_string_length: 1000,
        ..Limits::default()
    };
    assert_eq!(
        run_with(
            "var s = 'x'; try { for (;;) s += s; } catch (e) { e.name + s.length }",
            limits.clone(),
            false
        ),
        "RangeError512"
    );
    assert_eq!(
        run_with(
            "try { new Array(2000).join('ab'); } catch (e) { e.name }",
            limits,
            false
        ),
        "RangeError"
    );
}

#[test]
fn the_heap_cap_stops_the_script() {
    let limits = Limits {
        heap_bytes: 4 << 20,
        ..Limits::default()
    };
    // Reachable data beyond the cap: stopped, and not catchable.
    let got = run_with(
        "var a = []; try { for (;;) a.push('some text ' + a.length); } catch (e) { 'caught' }",
        limits.clone(),
        false,
    );
    assert_eq!(got, "!!heap limit exceeded");
    let got = run_with(
        "var a = []; try { for (;;) a.push(new Array(100000)); } finally { a = 1; }",
        limits.clone(),
        false,
    );
    assert_eq!(got, "!!heap limit exceeded");
    // Garbage alone never reaches it.
    let got = run_with(
        "var s; for (var i = 0; i < 200000; i++) s = { text: 'some text ' + i }; s.text",
        limits.clone(),
        false,
    );
    assert_eq!(got, "some text 199999");
    // One enormous request.
    let got = run_with(
        "var a = new Array(4294967295); a.length",
        limits.clone(),
        false,
    );
    assert_eq!(got, "4294967295");
    let got = run_with("var a = []; a[50000000] = 1; a.length", limits, false);
    assert_eq!(got, "50000001");
}

#[test]
fn the_budget_stops_runaway_code() {
    let limits = Limits {
        budget: Some(50_000),
        ..Limits::default()
    };
    let cases = [
        "for (;;) {}",
        "while (true) { try { continue; } finally { } }",
        "function f() { try { f(); } finally { for (;;) {} } } f()",
        "function f() { try { f(); } catch (e) { f(); } } f()",
        "var o = { get x() { for (;;) {} } }; o.x",
        "[1].map(function () { for (;;) {} })",
        "Array.prototype.indexOf.call({ length: 9007199254740991 }, 1)",
        "Array.prototype.join.call({ length: 9007199254740991 })",
        "new Array(4294967295).reverse()",
        "for (;;) eval('1')",
        "var f = function () { return f.call(null) + f.apply(null, []); }; for (;;) { try { f(); } catch (e) {} }",
        "/(a+)+b/.exec('a'.repeat(30) + 'c')",
        "var r = { flags: '', exec() { return { 0: 'a', length: 2 ** 31 }; } }; RegExp.prototype[Symbol.replace].call(r, 'a', 'b')",
    ];
    for source in cases {
        assert_eq!(
            run_with(source, limits.clone(), false),
            "!!execution budget exhausted",
            "{source}"
        );
    }
    // Within the budget everything is as usual, and the budget can be
    // renewed between runs.
    let mut agent = Agent::new(limits);
    let mut host = NoHost;
    let realm = agent.cx(&mut host).create_realm();
    for _ in 0..3 {
        agent.set_budget(Some(50_000));
        let done = agent
            .cx(&mut host)
            .eval_script("var n = 0; for (var i = 0; i < 40000; i++) n++; n", realm);
        assert!(done.is_ok());
    }
    let stopped = agent.cx(&mut host).eval_script("for (;;) {}", realm);
    assert!(matches!(
        stopped,
        Err(Failure::Terminated(Termination::Budget))
    ));
}

#[test]
fn the_host_can_stop_a_script() {
    let mut agent = Agent::new(Limits::default());
    let mut host = NoHost;
    let realm = agent.cx(&mut host).create_realm();
    let flag = agent.stop_flag();
    let stopper = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(50));
        flag.store(true, Ordering::Relaxed);
    });
    let result = agent.cx(&mut host).eval_script("for (;;) {}", realm);
    assert!(matches!(
        result,
        Err(Failure::Terminated(Termination::Stopped))
    ));
    assert!(stopper.join().is_ok());
    // And a deadline does the same.
    agent.stop_flag().store(false, Ordering::Relaxed);
    agent.set_deadline(Some(
        std::time::Instant::now() + std::time::Duration::from_millis(30),
    ));
    let result = agent.cx(&mut host).eval_script("for (;;) {}", realm);
    assert!(matches!(result, Err(Failure::Terminated(_))));
}

// ----- realms -----

#[test]
fn realms_are_separate_and_can_share_values() {
    let mut agent = Agent::new(Limits::default());
    let mut host = NoHost;
    let mut cx = agent.cx(&mut host);
    let first = cx.create_realm();
    let second = cx.create_realm();
    assert!(
        cx.eval_script("var shared = [1, 2, 3]; var only = 1;", first)
            .is_ok()
    );
    let typeof_only = cx
        .eval_script("typeof only", second)
        .ok()
        .map(|v| cx.to_rust_string(v));
    assert_eq!(typeof_only, Some(Ok("undefined".to_string())));
    let array = cx.eval_script("shared", first);
    let Ok(array) = array else {
        panic!("no array");
    };
    let global = cx.global(second);
    let Some(global) = global.as_object() else {
        panic!("no global object");
    };
    cx.define_value(global, "foreign", array, ATTR_HIDDEN);
    let text = cx
        .eval_script(
            "foreign.length + ' ' + (foreign instanceof Array) + ' ' + Array.isArray(foreign) + ' ' + foreign.map(function (x) { return x; }).constructor.name",
            second,
        )
        .ok()
        .map(|v| cx.to_rust_string(v));
    assert_eq!(text, Some(Ok("3 false true Array".to_string())));
}

#[test]
fn a_disposed_realm_is_freed_unless_its_code_is_reachable() {
    let mut agent = Agent::new(Limits::default());
    let mut host = NoHost;
    let mut cx = agent.cx(&mut host);
    let main = cx.create_realm();
    cx.collect();
    let empty = cx.heap_bytes();
    let frame = cx.create_realm();
    assert!(
        cx.eval_script(
            "var big = []; for (var i = 0; i < 20000; i++) big.push({i: i, s: 'v' + i});              [1, 2].map(function (x) { return x; }); JSON.stringify({a: [1]});",
            frame,
        )
        .is_ok()
    );
    // A function of the frame kept by the main realm keeps the frame's
    // realm working after it is disposed of.
    let Ok(keep) = cx.eval_script(
        "(function () { return typeof big + ' ' + big.length + ' ' + [3].map(String)[0]; })",
        frame,
    ) else {
        panic!("no function");
    };
    let Some(main_global) = cx.global(main).as_object() else {
        panic!("no global object");
    };
    cx.define_value(main_global, "kept", keep, ATTR_HIDDEN);
    cx.dispose_realm(frame);
    assert!(cx.is_realm_disposed(frame));
    cx.collect();
    let text = cx.eval_script("kept()", main).ok().map(|v| cx.to_rust_string(v));
    assert_eq!(text, Some(Ok("object 20000 3".to_string())));
    let full = cx.heap_bytes();
    assert!(full > empty + 400_000, "{full} {empty}");
    // Once nothing of it is reachable, the next collection frees it.
    assert!(cx.eval_script("kept = null", main).is_ok());
    cx.collect();
    cx.collect();
    let after = cx.heap_bytes();
    assert!(after < empty + 100_000, "{after} {empty} {full}
{}", cx.heap_report());
    let text = cx.eval_script("typeof kept", main).ok().map(|v| cx.to_rust_string(v));
    assert_eq!(text, Some(Ok("object".to_string())));
    // A nested run in a disposed realm is an error of the caller.
    let script = compile_script("1").unwrap_or_else(|_| panic!("compiles"));
    assert!(cx.run_script_nested(&script, frame).is_err());
    let _ = cx.take_exception();
}

#[test]
fn a_nested_run_gives_the_exception_back() {
    let mut agent = Agent::new(Limits::default());
    let mut host = NoHost;
    let mut cx = agent.cx(&mut host);
    let realm = cx.create_realm();
    let script = compile_script("var x = 1; throw new TypeError('nested ' + x);")
        .unwrap_or_else(|_| panic!("compiles"));
    match cx.run_script_nested(&script, realm) {
        Err(feather_js::Thrown::Exception) => {
            let value = cx.take_exception();
            let (name, message) = cx.describe_exception(value);
            assert_eq!((name.as_str(), message.as_str()), ("TypeError", "nested 1"));
        }
        _ => panic!("no exception"),
    }
    let ok = compile_script("x + 1").unwrap_or_else(|_| panic!("compiles"));
    let value = cx.run_script_nested(&ok, realm).ok().map(|v| cx.to_rust_string(v));
    assert_eq!(value, Some(Ok("2".to_string())));
}

// ----- the native interface -----

/// `repeatCall(f, n)`: calls `f(i)` for `i` below `n` and gives an array
/// of the results. It holds values across calls into script, so it roots
/// them.
fn repeat_call(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let callback = args.get(cx, 0);
    if !cx.is_callable(callback) {
        return Err(cx.type_error("repeatCall needs a function"));
    }
    let count = cx.to_length(args.get(cx, 1))?;
    let results = cx.new_array(0);
    cx.root(Value::object(results));
    for index in 0..count {
        cx.tick()?;
        let result = cx.call(callback, Value::UNDEFINED, &[Value::number(index as f64)])?;
        let key = cx.index_key(index);
        cx.create_data_property_or_throw(results, key, result)?;
    }
    Ok(Value::object(results))
}

static REPEAT_CALL: NativeSpec = NativeSpec::function("repeatCall", 2, repeat_call);

#[test]
fn a_host_function() {
    for stress in [false, true] {
        let mut agent = Agent::new(Limits::default());
        agent.set_gc_stress(stress);
        let mut host = NoHost;
        let mut cx = agent.cx(&mut host);
        let realm = cx.create_realm();
        let global = cx.global_object();
        let function = cx.native_function(&REPEAT_CALL);
        cx.define_value(global, "repeatCall", Value::object(function), ATTR_HIDDEN);
        let source = "var r = repeatCall(function (i) { return { i: i, s: 'n' + i }; }, 50);
                      var caught; try { repeatCall(1, 2); } catch (e) { caught = e.name; }
                      var thrown; try { repeatCall(function (i) { if (i == 3) throw 'stop' + i; }, 10); } catch (e) { thrown = e; }
                      [r.length, r[49].s, repeatCall.name, repeatCall.length, caught, thrown].join()";
        let text = cx
            .eval_script(source, realm)
            .ok()
            .map(|v| cx.to_rust_string(v));
        assert_eq!(
            text,
            Some(Ok("50,n49,repeatCall,2,TypeError,stop3".to_string()))
        );
    }
}

/// A host that refuses to compile source text that mentions `nope`.
struct Strict;

impl Host for Strict {
    fn as_any(&mut self) -> &mut dyn Any {
        self
    }
    fn ensure_can_compile_strings(
        &mut self,
        _realm: feather_js::RealmId,
        parameters: &str,
        body: &str,
        direct: bool,
    ) -> Result<(), String> {
        if body.contains("nope") || parameters.contains("nope") {
            return Err(format!("refused ({})", if direct { "direct" } else { "other" }));
        }
        Ok(())
    }
}

#[test]
fn the_host_decides_whether_strings_compile() {
    let mut agent = Agent::new(Limits::default());
    let mut host = Strict;
    let mut cx = agent.cx(&mut host);
    let realm = cx.create_realm();
    let source = "var r = [eval('1 + 1'), Function('a', 'return a')(3)];
                  function t(f) { try { f(); return 'ran'; } catch (e) { return e.name + ': ' + e.message; } }
                  r.push(t(function () { eval('nope'); }), t(function () { (0, eval)('nope'); }),
                         t(function () { Function('nope', ''); }), t(function () { new Function('return nope'); }),
                         eval(5));
                  r.join('|')";
    let text = cx.eval_script(source, realm).ok().map(|v| cx.to_rust_string(v));
    assert_eq!(
        text,
        Some(Ok("2|3|EvalError: refused (direct)|EvalError: refused (other)|EvalError: refused (other)|EvalError: refused (other)|5"
            .to_string()))
    );
}

#[test]
fn the_host_hands_bytes_to_script() {
    let mut agent = Agent::new(Limits::default());
    let mut host = NoHost;
    let mut cx = agent.cx(&mut host);
    let realm = cx.create_realm();
    let global = cx.global_object();
    let Ok(bytes) = cx.new_uint8_array_from(vec![7, 8, 9]) else {
        panic!("no array");
    };
    cx.define_value(global, "u", Value::object(bytes), ATTR_HIDDEN);
    let Ok(buffer) = cx.new_array_buffer_from(vec![1; 10]) else {
        panic!("no buffer");
    };
    cx.define_value(global, "b", Value::object(buffer), ATTR_HIDDEN);
    let source = "[u.length, u[2], u instanceof Uint8Array, u.buffer.byteLength, b instanceof ArrayBuffer,
                   b.byteLength, new Uint8Array(b)[9]].join()";
    let text = cx.eval_script(source, realm).ok().map(|v| cx.to_rust_string(v));
    assert_eq!(text, Some(Ok("3,9,true,3,true,10,1".to_string())));
    assert_eq!(cx.buffer_bytes(Value::object(bytes)), Some(vec![7, 8, 9]));
}

#[test]
fn compiled_scripts_are_shared_between_agents() {
    let Ok(script) = compile_script("var n = (typeof n == 'number' ? n : 0) + 1; n") else {
        panic!("does not compile");
    };
    let script = std::sync::Arc::new(script);
    let workers: Vec<_> = (0..4)
        .map(|_| {
            let script = std::sync::Arc::clone(&script);
            std::thread::spawn(move || {
                let mut agent = Agent::new(Limits::default());
                let mut host = NoHost;
                let mut cx = agent.cx(&mut host);
                let realm = cx.create_realm();
                let mut last = String::new();
                for _ in 0..3 {
                    last = match cx.run_script(&script, realm) {
                        Ok(value) => cx.to_rust_string(value).unwrap_or_default(),
                        Err(_) => "failed".to_string(),
                    };
                }
                last
            })
        })
        .collect();
    for worker in workers {
        assert_eq!(worker.join().ok().as_deref(), Some("3"));
    }
}

#[test]
fn date_uses_host_clock_and_timezone() {
    struct FixedClockHost {
        now: f64,
        offset_ms: f64,
        name: &'static str,
    }
    impl Host for FixedClockHost {
        fn as_any(&mut self) -> &mut dyn Any {
            self
        }
        fn now_ms(&self) -> f64 {
            self.now
        }
        fn timezone_offset_ms(&self, _utc_ms: f64) -> f64 {
            self.offset_ms
        }
        fn timezone_name(&self, _utc_ms: f64) -> Option<String> {
            Some(self.name.to_string())
        }
    }

    // 2025-03-15T10:20:30.000Z in UTC+05:30 -> 15:50:30 local.
    let mut host = FixedClockHost {
        now: 1_742_034_030_000.0,
        offset_ms: 5.5 * 3_600_000.0,
        name: "India Standard Time",
    };
    let mut agent = Agent::new(Limits::default());
    let mut cx = agent.cx(&mut host);
    let realm = cx.create_realm();
    let src = "var d = new Date(); var l = new Date(2025, 2, 15, 15, 50, 30); [Date.now(), d.getTimezoneOffset(), d.getHours(), d.getMinutes(), d.toString(), Date() === d.toString(), l.getTime() === d.getTime()].join('|')";
    let got = cx
        .eval_script(src, realm)
        .ok()
        .map(|v| cx.to_rust_string(v));
    assert_eq!(
        got,
        Some(Ok(
            "1742034030000|-330|15|50|Sat Mar 15 2025 15:50:30 GMT+0530 (India Standard Time)|true|true"
                .to_string()
        ))
    );
}

#[test]
fn collections_map_set_weak_and_es2025_methods() {
    let cases = [
        // Map: SameValueZero, -0 canonicalisation, BigInt vs Number, live iteration + compaction
        (
            "var m = new Map([[-0, 'zero'], [NaN, 'nan'], [1, 'num'], [1n, 'big'], ['ab', 's1']]);
             m.set('a' + 'b', 's2');
             [Object.is([...m.keys()][0], +0), m.get(-0), m.get(0/0), m.get(1), m.get(1n), m.get('ab'), m.size,
              Map.prototype[Symbol.iterator] === Map.prototype.entries].join(',')",
            "true,zero,nan,num,big,s2,5,true",
        ),
        // Map: live iteration across delete, re-add, clear + re-add, and compaction
        (
            "var m = new Map();
             for (var i = 0; i < 40; i++) m.set(i, i);
             var it = m.keys();
             var first = it.next().value;
             for (var i = 1; i < 38; i++) m.delete(i);
             var second = it.next().value;
             m.clear();
             m.set(99, 'x');
             var third = it.next().value;
             var fourth = it.next().done;
             var seen = [];
             var m2 = new Map([[1, 'a'], [2, 'b']]);
             m2.forEach(function (v, k) {
               seen.push(k + ':' + v);
               if (v === 'a') { m2.delete(1); m2.set(1, 'a2'); m2.delete(2); }
             });
             [first, second, third, fourth, seen.join('|')].join(',')",
            "0,38,99,true,1:a|1:a2",
        ),
        // Map.groupBy & getOrInsert / getOrInsertComputed & subclassing
        (
            "var g = Map.groupBy([1, 2, 3, 4], function (x) { return x % 2 === 0 ? -0 : 'odd'; });
             var k0 = [...g.keys()][0];
             var k1 = [...g.keys()][1];
             var m = new Map();
             var a = m.getOrInsert(-0, 10);
             var b = m.getOrInsert(0, 20);
             var c = m.getOrInsertComputed('k', function (k) { m.set(k, 1); return 42; });
             class SubMap extends Map {}
             var sm = new SubMap([['x', 7]]);
             [k0, Object.is(k1, +0), g.get(0).join('+'), a, b, c, m.get('k'), sm instanceof SubMap, sm.get('x')].join(',')",
            "odd,true,2+4,10,10,42,42,true,7",
        ),
        // Set: core + ES2025 Set methods + custom set-like with Infinity size and iterator close
        (
            "var s1 = new Set([1, 2, 3, -0]);
             var s2 = new Set([2, 3, 4]);
             var closed = false;
             var like = {
               size: 2,
               has: function (x) { return x === 2 || x === 9; },
               keys: function () {
                 var i = 0, vals = [2, 9];
                 return {
                   next: function () { return i < vals.length ? { value: vals[i++], done: false } : { value: undefined, done: true }; },
                   return: function () { closed = true; return { value: undefined, done: true }; }
                 };
               }
             };
             var inf = { size: Infinity, has: function (x) { return x === 1 || x === 2; }, keys: function () { throw new Error('should not call'); } };
             [Set.prototype.keys === Set.prototype.values,
              Set.prototype[Symbol.iterator] === Set.prototype.values,
              Object.is([...s1][3], +0),
              [...s1.union(s2)].join('+'),
              [...s1.intersection(inf)].join('+'),
              [...s1.difference(s2)].join('+'),
              [...s1.symmetricDifference(s2)].join('+'),
              s1.isSubsetOf(new Set([0, 1, 2, 3, 4])),
              s1.isSupersetOf(like),
              closed,
              s1.isDisjointFrom(new Set([9, 10]))].join(',')",
            "true,true,true,1+2+3+0+4,1+2,1+0,1+0+4,true,false,true,true",
        ),
        // WeakMap & WeakSet: objects, non-registered symbols, well-known symbols, reject Symbol.for
        (
            "var wm = new WeakMap(), ws = new WeakSet();
             var o = {}, s = Symbol('local'), reg = Symbol.for('global');
             wm.set(o, 1).set(s, 2).set(Symbol.iterator, 3);
             ws.add(o).add(s).add(Symbol.iterator);
             var err1 = false, err2 = false;
             try { wm.set(reg, 4); } catch (e) { err1 = e instanceof TypeError; }
             try { ws.add(reg); } catch (e) { err2 = e instanceof TypeError; }
             [wm.get(o), wm.get(s), wm.get(Symbol.iterator), wm.has(reg), wm.get(reg) === undefined,
              ws.has(o), ws.has(s), ws.has(Symbol.iterator), ws.has(reg), err1, err2].join(',')",
            "1,2,3,false,true,true,true,true,false,true,true",
        ),
    ];
    for (source, expected) in cases {
        assert_eq!(run(source), expected, "{source}");
        assert_eq!(
            run_with(source, Limits::default(), true),
            expected,
            "stressed: {source}"
        );
    }
}

#[test]
fn weak_collections_ephemeron_gc_reclamation() {
    let limits = Limits {
        heap_bytes: 6 << 20,
        ..Limits::default()
    };
    let mut agent = Agent::new(limits);
    let mut host = NoHost;
    let realm = agent.cx(&mut host).create_realm();

    // Create live WeakMap/WeakSet, transitive ephemeron chain (k1 -> k2 -> payload),
    // and well-known symbol entry, then churn 40,000 unreachable key<->value cycles
    // and non-registered symbol cycles under a tight 6 MiB heap limit.
    let setup = "
        var wm1 = new WeakMap();
        var wm2 = new WeakMap();
        var ws = new WeakSet();
        var k1 = { id: 'k1' };
        var symLive = Symbol('live');
        (function () {
            var k2 = { id: 'k2' };
            var payload = { secret: 'survived-ephemeron' };
            wm1.set(k1, k2);
            wm2.set(k2, payload);
            wm1.set(symLive, { tag: 'sym-survived' });
            wm1.set(Symbol.iterator, { tag: 'wk-survived' });
            ws.add(k1);
            ws.add(symLive);
        })();
        for (var i = 0; i < 40000; i++) {
            var dk = { n: i };
            var dv = { back: dk, pad: 'payload-' + i };
            wm1.set(dk, dv);
            ws.add(dk);
            var ds = Symbol('dead-' + i);
            wm1.set(ds, { back: ds, pad: 'sym-' + i });
            ws.add(ds);
        }
        'setup-ok'
    ";
    let res = agent.cx(&mut host).eval_script(setup, realm);
    assert!(res.is_ok(), "weak collection churn failed: {res:?}");

    // Explicitly collect and verify heap stays well below 6 MiB and live transitive entries survived.
    agent.cx(&mut host).collect();
    assert!(
        agent.heap_bytes() < 4_000_000,
        "weak entries were not reclaimed: {} bytes held",
        agent.heap_bytes()
    );
    assert!(agent.collections() > 0);

    let check = "
        var k2 = wm1.get(k1);
        var payload = wm2.get(k2);
        [k2.id, payload.secret, wm1.get(symLive).tag, wm1.get(Symbol.iterator).tag,
         ws.has(k1), ws.has(symLive)].join('|')
    ";
    let mut cx = agent.cx(&mut host);
    let got = cx
        .eval_script(check, realm)
        .ok()
        .map(|v| cx.to_rust_string(v));
    assert_eq!(
        got,
        Some(Ok(
            "k2|survived-ephemeron|sym-survived|wk-survived|true|true".to_string()
        ))
    );
}

#[test]
fn proxy_traps_invariants_and_reflect() {
    let cases = [
        // Proxy constructor metadata & basic traps
        (
            "var noNew = false; try { Proxy({}, {}); } catch (e) { noNew = e instanceof TypeError; }
             var log = [];
             var target = { a: 1, b: 2 };
             var p = new Proxy(target, {
               get(t, k, r) { log.push('get:' + String(k) + ':' + (r === p)); return Reflect.get(t, k, r); },
               set(t, k, v, r) { log.push('set:' + String(k) + '=' + v); return Reflect.set(t, k, v, r); },
               has(t, k) { log.push('has:' + String(k)); return Reflect.has(t, k); },
               deleteProperty(t, k) { log.push('del:' + String(k)); return Reflect.deleteProperty(t, k); },
               ownKeys(t) { log.push('keys'); return Reflect.ownKeys(t); },
               getOwnPropertyDescriptor(t, k) { log.push('gopd:' + String(k)); return Reflect.getOwnPropertyDescriptor(t, k); },
               defineProperty(t, k, d) { log.push('def:' + String(k)); return Reflect.defineProperty(t, k, d); },
               getPrototypeOf(t) { log.push('gpo'); return Reflect.getPrototypeOf(t); },
               setPrototypeOf(t, pr) { log.push('spo'); return Reflect.setPrototypeOf(t, pr); },
               isExtensible(t) { log.push('ext'); return Reflect.isExtensible(t); },
               preventExtensions(t) { log.push('pext'); return Reflect.preventExtensions(t); },
             });
             var v = p.a;
             p.c = 3;
             var h = 'b' in p;
             delete p.b;
             var ks = Object.keys(p);
             Object.getPrototypeOf(p);
             Object.setPrototypeOf(p, null);
             var e1 = Object.isExtensible(p);
             Object.preventExtensions(p);
             var e2 = Object.isExtensible(p);
             [noNew, Proxy.hasOwnProperty('prototype'), Proxy.length, Proxy.name, v, h, ks.join('+'), e1, e2, log.join('|')].join(';')",
            "true;false;2;Proxy;1;true;a+c;true;false;get:a:true|set:c=3|gopd:c|def:c|has:b|del:b|keys|gopd:a|gopd:c|gpo|spo|ext|pext|ext",
        ),
        // Callable/constructible proxy, revocation, typeof, IsArray, toString
        (
            "function Base(x) { this.x = x; }
             var r1 = Proxy.revocable(Base, {
               apply(t, th, a) { return a[0] * 10; },
               construct(t, a, nt) { return { made: a[0], same: nt === r1.proxy }; }
             });
             var callRes = r1.proxy(4);
             var newRes = new r1.proxy(5);
             var ts1 = Object.prototype.toString.call(r1.proxy);
             var fts = typeof Function.prototype.toString.call(r1.proxy);
             r1.revoke();
             r1.revoke();
             var callErr = false, newErr = false, arrErr = false, tsErr = false;
             try { r1.proxy(); } catch (e) { callErr = e instanceof TypeError; }
             try { new r1.proxy(); } catch (e) { newErr = e instanceof TypeError; }
             try { Array.isArray(r1.proxy); } catch (e) { arrErr = e instanceof TypeError; }
             try { Object.prototype.toString.call(r1.proxy); } catch (e) { tsErr = e instanceof TypeError; }
             var wrapped = new Proxy(r1.proxy, {});
             var arrProxy = new Proxy([1, 2], {});
             var nonCallFts = false;
             try { Function.prototype.toString.call(arrProxy); } catch (e) { nonCallFts = e instanceof TypeError; }
             [callRes, newRes.made, newRes.same, ts1, fts, typeof r1.proxy, typeof wrapped,
              callErr, newErr, arrErr, tsErr, Array.isArray(arrProxy),
              Object.prototype.toString.call(arrProxy), nonCallFts].join(',')",
            "40,5,true,[object Function],string,function,function,true,true,true,true,true,[object Array],true",
        ),
        // for..in and with() with Proxy
        (
            "var proto = new Proxy({ a: 1, b: 2 }, {
               ownKeys() { return ['b', 'a']; }
             });
             var obj = Object.create(proto);
             Object.defineProperty(obj, 'a', { value: 9, enumerable: false });
             obj.c = 3;
             var seen = [];
             for (var k in obj) seen.push(k);
             var wlog = [];
             var wp = new Proxy({ x: 10 }, {
               has(t, k) { wlog.push('has:' + String(k)); return Reflect.has(t, k); },
               get(t, k, r) { wlog.push('get:' + String(k)); return Reflect.get(t, k, r); },
               set(t, k, v, r) { wlog.push('set:' + String(k)); return Reflect.set(t, k, v, r); }
             });
             with (wp) { x += 5; }
             [seen.join('+'), wp.x, wlog.slice(0, 5).join('|')].join(';')",
            "c+b;15;has:x|get:Symbol(Symbol.unscopables)|has:x|get:x|has:x",
        ),
        // Revoking inside trap getter still finishes using captured target/handler
        (
            "var rev;
             var target = { k: 42 };
             var handler = { get get() { rev.revoke(); return undefined; } };
             rev = Proxy.revocable(target, handler);
             var v = rev.proxy.k;
             var afterErr = false;
             try { rev.proxy.k; } catch (e) { afterErr = e instanceof TypeError; }
             v + ',' + afterErr",
            "42,true",
        ),
    ];
    for (source, expected) in cases {
        assert_eq!(run(source), expected, "{source}");
        assert_eq!(
            run_with(source, Limits::default(), true),
            expected,
            "stressed: {source}"
        );
    }
}

#[test]
fn proxy_deep_chains_and_revocation_gc() {
    // 10,000 nested proxies must throw catchable RangeError (never stack overflow),
    // and Array.isArray iteratively unwraps 10,000 proxies without overflowing.
    let deep = "
        var p = [];
        for (var i = 0; i < 10000; i++) p = new Proxy(p, {});
        var isArr = Array.isArray(p);
        var fp = function () { return 1; };
        for (var i = 0; i < 10000; i++) fp = new Proxy(fp, {});
        function catchName(fn) { try { fn(); return 'ok'; } catch (e) { return e.name; } }
        [
          isArr,
          catchName(function () { return p.x; }),
          catchName(function () { p.x = 1; }),
          catchName(function () { return 'x' in p; }),
          catchName(function () { delete p.x; }),
          catchName(function () { Object.keys(p); }),
          catchName(function () { Object.getPrototypeOf(p); }),
          catchName(function () { fp(); }),
          catchName(function () { new fp(); })
        ].join(',')
    ";
    assert_eq!(
        run(deep),
        "true,RangeError,RangeError,RangeError,RangeError,RangeError,RangeError,RangeError,RangeError"
    );

    // Revoking proxies allows their targets and handlers to be reclaimed by GC.
    let limits = Limits {
        heap_bytes: 6 << 20,
        ..Limits::default()
    };
    let mut agent = Agent::new(limits);
    let mut host = NoHost;
    let realm = agent.cx(&mut host).create_realm();
    let gc_script = "
        var kept = [];
        for (var i = 0; i < 2000; i++) {
            var bigTarget = { data: 'x'.repeat(2048) + i };
            var bigHandler = { pad: 'y'.repeat(2048) + i };
            var r = Proxy.revocable(bigTarget, bigHandler);
            r.revoke();
            kept.push(r.proxy);
        }
        kept.length
    ";
    let res = agent.cx(&mut host).eval_script(gc_script, realm);
    assert!(res.is_ok(), "revocation GC test failed: {res:?}");
    agent.cx(&mut host).collect();
    assert!(
        agent.heap_bytes() < 2_000_000,
        "revoked proxy targets/handlers were not reclaimed: {} bytes held",
        agent.heap_bytes()
    );
}

#[test]
fn iterator_constructor_helpers_and_concat() {
    let cases = [
        // Iterator abstract constructor, subclassing, constructor & @@toStringTag accessors
        (
            "var noNew = false, directNew = false, protoAssign = false, tagAssign = false;
             try { Iterator(); } catch (e) { noNew = e instanceof TypeError; }
             try { new Iterator(); } catch (e) { directNew = e instanceof TypeError; }
             try { Iterator.prototype.constructor = 1; } catch (e) { protoAssign = e instanceof TypeError; }
             try { Iterator.prototype[Symbol.toStringTag] = 'X'; } catch (e) { tagAssign = e instanceof TypeError; }
             class SubIter extends Iterator {
               constructor(n) { super(); this.n = n; this.i = 0; }
               next() { return this.i < this.n ? { value: this.i++, done: false } : { value: undefined, done: true }; }
             }
             var sub = new SubIter(3);
             var custom = Object.create(Iterator.prototype);
             custom.constructor = 42;
             custom[Symbol.toStringTag] = 'CustomIter';
             [noNew, directNew, protoAssign, tagAssign,
              sub instanceof SubIter, sub instanceof Iterator,
              sub.toArray().join('+'),
              Iterator.prototype.constructor === Iterator,
              Object.prototype.toString.call(Iterator.prototype),
              custom.constructor, Object.prototype.toString.call(custom)].join(',')",
            "true,true,true,true,true,true,0+1+2,true,[object Iterator],42,[object CustomIter]",
        ),
        // Iterator.from: strings, plain iterator, iterable, passthrough, primitive rejection, wrapper return()
        (
            "var closed = 0;
             var plain = { i: 0, next() { return this.i < 2 ? { value: this.i++ * 10, done: false } : { value: undefined, done: true }; }, return() { closed++; return { value: 'bye', done: true }; } };
             var w = Iterator.from(plain);
             var first = w.next().value;
             var ret = w.return();
             var gen = (function* () { yield 7; })();
             var same = Iterator.from(gen) === gen;
             var noPrim = false;
             try { Iterator.from(123); } catch (e) { noPrim = e instanceof TypeError; }
             var strArr = Iterator.from('ab').toArray().join('+');
             [first, ret.value, closed, same, noPrim, strArr, w instanceof Iterator].join(',')",
            "0,bye,1,true,true,a+b,true",
        ),
        // Lazy helpers: map, filter, take, drop, flatMap + counters + drop skips .value + flatMap rejects strings
        (
            "var droppedValueRead = false;
             var src = {
               __proto__: Iterator.prototype,
               i: 0,
               next() {
                 var cur = this.i++;
                 if (cur >= 4) return { value: undefined, done: true };
                 if (cur === 0) return { done: false, get value() { droppedValueRead = true; return 0; } };
                 return { done: false, value: cur };
               }
             };
             var chain = src.drop(1).map((v, i) => v * 10 + i).filter((v, i) => i !== 1).take(2).toArray();
             var flat = [1, 2, 3].values().flatMap((v, i) => [v, v + i]).toArray();
             var strReject = false;
             try { [1].values().flatMap(() => 'nope').next(); } catch (e) { strReject = e instanceof TypeError; }
             var tag = Object.prototype.toString.call([1].values().map(x => x));
             [droppedValueRead, chain.join('+'), flat.join('+'), strReject, tag].join(',')",
            "false,10+32,1+1+2+3+3+5,true,[object Iterator Helper]",
        ),
        // Eager consumers: reduce (with & without initialValue), forEach, some, every, find + early close
        (
            "var log = [];
             function make(arr) {
               var i = 0;
               return {
                 __proto__: Iterator.prototype,
                 next() { return i < arr.length ? { value: arr[i++], done: false } : { value: undefined, done: true }; },
                 return() { log.push('close'); return { value: undefined, done: true }; }
               };
             }
             var r1 = make([2, 3, 4]).reduce((a, v, i) => a + v * i);
             var r2 = make([2, 3, 4]).reduce((a, v, i) => a + v * (i + 1), 10);
             var fe = [];
             make(['a', 'b']).forEach((v, i) => fe.push(i + ':' + v));
             var s1 = make([1, 2, 3]).some(v => v === 2);
             var e1 = make([2, 4, 5, 6]).every(v => v % 2 === 0);
             var f1 = make([1, 5, 9]).find(v => v > 3);
             var emptyErr = false;
             try { [].values().reduce((a, b) => a + b); } catch (e) { emptyErr = e instanceof TypeError; }
             [r1, r2, fe.join('|'), s1, e1, f1, log.length, emptyErr].join(',')",
            "13,30,0:a|1:b,true,false,5,3,true",
        ),
        // Iterator.concat: eager validation, lazy open, close forwarding, rejects string primitives
        (
            "var events = [];
             function makeIterable(name, vals) {
               return {
                 [Symbol.iterator]() {
                   events.push('open:' + name);
                   var i = 0;
                   return {
                     next() { return i < vals.length ? { value: vals[i++], done: false } : { value: undefined, done: true }; },
                     return() { events.push('close:' + name); return { value: undefined, done: true }; }
                   };
                 }
               };
             }
             var c1 = Iterator.concat(makeIterable('a', [1, 2]), makeIterable('b', [3]));
             var v1 = c1.next().value;
             c1.return();
             c1.return();
             var c2 = Iterator.concat(makeIterable('never', [9]));
             c2.return();
             var strPrimErr = false;
             try { Iterator.concat('abc'); } catch (e) { strPrimErr = e instanceof TypeError; }
             var strObj = Iterator.concat(new String('hi'), [1]).toArray().join('+');
             [v1, events.join('|'), strPrimErr, strObj].join(',')",
            "1,open:a|close:a,true,h+i+1",
        ),
        // Re-entrancy TypeError, abrupt-close ordering, take(0) close, flatMap inner+outer close
        (
            "var log = [];
             var closable = {
               __proto__: Iterator.prototype,
               get next() { log.push('next'); return () => ({ value: 1, done: false }); },
               return() { log.push('close'); return {}; }
             };
             var badMap = false, badTake = false;
             try { closable.map(123); } catch (e) { badMap = e instanceof TypeError; }
             try { closable.take(-1); } catch (e) { badTake = e instanceof RangeError; }
             var reent = false;
             var h;
             h = [1, 2].values().map(() => { h.next(); });
             try { h.next(); } catch (e) { reent = e instanceof TypeError; }
             var afterThrow = h.next().done;
             var fmLog = [];
             var fmOuter = {
               __proto__: Iterator.prototype,
               next() { return { value: 1, done: false }; },
               return() { fmLog.push('outer'); return {}; }
             };
             var fm = fmOuter.flatMap(() => ({
               next() { return { value: 99, done: false }; },
               return() { fmLog.push('inner'); return {}; }
             }));
             var fmVal = fm.next().value;
             fm.return();
             var t0Closed = false;
             var t0 = { __proto__: Iterator.prototype, next() { return { value: 1, done: false }; }, return() { t0Closed = true; return {}; } }.take(0);
             var t0Res = t0.next().done;
             [badMap, badTake, log.join('|'), reent, afterThrow, fmVal, fmLog.join('|'), t0Res, t0Closed].join(',')",
            "true,true,close|close,true,true,99,inner|outer,true,true",
        ),
    ];
    for (source, expected) in cases {
        assert_eq!(run(source), expected, "{source}");
        assert_eq!(
            run_with(source, Limits::default(), true),
            expected,
            "stressed: {source}"
        );
    }
}

#[test]
fn iterator_hostile_infinite_and_gc_reclamation() {
    // Hostile infinite iterators must stop cleanly on budget or heap cap, never hang or panic.
    let budget_limits = Limits {
        budget: Some(50_000),
        ..Limits::default()
    };
    let infinite_cases = [
        "var inf = { __proto__: Iterator.prototype, next() { return { value: 1, done: false }; } }; inf.filter(() => false).next()",
        "var inf = { __proto__: Iterator.prototype, next() { return { value: 1, done: false }; } }; inf.drop(Infinity).next()",
        "var inf = { __proto__: Iterator.prototype, next() { return { value: 1, done: false }; } }; inf.flatMap(() => []).next()",
        "var inf = { __proto__: Iterator.prototype, next() { return { value: 1, done: false }; } }; inf.forEach(() => {})",
        "var inf = { __proto__: Iterator.prototype, next() { return { value: 1, done: false }; } }; inf.some(() => false)",
        "var inf = { __proto__: Iterator.prototype, next() { return { value: 1, done: false }; } }; inf.every(() => true)",
        "var inf = { __proto__: Iterator.prototype, next() { return { value: 1, done: false }; } }; inf.find(() => false)",
        "var inf = { __proto__: Iterator.prototype, next() { return { value: 1, done: false }; } }; inf.reduce((a, b) => a + b, 0)",
        "var inf = { __proto__: Iterator.prototype, next() { return { value: 1, done: false }; } }; inf.toArray()",
    ];
    for source in infinite_cases {
        assert_eq!(
            run_with(source, budget_limits.clone(), false),
            "!!execution budget exhausted",
            "{source}"
        );
    }

    // `toArray()` on an infinite iterator under a tight heap limit stops cleanly with OOM.
    let heap_limits = Limits {
        heap_bytes: 4 << 20,
        ..Limits::default()
    };
    let oom = run_with(
        "var inf = { __proto__: Iterator.prototype, next() { return { value: 1, done: false }; } }; inf.toArray()",
        heap_limits,
        false,
    );
    assert_eq!(oom, "!!heap limit exceeded");

    // Completed IteratorHelper objects release their underlying iterators and closures for GC.
    let gc_limits = Limits {
        heap_bytes: 6 << 20,
        ..Limits::default()
    };
    let mut agent = Agent::new(gc_limits);
    let mut host = NoHost;
    let realm = agent.cx(&mut host).create_realm();
    let gc_script = "
        var kept = [];
        for (var i = 0; i < 2000; i++) {
            var big = 'x'.repeat(2048) + i;
            var h = [1].values().map(v => v + big.length);
            h.return();
            kept.push(h);
        }
        kept.length
    ";
    let res = agent.cx(&mut host).eval_script(gc_script, realm);
    assert!(res.is_ok(), "iterator helper GC test failed: {res:?}");
    agent.cx(&mut host).collect();
    assert!(
        agent.heap_bytes() < 2_000_000,
        "completed iterator helpers retained underlying state: {} bytes held",
        agent.heap_bytes()
    );
}

/// Runs `source`, then the jobs it queued, then `result` (an expression
/// that reads what the jobs left), in one agent and realm.
fn run_jobs_with(source: &str, result: &str, stress: bool) -> String {
    let mut agent = Agent::new(Limits::default());
    agent.set_gc_stress(stress);
    let mut host = NoHost;
    let mut cx = agent.cx(&mut host);
    let realm = cx.create_realm();
    let outcome = cx
        .eval_script(source, realm)
        .and_then(|_| cx.run_jobs())
        .and_then(|()| cx.eval_script(result, realm));
    match outcome {
        Ok(value) => cx.to_rust_string(value).unwrap_or_default(),
        Err(Failure::Thrown(value)) => {
            let (name, message) = cx.describe_exception(value);
            format!("!{name}: {message}")
        }
        Err(Failure::Terminated(why)) => format!("!!{why}"),
    }
}

#[test]
fn promises_jobs_and_async_functions() {
    let cases = [
        // Reaction order: synchronous code first, then jobs oldest first.
        (
            "var log = [];
             Promise.resolve(1).then(function (v) { log.push('a' + v); });
             Promise.reject(2).catch(function (v) { log.push('b' + v); });
             new Promise(function (r) { log.push('exec'); r(3); }).then(function (v) { log.push('c' + v); });
             log.push('sync');",
            "log.join(',')",
            "exec,sync,a1,b2,c3",
        ),
        // Combinators, withResolvers, try, AggregateError.
        (
            "var log = [];
             Promise.all([1, Promise.resolve(2), { then: function (r) { r(3); } }]).then(function (v) { log.push('all:' + v); });
             Promise.allSettled([Promise.reject('x'), 4]).then(function (v) { log.push('settled:' + v.map(function (e) { return e.status + '=' + (e.value || e.reason); })); });
             Promise.any([Promise.reject('e1'), Promise.reject('e2')]).catch(function (e) { log.push('any:' + e.constructor.name + ':' + e.errors); });
             Promise.race([new Promise(function () {}), Promise.resolve('fast')]).then(function (v) { log.push('race:' + v); });
             var w = Promise.withResolvers(); w.reject('no'); w.promise.catch(function (v) { log.push('wr:' + v); });
             Promise.try(function () { throw 'thrown'; }).catch(function (v) { log.push('try:' + v); });",
            "log.sort().join(' ')",
            "all:1,2,3 any:AggregateError:e1,e2 race:fast settled:rejected=x,fulfilled=4 try:thrown wr:no",
        ),
        // Async functions: interleaving, exceptions, finally, methods, arrows.
        (
            "var log = [];
             async function f(x) { log.push('f1'); var y = await x; log.push('f2:' + y); return y + 1; }
             async function g() { try { await Promise.reject(new Error('boom')); } catch (e) { return e.message; } }
             async function h() { try { return 'h'; } finally { log.push('fin'); } }
             class K { async m() { return this instanceof K; } static async s() { return await 's'; } }
             var arrow = async (a) => a + await 1;
             f(1).then(function (v) { log.push('f:' + v); });
             log.push('after');
             g().then(function (v) { log.push('g:' + v); });
             h().then(function (v) { log.push('h:' + v); });
             new K().m().then(function (v) { log.push('m:' + v); });
             K.s().then(function (v) { log.push('s:' + v); });
             arrow(41).then(function (v) { log.push('arrow:' + v); });",
            "log.join(',')",
            "f1,after,fin,f2:1,h:h,m:true,f:2,g:boom,s:s,arrow:42",
        ),
        // Parameter errors reject; the promise is an instance of Promise;
        // AsyncFunction; deep chains of awaits do not use the native stack.
        (
            "var log = [];
             async function p(a = (function () { throw new TypeError('param'); })()) {}
             var promise = p();
             log.push(promise instanceof Promise);
             promise.catch(function (e) { log.push(e.message); });
             var AF = Object.getPrototypeOf(async function () {}).constructor;
             log.push(AF.name, Object.prototype.toString.call(AF.prototype), (async function () {}).hasOwnProperty('prototype'));
             AF('a', 'return await a * 2')(21).then(function (v) { log.push(v); });
             async function deep(n) { return n ? await deep(n - 1) + 1 : 0; }
             deep(3000).then(function (v) { log.push('deep:' + v); });",
            "log.join(',')",
            "true,AsyncFunction,[object AsyncFunction],false,param,42,deep:3000",
        ),
        // Array.fromAsync over async iterables, sync iterables and array-likes.
        (
            "var log = [];
             var asyncIterable = { [Symbol.asyncIterator]() { var i = 0; return { next() { i++; return Promise.resolve({ value: i, done: i > 3 }); } }; } };
             Array.fromAsync(asyncIterable).then(function (a) { log.push('async:' + a); });
             Array.fromAsync([Promise.resolve('a'), 'b'], function (x, i) { return x + i; }).then(function (a) { log.push('sync:' + a); });
             Array.fromAsync({ length: 2, 0: 1, 1: Promise.resolve(2) }).then(function (a) { log.push('like:' + a); });
             Array.fromAsync(null).catch(function (e) { log.push('null:' + (e instanceof TypeError)); });",
            "log.sort().join(' ')",
            "async:1,2,3 like:1,2 null:true sync:a0,b1",
        ),
        // A job that queues jobs without end is stopped by nothing but the
        // budget; one that throws is reported.
        (
            "var log = [];
             queueLater = function (n) { if (n) Promise.resolve().then(function () { queueLater(n - 1); }); else log.push('done'); };
             queueLater(10000);",
            "log.join(',')",
            "done",
        ),
    ];
    for (source, result, expected) in cases {
        assert_eq!(run_jobs_with(source, result, false), expected, "{source}");
        assert_eq!(run_jobs_with(source, result, true), expected, "stressed: {source}");
    }
}

#[test]
fn job_queue_limits() {
    // An endless chain of jobs is stopped by the budget and the queue is
    // emptied; an exception escaping a job is reported to the host.
    let mut agent = Agent::new(Limits {
        budget: Some(200_000),
        ..Limits::default()
    });
    let mut host = NoHost;
    let mut cx = agent.cx(&mut host);
    let realm = cx.create_realm();
    assert!(
        cx.eval_script("function again() { Promise.resolve().then(again); } again();", realm)
            .is_ok()
    );
    match cx.run_jobs() {
        Err(Failure::Terminated(Termination::Budget)) => {}
        other => panic!("expected the budget to stop the jobs: {other:?}"),
    }
    assert!(!cx.has_pending_jobs());
}

/// Modules from memory: a key is the specifier itself.
struct MemoryModules {
    files: Vec<(&'static str, &'static str)>,
    log: Vec<String>,
}

impl Host for MemoryModules {
    fn as_any(&mut self) -> &mut dyn Any {
        self
    }
    fn resolve_module(&mut self, _referrer: Option<&str>, specifier: &str) -> Result<String, String> {
        Ok(specifier.to_string())
    }
    fn fetch_module(&mut self, key: &str) -> Result<String, String> {
        self.files
            .iter()
            .find(|(name, _)| *name == key)
            .map(|(_, source)| source.to_string())
            .ok_or_else(|| format!("no module {key}"))
    }
    fn import_meta_properties(&mut self, key: &str) -> Vec<(String, String)> {
        vec![("url".to_string(), format!("mem:{key}"))]
    }
}

fn log(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let text = cx.to_rust_string(args.get(cx, 0))?;
    if let Some(host) = cx.host.as_any().downcast_mut::<MemoryModules>() {
        host.log.push(text);
    }
    Ok(Value::UNDEFINED)
}

static LOG: NativeSpec = NativeSpec::function("log", 1, log);

/// Runs the module `main` of `files`; the log, then `!message` if the
/// evaluation failed.
fn run_module(files: &[(&'static str, &'static str)], stress: bool) -> Vec<String> {
    let mut agent = Agent::new(Limits::default());
    agent.set_gc_stress(stress);
    let mut host = MemoryModules {
        files: files.to_vec(),
        log: Vec::new(),
    };
    let mut outcome = None;
    {
        let mut cx = agent.cx(&mut host);
        let realm = cx.create_realm();
        let global = cx.global_object();
        let log = cx.native_function(&LOG);
        cx.define_value(global, "log", Value::object(log), ATTR_HIDDEN);
        let source = files.iter().find(|f| f.0 == "main").map_or("", |f| f.1);
        let script = feather_js::compile_module(source).expect("main compiles");
        let result = cx
            .load_module("main", &script, realm)
            .and_then(|m| cx.evaluate_module(m))
            .and_then(|promise| cx.run_jobs().map(|()| promise));
        match result {
            Ok(promise) => {
                if let Some(Err(reason)) = cx.promise_settled(promise) {
                    outcome = Some(format!("!{}", cx.describe_exception(reason).1));
                }
            }
            Err(Failure::Thrown(value)) => outcome = Some(format!("!{}", cx.describe_exception(value).1)),
            Err(Failure::Terminated(why)) => outcome = Some(format!("!!{why}")),
        }
    }
    let mut log = host.log;
    log.extend(outcome);
    log
}

#[test]
fn modules_link_evaluate_and_share_live_bindings() {
    let files: &[(&str, &str)] = &[
        (
            "main",
            "import { count, bump } from 'counter';\n\
             import * as ns from 'counter';\n\
             import value from 'json' with { type: 'json' };\n\
             log(count); bump(); log(count + ' ' + ns.count);\n\
             log(Object.keys(ns).join());\n\
             log(value.a);\n\
             log(import.meta.url);\n\
             const later = await import('late');\n\
             log(later.default);\n\
             try { count = 1; } catch (e) { log(e.constructor.name); }",
        ),
        (
            "counter",
            "import { first } from 'cycle';\n\
             export let count = 0;\n\
             export function bump() { count++; }\n\
             log('counter ' + first());",
        ),
        ("cycle", "import { bump } from 'counter';\nexport function first() { return typeof bump; }\nlog('cycle');"),
        ("json", "{\"a\": [1, 2]}"),
        ("late", "await null; export default 'late ' + typeof Promise;"),
    ];
    let expected = vec![
        "cycle", "counter function", "0", "1 1", "bump,count", "1,2", "mem:main", "late function",
        "TypeError",
    ];
    assert_eq!(run_module(files, false), expected);
    assert_eq!(run_module(files, true), expected);
    // An import that names nothing is an error before anything runs.
    let bad: &[(&str, &str)] = &[("main", "log('no'); import { nope } from 'x';"), ("x", "export {};")];
    let out = run_module(bad, false);
    assert_eq!(out.len(), 1);
    assert!(out[0].contains("nope"), "{out:?}");
}

#[test]
fn typed_arrays_buffers_and_views() {
    let cases: &[(&str, &str)] = &[
        (
            "var b = new ArrayBuffer(8); var u = new Uint8Array(b); var f = new Float64Array(b); \
             f[0] = 1.5; [u[6], u[7], f.length, u.length].join()",
            "248,63,1,8",
        ),
        (
            "var a = new Int16Array([1, -2, 40000]); a[5] = 7; [a.join(), a[5], 5 in a, a.length].join(';')",
            "1,-2,-25536;;false;3",
        ),
        ("var c = new Uint8ClampedArray([300, -5, 1.5, 2.5]); c.join()", "255,0,2,2"),
        (
            "var r = new ArrayBuffer(4, {maxByteLength: 16}); var t = new Uint32Array(r); \
             r.resize(12); var n1 = t.length; r.resize(2); [n1, t.length, r.byteLength].join()",
            "3,0,2",
        ),
        (
            "var d = new DataView(new ArrayBuffer(16)); d.setBigInt64(0, -2n); d.setFloat16(8, 1/3, true); \
             [d.getBigUint64(0), d.getUint8(7), d.getFloat16(8, true)].join()",
            "18446744073709551614,254,0.333251953125",
        ),
        (
            "var a = new ArrayBuffer(4); var t = new Uint8Array(a); var b = a.transfer(8); \
             [a.detached, a.byteLength, t.length, b.byteLength].join()",
            "true,0,0,8",
        ),
        (
            "var x = new Float32Array([3, 1, NaN, -0, 2]); x.toSorted().join() + ' ' + x.with(0, 9).subarray(0, 2).join()",
            "0,1,2,3,NaN 9,1",
        ),
        (
            "Uint8Array.fromBase64('SGVsbG8=').toHex() + ' ' + Uint8Array.fromHex('48690a').toBase64()",
            "48656c6c6f SGkK",
        ),
        (
            "var s = new Int32Array(new SharedArrayBuffer(8)); Atomics.add(s, 0, 5); \
             [Atomics.compareExchange(s, 0, 5, 9), Atomics.load(s, 0), Atomics.wait(s, 1, 1, 0), Atomics.notify(s, 0)].join()",
            "!TypeError",
        ),
        ("Math.f16round(65520) + ' ' + Math.f16round(1.337)", "Infinity 1.3369140625"),
        // `a = f(a)` with `a` the top register read the callee, not `a`.
        (
            "function f(a) { a = String(a); return a; } function g(a) { a = [5, 6][a]; return a; }              function h(a) { var a = Number(a); return a; } function k(m) { m = new String(m); return m; }              [f(9), g(1), h('7'), k('x')].join()",
            "9,6,7,x",
        ),
    ];
    for &(source, expected) in cases {
        for stress in [false, true] {
            let got = run_with(source, Limits::default(), stress);
            if let Some(name) = expected.strip_prefix('!') {
                assert!(got.starts_with(&format!("!{name}")), "{source}: {got}");
            } else {
                assert_eq!(got, expected, "{source} (stress {stress})");
            }
        }
    }

    // A buffer bigger than the heap limit is a RangeError, not a termination.
    let small = Limits {
        heap_bytes: 4 << 20,
        ..Limits::default()
    };
    let got = run_with(
        "try { new ArrayBuffer(64 * 1024 * 1024); 'no' } catch (e) { e.name }",
        small.clone(),
        false,
    );
    assert_eq!(got, "RangeError");

    // The bytes of dead buffers are counted and freed by the collector.
    let mut agent = Agent::new(small);
    let mut host = NoHost;
    let realm = agent.cx(&mut host).create_realm();
    let res = agent.cx(&mut host).eval_script(
        "for (var i = 0; i < 200; i++) { var t = new Float64Array(16384); t[16383] = i; } t[16383]",
        realm,
    );
    assert!(res.is_ok(), "buffer churn failed: {res:?}");
    agent.cx(&mut host).collect();
    assert!(
        agent.heap_bytes() < 2_000_000,
        "dead buffers were kept: {} bytes held",
        agent.heap_bytes()
    );
}

/// Function bodies are compiled on first call; heads (`length`, `name`,
/// `toString`) answer without a body, and a body made after the
/// lazy-compilation state was dropped is the same.
#[test]
fn functions_are_compiled_when_first_called() {
    let source = r#"
        function outer(a, b) {
            function inner(x) { return x * 2 + a; }
            const arrow = (y, z = 1) => inner(y) + z;
            return arrow(b);
        }
        class Point {
            #x = 1;
            y = this.#x + 1;
            static count = 0;
            constructor(x) { this.#x = x; Point.count++; }
            get x() { return this.#x; }
            sum() { return this.#x + this.y; }
        }
        function* gen(n) { for (let i = 0; i < n; i++) yield i * i; }
        async function later() { return 5; }
        function unused(p, q, r) { return `${p}${q}${r}`; }
        var head = [outer.length, outer.name, unused.length, unused.name, String(unused).length].join();
    "#;
    let Ok(script) = compile_script(source) else {
        panic!("does not compile");
    };
    let code = script.code();
    let total = code.function_count();
    assert!(total > 8, "{total} functions");
    assert_eq!(code.compiled_count(), 1, "only the top level is compiled up front");
    let mut agent = Agent::new(Limits::default());
    let mut host = NoHost;
    let mut cx = agent.cx(&mut host);
    let realm = cx.create_realm();
    let show = |cx: &mut Cx<'_>, r: Result<Value, Failure>| match r {
        Ok(v) => cx.to_rust_string(v).unwrap_or_default(),
        Err(_) => "failed".to_string(),
    };
    let r = cx.run_script(&script, realm);
    assert_eq!(show(&mut cx, r), "undefined");
    // The top level ran the static field initialiser of `Point`.
    let after_run = script.code().compiled_count();
    assert_eq!(after_run, 2);
    let r = cx.eval_script("head", realm);
    assert_eq!(show(&mut cx, r), "2,outer,3,unused,51");
    assert_eq!(script.code().compiled_count(), after_run, "heads need no body");
    let r = cx.eval_script("outer(3, 4)", realm);
    assert_eq!(show(&mut cx, r), "12");
    assert_eq!(script.code().compiled_count(), after_run + 3, "outer, inner and arrow");
    assert_eq!(script.code().compile_state_bytes(), 0, "let go of when the run ended");
    // Drop the state: the next body parses the script again.
    cx.collect();
    assert_eq!(script.code().compile_state_bytes(), 0);
    let r = cx.eval_script(
        "var p = new Point(5); [p.x, p.y, p.sum(), Point.count, [...gen(4)].join('-')].join()",
        realm,
    );
    assert_eq!(show(&mut cx, r), "5,2,7,1,0-1-4-9");
    // That was the third parse (the static field initialiser, `outer`,
    // `Point`): every remaining body was made at once.
    assert_eq!(script.code().compiled_count(), total);
    let r = cx.eval_script("var v; later().then(x => v = x); 0", realm);
    assert_eq!(show(&mut cx, r), "0");
    let _ = cx.run_jobs();
    let r = cx.eval_script("v", realm);
    assert_eq!(show(&mut cx, r), "5");
}

/// Deeply nested functions compile lazily without overflowing the stack.
#[test]
fn deeply_nested_functions_compile_lazily() {
    for depth in [50usize, 400] {
        let mut source = String::new();
        for i in 0..depth {
            source.push_str(&format!("function f{i}() {{ "));
        }
        source.push_str("return 1;");
        for i in (1..depth).rev() {
            source.push_str(&format!(" }} return f{i}() + 1;"));
        }
        source.push_str(" } f0()");
        let r = run(&source);
        assert!(r == depth.to_string() || r.starts_with("!SyntaxError"), "{depth}: {r}");
    }
}

/// `WeakRef`s let go of their targets at a collection once nothing else
/// holds them (and not while the run that made them goes on), and a
/// `FinalizationRegistry` calls its callback for them from the job queue.
#[test]
fn weak_refs_and_finalization_registries() {
    for stress in [false, true] {
        let mut agent = Agent::new(Limits::default());
        agent.set_gc_stress(stress);
        let mut host = NoHost;
        let mut cx = agent.cx(&mut host);
        let realm = cx.create_realm();
        let eval = |cx: &mut Cx<'_>, source: &str| match cx.eval_script(source, realm) {
            Ok(value) => cx.to_rust_string(value).unwrap_or_default(),
            Err(Failure::Thrown(value)) => {
                let (name, message) = cx.describe_exception(value);
                format!("!{name}: {message}")
            }
            Err(Failure::Terminated(why)) => format!("!!{why}"),
        };
        let made = eval(
            &mut cx,
            "var log = []; var kept = {k: 1};
             var registry = new FinalizationRegistry(held => log.push(held));
             var token = {};
             var strong = new WeakRef(kept);
             (function () {
                 var gone = {g: 1};
                 globalThis.weak = new WeakRef(gone);
                 registry.register(gone, 'gone');
                 registry.register({u: 1}, 'unregistered', token);
                 registry.register(kept, 'kept');
             })();
             typeof weak.deref()",
        );
        assert_eq!(made, "object");
        cx.collect();
        let _ = cx.run_jobs();
        let after = eval(
            &mut cx,
            "[typeof weak.deref(), strong.deref() === kept, registry.unregister(token), log.sort().join()].join()",
        );
        assert_eq!(after, "undefined,true,false,gone,unregistered", "stress {stress}");
        let errors = eval(
            &mut cx,
            "var e = []; for (const f of [() => new WeakRef(1), () => new FinalizationRegistry(1),
               () => registry.register(kept, kept), () => registry.register(kept, 1, 2),
               () => registry.unregister(1), () => WeakRef.prototype.deref.call({})]) {
               try { f(); e.push('no'); } catch (x) { e.push(x.constructor.name); } }
             e.join()",
        );
        assert_eq!(errors, "TypeError,TypeError,TypeError,TypeError,TypeError,TypeError");
    }
}

/// `Error.prototype.stack` gives V8's text, from the positions of the
/// frames the error was made in.
#[test]
fn error_stacks() {
    let source = "function inner(x) {\n  return new TypeError('bad ' + x);\n}\nconst outer = (y) => inner(y);\nouter(3).stack";
    assert_eq!(
        run(source),
        "TypeError: bad 3\n    at inner (<anonymous>:2:3)\n    at outer (<anonymous>:4:22)\n    at <anonymous>:5:1"
    );
    assert_eq!(run_with(source, Limits::default(), true), run(source));
    assert_eq!(run("var o = {stack: 1}; typeof Object.getOwnPropertyDescriptor(Error.prototype, 'stack').get.call(o)"), "undefined");
}

/// Non-ISO Temporal calendars, era boundaries, leap months, Table 6
/// PlainMonthDay references, `Intl.PluralRules.prototype.selectRange`,
/// `Intl.Locale.prototype.getWeekInfo`, and `Intl.DateTimeFormat` Temporal
/// formatting (normal and GC stress).
#[test]
fn temporal_non_iso_calendars_and_intl_gaps() {
    let cases: &[(&str, &str)] = &[
        // Canonicalization + aliases + rejected legacy Islamic IDs
        (
            "var errs = [];\
             for (const bad of ['islamic', 'islamic-rgsa']) {\
               try { Temporal.PlainDate.from({ year: 1445, month: 1, day: 1, calendar: bad }); errs.push('no'); }\
               catch (e) { errs.push(e.name); }\
             }\
             [\
               new Temporal.PlainDate(2024, 1, 1, 'islamicc').calendarId,\
               new Temporal.PlainDate(2024, 1, 1, 'ethiopic-amete-alem').calendarId,\
               new Temporal.PlainDate(2024, 1, 1, 'gregory').weekOfYear === undefined,\
               errs.join(',')\
             ].join('|')",
            "islamic-civil|ethioaa|true|RangeError,RangeError",
        ),
        // Japanese era boundaries (Meiji 6 = 1873-01-01, 1872-12-31 = CE 1872, Taisho/Showa/Heisei/Reiwa, ad/bc aliases)
        (
            "var dates = [\
               new Temporal.PlainDate(1872, 12, 31, 'japanese'),\
               new Temporal.PlainDate(1873, 1, 1, 'japanese'),\
               new Temporal.PlainDate(1912, 7, 30, 'japanese'),\
               new Temporal.PlainDate(1926, 12, 25, 'japanese'),\
               new Temporal.PlainDate(1989, 1, 8, 'japanese'),\
               new Temporal.PlainDate(2019, 5, 1, 'japanese'),\
               Temporal.PlainDate.from({ calendar: 'japanese', era: 'ad', eraYear: 2024, month: 1, day: 1 }),\
               Temporal.PlainDate.from({ calendar: 'gregory', era: 'bc', eraYear: 1, month: 1, day: 1 }),\
               Temporal.PlainDate.from({ calendar: 'ethiopic', era: 'am', eraYear: 0, monthCode: 'M01', day: 1 })\
             ];\
             dates.map(d => d.era + ':' + d.eraYear + ':' + d.year).join('|')",
            "ce:1872:1872|meiji:6:1873|taisho:1:1912|showa:1:1926|heisei:1:1989|reiwa:1:2019|reiwa:6:2024|bce:1:0|aa:5500:0",
        ),
        // Hebrew leap month M05L: round-trip, constrain to M06 in common year, reject, until/add
        (
            "var adar1 = Temporal.PlainDate.from({ calendar: 'hebrew', year: 5784, monthCode: 'M05L', day: 15 });\
             var next = adar1.add({ years: 1 });\
             var rej = 'ok';\
             try { adar1.add({ years: 1 }, { overflow: 'reject' }); } catch (e) { rej = e.name; }\
             var diff = adar1.until(Temporal.PlainDate.from({ calendar: 'hebrew', year: 5785, monthCode: 'M06', day: 15 }), { largestUnit: 'year' });\
             var h5806 = Temporal.PlainDate.from({ calendar: 'hebrew', year: 5806, month: 1, day: 1 });\
             [adar1.month, adar1.monthsInYear, next.monthCode, next.month, rej, diff.toString(), h5806.daysInYear].join('|')",
            "6|13|M06|6|RangeError|P1Y|384",
        ),
        // Chinese & Dangi leap months, ICU-22460/22382 accuracy, Table 6 PlainMonthDay reference years
        (
            "var cn1987 = Temporal.PlainDate.from({ calendar: 'chinese', year: 1987, month: 7, day: 1 });\
             var cn2026 = Temporal.PlainDate.from({ calendar: 'chinese', year: 2026, month: 1, day: 1 });\
             var md11l = Temporal.PlainMonthDay.from({ calendar: 'chinese', monthCode: 'M11L', day: 29 });\
             var md3l30 = Temporal.PlainMonthDay.from({ calendar: 'dangi', monthCode: 'M03L', day: 30 });\
             var mdRare = Temporal.PlainMonthDay.from({ calendar: 'chinese', monthCode: 'M01L', day: 29 });\
             [cn1987.monthCode, cn2026.daysInYear, md11l.toString(), md3l30.toString(), mdRare.monthCode].join('|')",
            "M06L|354|2034-01-19[u-ca=chinese]|1955-05-21[u-ca=dangi]|M01",
        ),
        // Coptic 13th month, Indian, Persian, Islamic civil/tbla/umalqura + calendar mismatch errors
        (
            "var c = Temporal.PlainDate.from({ calendar: 'coptic', year: 1739, monthCode: 'M13', day: 6 });\
             var p = Temporal.PlainDate.from('2024-03-20[u-ca=persian]');\
             var ind = Temporal.PlainDate.from('2024-03-21[u-ca=indian]');\
             var uq = Temporal.PlainDate.from({ calendar: 'islamic-umalqura', year: 1445, month: 1, day: 1 });\
             var mismatch = 'ok';\
             try { c.until(p); } catch (e) { mismatch = e.name; }\
             [c.monthsInYear, c.inLeapYear, p.year + '-' + p.monthCode + '-' + p.day, ind.year + '-' + ind.monthCode + '-' + ind.day, uq.era + ':' + uq.year, mismatch].join('|')",
            "13|true|1403-M01-1|1946-M01-1|ah:1445|RangeError",
        ),
        // Intl.PluralRules.prototype.selectRange (CLDR pluralRanges + identical formatted strings)
        (
            "var en = new Intl.PluralRules('en-US');\
             var enInt = new Intl.PluralRules('en-US', { maximumFractionDigits: 0 });\
             var fr = new Intl.PluralRules('fr');\
             var sl = new Intl.PluralRules('sl');\
             [en.selectRange(0, 1), en.selectRange(1, 1), enInt.selectRange(1.1, 1.2), fr.selectRange(0, 1), sl.selectRange(1, 2), sl.selectRange(1, 3)].join('|')",
            "other|one|one|one|two|few",
        ),
        // Intl.Locale.prototype.getWeekInfo exact keys & Intl.DateTimeFormat Temporal extreme + ZDT timeZoneName
        (
            "var wi = new Intl.Locale('en-US').getWeekInfo();\
             var dtf = new Intl.DateTimeFormat('en', { calendar: 'gregory' });\
             var rng = dtf.formatRange(new Temporal.PlainDate(-271821, 4, 19, 'gregory'), new Temporal.PlainDate(275760, 9, 13, 'gregory'));\
             var zdt = new Temporal.ZonedDateTime(0n, 'Europe/Vienna');\
             var zLong = zdt.toLocaleString('en-US', { timeZoneName: 'long' });\
             [Reflect.ownKeys(wi).join(','), wi.firstDay, rng.includes('271822') && rng.includes('275760'), zLong.includes('Central European Standard Time')].join('|')",
            "firstDay,weekend|7|true|true",
        ),
    ];
    for &(source, expected) in cases {
        for stress in [false, true] {
            let got = run_with(source, Limits::default(), stress);
            assert_eq!(got, expected, "{source} (stress {stress})");
        }
    }
}
