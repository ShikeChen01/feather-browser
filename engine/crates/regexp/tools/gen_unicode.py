"""Downloads Unicode 17.0.0 UCD files into engine/target/regexp/ucd/ and
generates engine/crates/regexp/src/unicode_tables.rs.

Run from engine/:
    python crates/regexp/tools/gen_unicode.py
"""

from __future__ import annotations

import os
import sys
import urllib.request
from collections import defaultdict
from pathlib import Path

UNICODE_VERSION = "17.0.0"
BASE_URL = f"https://www.unicode.org/Public/{UNICODE_VERSION}/"

UCD_FILES = [
    ("UnicodeData.txt", "ucd/UnicodeData.txt"),
    ("SpecialCasing.txt", "ucd/SpecialCasing.txt"),
    ("CaseFolding.txt", "ucd/CaseFolding.txt"),
    ("PropertyValueAliases.txt", "ucd/PropertyValueAliases.txt"),
    ("DerivedGeneralCategory.txt", "ucd/extracted/DerivedGeneralCategory.txt"),
    ("DerivedBinaryProperties.txt", "ucd/extracted/DerivedBinaryProperties.txt"),
    ("Scripts.txt", "ucd/Scripts.txt"),
    ("ScriptExtensions.txt", "ucd/ScriptExtensions.txt"),
    ("PropList.txt", "ucd/PropList.txt"),
    ("DerivedCoreProperties.txt", "ucd/DerivedCoreProperties.txt"),
    ("DerivedNormalizationProps.txt", "ucd/DerivedNormalizationProps.txt"),
    ("emoji-data.txt", "ucd/emoji/emoji-data.txt"),
    ("emoji-sequences.txt", "emoji/emoji-sequences.txt"),
    ("emoji-zwj-sequences.txt", "emoji/emoji-zwj-sequences.txt"),
]

# ECMA-262 Table 66: Binary Unicode properties and aliases -> canonical name.
BINARY_PROPS: list[tuple[str, list[str]]] = [
    ("ASCII", ["ASCII"]),
    ("ASCII_Hex_Digit", ["ASCII_Hex_Digit", "AHex"]),
    ("Alphabetic", ["Alphabetic", "Alpha"]),
    ("Any", ["Any"]),
    ("Assigned", ["Assigned"]),
    ("Bidi_Control", ["Bidi_Control", "Bidi_C"]),
    ("Bidi_Mirrored", ["Bidi_Mirrored", "Bidi_M"]),
    ("Case_Ignorable", ["Case_Ignorable", "CI"]),
    ("Cased", ["Cased"]),
    ("Changes_When_Casefolded", ["Changes_When_Casefolded", "CWCF"]),
    ("Changes_When_Casemapped", ["Changes_When_Casemapped", "CWCM"]),
    ("Changes_When_Lowercased", ["Changes_When_Lowercased", "CWL"]),
    ("Changes_When_NFKC_Casefolded", ["Changes_When_NFKC_Casefolded", "CWKCF"]),
    ("Changes_When_Titlecased", ["Changes_When_Titlecased", "CWT"]),
    ("Changes_When_Uppercased", ["Changes_When_Uppercased", "CWU"]),
    ("Dash", ["Dash"]),
    ("Default_Ignorable_Code_Point", ["Default_Ignorable_Code_Point", "DI"]),
    ("Deprecated", ["Deprecated", "Dep"]),
    ("Diacritic", ["Diacritic", "Dia"]),
    ("Emoji", ["Emoji"]),
    ("Emoji_Component", ["Emoji_Component", "EComp"]),
    ("Emoji_Modifier", ["Emoji_Modifier", "EMod"]),
    ("Emoji_Modifier_Base", ["Emoji_Modifier_Base", "EBase"]),
    ("Emoji_Presentation", ["Emoji_Presentation", "EPres"]),
    ("Extended_Pictographic", ["Extended_Pictographic", "ExtPict"]),
    ("Extender", ["Extender", "Ext"]),
    ("Grapheme_Base", ["Grapheme_Base", "Gr_Base"]),
    ("Grapheme_Extend", ["Grapheme_Extend", "Gr_Ext"]),
    ("Hex_Digit", ["Hex_Digit", "Hex"]),
    ("IDS_Binary_Operator", ["IDS_Binary_Operator", "IDSB"]),
    ("IDS_Trinary_Operator", ["IDS_Trinary_Operator", "IDST"]),
    ("ID_Continue", ["ID_Continue", "IDC"]),
    ("ID_Start", ["ID_Start", "IDS"]),
    ("Ideographic", ["Ideographic", "Ideo"]),
    ("Join_Control", ["Join_Control", "Join_C"]),
    ("Logical_Order_Exception", ["Logical_Order_Exception", "LOE"]),
    ("Lowercase", ["Lowercase", "Lower"]),
    ("Math", ["Math"]),
    ("Noncharacter_Code_Point", ["Noncharacter_Code_Point", "NChar"]),
    ("Pattern_Syntax", ["Pattern_Syntax", "Pat_Syn"]),
    ("Pattern_White_Space", ["Pattern_White_Space", "Pat_WS"]),
    ("Quotation_Mark", ["Quotation_Mark", "QMark"]),
    ("Radical", ["Radical"]),
    ("Regional_Indicator", ["Regional_Indicator", "RI"]),
    ("Sentence_Terminal", ["Sentence_Terminal", "STerm"]),
    ("Soft_Dotted", ["Soft_Dotted", "SD"]),
    ("Terminal_Punctuation", ["Terminal_Punctuation", "Term"]),
    ("Unified_Ideograph", ["Unified_Ideograph", "UIdeo"]),
    ("Uppercase", ["Uppercase", "Upper"]),
    ("Variation_Selector", ["Variation_Selector", "VS"]),
    ("White_Space", ["White_Space", "space"]),
    ("XID_Continue", ["XID_Continue", "XIDC"]),
    ("XID_Start", ["XID_Start", "XIDS"]),
]

