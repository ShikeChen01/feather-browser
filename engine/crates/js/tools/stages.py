"""Counts behind the staged plan in DESIGN.md, section 11.

Assigns every test262 test to the stage of the interpreter plan at which it
first becomes runnable: the latest stage among its directory, its feature
tags, its includes and its flags. Prints the counts per stage and directory.

    python -I crates/js/tools/stages.py conformance/test262

The assignment reads only the path and the front matter. A test that uses a
regular expression, a typed array or a promise without saying so in a tag or
an include is counted at the stage of its directory, which is too early.
"""
import collections
import os
import re
import sys

root = sys.argv[1]
test = os.path.join(root, 'test')

NEVER = 9  # proposals below stage 4 and things no stage plans for
STAGE_NAMES = {
    1: 'core language, Object/Function/Array/String/Number/Math/JSON/Error/Symbol',
    2: 'iterators, destructuring, generators, classes, Proxy/Reflect, Map/Set',
    3: 'Promise, async functions and generators, modules, resource management',
    4: 'RegExp and Date',
    5: 'ArrayBuffer, typed arrays, DataView, Atomics, BigInt',
    6: 'weak references, staging/sm, leftovers',
    7: 'Temporal',
    8: 'Intl (ECMA-402)',
    9: 'not planned: proposals below stage 4, tail calls',
}

F = {}


def put(stage, names):
    for n in names.split():
        F[n] = stage


put(1, '''let const arrow-function template default-parameters rest-parameters
computed-property-names exponentiation optional-chaining coalesce-expression
logical-assignment-operators numeric-separator-literal optional-catch-binding
new.target globalThis hashbang json-superset __proto__ __getter__ __setter__
caller Object.is Object.hasOwn Object.fromEntries string-trimming
String.prototype.endsWith String.prototype.includes String.prototype.trimEnd
String.prototype.trimStart String.prototype.at String.prototype.isWellFormed
String.prototype.toWellFormed String.fromCodePoint Array.prototype.includes
Array.prototype.at Array.prototype.flat Array.prototype.flatMap
array-find-from-last change-array-by-copy stable-array-sort for-in-order
error-cause Error.isError well-formed-json-stringify json-parse-with-source
Symbol Symbol.toPrimitive Symbol.toStringTag Symbol.hasInstance
Symbol.unscopables Symbol.isConcatSpreadable Symbol.prototype.description
Math.sumPrecise u180e super''')
put(2, '''destructuring-binding destructuring-assignment object-rest object-spread
Symbol.iterator for-of generators class class-fields-public class-fields-private
class-methods-private class-static-methods-private class-static-fields-private
class-static-fields-public class-static-block class-fields-private-in
Symbol.species Reflect Reflect.construct Reflect.set Reflect.setPrototypeOf Proxy
proxy-missing-checks Map Set WeakMap WeakSet symbols-as-weakmap-keys set-methods
upsert iterator-helpers iterator-sequencing Array.prototype.values array-grouping
cross-realm''')
put(3, '''Promise Promise.allSettled Promise.any Promise.prototype.finally promise-try
promise-with-resolvers async-functions async-iteration Symbol.asyncIterator
top-level-await dynamic-import import.meta import-attributes json-modules
export-star-as-namespace-from-module arbitrary-module-namespace-names
AggregateError Array.fromAsync explicit-resource-management''')
put(4, '''regexp-unicode-property-escapes regexp-modifiers regexp-v-flag
regexp-named-groups regexp-match-indices regexp-duplicate-named-groups
regexp-lookbehind regexp-dotall legacy-regexp RegExp.escape Symbol.match
Symbol.matchAll Symbol.replace Symbol.search Symbol.split
String.prototype.matchAll String.prototype.replaceAll''')
put(5, '''TypedArray ArrayBuffer DataView SharedArrayBuffer Atomics Atomics.waitAsync
Atomics.pause BigInt resizable-arraybuffer arraybuffer-transfer
align-detached-buffer-semantics-with-web-reality uint8array-base64 Float16Array
Float32Array Float64Array Int8Array Int16Array Int32Array Uint8Array Uint16Array
Uint32Array Uint8ClampedArray TypedArray.prototype.at stable-typedarray-sort
DataView.prototype.setUint8 DataView.prototype.getFloat32
DataView.prototype.getFloat64 DataView.prototype.getInt16
DataView.prototype.getInt32 DataView.prototype.getInt8
DataView.prototype.getUint16 DataView.prototype.getUint32''')
put(6, 'WeakRef FinalizationRegistry host-gc-required IsHTMLDDA')
put(7, 'Temporal')
put(8, '''Intl.Locale Intl.DurationFormat Intl.ListFormat Intl.RelativeTimeFormat
Intl.Segmenter Intl.NumberFormat-unified Intl.DisplayNames Intl.DisplayNames-v2
Intl.DateTimeFormat-formatRange Intl-enumeration Intl.DateTimeFormat-datetimestyle
Intl.DateTimeFormat-dayPeriod Intl.DateTimeFormat-fractionalSecondDigits
Intl.DateTimeFormat-extend-timezonename intl-normative-optional canonical-tz''')
# "Proposed language features" in features.txt (below stage 4), and tail calls.
put(NEVER, '''Intl.Era-monthcode Intl.Locale-info Intl.NumberFormat-v3 ShadowRealm
decorators source-phase-imports source-phase-imports-module-source import-defer
export-defer import-text immutable-arraybuffer import-bytes
nonextensible-applies-to-private await-dictionary error-stack-accessor
Iterator.prototype.join iterator-chunking joint-iteration iterator-includes
tail-call-optimization''')

