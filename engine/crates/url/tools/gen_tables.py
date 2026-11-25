"""Generates src/tables.rs: the Unicode data the IDNA code needs.

    python crates/url/tools/gen_tables.py <ucd-dir>

<ucd-dir> must hold these files of one Unicode version (17.0.0 is what the
checked-in table was built from):

    https://www.unicode.org/Public/17.0.0/idna/IdnaMappingTable.txt
    https://www.unicode.org/Public/17.0.0/ucd/UnicodeData.txt
    https://www.unicode.org/Public/17.0.0/ucd/DerivedNormalizationProps.txt
    https://www.unicode.org/Public/17.0.0/ucd/extracted/DerivedBidiClass.txt
    https://www.unicode.org/Public/17.0.0/ucd/extracted/DerivedJoiningType.txt

What comes out (see src/unicode.rs for the readers):

* IDNA: the UTS #46 mapping table as sorted ranges. Runs are folded three
  ways: one status for a whole run, "sequential" runs whose single-code-point
  mappings rise together with the code point (A-Z, the mathematical
  alphabets), and "alternating" runs where every other code point maps to its
  successor (Latin Extended and friends). Deviation code points are stored as
  valid because this engine only does nontransitional processing.
* PROPS: Bidi_Class, Joining_Type and General_Category=Mark packed in one
  byte per range. The value is only kept exact for code points that are IDNA
  valid; a label holding any other code point fails before these are read,
  so their ranges are merged into the neighbours.
* CCC, DECOMP, COMPOSE: canonical combining classes, full canonical
  decompositions and primary composites for NFC.
"""

import os
import sys

MAX = 0x110000

VALID, IGNORED, DISALLOWED, MAPPED, SEQUENTIAL, ALTERNATING = range(6)

BIDI = {
    "L": 0, "R": 1, "AL": 2, "AN": 3, "EN": 4, "ES": 5, "CS": 6, "ET": 7,
    "ON": 8, "BN": 9, "NSM": 10,
}
BIDI_OTHER = 11
JOINING = {"U": 0, "C": 0, "L": 1, "D": 2, "R": 3, "T": 4}


def data_lines(path):
    with open(path, encoding="utf-8") as f:
        for line in f:
            line = line.split("#", 1)[0].strip()
            if line:
                yield [field.strip() for field in line.split(";")]


def code_range(text):
    if ".." in text:
        lo, hi = text.split("..")
        return int(lo, 16), int(hi, 16)
    return int(text, 16), int(text, 16)


def header_version(path):
    with open(path, encoding="utf-8") as f:
        for line in f:
            if line.startswith("# Version:"):
                return line.split(":", 1)[1].strip()
    raise SystemExit("no version line in " + path)


class Pool:
    """A string pool where a string that already occurs inside the pool is
    not stored again."""

    def __init__(self, strings):
        self.data = b""
        self.where = {}
        for s in sorted(set(strings), key=lambda s: (-len(s.encode("utf-8")), s)):
            raw = s.encode("utf-8")
            at = self.data.find(raw)
            if at < 0:
                at = len(self.data)
                self.data += raw
            self.where[s] = (at, len(raw))

    def literal(self):
        out = []
        for ch in self.data.decode("utf-8"):
            cp = ord(ch)
            if ch in '\\"':
                out.append("\\" + ch)
            elif 0x20 <= cp < 0x7F:
                out.append(ch)
            else:
                out.append("\\u{%x}" % cp)
        return "".join(out)


def emit_pool(out, name, pool):
    out.append("pub(crate) static %s: &str = \"\\\n" % name)
    text = pool.literal()
    line = "    "
    i = 0
    # Break only between escapes or characters, never inside one.
    while i < len(text):
        if text[i] == "\\" and text[i + 1] == "u":
            j = text.index("}", i) + 1
        elif text[i] == "\\":
            j = i + 2
        else:
            j = i + 1
        token = text[i:j]
        # A line continuation swallows leading whitespace on the next line,
        # so a space may not start a line.
        if len(line) + len(token) > 96 and token != " ":
            out.append(line + "\\\n")
            line = "    "
        line += token
        i = j
    out.append(line + "\";\n\n")


def emit_pairs(out, name, doc, pairs):
    out.append("/// %s\n" % doc)
    out.append("pub(crate) static %s: [(u32, u32); %d] = [\n" % (name, len(pairs)))
    for i in range(0, len(pairs), 4):
        out.append("    " + " ".join("(0x%x, 0x%x)," % p for p in pairs[i:i + 4]) + "\n")
    out.append("];\n\n")