# ECMA-262 Table 67: Binary properties of strings (`v` flag only).
STRING_PROPS = [
    "Basic_Emoji",
    "Emoji_Keycap_Sequence",
    "RGI_Emoji_Modifier_Sequence",
    "RGI_Emoji_Flag_Sequence",
    "RGI_Emoji_Tag_Sequence",
    "RGI_Emoji_ZWJ_Sequence",
    "RGI_Emoji",
]

GC_GROUPS = {
    "LC": ["Lu", "Ll", "Lt"],
    "L": ["Lu", "Ll", "Lt", "Lm", "Lo"],
    "M": ["Mn", "Mc", "Me"],
    "N": ["Nd", "Nl", "No"],
    "P": ["Pc", "Pd", "Ps", "Pe", "Pi", "Pf", "Po"],
    "S": ["Sm", "Sc", "Sk", "So"],
    "Z": ["Zs", "Zl", "Zp"],
    "C": ["Cc", "Cf", "Cs", "Co", "Cn"],
}


def download_all(ucd_dir: Path, force: bool = False) -> None:
    ucd_dir.mkdir(parents=True, exist_ok=True)
    for local_name, rel_url in UCD_FILES:
        dest = ucd_dir / local_name
        if dest.exists() and not force:
            continue
        url = BASE_URL + rel_url
        print(f"Downloading {url} -> {dest}", file=sys.stderr)
        req = urllib.request.Request(url, headers={"User-Agent": "feather-regexp/0.1"})
        with urllib.request.urlopen(req, timeout=30) as resp:
            data = resp.read()
        dest.write_bytes(data)


def parse_range(s: str) -> tuple[int, int]:
    s = s.strip()
    if ".." in s:
        a, b = s.split("..", 1)
        return int(a, 16), int(b, 16)
    v = int(s, 16)
    return v, v


def normalize_ranges(ranges: list[tuple[int, int]]) -> list[tuple[int, int]]:
    if not ranges:
        return []
    ranges = sorted(ranges)
    out = [ranges[0]]
    for lo, hi in ranges[1:]:
        plo, phi = out[-1]
        if lo <= phi + 1:
            if hi > phi:
                out[-1] = (plo, hi)
        else:
            out.append((lo, hi))
    return out


def complement_ranges(ranges: list[tuple[int, int]], max_cp: int = 0x10FFFF) -> list[tuple[int, int]]:
    ranges = normalize_ranges(ranges)
    out = []
    cur = 0
    for lo, hi in ranges:
        if cur < lo:
            out.append((cur, lo - 1))
        cur = hi + 1
    if cur <= max_cp:
        out.append((cur, max_cp))
    return out


