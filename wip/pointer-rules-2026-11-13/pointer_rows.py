"""Per rule: the pointer-typed rows it swallows, by what the two values say.

    python ../wip/pointer-rules-2026-11-13/pointer_rows.py DUMP [--base DIR] [--platform OTHER_DUMP] [scenario ...]

Run from difftest/ (or a copy of it: --base). A row is pointer-typed when either arm's
node says its type is IntPtr/UIntPtr/nint/nuint or a pointer. Classes:

  trunc_exact   one side >= 2^32, the other < 2^32, equal mod 2^32   (truncation, provably)
  trunc_moved   one side >= 2^32, the other < 2^32 and non-zero, not equal mod 2^32
                (truncated, and the address also differs between the two processes)
  zero_vs_wide  one side 0, the other >= 2^32   (genuinely different: unset against set)
  both_wide     both >= 2^32, different          (a per-process address in both: the rule's claim)
  both_narrow   both < 2^32, different           (netcoredbg against netcoredbg: both cut)
  other         not two integers
"""
import json, sys, re, collections, os
from pathlib import Path

args = sys.argv[1:]
base = Path('.')
platform_other = None
if '--base' in args:
    i = args.index('--base'); base = Path(args[i + 1]); del args[i:i + 2]
if '--platform' in args:
    i = args.index('--platform'); platform_other = Path(args[i + 1]); del args[i:i + 2]
quiet = '--quiet' in args
if quiet: args.remove('--quiet')
sys.path.insert(0, str(base))
from difftest import diffing
from difftest.run import arm_names, load_capture

POINTER_TYPES = {'IntPtr', 'UIntPtr', 'nint', 'nuint', 'System.IntPtr', 'System.UIntPtr'}
W = 1 << 32


def nodes(capture, path='', into=None):
    if into is None:
        into = {}
    if isinstance(capture, dict):
        into[path] = capture
        for k, v in capture.items():
            nodes(v, f"{path}.{k}", into)
    elif isinstance(capture, list):
        for i, item in enumerate(capture):
            nodes(item, f"{path}[{diffing._label(item, i)}]", into)
    return into


def as_int(v):
    m = re.fullmatch(r"'(-?\d+)'", v)
    return int(m.group(1)) if m else None


def wide(v):
    return not (-(1 << 31) <= v < W)


def classify(l, r):
    a, b = as_int(l), as_int(r)
    if a is None or b is None:
        return 'other'
    if wide(a) != wide(b):
        n = b if wide(a) else a
        if n == 0:
            return 'zero_vs_wide'
        return 'trunc_exact' if a % W == b % W else 'trunc_moved'
    return 'both_wide' if wide(a) else 'both_narrow'


def is_pointer(path, na, nb):
    for suffix in ('.value', '.result'):
        if path.endswith(suffix):
            p = path[:-len(suffix)]
            for n in (na, nb):
                t = (n.get(p) or {}).get('type')
                if isinstance(t, str) and (t in POINTER_TYPES or t.endswith('*')):
                    return True
    return False


def judge(store, dv, pair):
    key = diffing.fingerprint(dv, pair)
    if key in store.entries:
        return ('entry', store.entries[key]['verdict'], None)
    for i, ru in enumerate(store.rules):
        if diffing.path_matches(dv['path'], ru['pattern']) and ('pair' not in ru or diffing.path_matches(pair, ru['pair'])):
            return ('rule', ru['verdict'], i)
    return ('untriaged', None, None)


def main():
    dump = Path(args[0]); only = set(args[1:])
    rows = collections.OrderedDict(); other_rows = collections.Counter()
    ent = collections.Counter(); unt = collections.Counter(); samples = {}
    files = sorted((base / 'scenarios').glob('*.json')) + sorted((base / 'scenarios/ported').glob('*.json'))
    for sf in files:
        sc = json.loads(sf.read_text(encoding='utf-8'))
        if only and sc['name'] not in only: continue
        d = dump / sc['name']
        if not d.is_dir(): continue
        caps = []
        for n in arm_names(sc):
            p = d / (n.replace('/', '_') + '.json')
            if p.is_file(): caps.append((n, load_capture(p)))
        comparisons = []
        if platform_other is None:
            sp = sf.parent / 'adjudications' / f"{sc['name']}.json"
            for n, data in caps[1:]:
                comparisons.append((f"{caps[0][0]} vs {n}", caps[0][1], data))
        else:
            sp = base / 'scenarios' / 'adjudications' / 'platform' / f"{sc['name']}.json"
            ma = json.loads((d / '_meta.json').read_text()); od = platform_other / sc['name']
            if not od.is_dir(): continue
            mb = json.loads((od / '_meta.json').read_text())
            for n, data in caps:
                p = od / (n.replace('/', '_') + '.json')
                if p.is_file():
                    comparisons.append((f"{sc['name']} {n} on {ma['platform']} vs {mb['platform']}", data, load_capture(p)))
        store = diffing.Adjudications(sp)
        rel = str(sp.relative_to(base / 'scenarios')).replace('adjudications/', '')
        for pair, left, right in comparisons:
            nl, nr = nodes(left), nodes(right)
            for dv in diffing.diff(left, right):
                if dv['kind'] != 'value': continue
                how, verdict, idx = judge(store, dv, pair)
                ptr = is_pointer(dv['path'], nl, nr)
                c = classify(dv['left'], dv['right'])
                if how == 'rule':
                    ru = store.rules[idx]
                    k = (rel, idx, ru['pattern'], ru.get('pair', 'every pairing'), verdict, pair)
                    if ptr:
                        rows.setdefault(k, collections.Counter())[c] += 1
                        if c.startswith('trunc'): samples.setdefault(k, (dv['path'], dv['left'], dv['right']))
                    else:
                        other_rows[k] += 1
                elif ptr and how == 'entry':
                    ent[(rel, pair, verdict, c)] += 1
                elif ptr:
                    unt[(rel, pair, c)] += 1
    cols = ['trunc_exact', 'trunc_moved', 'zero_vs_wide', 'both_wide', 'both_narrow', 'other']
    tot = collections.Counter()
    print('store | rule# | pattern | rule pair | verdict | pairing | ' + ' | '.join(cols) + ' | non-pointer rows same rule')
    for k, c in rows.items():
        print(' | '.join(map(str, k)), '|', ' | '.join(str(c[x]) for x in cols), '|', other_rows[k])
        tot.update(c)
        if k in samples and not quiet: print('      e.g.', samples[k][0][-80:], samples[k][1], samples[k][2])
    print('TOTAL pointer rows under rules:', {x: tot[x] for x in cols})
    print('pointer rows under ENTRIES:')
    for k, v in sorted(ent.items()): print('  ', ' | '.join(map(str, k)), v)
    print('pointer rows UNTRIAGED:')
    for k, v in sorted(unt.items()): print('  ', ' | '.join(map(str, k)), v)


main()