BUILTIN = {}


def dirs(stage, names):
    for n in names.split():
        BUILTIN[n] = stage


dirs(1, '''Object Function Boolean Error NativeErrors Number Math String Array
Symbol ThrowTypeError JSON Infinity NaN undefined global eval isFinite isNaN
parseFloat parseInt decodeURI decodeURIComponent encodeURI encodeURIComponent
escape unescape''')
dirs(2, '''Map Set WeakMap WeakSet Proxy Reflect Iterator GeneratorFunction
GeneratorPrototype ArrayIteratorPrototype MapIteratorPrototype
SetIteratorPrototype StringIteratorPrototype''')
dirs(3, '''Promise AsyncFunction AsyncGeneratorFunction AsyncGeneratorPrototype
AsyncIteratorPrototype AsyncFromSyncIteratorPrototype AggregateError
DisposableStack AsyncDisposableStack SuppressedError''')
dirs(4, 'RegExp RegExpStringIteratorPrototype Date')
dirs(5, '''ArrayBuffer SharedArrayBuffer DataView TypedArray TypedArrayConstructors
Atomics BigInt Uint8Array''')
dirs(6, 'WeakRef FinalizationRegistry')
dirs(7, 'Temporal')
dirs(NEVER, 'ShadowRealm AbstractModuleSource')

INCLUDE = {
    'asyncHelpers.js': 3, 'promiseHelper.js': 3,
    'regExpUtils.js': 4, 'nativeFunctionMatcher.js': 4, 'dateConstants.js': 4,
    'assertRelativeDateMs.js': 4,
    'testTypedArray.js': 5, 'detachArrayBuffer.js': 5,
    'resizableArrayBufferUtils.js': 5, 'byteConversionValues.js': 5,
    'atomicsHelper.js': 5, 'testAtomics.js': 5,
    'temporalHelpers.js': 7, 'testIntl.js': 8, 'testIntlNumberFormat.js': 8,
    'compareIterator.js': 2, 'iteratorZipUtils.js': 2, 'proxyTrapsHelper.js': 2,
    'wellKnownIntrinsicObjects.js': 5, 'deepEqual.js': 2, 'tcoHelper.js': NEVER,
}