def parse_prop_file(path: Path) -> dict[str, list[tuple[int, int]]]:
    props: dict[str, list[tuple[int, int]]] = defaultdict(list)
    for raw in path.read_text(encoding="utf-8").splitlines():
        line = raw.split("#", 1)[0].strip()
        if not line:
            continue
        fields = [f.strip() for f in line.split(";")]
        if len(fields) < 2:
            continue
        lo, hi = parse_range(fields[0])
        props[fields[1]].append((lo, hi))
    return {k: normalize_ranges(v) for k, v in props.items()}


def parse_property_value_aliases(path: Path) -> tuple[dict[str, str], dict[str, str], dict[str, str]]:
    """Returns:
    - gc_alias_to_short: alias -> short canonical (e.g. 'Letter' -> 'L', 'Lu' -> 'Lu')
    - sc_alias_to_short: alias -> 4-letter short canonical (e.g. 'Latin' -> 'Latn')
    - sc_long_to_short: long name -> 4-letter short canonical
    """
    gc_map: dict[str, str] = {}
    sc_map: dict[str, str] = {}
    sc_long_to_short: dict[str, str] = {}
    for raw in path.read_text(encoding="utf-8").splitlines():
        line = raw.split("#", 1)[0].strip()
        if not line:
            continue
        fields = [f.strip() for f in line.split(";")]
        if len(fields) < 3:
            continue
        prop = fields[0]
        short = fields[1]
        if prop == "gc":
            for alias in fields[1:]:
                if alias:
                    gc_map[alias] = short
        elif prop == "sc":
            # ECMA-262 22.2.2.9 excludes Katakana_Or_Hiragana (Hrkt), which is
            # a composite alias in UAX #24 not assigned to any code point.
            if short == "Hrkt":
                continue
            sc_long_to_short[fields[2]] = short
            for alias in fields[1:]:
                if alias:
                    sc_map[alias] = short
    return gc_map, sc_map, sc_long_to_short


def parse_case_folding(path: Path) -> tuple[list[tuple[int, int]], list[list[int]]]:
    """ECMA-262 Unicode Canonicalize: CaseFolding.txt status C and S."""
    mapping: dict[int, int] = {}
    for raw in path.read_text(encoding="utf-8").splitlines():
        line = raw.split("#", 1)[0].strip()
        if not line:
            continue
        fields = [f.strip() for f in line.split(";")]
        if len(fields) < 3:
            continue
        status = fields[1]
        if status not in ("C", "S"):
            continue
        src = int(fields[0], 16)
        dst = int(fields[2], 16)
        if src != dst:
            mapping[src] = dst

    # Build equivalence classes of size >= 2
    by_canon: dict[int, set[int]] = defaultdict(set)
    for src, dst in mapping.items():
        # Verify canonical target doesn't fold further
        assert dst not in mapping, f"Chained case fold: {src:#x} -> {dst:#x}"
        by_canon[dst].add(dst)
        by_canon[dst].add(src)

    canon_pairs = sorted(mapping.items())
    equiv_groups = sorted(sorted(group) for group in by_canon.values() if len(group) >= 2)
    return canon_pairs, equiv_groups


