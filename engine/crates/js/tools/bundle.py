"""Concatenates the JavaScript files of npm (as shipped with Node) into one
script, each file inside a function, for measuring the parser's tree on real
code. Only files that parse as scripts when wrapped this way are kept (the
`verdict` example decides), which leaves out the few that are modules.

    python bundle.py <npm dir> <verdict.exe> <out.js>
"""
import os
import subprocess
import sys

root, verdict, out = sys.argv[1], sys.argv[2], sys.argv[3]
parts = []
for base, dirs, files in os.walk(root):
    dirs.sort()
    for name in sorted(files):
        if not name.endswith('.js'):
            continue
        try:
            text = open(os.path.join(base, name), encoding='utf-8').read()
        except UnicodeDecodeError:
            continue
        if text.startswith('#!'):
            text = '//' + text
        parts.append('(function (exports, require, module, __filename, __dirname) {\n' + text + '\n});\n')
cases = out + '.cases'
with open(cases, 'wb') as f:
    for part in parts:
        data = part.encode('utf-8')
        f.write(b'S %d\n' % len(data))
        f.write(data)
        f.write(b'\n')
verdicts = subprocess.run([verdict, cases], capture_output=True, text=True).stdout.split()
kept = [part for part, ok in zip(parts, verdicts) if ok == '1']
open(out, 'w', encoding='utf-8', newline='\n').write(''.join(kept))
os.remove(cases)
print(len(parts), 'files,', len(kept), 'kept,', sum(len(p.encode('utf-8')) for p in kept), 'bytes')
