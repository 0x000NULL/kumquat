#!/usr/bin/env python3
"""Generates kumquat-core/src/codec/atrac3plus_tables.rs from docs/spec/atrac3plus-tables.md.

The tables are parsed from the clean-room spec, never retyped (docs/CLEAN-ROOM.md "Codecs").
Each prefix codebook is kept as its counts per length and its symbols in canonical order; the
script rebuilds the canonical codewords from the counts (the spec's rule C.0) and checks them
against the spec's own `bits=value` listing, and checks the spec's stated check values.

Run from the repository root: python scripts/gen-atrac3plus-tables.py
"""
import re
import sys

SRC = 'docs/spec/atrac3plus-tables.md'
OUT = 'kumquat-core/src/codec/atrac3plus_tables.rs'

text = open(SRC, encoding='utf-8').read()


def section(title):
    """The first fenced block after the heading that starts with `title`."""
    m = re.search(r'^#{3,4} ' + re.escape(title) + r'.*?$', text, re.M)
    assert m, title
    rest = text[m.end():]
    nxt = re.search(r'^#{3,4} ', rest, re.M)
    body = rest[:nxt.start()] if nxt else rest
    b = re.search(r'```\n(.*?)```', body, re.S)
    assert b, title
    return body, b.group(1)


def nums(block, kind=int):
    pat = r'-?\d+\.?\d*(?:e[-+]?\d+)?'
    return [kind(x) if kind is int else x for x in re.findall(pat, block)]


def after_colon(block):
    """Rows labelled `...: values`: the values only, in order."""
    out = []
    for line in block.splitlines():
        if ':' in line:
            out += line.split(':', 1)[1].split()
    return out


def ints(title, n):
    v = nums(section(title)[1])
    assert len(v) == n, (title, len(v))
    return v


def floats(title, n):
    v = nums(section(title)[1], str)
    assert len(v) == n, (title, len(v))
    return v


def labelled(title, n):
    v = after_colon(section(title)[1])
    assert len(v) == n, (title, len(v))
    return [int(x) for x in v]


def tables_by_label(title, label, n):
    """Blocks like `table 0:` followed by rows of numbers."""
    block = section(title)[1]
    out = []
    for line in block.splitlines():
        if line.strip().startswith(label):
            continue
        out += nums(line)
    assert len(out) == n, (title, len(out))
    return out


def book(title):
    body, block = section(title)
    m = re.search(r'counts per length 1\.\.12: ((?:\d+ ?){12})', body)
    assert m, title
    counts = [int(x) for x in m.group(1).split()]
    pairs = re.findall(r'([01]+)=(\d+)', block)
    assert sum(counts) == len(pairs), title
    # Canonical codes from the counts (C.0), compared with the listing.
    code, prev, k = 0, 0, 0
    first = True
    for length, cnt in enumerate(counts, 1):
        for _ in range(cnt):
            if first:
                code, first = 0, False
            else:
                code = (code + 1) << (length - prev)
            prev = length
            bits, _ = pairs[k]
            assert bits == format(code, '0%db' % length), (title, k, bits)
            k += 1
    kraft = sum(c / 2 ** (i + 1) for i, c in enumerate(counts))
    assert kraft == 1.0, (title, kraft)
    return counts, [int(v) for _, v in pairs]


QU_BOUND = ints('A.1', 33)
QU_SB = ints('A.2', 32)
SB_QU = ints('A.3', 17)
SF_TAB = floats('A.4', 64)
MS_TAB = floats('A.5', 8)
WL_WEIGHT = tables_by_label('A.6', 'table', 6 * 32)
SF_WEIGHT = tables_by_label('A.7', 'table', 2 * 32)
SEG = ints('A.8', 32)
WL_SHAPE = labelled('A.9', 8 * 16 * 9)
SF_SHAPE = labelled('A.10', 64 * 9)
CT_MAP = labelled('A.11', 2 * 7 * 4)

spec = []
for line in section('A.12')[1].splitlines():
    m = re.match(r'\s*(\d+)\s+(\d)\s+(\d)\s+(\d)\s*\|\s*(\d)\s+(\d)\s+(\d)\s+(\d)\s*\|\s*SP(\d+)', line)
    if m:
        v = [int(x) for x in m.groups()]
        assert v[0] == len(spec) and v[0] == (v[1] * 8 + v[2]) * 7 + v[3] - 1, line
        spec.append(v[4:])
assert len(spec) == 112

PC_GROUPS = ints('B.1', 16)
PC_GROUP = ints('B.2', 16)
PL_TAB = floats('B.3', 16)
NOISE = floats('B.4', 1024)

h_block = ''.join(re.findall(r'```\n(.*?)```', section('B.5')[0], re.S))
h = {'H1': [], 'H2': []}
cur = None
for line in h_block.splitlines():
    m = re.match(r'\s*(H[12])\[\s*\d+\]:', line)
    if m:
        cur = m.group(1)
        continue
    if cur:
        h[cur] += nums(line, str)
assert len(h['H1']) == 192 and len(h['H2']) == 192
# The spec's mirror rule, checked exactly as text.
for t in range(12):
    for j in range(16):
        a, b = h['H2'][t * 16 + j], h['H1'][(11 - t) * 16 + 15 - j]
        want = (b[1:] if b.startswith('-') else '-' + b) if j <= 7 else b
        assert float(a) == float(want), (t, j, a, b)