def parse_non_unicode_canon(
    unicode_data_path: Path, special_casing_path: Path
) -> tuple[list[tuple[int, int]], list[list[int]]]:
    """ECMA-262 22.2.2.7.2 Canonicalize(rer, ch) when Unicode is false."""
    # Unconditional SpecialCasing uppercase mappings (empty condition field).
    special_upper: dict[int, list[int]] = {}
    for raw in special_casing_path.read_text(encoding="utf-8").splitlines():
        line = raw.split("#", 1)[0].strip()
        if not line:
            continue
        fields = [f.strip() for f in line.split(";")]
        if len(fields) >= 5 and fields[4]:
            # Conditional mapping (e.g. Final_Sigma or language-specific) -> ignored for default single-char toUpperCase
            continue
        cp = int(fields[0], 16)
        upper_str = fields[3]
        upper_cps = [int(x, 16) for x in upper_str.split()] if upper_str else []
        special_upper[cp] = upper_cps

    # Simple uppercase from UnicodeData.txt (field 12).
    simple_upper: dict[int, int] = {}
    for raw in unicode_data_path.read_text(encoding="utf-8").splitlines():
        if not raw.strip():
            continue
        fields = raw.split(";")
        cp = int(fields[0], 16)
        if cp > 0xFFFF:
            continue
        if fields[12]:
            simple_upper[cp] = int(fields[12], 16)

    mapping: dict[int, int] = {}
    for ch in range(0x10000):
        if ch in special_upper:
            ups = special_upper[ch]
            if len(ups) != 1 or ups[0] > 0xFFFF:
                # Multi-code-unit uppercase -> return ch unchanged.
                continue
            cu = ups[0]
        elif ch in simple_upper:
            cu = simple_upper[ch]
            if cu > 0xFFFF:
                continue
        else:
            continue
        if ch >= 128 and cu < 128:
            continue
        if cu != ch:
            mapping[ch] = cu

    by_canon: dict[int, set[int]] = defaultdict(set)
    for ch in range(0x10000):
        c = mapping.get(ch, ch)
        if c != ch:
            by_canon[c].add(c)
            by_canon[c].add(ch)

    # Check whether any target itself maps further (it shouldn't, but resolve if so).
    for ch, cu in list(mapping.items()):
        assert cu not in mapping, f"Chained non-u canon: {ch:#x} -> {cu:#x} -> {mapping[cu]:#x}"

    canon_pairs = sorted(mapping.items())
    equiv_groups = sorted(sorted(group) for group in by_canon.values() if len(group) >= 2)
    return canon_pairs, equiv_groups


def parse_scripts(
    scripts_path: Path,
    scx_path: Path,
    sc_long_to_short: dict[str, str],
    all_sc_shorts: list[str],
) -> tuple[dict[str, list[tuple[int, int]]], dict[str, list[tuple[int, int]]]]:
    raw_sc = parse_prop_file(scripts_path)
    sc_by_short: dict[str, list[tuple[int, int]]] = {s: [] for s in all_sc_shorts}
    assigned_sc: list[tuple[int, int]] = []
    for long_name, ranges in raw_sc.items():
        short = sc_long_to_short[long_name]
        sc_by_short[short].extend(ranges)
        assigned_sc.extend(ranges)
    # Unknown (Zzzz) is everything not listed in Scripts.txt
    sc_by_short["Zzzz"] = complement_ranges(assigned_sc)
    for s in sc_by_short:
        sc_by_short[s] = normalize_ranges(sc_by_short[s])

    # Script_Extensions: start from Script, then for every entry in ScriptExtensions.txt,
    # remove the code point range from its default Script and add it to each listed extension script.
    scx_add: dict[str, list[tuple[int, int]]] = defaultdict(list)
    scx_override_ranges: list[tuple[int, int]] = []
    for raw in scx_path.read_text(encoding="utf-8").splitlines():
        line = raw.split("#", 1)[0].strip()
        if not line:
            continue
        fields = [f.strip() for f in line.split(";")]
        if len(fields) < 2:
            continue
        lo, hi = parse_range(fields[0])
        scx_override_ranges.append((lo, hi))
        for short in fields[1].split():
            scx_add[short].append((lo, hi))

    scx_override_ranges = normalize_ranges(scx_override_ranges)
    # Helper to subtract sorted ranges b from sorted ranges a
    def subtract_ranges(a: list[tuple[int, int]], b: list[tuple[int, int]]) -> list[tuple[int, int]]:
        out: list[tuple[int, int]] = []
        j = 0
        for lo, hi in a:
            cur = lo
            while j < len(b) and b[j][1] < cur:
                j += 1
            k = j
            while k < len(b) and b[k][0] <= hi:
                blo, bhi = b[k]
                if blo > cur:
                    out.append((cur, blo - 1))
                cur = bhi + 1
                if cur > hi:
                    break
                k += 1
            if cur <= hi:
                out.append((cur, hi))
        return out

    scx_by_short: dict[str, list[tuple[int, int]]] = {}
    for short in all_sc_shorts:
        base = subtract_ranges(sc_by_short[short], scx_override_ranges)
        combined = normalize_ranges(base + scx_add.get(short, []))
        scx_by_short[short] = combined

    return sc_by_short, scx_by_short


