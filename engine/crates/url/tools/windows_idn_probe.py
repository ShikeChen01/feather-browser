"""Measures Windows' own IDNA against the web-platform-tests IDNA files.

    python crates/url/tools/windows_idn_probe.py conformance/wpt-url/url/resources

This is the experiment behind the decision not to use the operating system
for IDNA: it runs IdnToAscii (normaliz.dll) the way the URL Standard's
domain parser would have to (an all-ASCII domain is only lowercased, the
result may not hold a forbidden domain code point) and counts how many
cases of toascii.json and IdnaTestV2.json come out right. "flags 1" is
IDN_ALLOW_UNASSIGNED; "per_label" splits the domain at the four dots first,
because IdnToAscii rejects empty labels.

On Windows 11 build 26300 the best setting scores 63 of 87 and 2239 of 2675.
feather-url scores 87 of 87 and 2675 of 2675.
"""

import collections
import ctypes
import json
import sys

normaliz = ctypes.WinDLL("normaliz", use_last_error=True)
IdnToAscii = normaliz.IdnToAscii
IdnToAscii.argtypes = [ctypes.c_uint32, ctypes.c_wchar_p, ctypes.c_int, ctypes.c_wchar_p, ctypes.c_int]
IdnToAscii.restype = ctypes.c_int

FORBIDDEN = set("\x00\t\n\r #/:<>?@[\\]^|%\x7f") | {chr(i) for i in range(0x20)}


def win_to_ascii(s, flags):
    if s == "":
        return ""
    buf = ctypes.create_unicode_buffer(4096)
    n = IdnToAscii(flags, s, len(s.encode("utf-16-le", "surrogatepass")) // 2, buf, 4096)
    if n == 0:
        return None
    return buf[:n]


def domain_parser(s, flags, per_label):
    if all(ord(c) < 0x80 for c in s):
        r = s.lower()
    elif per_label:
        t = s
        for d in "。．｡":
            t = t.replace(d, ".")
        out = []
        for lab in t.split("."):
            if lab == "":
                out.append("")
                continue
            a = win_to_ascii(lab, flags)
            if a is None:
                return None
            out.append(a)
        r = ".".join(out)
    else:
        r = win_to_ascii(s, flags)
        if r is None:
            return None
    if r == "" or any(c in FORBIDDEN for c in r):
        return None
    return r


def has_lone_surrogate(s):
    return any(0xD800 <= ord(c) <= 0xDFFF for c in s)


def run(path, flags, per_label):
    data = json.load(open(path, encoding="utf-8"))
    total = ok = 0
    kinds = collections.Counter()
    for t in data:
        if isinstance(t, str) or t["input"] == "":
            continue
        total += 1
        inp = t["input"]
        got = None if has_lone_surrogate(inp) else domain_parser(inp, flags, per_label)
        if got == t["output"]:
            ok += 1
        elif t["output"] is None:
            kinds["accepted but must fail"] += 1
        elif got is None:
            kinds["rejected but must pass"] += 1
        else:
            kinds["different output"] += 1
    return ok, total, dict(kinds)


def main():
    if len(sys.argv) != 2:
        raise SystemExit(__doc__)
    for name in ("toascii.json", "IdnaTestV2.json"):
        for flags in (0, 1):
            for per_label in (False, True):
                print(name, "flags", flags, "per_label", per_label,
                      run(sys.argv[1] + "/" + name, flags, per_label))


if __name__ == "__main__":
    main()
