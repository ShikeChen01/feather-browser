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
    let mut agent = Agent::new(limits);
    agent.set_gc_stress(stress);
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
    // Later stages stop cleanly.
    ("class C {} 1", "!!not supported yet: classes"),
    (
        "function* g() {} g(); 1",
        "!!not supported yet: generator functions",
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