def parse_emoji_sequences(
    seq_path: Path, zwj_path: Path
) -> dict[str, tuple[list[tuple[int, int]], list[list[int]]]]:
    """Parses emoji-sequences.txt and emoji-zwj-sequences.txt for ECMA-262 Table 67."""
    # Map property -> (single code point ranges, multi-cp sequences)
    singles: dict[str, list[tuple[int, int]]] = defaultdict(list)
    multis: dict[str, list[list[int]]] = defaultdict(list)

    for path in (seq_path, zwj_path):
        for raw in path.read_text(encoding="utf-8").splitlines():
            line = raw.split("#", 1)[0].strip()
            if not line:
                continue
            fields = [f.strip() for f in line.split(";")]
            if len(fields) < 2:
                continue
            prop = fields[1]
            if prop not in STRING_PROPS:
                continue
            cp_field = fields[0]
            if ".." in cp_field:
                lo, hi = parse_range(cp_field)
                singles[prop].append((lo, hi))
            else:
                cps = [int(x, 16) for x in cp_field.split()]
                if len(cps) == 1:
                    singles[prop].append((cps[0], cps[0]))
                else:
                    multis[prop].append(cps)

    result: dict[str, tuple[list[tuple[int, int]], list[list[int]]]] = {}
    for prop in STRING_PROPS:
        if prop == "RGI_Emoji":
            continue
        s_ranges = normalize_ranges(singles[prop])
        # Deduplicate & sort multi-cp sequences
        m_seqs = sorted({tuple(seq) for seq in multis[prop]})
        result[prop] = (s_ranges, [list(t) for t in m_seqs])

    # RGI_Emoji is the union of the other 6 string properties (ECMA-262 Table 67 / UTS #51)
    all_s: list[tuple[int, int]] = []
    all_m: set[tuple[int, ...]] = set()
    for prop, (s_ranges, m_seqs) in result.items():
        all_s.extend(s_ranges)
        for seq in m_seqs:
            all_m.add(tuple(seq))
    result["RGI_Emoji"] = (normalize_ranges(all_s), [list(t) for t in sorted(all_m)])
    return result


def pack_ranges(ranges: list[tuple[int, int]]) -> list[int]:
    """Encodes inclusive (lo, hi) code-point ranges into a compact u32 stream.
    Encoding:
      - If hi - lo <= 1022: one u32 = (lo << 10) | (hi - lo)  (bit 31 = 0)
        Wait: lo <= 0x10FFFF fits in 21 bits! 21 + 10 = 31 bits! Bit 31 is free!
      - If hi - lo >= 1023: two u32s = (1 << 31) | lo, followed by hi.
    """
    out: list[int] = []
    for lo, hi in ranges:
        assert 0 <= lo <= hi <= 0x10FFFF
        diff = hi - lo
        if diff <= 1023:
            out.append((lo << 10) | diff)
        else:
            out.append((1 << 31) | lo)
            out.append(hi)
    return out


