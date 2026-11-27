"""Generate `crates/js/src/unicode_norm.rs` from Unicode Character Database files.

Run from `engine/`:
    python -I crates/js/tools/gen_unicode_norm.py
"""
import os
import sys

UCD_DIR = os.path.join('target', 'regexp', 'ucd')
OUT_PATH = os.path.join('crates', 'js', 'src', 'unicode_norm.rs')


def parse_ranges(path, prop_name):
    ranges = []
    with open(path, encoding='utf-8') as f:
        for line in f:
            line = line.split('#', 1)[0].strip()
            if not line:
                continue
            parts = [p.strip() for p in line.split(';')]
            if len(parts) < 2 or parts[1] != prop_name:
                continue
            if '..' in parts[0]:
                a, b = parts[0].split('..')
                ranges.append((int(a, 16), int(b, 16)))
            else:
                v = int(parts[0], 16)
                ranges.append((v, v))
    ranges.sort()
    merged = []
    for a, b in ranges:
        if merged and a <= merged[-1][1] + 1:
            merged[-1] = (merged[-1][0], max(merged[-1][1], b))
        else:
            merged.append((a, b))
    return merged


def main():
    exclusions = set()
    for a, b in parse_ranges(os.path.join(UCD_DIR, 'DerivedNormalizationProps.txt'), 'Full_Composition_Exclusion'):
        for cp in range(a, b + 1):
            exclusions.add(cp)

    cased_ranges = parse_ranges(os.path.join(UCD_DIR, 'DerivedCoreProperties.txt'), 'Cased')
    case_ignorable_ranges = parse_ranges(os.path.join(UCD_DIR, 'DerivedCoreProperties.txt'), 'Case_Ignorable')

    ccc_map = {}
    canon_decomp = {}
    compat_decomp = {}

    with open(os.path.join(UCD_DIR, 'UnicodeData.txt'), encoding='utf-8') as f:
        for line in f:
            line = line.strip()
            if not line:
                continue
            fields = line.split(';')
            cp = int(fields[0], 16)
            ccc = int(fields[3])
            if ccc != 0:
                ccc_map[cp] = ccc
            decomp = fields[5].strip()
            if decomp:
                if decomp.startswith('<'):
                    tokens = decomp.split()[1:]
                    compat_decomp[cp] = [int(t, 16) for t in tokens]
                else:
                    tokens = decomp.split()
                    canon_decomp[cp] = [int(t, 16) for t in tokens]

    # Coalesce CCC ranges
    ccc_ranges = []
    for cp in sorted(ccc_map):
        val = ccc_map[cp]
        if ccc_ranges and ccc_ranges[-1][2] == val and cp == ccc_ranges[-1][1] + 1:
            ccc_ranges[-1] = (ccc_ranges[-1][0], cp, val)
        else:
            ccc_ranges.append((cp, cp, val))

    # Build combined decomposition table: (cp, offset, len_and_flag)
    # bit 7 of len_and_flag = 1 if compat, 0 if canonical.
    decomp_data = []
    decomp_entries = []
    all_decomp_cps = sorted(set(canon_decomp.keys()) | set(compat_decomp.keys()))
    for cp in all_decomp_cps:
        if cp in canon_decomp:
            seq = canon_decomp[cp]
            flag = 0
        else:
            seq = compat_decomp[cp]
            flag = 0x80
        assert len(seq) < 128
        offset = len(decomp_data)
        decomp_data.extend(seq)
        decomp_entries.append((cp, offset, len(seq) | flag))

    # Canonical composition pairs (excluding Full_Composition_Exclusion, non-starter first)
    compose_pairs = []
    for cp, seq in sorted(canon_decomp.items()):
        if len(seq) == 2 and cp not in exclusions and ccc_map.get(seq[0], 0) == 0:
            key = (seq[0] << 21) | seq[1]
            compose_pairs.append((key, cp))
    compose_pairs.sort()

    with open(OUT_PATH, 'w', encoding='utf-8', newline='\n') as out:
        out.write('//! Unicode normalization (UAX #15: NFC, NFD, NFKC, NFKD) and\n')
        out.write('//! Final_Sigma case properties (Cased, Case_Ignorable).\n')
        out.write('//!\n')
        out.write('//! Generated from Unicode 17.0.0 UCD by `tools/gen_unicode_norm.py`.\n\n')

        out.write('#[derive(Clone, Copy, PartialEq, Eq)]\n')
        out.write('pub(crate) enum NormForm {\n    Nfc,\n    Nfd,\n    Nfkc,\n    Nfkd,\n}\n\n')

        out.write('const S_BASE: u32 = 0xAC00;\n')
        out.write('const L_BASE: u32 = 0x1100;\n')
        out.write('const V_BASE: u32 = 0x1161;\n')
        out.write('const T_BASE: u32 = 0x11A7;\n')
        out.write('const L_COUNT: u32 = 19;\n')
        out.write('const V_COUNT: u32 = 21;\n')
        out.write('const T_COUNT: u32 = 28;\n')
        out.write('const N_COUNT: u32 = V_COUNT * T_COUNT;\n')
        out.write('const S_COUNT: u32 = L_COUNT * N_COUNT;\n\n')

        out.write('fn in_ranges(ranges: &[(u32, u32)], cp: u32) -> bool {\n')
        out.write('    ranges\n')
        out.write('        .binary_search_by(|&(start, end)| {\n')
        out.write('            if cp < start {\n')
        out.write('                std::cmp::Ordering::Greater\n')
        out.write('            } else if cp > end {\n')
        out.write('                std::cmp::Ordering::Less\n')
        out.write('            } else {\n')
        out.write('                std::cmp::Ordering::Equal\n')
        out.write('            }\n')
        out.write('        })\n')
        out.write('        .is_ok()\n')
        out.write('}\n\n')

        out.write('pub(crate) fn is_cased(cp: u32) -> bool {\n    in_ranges(CASED_RANGES, cp)\n}\n\n')
        out.write('pub(crate) fn is_case_ignorable(cp: u32) -> bool {\n    in_ranges(CASE_IGNORABLE_RANGES, cp)\n}\n\n')

        out.write('fn ccc(cp: u32) -> u8 {\n')
        out.write('    match CCC_RANGES.binary_search_by(|&(start, end, _)| {\n')
        out.write('        if cp < start {\n')
        out.write('            std::cmp::Ordering::Greater\n')
        out.write('        } else if cp > end {\n')
        out.write('            std::cmp::Ordering::Less\n')
        out.write('        } else {\n')
        out.write('            std::cmp::Ordering::Equal\n')
        out.write('        }\n')
        out.write('    }) {\n')
        out.write('        Ok(i) => CCC_RANGES[i].2,\n')
        out.write('        Err(_) => 0,\n')
        out.write('    }\n')
        out.write('}\n\n')

        out.write('fn decompose_one(cp: u32, compat: bool, out: &mut Vec<u32>) {\n')
        out.write('    // Algorithmic Hangul syllable decomposition.\n')
        out.write('    if (S_BASE..S_BASE + S_COUNT).contains(&cp) {\n')
        out.write('        let s_index = cp - S_BASE;\n')
        out.write('        let l = L_BASE + s_index / N_COUNT;\n')
        out.write('        let v = V_BASE + (s_index % N_COUNT) / T_COUNT;\n')
        out.write('        let t = T_BASE + s_index % T_COUNT;\n')
        out.write('        out.push(l);\n')
        out.write('        out.push(v);\n')
        out.write('        if t != T_BASE {\n')
        out.write('            out.push(t);\n')
        out.write('        }\n')
        out.write('        return;\n')
        out.write('    }\n')
        out.write('    if let Ok(i) = DECOMP_ENTRIES.binary_search_by_key(&cp, |e| e.0) {\n')
        out.write('        let (_, offset, len_flag) = DECOMP_ENTRIES[i];\n')
        out.write('        let is_compat = len_flag & 0x80 != 0;\n')
        out.write('        if !is_compat || compat {\n')
        out.write('            let len = usize::from(len_flag & 0x7F);\n')
        out.write('            let start = offset as usize;\n')
        out.write('            for &sub in &DECOMP_DATA[start..start + len] {\n')
        out.write('                decompose_one(sub, compat, out);\n')
        out.write('            }\n')
        out.write('            return;\n')
        out.write('        }\n')
        out.write('    }\n')
        out.write('    out.push(cp);\n')
        out.write('}\n\n')

        out.write('fn compose_pair(a: u32, b: u32) -> Option<u32> {\n')
        out.write('    // Algorithmic Hangul L + V -> LV.\n')
        out.write('    if (L_BASE..L_BASE + L_COUNT).contains(&a) && (V_BASE..V_BASE + V_COUNT).contains(&b) {\n')
        out.write('        let l_index = a - L_BASE;\n')
        out.write('        let v_index = b - V_BASE;\n')
        out.write('        return Some(S_BASE + (l_index * V_COUNT + v_index) * T_COUNT);\n')
        out.write('    }\n')
        out.write('    // Algorithmic Hangul LV + T -> LVT.\n')
        out.write('    if (S_BASE..S_BASE + S_COUNT).contains(&a)\n')
        out.write('        && (a - S_BASE).is_multiple_of(T_COUNT)\n')
        out.write('        && (T_BASE + 1..T_BASE + T_COUNT).contains(&b)\n')
        out.write('    {\n')
        out.write('        return Some(a + (b - T_BASE));\n')
        out.write('    }\n')
        out.write('    let key = (u64::from(a) << 21) | u64::from(b);\n')
        out.write('    COMPOSE_PAIRS\n')
        out.write('        .binary_search_by_key(&key, |e| e.0)\n')
        out.write('        .ok()\n')
        out.write('        .map(|i| COMPOSE_PAIRS[i].1)\n')
        out.write('}\n\n')

        out.write('fn canonical_order(buf: &mut [u32]) {\n')
        out.write('    let mut i = 1;\n')
        out.write('    while i < buf.len() {\n')
        out.write('        let c = ccc(buf[i]);\n')
        out.write('        if c == 0 {\n')
        out.write('            i += 1;\n')
        out.write('            continue;\n')
        out.write('        }\n')
        out.write('        let mut j = i;\n')
        out.write('        while j > 0 && ccc(buf[j - 1]) > c {\n')
        out.write('            buf.swap(j - 1, j);\n')
        out.write('            j -= 1;\n')
        out.write('        }\n')
        out.write('        i += 1;\n')
        out.write('    }\n')
        out.write('}\n\n')

        out.write('fn canonical_compose(buf: &mut Vec<u32>) {\n')
        out.write('    if buf.len() < 2 {\n')
        out.write('        return;\n')
        out.write('    }\n')
        out.write('    let mut starter_idx: Option<usize> = if ccc(buf[0]) == 0 { Some(0) } else { None };\n')
        out.write('    let mut last_ccc: u8 = ccc(buf[0]);\n')
        out.write('    let mut out_len = 1usize;\n')
        out.write('    for i in 1..buf.len() {\n')
        out.write('        let ch = buf[i];\n')
        out.write('        let ch_ccc = ccc(ch);\n')
        out.write('        let blocked = starter_idx.is_none() || (last_ccc != 0 && last_ccc >= ch_ccc);\n')
        out.write('        if !blocked\n')
        out.write('            && let Some(si) = starter_idx\n')
        out.write('            && let Some(composed) = compose_pair(buf[si], ch)\n')
        out.write('        {\n')
        out.write('            buf[si] = composed;\n')
        out.write('            continue;\n')
        out.write('        }\n')
        out.write('        if ch_ccc == 0 {\n')
        out.write('            starter_idx = Some(out_len);\n')
        out.write('            last_ccc = 0;\n')
        out.write('        } else {\n')
        out.write('            last_ccc = ch_ccc;\n')
        out.write('        }\n')
        out.write('        buf[out_len] = ch;\n')
        out.write('        out_len += 1;\n')
        out.write('    }\n')
        out.write('    buf.truncate(out_len);\n')
        out.write('}\n\n')

        out.write('/// Normalizes a UTF-16 code-unit slice, preserving unpaired surrogates.\n')
        out.write('pub(crate) fn normalize_utf16(units: &[u16], form: NormForm) -> Vec<u16> {\n')
        out.write('    let compat = matches!(form, NormForm::Nfkc | NormForm::Nfkd);\n')
        out.write('    let compose = matches!(form, NormForm::Nfc | NormForm::Nfkc);\n')
        out.write('    let mut buf: Vec<u32> = Vec::with_capacity(units.len());\n')
        out.write('    let mut i = 0;\n')
        out.write('    while i < units.len() {\n')
        out.write('        let u = units[i];\n')
        out.write('        let cp = if (0xD800..0xDC00).contains(&u)\n')
        out.write('            && let Some(&lo) = units.get(i + 1)\n')
        out.write('            && (0xDC00..0xE000).contains(&lo)\n')
        out.write('        {\n')
        out.write('            i += 2;\n')
        out.write('            0x10000 + ((u32::from(u) - 0xD800) << 10) + (u32::from(lo) - 0xDC00)\n')
        out.write('        } else {\n')
        out.write('            i += 1;\n')
        out.write('            u32::from(u)\n')
        out.write('        };\n')
        out.write('        decompose_one(cp, compat, &mut buf);\n')
        out.write('    }\n')
        out.write('    canonical_order(&mut buf);\n')
        out.write('    if compose {\n')
        out.write('        canonical_compose(&mut buf);\n')
        out.write('    }\n')
        out.write('    let mut out = Vec::with_capacity(buf.len());\n')
        out.write('    for cp in buf {\n')
        out.write('        if cp >= 0x10000 {\n')
        out.write('            let v = cp - 0x10000;\n')
        out.write('            out.push((0xD800 + (v >> 10)) as u16);\n')
        out.write('            out.push((0xDC00 + (v & 0x3FF)) as u16);\n')
        out.write('        } else {\n')
        out.write('            out.push(cp as u16);\n')
        out.write('        }\n')
        out.write('    }\n')
        out.write('    out\n')
        out.write('}\n\n')

        # Tables
        out.write(f'const CASED_RANGES: &[(u32, u32)] = &[\n')
        for i in range(0, len(cased_ranges), 4):
            chunk = ', '.join(f'(0x{a:X}, 0x{b:X})' for a, b in cased_ranges[i:i+4])
            out.write(f'    {chunk},\n')
        out.write('];\n\n')

        out.write(f'const CASE_IGNORABLE_RANGES: &[(u32, u32)] = &[\n')
        for i in range(0, len(case_ignorable_ranges), 4):
            chunk = ', '.join(f'(0x{a:X}, 0x{b:X})' for a, b in case_ignorable_ranges[i:i+4])
            out.write(f'    {chunk},\n')
        out.write('];\n\n')

        out.write(f'const CCC_RANGES: &[(u32, u32, u8)] = &[\n')
        for i in range(0, len(ccc_ranges), 4):
            chunk = ', '.join(f'(0x{a:X}, 0x{b:X}, {v})' for a, b, v in ccc_ranges[i:i+4])
            out.write(f'    {chunk},\n')
        out.write('];\n\n')

        out.write(f'const DECOMP_ENTRIES: &[(u32, u16, u8)] = &[\n')
        for i in range(0, len(decomp_entries), 4):
            chunk = ', '.join(f'(0x{cp:X}, {off}, {lf})' for cp, off, lf in decomp_entries[i:i+4])
            out.write(f'    {chunk},\n')
        out.write('];\n\n')

        out.write(f'const DECOMP_DATA: &[u32] = &[\n')
        for i in range(0, len(decomp_data), 8):
            chunk = ', '.join(f'0x{cp:X}' for cp in decomp_data[i:i+8])
            out.write(f'    {chunk},\n')
        out.write('];\n\n')

        out.write(f'const COMPOSE_PAIRS: &[(u64, u32)] = &[\n')
        for i in range(0, len(compose_pairs), 4):
            chunk = ', '.join(f'(0x{k:X}, 0x{cp:X})' for k, cp in compose_pairs[i:i+4])
            out.write(f'    {chunk},\n')
        out.write('];\n')

    print(
        f'Generated {OUT_PATH}: '
        f'cased={len(cased_ranges)}, case_ign={len(case_ignorable_ranges)}, '
        f'ccc={len(ccc_ranges)}, decomp={len(decomp_entries)} ({len(decomp_data)} cps), '
        f'compose={len(compose_pairs)}'
    )


if __name__ == '__main__':
    main()