# Check values the spec states.
assert float(SF_TAB[0]) == 0.027852058 and float(SF_TAB[63]) == 58410.0
assert float(NOISE[0]) == -0.01358032 and float(NOISE[1023]) == 0.3835144
assert float(h['H1'][0]) == -5.8336207e-07 and float(h['H1'][6 * 16]) == -0.034426283

books = {}
for name, n in [('WL', 4), ('CT', 4), ('SF', 8), ('GC', 11), ('TN', 7)]:
    books[name] = [book('%s%d:' % (name, i)) for i in range(n)]
sp = {}
for n in range(112):
    if re.search(r'^#### SP%d:' % n, text, re.M):
        sp[n] = book('SP%d:' % n)
for n, v in enumerate(spec):
    assert v[4] in sp, ('alias to a missing book', n, v[4])


def f32(x):
    s = x if ('.' in x or 'e' in x) else x + '.0'
    return s


def grid(vals, per, fmt=str, indent='    '):
    rows = []
    for i in range(0, len(vals), per):
        rows.append(indent + ', '.join(fmt(v) for v in vals[i:i + per]) + ',')
    return '\n'.join(rows)


def book_rs(counts, syms):
    return 'Book { counts: [%s], syms: &[%s] }' % (', '.join(map(str, counts)), ', '.join(map(str, syms)))


o = []
o.append('''//! ATRAC3plus tables, GENERATED by scripts/gen-atrac3plus-tables.py from
//! docs/spec/atrac3plus-tables.md (the clean-room spec): do not edit by hand. Section numbers
//! are the spec's.
#![allow(clippy::excessive_precision, clippy::unreadable_literal)]

/// A canonical prefix codebook (C.0): how many codewords of each length 1..12, and the symbols
/// in codeword order.
#[derive(Debug)]
pub struct Book {
    pub counts: [u8; 12],
    pub syms: &'static [u16],
}
''')


def arr(name, ty, vals, per, doc, fmt=str):
    o.append('/// %s\npub const %s: [%s; %d] = [\n%s\n];\n' % (doc, name, ty, len(vals), grid(vals, per, fmt)))


arr('QU_BOUND', 'u16', QU_BOUND, 16, 'A.1: the first spectral line of each quant unit (and 2048).')
arr('QU_SB', 'u8', QU_SB, 16, 'A.2: the subband of each quant unit.')
arr('SB_QU', 'u8', SB_QU, 17, 'A.3: the first quant unit of each subband (and 32).')
arr('SF', 'f32', SF_TAB, 6, 'A.4: scale-factor multipliers.', f32)
arr('MS', 'f32', MS_TAB, 8, 'A.5: mantissa steps by word length.', f32)
arr('WL_WEIGHT', 'i8', WL_WEIGHT, 16, 'A.6: word-length weights, [3 * channel + selector - 1][qu].')
arr('SF_WEIGHT', 'i8', SF_WEIGHT, 16, 'A.7: scale-factor weights, [selector - 1][qu].')
arr('SEG', 'u8', SEG, 16, 'A.8: quant unit to shape segment.')
arr('WL_SHAPE', 'i8', WL_SHAPE, 9, 'A.9: word-length shapes, [start value][shape][segment].')
arr('SF_SHAPE', 'i8', SF_SHAPE, 9, 'A.10: scale-factor shapes, [shape][segment].')
arr('CT_MAP', 'u8', CT_MAP, 4, 'A.11: restricted to full code-table index, [set][wl - 1][index].')
o.append('/// A.12: spectral codebook parameters (G, C, W, S, the SP book whose codewords it uses),\n'
         '/// by n = (set * 8 + table) * 7 + wl - 1.\n'
         'pub const SPEC: [(u8, u8, u8, bool, u8); 112] = [\n%s\n];\n'
         % grid(['(%d, %d, %d, %s, %d)' % (g, c, w, 'true' if s else 'false', b) for g, c, w, s, b in spec], 4))
arr('PC_GROUPS', 'u8', PC_GROUPS, 16, 'B.1: power-compensation groups by the highest coded subband.')
arr('PC_GROUP', 'u8', PC_GROUP, 16, 'B.2: subband to power-compensation group.')
arr('PL', 'f32', PL_TAB, 8, 'B.3: power-compensation levels.', f32)
arr('NOISE', 'f32', NOISE, 8, 'B.4: the noise table.', f32)
arr('H1', 'f32', h['H1'], 8, 'B.5: the PQF prototype, first half, [tap][j].', f32)
arr('H2', 'f32', h['H2'], 8, 'B.5: the PQF prototype, second half (the signed mirror of H1).', f32)
for name, lst in books.items():
    o.append('/// C: the %s codebooks.\npub static %s_BOOK: [Book; %d] = [\n%s\n];\n'
             % (name, name, len(lst), '\n'.join('    ' + book_rs(*b) + ',' for b in lst)))
empty = 'Book { counts: [0; 12], syms: &[] }'
o.append('/// C.6: the spectral codebooks with their own codewords (the others are empty: A.12 names\n'
         '/// the book they share).\npub static SP_BOOK: [Book; 112] = [\n%s\n];\n'
         % '\n'.join('    ' + (book_rs(*sp[n]) if n in sp else empty) + ',' for n in range(112)))

out = '\n'.join(o)
open(OUT, 'w', encoding='utf-8', newline='\n').write(out)
print('wrote', OUT, len(out), 'bytes;', len(sp), 'spectral books,', 112 - len(sp), 'aliases', file=sys.stderr)