def main() -> None:
    force = "--force" in sys.argv
    script_dir = Path(__file__).resolve().parent
    crate_dir = script_dir.parent
    engine_dir = crate_dir.parent.parent
    ucd_dir = engine_dir / "target" / "regexp" / "ucd"
    out_path = crate_dir / "src" / "unicode_tables.rs"

    download_all(ucd_dir, force=force)

    gc_alias_to_short, sc_alias_to_short, sc_long_to_short = parse_property_value_aliases(
        ucd_dir / "PropertyValueAliases.txt"
    )

    # 1. Case folding
    canon_u_pairs, equiv_u_groups = parse_case_folding(ucd_dir / "CaseFolding.txt")
    canon_nu_pairs, equiv_nu_groups = parse_non_unicode_canon(
        ucd_dir / "UnicodeData.txt", ucd_dir / "SpecialCasing.txt"
    )

    # 2. General_Category (leaf categories from DerivedGeneralCategory.txt)
    gc_leaf = parse_prop_file(ucd_dir / "DerivedGeneralCategory.txt")
    gc_leaf_names = sorted(gc_leaf.keys())
    assert len(gc_leaf_names) == 30, f"Expected 30 leaf GCs, got {len(gc_leaf_names)}"
    gc_all_names = sorted(set(gc_leaf_names) | set(GC_GROUPS.keys()))

    # 3. Script & Script_Extensions
    all_sc_shorts = sorted(set(sc_alias_to_short.values()))
    sc_by_short, scx_by_short = parse_scripts(
        ucd_dir / "Scripts.txt",
        ucd_dir / "ScriptExtensions.txt",
        sc_long_to_short,
        all_sc_shorts,
    )

    # 4. Binary properties
    raw_bin: dict[str, list[tuple[int, int]]] = {}
    for fname in (
        "PropList.txt",
        "DerivedCoreProperties.txt",
        "DerivedBinaryProperties.txt",
        "DerivedNormalizationProps.txt",
        "emoji-data.txt",
    ):
        for k, v in parse_prop_file(ucd_dir / fname).items():
            raw_bin[k] = v

    raw_bin["ASCII"] = [(0x0000, 0x007F)]
    raw_bin["Any"] = [(0x0000, 0x10FFFF)]
    raw_bin["Assigned"] = complement_ranges(gc_leaf["Cn"])

    bin_by_name: dict[str, list[tuple[int, int]]] = {}
    for canon_name, _aliases in BINARY_PROPS:
        assert canon_name in raw_bin, f"Missing binary property: {canon_name}"
        bin_by_name[canon_name] = raw_bin[canon_name]

    # Check Zs for WhiteSpace sanity
    print(f"Zs ranges: {[(hex(a), hex(b)) for a, b in gc_leaf['Zs']]}", file=sys.stderr)

    # 5. Properties of strings
    str_props = parse_emoji_sequences(
        ucd_dir / "emoji-sequences.txt", ucd_dir / "emoji-zwj-sequences.txt"
    )

    # Pack all range tables into one flat `PROP_RANGES: &[u32]`.
    # We assign each range-based property a (start_idx, len) slice in PROP_RANGES:
    # - 30 leaf General_Category
    # - all Scripts
    # - all Script_Extensions (sharing slice with Script when identical!)
    # - 53 Binary properties
    # - 6 single-cp parts of non-RGI_Emoji string properties
    range_pool: list[int] = []
    range_dedup: dict[tuple[int, ...], tuple[int, int]] = {}

    def add_ranges(ranges: list[tuple[int, int]]) -> tuple[int, int]:
        packed = tuple(pack_ranges(ranges))
        if packed in range_dedup:
            return range_dedup[packed]
        start = len(range_pool)
        range_pool.extend(packed)
        span = (start, len(packed))
        range_dedup[packed] = span
        return span

    gc_leaf_spans = [add_ranges(gc_leaf[name]) for name in gc_leaf_names]
    gc_leaf_idx = {name: i for i, name in enumerate(gc_leaf_names)}

    sc_spans = [add_ranges(sc_by_short[s]) for s in all_sc_shorts]
    scx_spans = [add_ranges(scx_by_short[s]) for s in all_sc_shorts]
    sc_idx = {s: i for i, s in enumerate(all_sc_shorts)}

    bin_canon_names = [c for c, _ in BINARY_PROPS]
    bin_spans = [add_ranges(bin_by_name[c]) for c in bin_canon_names]
    bin_idx = {c: i for i, c in enumerate(bin_canon_names)}

    # String properties (store the 6 base ones; RGI_Emoji = all 6!)
    base_str_prop_names = [p for p in STRING_PROPS if p != "RGI_Emoji"]
    str_single_spans: list[tuple[int, int]] = []
    str_cp_pool: list[int] = []
    str_seq_entries: list[tuple[int, int]] = []  # (offset_in_cp_pool, len)
    str_prop_seq_spans: list[tuple[int, int]] = []  # (offset_in_seq_entries, count)

    for prop in base_str_prop_names:
        s_ranges, m_seqs = str_props[prop]
        str_single_spans.append(add_ranges(s_ranges))
        seq_start = len(str_seq_entries)
        for seq in m_seqs:
            cp_off = len(str_cp_pool)
            str_cp_pool.extend(seq)
            str_seq_entries.append((cp_off, len(seq)))
        str_prop_seq_spans.append((seq_start, len(m_seqs)))

    # Build General_Category bitmask for all canonical GC names (leaf + group)
    gc_canon_list = gc_all_names
    gc_canon_idx = {name: i for i, name in enumerate(gc_canon_list)}
    gc_canon_masks: list[int] = []
    for name in gc_canon_list:
        if name in GC_GROUPS:
            mask = 0
            for leaf in GC_GROUPS[name]:
                mask |= 1 << gc_leaf_idx[leaf]
            gc_canon_masks.append(mask)
        else:
            gc_canon_masks.append(1 << gc_leaf_idx[name])

    # Build sorted alias tables
    gc_aliases = sorted((alias, gc_canon_idx[short]) for alias, short in gc_alias_to_short.items())
    sc_aliases = sorted((alias, sc_idx[short]) for alias, short in sc_alias_to_short.items())
    bin_aliases = sorted(
        (alias, bin_idx[canon])
        for canon, aliases in BINARY_PROPS
        for alias in aliases
    )

    # Flatten equivalence classes for Unicode and Non-Unicode case folding
    def flatten_equiv(groups: list[list[int]]) -> tuple[list[int], list[int], list[tuple[int, int]]]:
        data: list[int] = []
        offsets: list[int] = [0]
        members: list[tuple[int, int]] = []
        for gi, g in enumerate(groups):
            data.extend(g)
            offsets.append(len(data))
            for cp in g:
                members.append((cp, gi))
        members.sort()
        return data, offsets, members

    eu_data, eu_offsets, eu_members = flatten_equiv(equiv_u_groups)
    enu_data, enu_offsets, enu_members = flatten_equiv(equiv_nu_groups)

    print(
        f"Stats (Unicode {UNICODE_VERSION}):\n"
        f"  PROP_RANGES u32s: {len(range_pool)} ({len(range_pool)*4/1024:.1f} KiB)\n"
        f"  String prop CPs:  {len(str_cp_pool)} ({len(str_cp_pool)*4/1024:.1f} KiB), {len(str_seq_entries)} seqs\n"
        f"  Canon U pairs:    {len(canon_u_pairs)}, equiv groups: {len(equiv_u_groups)}\n"
        f"  Canon NU pairs:   {len(canon_nu_pairs)}, equiv groups: {len(equiv_nu_groups)}\n"
        f"  GC aliases: {len(gc_aliases)}, SC aliases: {len(sc_aliases)}, BIN aliases: {len(bin_aliases)}",
        file=sys.stderr,
    )

    # Emit Rust file
    lines: list[str] = []
    w = lines.append

    w(f"//! Generated Unicode {UNICODE_VERSION} tables for `feather-regexp`.")
    w("//!")
    w("//! Generated by `tools/gen_unicode.py` from Unicode Character Database")
    w(f"//! version {UNICODE_VERSION}. Do not edit by hand.")
    w("")
    w("#![allow(clippy::unreadable_literal)]")
    w("")
    w(f'pub(crate) const UNICODE_VERSION: &str = "{UNICODE_VERSION}";')
    w("")

    # Helper to format arrays compactly
    def emit_u32_array(name: str, vals: list[int], per_line: int = 8) -> None:
        w(f"pub(crate) static {name}: [u32; {len(vals)}] = [")
        for i in range(0, len(vals), per_line):
            chunk = ", ".join(f"0x{v:08X}" for v in vals[i : i + per_line])
            w(f"    {chunk},")
        w("];")
        w("")

    def emit_u16_array(name: str, vals: list[int], per_line: int = 12) -> None:
        w(f"pub(crate) static {name}: [u16; {len(vals)}] = [")
        for i in range(0, len(vals), per_line):
            chunk = ", ".join(f"0x{v:04X}" for v in vals[i : i + per_line])
            w(f"    {chunk},")
        w("];")
        w("")

    def emit_pair_array(name: str, ty: str, vals: list[tuple[int, int]], hex_a: bool, hex_b: bool, per_line: int = 6) -> None:
        w(f"pub(crate) static {name}: [({ty}); {len(vals)}] = [")
        for i in range(0, len(vals), per_line):
            items = []
            for a, b in vals[i : i + per_line]:
                sa = f"0x{a:X}" if hex_a else str(a)
                sb = f"0x{b:X}" if hex_b else str(b)
                items.append(f"({sa}, {sb})")
            w(f"    {', '.join(items)},")
        w("];")
        w("")

    # 1. Case folding tables
    emit_pair_array("CANON_UNICODE", "u32, u32", canon_u_pairs, True, True, 6)
    emit_u32_array("EQUIV_UNICODE_DATA", eu_data, 8)
    emit_u16_array("EQUIV_UNICODE_OFFSETS", eu_offsets, 12)
    emit_pair_array("EQUIV_UNICODE_MEMBERS", "u32, u16", eu_members, True, False, 6)

    emit_pair_array("CANON_NON_UNICODE", "u16, u16", canon_nu_pairs, True, True, 6)
    emit_u16_array("EQUIV_NON_UNICODE_DATA", enu_data, 12)
    emit_u16_array("EQUIV_NON_UNICODE_OFFSETS", enu_offsets, 12)
    emit_pair_array("EQUIV_NON_UNICODE_MEMBERS", "u16, u16", enu_members, True, False, 6)

    # 2. Flat range pool & property spans
    emit_u32_array("PROP_RANGES", range_pool, 8)
    emit_pair_array("GC_LEAF_SPANS", "u32, u16", gc_leaf_spans, False, False, 8)
    w(f"pub(crate) static GC_CANON_MASKS: [u32; {len(gc_canon_masks)}] = [")
    for i in range(0, len(gc_canon_masks), 6):
        chunk = ", ".join(f"0x{v:08X}" for v in gc_canon_masks[i : i + 6])
        w(f"    {chunk},")
    w("];")
    w("")
    emit_pair_array("SC_SPANS", "u32, u16", sc_spans, False, False, 8)
    emit_pair_array("SCX_SPANS", "u32, u16", scx_spans, False, False, 8)
    emit_pair_array("BIN_SPANS", "u32, u16", bin_spans, False, False, 8)

    # Indices of ID_Start, ID_Continue, Zs for parser / \s fast lookup
    w(f"pub(crate) const BIN_ID_START: usize = {bin_idx['ID_Start']};")
    w(f"pub(crate) const BIN_ID_CONTINUE: usize = {bin_idx['ID_Continue']};")
    w(f"pub(crate) const GC_LEAF_ZS: usize = {gc_leaf_idx['Zs']};")
    w("")

    # 3. Alias lookup tables (sorted by alias string for binary search)
    def emit_alias_table(name: str, items: list[tuple[str, int]]) -> None:
        w(f"pub(crate) static {name}: [(&str, u16); {len(items)}] = [")
        for alias, idx in items:
            w(f'    ("{alias}", {idx}),')
        w("];")
        w("")

    emit_alias_table("GC_ALIASES", gc_aliases)
    emit_alias_table("SC_ALIASES", sc_aliases)
    emit_alias_table("BIN_ALIASES", bin_aliases)

    # 4. String properties (6 base tables; index 6 is RGI_Emoji = union of 0..6)
    w(f"pub(crate) static STR_PROP_NAMES: [&str; {len(STRING_PROPS)}] = [")
    for name in sorted(STRING_PROPS):
        w(f'    "{name}",')
    w("];")
    w("")
    # Map sorted STR_PROP_NAMES index -> base index (0..6, or 6 for RGI_Emoji)
    base_name_to_id = {name: i for i, name in enumerate(base_str_prop_names)}
    base_name_to_id["RGI_Emoji"] = len(base_str_prop_names)
    sorted_str_ids = [base_name_to_id[name] for name in sorted(STRING_PROPS)]
    w(f"pub(crate) static STR_PROP_IDS: [u8; {len(sorted_str_ids)}] = {sorted_str_ids};")
    w("")
    emit_pair_array("STR_PROP_SINGLE_SPANS", "u32, u16", str_single_spans, False, False, 6)
    emit_pair_array("STR_PROP_SEQ_SPANS", "u16, u16", str_prop_seq_spans, False, False, 6)
    emit_pair_array("STR_SEQ_ENTRIES", "u16, u8", str_seq_entries, False, False, 8)
    emit_u32_array("STR_SEQ_CPS", str_cp_pool, 8)

    out_path.write_text("\n".join(lines) + "\n", encoding="utf-8", newline="\n")
    print(f"Wrote {out_path} ({out_path.stat().st_size / 1024:.1f} KiB)", file=sys.stderr)


if __name__ == "__main__":
    main()
