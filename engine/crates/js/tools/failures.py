"""Groups the failures of a test262 run by what went wrong.

    python -I crates/js/tools/failures.py target/js/test262/interp.json [--stage1a] [--dir <prefix>] [--top <n>] [--list <text>]

Reads the result file the runner writes and prints the most frequent
failure reasons with one example each. `--stage1a` keeps the stage 1a
tests (needs `stages.json`, which `score.py` writes), `--dir` those under
a path, `--list` prints the tests whose reason contains the text.
"""
import collections
import json
import os
import re
import sys

path = sys.argv[1]
args = sys.argv[2:]


def option(name, default=None):
    if name in args:
        return args[args.index(name) + 1]
    return default


data = json.load(open(path, encoding='utf-8'))
prefix = option('--dir', '')
top = int(option('--top', '40'))
listing = option('--list')
stages = None
if '--stage1a' in args:
    stages = json.load(open(os.path.join(os.path.dirname(os.path.abspath(path)), 'stages.json'), encoding='utf-8'))


def find_failures(node):
    if isinstance(node, dict):
        for key, value in node.items():
            if key == 'failures' and isinstance(value, list):
                return value
            found = find_failures(value)
            if found is not None:
                return found
    return None


failures = find_failures(data) or []
groups = collections.defaultdict(list)
for failure in failures:
    name = failure.get('name') or failure.get('test') or ''
    if not name.startswith(prefix):
        continue
    if stages is not None:
        if stages.get(name) != 1 or not (
                name.startswith('language/') or name.startswith('annexB/language/') or name.startswith('harness/')):
            continue
    text = json.dumps(failure)
    got = failure.get('got')
    if got is None:
        runs = failure.get('runs') or failure.get('modes') or []
        if runs and isinstance(runs, list) and isinstance(runs[0], dict):
            got = runs[0].get('got', '')
        else:
            m = re.search(r'"got": "((?:[^"\\]|\\.)*)"', text)
            got = m.group(1) if m else text[:200]
    key = re.sub(r"'[^']*'", "'_'", got)
    key = re.sub(r'\d+', 'N', key)[:110]
    if all(n != name for n, _ in groups[key][-2:]):
        groups[key].append((name, got))
    if listing is not None and listing in got:
        print(name, '::', got[:200])

if listing is None:
    total = sum(len(v) for v in groups.values())
    print(total, 'failing tests')
    for key, items in sorted(groups.items(), key=lambda kv: -len(kv[1]))[:top]:
        print(f'{len(items):5}  {key}')
        print(f'         e.g. {items[0][0]}')