# String methods that take a regular expression.
REGEXP_STRING = ('String/prototype/match/', 'String/prototype/matchAll/',
                 'String/prototype/replace/', 'String/prototype/replaceAll/',
                 'String/prototype/search/', 'String/prototype/split/')

unknown = collections.Counter()
stage_total = collections.Counter()
stage_negative_parse = collections.Counter()
stage_top = collections.defaultdict(collections.Counter)
stage_dir = collections.defaultdict(collections.Counter)
total = 0
for base, subdirs, files in os.walk(test):
    subdirs.sort()
    for name in sorted(files):
        if not name.endswith('.js') or '_FIXTURE' in name:
            continue
        rel = os.path.relpath(os.path.join(base, name), test).replace('\\', '/')
        parts = rel.split('/')
        top = parts[0]
        text = open(os.path.join(base, name), encoding='utf-8', errors='replace').read()
        m = re.search(r'/\*---(.*?)---\*/', text, re.S)
        front = m.group(1) if m else ''

        def items(key):
            m = re.search(key + r':\s*\[(.*?)\]', front, re.S)
            if m:
                return [x.strip() for x in m.group(1).split(',') if x.strip()]
            m = re.search(key + r':\s*\n((?:\s+-\s+.*\n)+)', front)
            if m:
                return [x.strip()[1:].strip() for x in m.group(1).strip().split('\n')]
            return []

        stage = 1
        # The folder of the built-in, also under annexB/built-ins.
        builtin = None
        if top == 'built-ins':
            builtin = parts[1:]
        elif top == 'annexB' and parts[1] == 'built-ins':
            builtin = parts[2:]
        if builtin is not None:
            stage = BUILTIN.get(builtin[0])
            if stage is None:
                unknown['dir ' + builtin[0]] += 1
                stage = 6
            if any('/'.join(builtin).startswith(p) for p in REGEXP_STRING):
                stage = max(stage, 4)
        elif top == 'intl402':
            stage = 8
        elif top == 'staging':
            stage = 6
        elif top == 'language':
            if parts[1] in ('module-code', 'import', 'export'):
                stage = 3
        # Regular-expression literals need the matcher to do anything.
        if 'regexp' in parts[:-1] or 'RegExp' in parts[:-1]:
            stage = max(stage, 4)
        flags = items('flags')
        if 'async' in flags or 'module' in flags:
            stage = max(stage, 3)
        if 'CanBlockIsFalse' in flags or 'CanBlockIsTrue' in flags:
            stage = max(stage, 5)
        for feature in items('features'):
            s = F.get(feature)
            if s is None:
                unknown['feature ' + feature] += 1
                s = 6
            stage = max(stage, s)
        for include in items('includes'):
            if include.startswith('sm/'):
                stage = max(stage, 6)
            else:
                stage = max(stage, INCLUDE.get(include, 1))
        if 'Temporal' in rel and stage < 7:
            stage = 7
        negative_parse = re.search(r'phase:\s*parse', front) is not None
        total += 1
        stage_total[stage] += 1
        if negative_parse:
            stage_negative_parse[stage] += 1
        stage_top[stage][top] += 1
        d = '/'.join(parts[:2]) if len(parts) > 2 else parts[0]
        stage_dir[stage][d] += 1

print('total', total)
cumulative = 0
for stage in sorted(stage_total):
    cumulative += stage_total[stage]
    print(f'\nstage {stage}: {STAGE_NAMES[stage]}')
    print(f'  tests {stage_total[stage]} (negative parse {stage_negative_parse[stage]}), '
          f'cumulative {cumulative} = {cumulative * 100 / total:.1f}%')
    print('  by top:', dict(stage_top[stage]))
    rows = sorted(stage_dir[stage].items(), key=lambda kv: -kv[1])
    print('  ' + ', '.join(f'{k} {v}' for k, v in rows[:40]))
print('\nunknown', dict(unknown))