def emit_words(out, name, doc, ty, words, per_line):
    out.append("/// %s\n" % doc)
    out.append("pub(crate) static %s: [%s; %d] = [\n" % (name, ty, len(words)))
    for i in range(0, len(words), per_line):
        out.append("    " + " ".join("0x%x," % w for w in words[i:i + per_line]) + "\n")
    out.append("];\n\n")


def main():
    if len(sys.argv) != 2:
        raise SystemExit(__doc__)
    ucd = sys.argv[1]
    idna_path = os.path.join(ucd, "IdnaMappingTable.txt")
    version = header_version(idna_path)

    # ---- IDNA mapping table -------------------------------------------
    status = [DISALLOWED] * MAX
    mapping = [None] * MAX
    names = {"valid": VALID, "deviation": VALID, "ignored": IGNORED,
             "disallowed": DISALLOWED, "mapped": MAPPED}
    for fields in data_lines(idna_path):
        lo, hi = code_range(fields[0])
        st = names[fields[1]]
        target = None
        if st == MAPPED:
            target = "".join(chr(int(x, 16)) for x in fields[2].split())
            if target == "":
                st = IGNORED
        for cp in range(lo, hi + 1):
            status[cp] = st
            mapping[cp] = target

    def sequential_run(cp):
        # cp, cp+1, ... each map to one code point, rising by one each step.
        if status[cp] != MAPPED or len(mapping[cp]) != 1:
            return 0
        first = ord(mapping[cp])
        n = 1
        while (cp + n < MAX and status[cp + n] == MAPPED and len(mapping[cp + n]) == 1
               and ord(mapping[cp + n]) == first + n):
            n += 1
        return n

    def alternating_run(cp):
        # cp maps to cp+1, cp+1 is valid, cp+2 maps to cp+3, ...
        n = 0
        while (cp + n + 1 < MAX and status[cp + n] == MAPPED
               and mapping[cp + n] == chr(cp + n + 1) and status[cp + n + 1] == VALID):
            n += 2
        return n

    def same_run(cp):
        n = 1
        while cp + n < MAX and status[cp + n] == status[cp] and mapping[cp + n] == mapping[cp]:
            n += 1
        return n

    runs = []  # (start, kind, mapping string or first target)
    cp = 0
    while cp < MAX:
        same, seq, alt = same_run(cp), sequential_run(cp), alternating_run(cp)
        if alt >= 4 and alt >= seq and alt >= same:
            runs.append((cp, ALTERNATING, None))
            cp += alt
        elif seq >= 2 and seq > same:
            runs.append((cp, SEQUENTIAL, ord(mapping[cp])))
            cp += seq
        else:
            runs.append((cp, status[cp], mapping[cp]))
            cp += same

    idna_pool = Pool(r[2] for r in runs if r[1] == MAPPED)
    assert len(idna_pool.data) < 1 << 16
    idna = []
    for start, kind, payload in runs:
        if kind == MAPPED:
            at, length = idna_pool.where[payload]
            assert length < 256
            data = at | length << 16
        elif kind == SEQUENTIAL:
            data = payload
        else:
            data = 0
        idna.append((start | kind << 24, data))

    # ---- UnicodeData: category, combining class, decomposition ----------
    category = ["Cn"] * MAX
    ccc = [0] * MAX
    decomp = {}
    range_start = None
    for fields in data_lines(os.path.join(ucd, "UnicodeData.txt")):
        cp = int(fields[0], 16)
        if fields[1].endswith(", First>"):
            range_start = cp
            continue
        lo = cp
        if fields[1].endswith(", Last>"):
            lo = range_start
        for c in range(lo, cp + 1):
            category[c] = fields[2]
            ccc[c] = int(fields[3])
        if fields[5] and not fields[5].startswith("<"):
            decomp[cp] = [int(x, 16) for x in fields[5].split()]

    def full(cp):
        if cp not in decomp:
            return [cp]
        out = []
        for c in decomp[cp]:
            out.extend(full(c))
        return out

    excluded = set()
    for fields in data_lines(os.path.join(ucd, "DerivedNormalizationProps.txt")):
        if len(fields) >= 2 and fields[1] == "Full_Composition_Exclusion":
            lo, hi = code_range(fields[0])
            excluded.update(range(lo, hi + 1))

    full_decomp = {cp: "".join(chr(c) for c in full(cp)) for cp in decomp}
    decomp_pool = Pool(full_decomp.values())
    assert len(decomp_pool.data) < 1 << 16
    decomp_table = []
    for cp in sorted(full_decomp):
        at, length = decomp_pool.where[full_decomp[cp]]
        decomp_table.append((cp, at | length << 16))

    compose = []
    for cp, parts in decomp.items():
        if len(parts) == 2 and cp not in excluded:
            compose.append(parts[0] << 42 | parts[1] << 21 | cp)
    compose.sort()

    ccc_table = []
    last = None
    for cp in range(MAX):
        if ccc[cp] != last:
            last = ccc[cp]
            ccc_table.append(cp << 8 | last)

    # ---- Bidi class, joining type, mark ---------------------------------
    bidi = [0] * MAX  # L is the default
    for fields in data_lines(os.path.join(ucd, "DerivedBidiClass.txt")):
        lo, hi = code_range(fields[0])
        value = BIDI.get(fields[1], BIDI_OTHER)
        for cp in range(lo, hi + 1):
            bidi[cp] = value
    joining = [0] * MAX
    for fields in data_lines(os.path.join(ucd, "DerivedJoiningType.txt")):
        lo, hi = code_range(fields[0])
        for cp in range(lo, hi + 1):
            joining[cp] = JOINING[fields[1]]

    props = []
    last = None
    exact = 0
    for cp in range(MAX):
        if status[cp] != VALID:
            continue  # never read for these: keep the running range going
        exact += 1
        value = bidi[cp] | joining[cp] << 4 | (0x80 if category[cp][0] == "M" else 0)
        if value != last:
            last = value
            props.append(cp << 8 | value)
    if props[0] >> 8 != 0:
        props.insert(0, 0)

    # ---- Write ----------------------------------------------------------
    out = []
    out.append("// @generated by tools/gen_tables.py from the Unicode Character Database.\n")
    out.append("// Do not edit: change the script and run it again.\n\n")
    out.append("/// The Unicode version of the data below.\n")
    out.append("pub(crate) const UNICODE_VERSION: &str = \"%s\";\n\n" % version)
    out.append("pub(crate) const IDNA_VALID: u32 = %d;\n" % VALID)
    out.append("pub(crate) const IDNA_IGNORED: u32 = %d;\n" % IGNORED)
    out.append("#[allow(dead_code)] // the reader treats every other kind as disallowed\n")
    out.append("pub(crate) const IDNA_DISALLOWED: u32 = %d;\n" % DISALLOWED)
    out.append("pub(crate) const IDNA_MAPPED: u32 = %d;\n" % MAPPED)
    out.append("pub(crate) const IDNA_SEQUENTIAL: u32 = %d;\n" % SEQUENTIAL)
    out.append("pub(crate) const IDNA_ALTERNATING: u32 = %d;\n\n" % ALTERNATING)
    emit_pairs(out, "IDNA",
               "UTS #46 mapping table. `.0` is the first code point of a run with the kind in "
               "bits 24 and up;\n/// `.1` is the pool offset and byte length shifted by 16 "
               "(mapped) or the first target (sequential).", idna)
    emit_pool(out, "IDNA_POOL", idna_pool)
    emit_words(out, "PROPS",
               "Run starts shifted by 8, with Bidi_Class in bits 0-3, Joining_Type in bits 4-6 "
               "and Mark in bit 7.", "u32", props, 8)
    emit_words(out, "CCC", "Run starts shifted by 8, with Canonical_Combining_Class in the "
               "low byte.", "u32", ccc_table, 8)
    emit_pairs(out, "DECOMP",
               "Full canonical decompositions: code point, then pool offset and byte length "
               "shifted by 16.", decomp_table)
    emit_pool(out, "DECOMP_POOL", decomp_pool)
    emit_words(out, "COMPOSE",
               "Primary composites: first << 42 | second << 21 | composite, sorted.",
               "u64", compose, 4)

    here = os.path.dirname(os.path.abspath(__file__))
    target = os.path.join(here, "..", "src", "tables.rs")
    with open(target, "w", encoding="utf-8", newline="\n") as f:
        f.write("".join(out))

    size = (len(idna) * 8 + len(idna_pool.data) + len(props) * 4 + len(ccc_table) * 4
            + len(decomp_table) * 8 + len(decomp_pool.data) + len(compose) * 8)
    print("Unicode", version)
    print("idna runs", len(idna), "pool bytes", len(idna_pool.data))
    print("props runs", len(props), "for", exact, "valid code points")
    print("ccc runs", len(ccc_table))
    print("decompositions", len(decomp_table), "pool bytes", len(decomp_pool.data))
    print("composites", len(compose))
    print("table bytes", size)


if __name__ == "__main__":
    main()
