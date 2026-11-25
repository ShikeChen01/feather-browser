"""Scores a test262 status file against the staged plan (DESIGN.md, 11).

    python -I crates/js/tools/score.py conformance/test262 target/js/test262/interp.status.txt [--fails <dir>]

Prints passed/total for the stage 1a tests (stage 1 tests of `language/`,
`annexB/language` and `harness`) per directory, the same for every stage,
and the whole suite. `--fails <dir>` lists the failing stage 1a tests whose
path starts with <dir>.

The stage of each test comes from `stages.py`, which is run once and its
result kept next to the status file (`stages.json`).
"""
import collections
import io
import json
import os
import sys

root = sys.argv[1]
status_path = sys.argv[2]
fails = None
if '--fails' in sys.argv:
    fails = sys.argv[sys.argv.index('--fails') + 1]

cache = os.path.join(os.path.dirname(os.path.abspath(status_path)), 'stages.json')
if os.path.exists(cache):
    STAGES = json.load(open(cache, encoding='utf-8'))
else:
    here = os.path.dirname(os.path.abspath(__file__))
    source = open(os.path.join(here, 'stages.py'), encoding='utf-8').read()
    marker = '        total += 1\n'
    assert marker in source
    source = source.replace(marker, '        STAGES[rel] = stage\n' + marker)
    STAGES = {}
    saved_argv, saved_stdout = sys.argv, sys.stdout
    sys.argv = ['stages.py', root]
    sys.stdout = io.StringIO()
    try:
        exec(compile(source, 'stages.py', 'exec'), {'STAGES': STAGES, '__name__': '__main__'})
    finally:
        sys.argv, sys.stdout = saved_argv, saved_stdout
    json.dump(STAGES, open(cache, 'w', encoding='utf-8'))

status = {}
for line in open(status_path, encoding='utf-8'):
    parts = line.rstrip('\n').split(' ', 1)
    if len(parts) == 2:
        status[parts[1]] = parts[0]


def is_1a(name):
    return STAGES.get(name) == 1 and (
        name.startswith('language/') or name.startswith('annexB/language/') or name.startswith('harness/'))


def directory(name):
    parts = name.split('/')
    return '/'.join(parts[:2]) if len(parts) > 2 else parts[0]


by_dir = collections.defaultdict(lambda: [0, 0])
by_stage = collections.defaultdict(lambda: [0, 0])
total = [0, 0]
listing = []
for name, state in status.items():
    passed = state == 'pass'
    stage = STAGES.get(name, 0)
    by_stage[stage][1] += 1
    by_stage[stage][0] += passed
    total[1] += 1
    total[0] += passed
    if is_1a(name):
        d = directory(name)
        by_dir[d][1] += 1
        by_dir[d][0] += passed
        if not passed and fails is not None and name.startswith(fails):
            listing.append(name)

if fails is not None:
    for name in sorted(listing):
        print(name)
    sys.exit(0)

print('stage 1a (language part of stage 1)')
p = sum(v[0] for v in by_dir.values())
t = sum(v[1] for v in by_dir.values())
for d, (passed, count) in sorted(by_dir.items(), key=lambda kv: -kv[1][1]):
    print(f'  {d:<40} {passed:>5}/{count:<5} {100 * passed / count:6.2f}%')
print(f'  {"all of stage 1a":<40} {p:>5}/{t:<5} {100 * p / t:6.2f}%')
print('by stage')
for stage in sorted(by_stage):
    passed, count = by_stage[stage]
    print(f'  stage {stage}: {passed:>5}/{count:<5} {100 * passed / count:6.2f}%')
print(f'whole suite: {total[0]}/{total[1]} {100 * total[0] / total[1]:.2f}%')
