# The pointer rules that bless netcoredbg's truncation -- both ways out built and measured, neither applied (2026-11-13)

**Option 1 was taken on 2026-12-10** (the user's decision; NEXT.md's section of that day has what was
applied and measured). The rest of this file is the record as written, and the patches are kept
as the record of what was offered; do not apply them again.

NEXT.md, the Windows session of 2026-11-13, "a rule that blinds the harness", item 2 of its
list: **the user's call**, so this is parked. What is here: the evidence, the count, and each
option as patches with what it re-opens. Measured on linux-x64 (runtime 10.0.13, 9.0.21 for the
net9 arm) live, and on the win-x64 archive of 2026-11-13 (`captures-win-x64`, 46 scenarios)
through `--from-dump`. The Mac and linux-arm64 were not measured.

Patches are against `4dc8ca7` (this branch's corpus commit, on `52801da`). They also apply to
`52801da` itself, except one hunk of `option1-entries.patch` (the single `shapes.json` entry),
whose context is the entries `4dc8ca7` added.

## The finding, confirmed live

netcoredbg 3.2.0-1092 (`3.2.0-1 (9744e1f, Release)`) prints a native-sized integer from its
low 32 bits. `src/debugger/valueprint.cpp`, `PrintValue`, lines 842 to 848 at `9744e1f`:

```cpp
    case ELEMENT_TYPE_I:
        ss << *(int*) &(rgbValue[0]);
        break;
    case ELEMENT_TYPE_U:
        ss << *(unsigned int*) &(rgbValue[0]);
        break;
```

The buffer holds eight bytes and the cast reads four. `refs/netcoredbg` is that commit, and
`master`'s copy of the file, fetched 2026-11-13, is byte-identical. The tracker could not be
searched from this box (403); it is not among #238 to #250.

`shapes` now pins it with constants (`4dc8ca7`). linux-x64, .NET 10 and .NET 9 alike,
`variables` and `evaluate` alike:

| local | in the process | netcoredbg | sharpdbg, hexdbg, hexdbg-always |
|---|---|---|---|
| `nint wideNint = 0x123456789ABC` | 20015998343868 | `1450744508` (0x56789ABC) | `20015998343868` |
| `nuint wideNuint = 0xFEDCBA9876543210` | 18364758544493064720 | `1985229328` (0x76543210) | `18364758544493064720` |
| `nint highBit = 0x180000001` | 6442450945 | `-2147483647` (0x80000001 as an `int`) | `6442450945` |
| `long wideLong = 0x123456789ABC` | 20015998343868 | `20015998343868` | `20015998343868` |

**The scope, exactly** (a scratch program, not committed; the per-type rows are in
`difftest/upstream-drafts-2026-11-13.md`):

- **Truncated: `ELEMENT_TYPE_I` and `ELEMENT_TYPE_U` only** -- `nint`, `nuint`, `IntPtr`,
  `UIntPtr`, as a local, a field, an array element, in `variables` and in `evaluate`. `nint` is
  **sign-extended from bit 31** (it is printed as an `int`), `nuint` zero-extended (printed as
  an `unsigned`). `nint minusTwo = -2` is therefore right by accident.
- **`long` / `ulong`: not affected.**
- **Raw pointers are not truncated, because they are never shown**: a valid `int*` is
  dereferenced and shown as its pointee (`7`, typed `int*`); an invalid one fails the whole
  `variables` request (`0x80131305`), so no local in the scope is listed; a valid `void*` makes
  netcoredbg exit. **Function pointers** fail the whole request too (`0x80131c4a`). Draft (h).
  This is why the corpus addition has no pointer local: one would blank the scope.
- **A second truncation beside it: an enum backed by `long`** is named from the low 32 bits
  (`LONG*`, same file, lines 148 to 151): `BigEnum.Big = 0x100009ABC` is shown as `Low`
  (`0x9ABC`), `[Flags] HighBit = 0x100000000` as `None`. Draft (g). Not in the corpus.
- sharpdbg lists the `nint` locals right and **fails to evaluate them** ("Value does not fall
  within the expected range."). Draft (i); the nine `shapes` rows are `gap` on both oracles.

In the runtime's own objects the same defect, live on linux-x64 (one run; an address differs in
each process, the low 12 to 16 bits do not):

| field | netcoredbg/net10.0 | sharpdbg | hexdbg | hexdbg-always |
|---|---|---|---|---|
| `graphs`, `TargetSite.m_handle` | `-42713232` (0xFD743F70 as an `int`) | `140306038275952` (0x7F9B8B923F70) | `139927288495984` (0x7F435C533F70) | `140691427704688` (0x7FF546923F70) |
| `nc-evaluate`, `lambda1._methodPtr` | `-1325124048` (0xB1043630) | `140582699939376` (0x7FDBF5E43630) | `140550223312432` (0x7FD466223630) | `139746108257840` (0x7F192D243630) |
| `shapes`, `EqualityContract.m_handle` | `-1548595824` (0xA3B24D90) | `140378488655248` (0x7FAC69F34D90) | (not listed) | (not listed) |

and on win-x64, where a loaded image keeps its base from one process to the next until a
reboot, 14 rows of the archive are the same address to the bit below bit 32:
`_ipForWatsonBuckets` in `nc-exceptionbreakpoint`, netcoredbg `1563251774` (0x5D2D543E) against
hexdbg's `140726166574142` (0x7FFD5D2D543E). (`_methodPtr` there: netcoredbg `1565330864` =
0x5D4D0DB0; sharpdbg and hexdbg both `140726168718768` = 0x7FFD5D4C0DB0.)

A census of every pointer-typed node with an integer value, per arm, over the whole dump:

| | netcoredbg/net10.0 | netcoredbg/net9.0 | sharpdbg | hexdbg | hexdbg-always |
|---|---|---|---|---|---|
| win-x64 archive: non-zero and below 2^32 / at or above 2^32 | **87 / 0** | **87 / 0** | 0 / 82 | 0 / 79 | 0 / 81 |
| linux-x64 live: the same | **20 / 0** | **20 / 0** | 0 / 21 | 0 / 18 | 0 / 20 |

No arm but netcoredbg ever shows a non-zero pointer below 2^32, and netcoredbg never shows one
above it.

## The count: what the rules swallow

Every arm-vs-arm pairing in every scenario is against the base arm, and the base arm is always
`netcoredbg/net10.0`; so **every** rule over a pointer-valued path sits in a pairing that
includes netcoredbg. Counted by `pointer_rows.py` (in this directory): rows whose node either
arm types `IntPtr`/`UIntPtr`/`nint`/`nuint`, judged by a rule, by what the two values say.
"Truncated" is one side below 2^32 and non-zero, the other at or above it. "Both wide" is what
the rules' notes describe: a per-process address in both arms. win-x64 archive / linux-x64 live:

| store | rule | rule's pairing | verdict | pairing counted | truncated | both wide | both below 2^32 | 0 against wide |
|---|---|---|---|---|---|---|---|---|
| `graphs` | 1 `*.children[*:_ipForWatsonBuckets]*` | every | expected | vs netcoredbg/net9.0 | 0 / 0 | 0 / 0 | 2 / 0 | 0 / 0 |
| | | | | vs sharpdbg | **2** / 0 | 0 / 0 | 0 / 0 | 0 / 0 |
| | | | | vs hexdbg | **2** / 0 | 0 / 0 | 0 / 0 | 0 / 0 |
| | | | | vs hexdbg-always | **2** / 0 | 0 / 0 | 0 / 0 | 0 / 0 |
| `graphs` | 2 `*.children[*:TargetSite]*` | vs netcoredbg/net9.0 | expected | the same | 0 / 0 | 0 / 0 | 2 / 2 | 0 / 0 |
| `graphs` | 3 `*.children[*:TargetSite]*` | vs sharpdbg | expected | the same | **2 / 2** | 0 / 0 | 0 / 0 | 0 / 0 |
| `graphs` | 5 `*.children[*:_exceptionMethod]*` | vs netcoredbg/net9.0 | expected | the same | 0 / 0 | 0 / 0 | 1 / 1 | 0 / 0 |
| `graphs` | 6 `*.children[*:_exceptionMethod]*` | vs sharpdbg | expected | the same | **1 / 1** | 0 / 0 | 0 / 0 | 0 / 0 |
| `graphs` | 10 `*.children[*:m_handle].value` | vs hexdbg | expected | the same | **2 / 2** | 0 / 0 | 0 / 0 | 0 / 0 |
| `graphs` | 11 `*.children[*:m_handle].value` | vs hexdbg-always | expected | the same | **3 / 3** | 0 / 0 | 0 / 0 | 0 / 0 |
| `shapes` | 0 `*.children[*:EqualityContract]*` | every | expected | vs netcoredbg/net9.0 | 0 / 0 | 0 / 0 | 1 / 1 | 0 / 0 |
| | | | | vs sharpdbg | **1 / 1** | 0 / 0 | 0 / 0 | 1 / 1 |
| `nc-evaluate` | 3 `*.children[*:_methodPtr].value` | every | expected | vs netcoredbg/net9.0 | 0 / 0 | 0 / 0 | 10 / 10 | 0 / 0 |
| | | | | vs sharpdbg | **10 / 10** | 0 / 0 | 0 / 0 | 0 / 0 |
| | | | | vs hexdbg | **10 / 10** | 0 / 0 | 0 / 0 | 0 / 0 |
| | | | | vs hexdbg-always | **10 / 10** | 0 / 0 | 0 / 0 | 0 / 0 |
| `nc-exceptionbreakpoint` | 4 `*_ipForWatsonBuckets].value` | vs netcoredbg/net9.0 | expected | the same | 0 / 0 | 0 / 0 | 37 / 0 | 0 / 0 |
| `nc-exceptionbreakpoint` | 5 `*_ipForWatsonBuckets].value` | vs sharpdbg | expected | the same | **14** / 0 | 0 / 0 | 0 / 0 | 0 / 0 |
| `nc-exceptionbreakpoint` | 6 `*_ipForWatsonBuckets].value` | vs hexdbg | expected | the same | **37** / 0 | 0 / 0 | 0 / 0 | 0 / 0 |
| `nc-nojmcexceptionbreakpoint` | 4 `*_ipForWatsonBuckets].value` | vs netcoredbg/net9.0 | expected | the same | 0 / 0 | 0 / 0 | 28 / 0 | 0 / 0 |
| `nc-nojmcexceptionbreakpoint` | 5 `*_ipForWatsonBuckets].value` | vs sharpdbg | expected | the same | **28** / 0 | 0 / 0 | 0 / 0 | 0 / 0 |
| `nc-nojmcexceptionbreakpoint` | 6 `*_ipForWatsonBuckets].value` | vs hexdbg | expected | the same | **28** / 0 | 0 / 0 | 0 / 0 | 0 / 0 |
| **all 15 rules** | | | | | **152 / 39** | **0 / 0** | 81 / 14 | 1 / 1 |

Read across:

- **152 rows on Windows and 39 on Linux are blessed `expected` and are truncations** (14 of the
  152 equal mod 2^32; the other 138, and all 39, are cut and also another process's address).
- **The case the rules were written for -- both arms showing a whole address that moved --
  occurs zero times**, on either platform, in any pairing. It cannot: one side is always
  netcoredbg.
- "Both below 2^32" is netcoredbg on .NET 10 against netcoredbg on .NET 9: both cut. There the
  notes' "both arms read the same field the same way" is true, of the wrong reading.
- "0 against wide" is `m_cache` under `EqualityContract`: netcoredbg reads the field before
  anything fills it, sharpdbg after. A different disagreement, and not touched by either option.
- Not under any rule: **65 more truncated rows on Windows, untriaged**, the
  `netcoredbg/net10.0 vs hexdbg-always/net10.0` pairing of `nc-exceptionbreakpoint` (37) and
  `nc-nojmcexceptionbreakpoint` (28) -- the `_ipForWatsonBuckets` part of NEXT.md's 73-row
  class. Same cause; both options judge them.
- Three of the rules are wider than the pointer: rule 3 swallows 79 other rows, rule 6 41,
  `shapes` rule 0 41 (a `RuntimeMethodInfo`'s and a `RuntimeType`'s other members). Not counted
  here, not changed by either option.
- `graphs` rule 10's own note already says the handle differs "by width between the arms'
  spellings". It was seen, and read as spelling.
- The `_stackTrace` rule (`graphs` rule 0) is bytes, not pointers: no row.

**The platform stores** (`scenarios/adjudications/platform/`: `graphs` 1 and 2, `members` 1, 3,
4, 6, 7, `nc-evaluate` 0, `nc-exceptionbreakpoint` 0, `nc-nojmcexceptionbreakpoint` 0, `shapes`
0 and 1, all `expected`, "a process address ... never the same on two machines") compare each
arm with **itself** on another platform. win-x64 archive against linux-x64 live: 395 pointer
rows under those rules, **none truncated-against-whole**: 41 both wide (sharpdbg and hexdbg,
the notes' case), 192 zero against wide (`_ipForWatsonBuckets`, 0 off Windows), 162 both below
2^32 (netcoredbg against itself: cut on Windows, cut or 0 on Linux). Magnitude has nothing to say on that
axis and neither option changes it.

## Option 1 -- the harness tells a cut address from a moved one

`option1-harness.patch` (149 lines added: `diffing.py`, `run.py`, 11 controls in
`tests/test_diffing.py`, a paragraph in `README.md`), then `option1-entries.patch` (217 entries
in five stores, one note).

- `diff` marks a `value` / `result` row whose node either arm types
  `IntPtr`/`UIntPtr`/`nint`/`nuint`, when both values are non-zero decimal integers and exactly
  one fits in 32 bits (signed or unsigned).
- `triage` lets **no rule** judge a marked row.
- A marked row's fingerprint is taken on the two width classes instead of the digits, so it can
  be an **entry**: it matches in every later process, and goes stale the day netcoredbg prints
  the whole value (the row is then an address that moved, and falls to the old rule). An entry
  recorded on the digits themselves is still honoured, which keeps `shapes`' constants on the
  better key.
- `--accept-left "<pointer-sized*"` selects the class from the command line.

**Controls:** `python tests/test_diffing.py` 216 -> **227, all pass**. With the eleven controls
and without the change: three fail ("an address cut to 32 bits beside a whole one is not: no
rule judges it", the signed case, the class fingerprint) and the run then dies on the missing
names.

**What re-opens with the harness patch alone:**

| | untriaged rows before | after | newly red |
|---|---|---|---|
| win-x64 archive (`--from-dump`) | 101 in 10 scenarios | **253** in 12 | `shapes`, `nc-evaluate` |
| linux-x64 (`--from-dump` of the live dump) | 0 | **39** in 3 | `graphs`, `shapes`, `nc-evaluate` |

The 253 are the 101 plus the 152; of them 217 are marked rows (178 `_ipForWatsonBuckets`, 30
`_methodPtr`, 9 `m_handle`: the 152 plus the 65 that were untriaged already and now have a
key that can be recorded). The 39 are 30 `_methodPtr` and 9 `m_handle`. Nothing else moves:
`expected` 7378 -> 7226 on Windows and 7238 -> 7199 on Linux, exactly the 152 and the 39.

**With the entries patch as well:** Windows **36** untriaged (101 less the 65), Linux **0**,
46 of 46 green from the dump; `gap` +217 on Windows, +39 on Linux. The entries were recorded
from the Windows archive; recording again from the Linux dump added none -- the 39 Linux rows
were already judged by the keys the Windows values produced. **Live, on Linux, with both
patches:** `graphs`, `shapes`, `nc-evaluate` green, the 39 rows judged `gap` by those entries in
fresh processes. The whole suite was not run live with it.

**`python -m difftest.stale`**, both archives given: 4963 stale entries before and after (the
217 all match); stale rules 16 -> **22**. The six that nothing matches any more are the ones
whose every row was a truncation: `graphs` 10 and 11, `nc-exceptionbreakpoint` 5 and 6,
`nc-nojmcexceptionbreakpoint` 5 and 6. They are left in place by the patch; `stale` never prunes
a rule. Deleting them is cleaner (kept, they silently bless those rows `expected` on the day
netcoredbg is fixed, while the entries go stale and say so). Linux dump alone: stale entries
4993 -> 5171, the 178 Watson entries only Windows can match -- do not prune from one platform.

**What it cannot see:** two arms that both truncate (the 81 / 14 netcoredbg-against-netcoredbg
rows stay `expected` under their rules); a field one arm reads as 0; a node neither arm types.

**Cost:** a new idea in the differ (a divergence can carry `widths`) and one more thing a rule
does not do. 1,736 lines of store. The Mac and linux-arm64 will each show their own re-opened
rows if they list a pointer at a path these two platforms do not; one `--accept --accept-left
"<pointer-sized*" --verdict gap` per pairing records them, and nothing else can be swept in.

## Option 2 -- no harness change: the rules narrowed, the rows `gap` by rule

`option2-rules.patch` (five stores, 72 lines added, 12 removed): ten pair-scoped `gap` rules on the pointer leaf,
placed first so they win, and six existing leaf rules re-graded `expected` -> `gap` (`graphs` 10
and 11, rules 5 and 6 of the two exception-breakpoint stores). One note, one cause. The
netcoredbg-against-netcoredbg rules and the wide rules' other rows are untouched; the new rules
match only truncated rows on both dumps (`m_cache`'s 0-against-wide stays where it was).

**Why they are rules and not entries:** the values are process addresses. On Linux they differ
in every run; on Windows they hold until the next boot (the 14 rows). A fingerprint of them
never matches twice, which is the reason the original rules exist. **Fingerprint-safe `gap`
entries for these rows need option 1's width classes; without them a rule is the only thing
that can hold the judgement.** So option 2 changes what the files *say* (gap, on netcoredbg,
with the mechanism) and not what the harness can *see*: a `gap` rule cannot tell a cut address
from anything else at that path, and it cannot re-open. The day netcoredbg prints the whole
value these rules go on saying `gap`, matched by an address that merely moved, and `stale` is
silent. `shapes`' `wideNint` entries are the only alarm, and the note says so.

**What re-opens: nothing.** Windows 101 -> **36** untriaged (the 65 `hexdbg-always` rows get a
rule), still ten scenarios red for their other classes; Linux 0 -> 0, 46 of 46 green from the
dump. `expected` -152 / -39, `gap` +217 / +39, the same rows as option 1. **Controls:** 216,
unchanged, all pass. **`stale`**, both archives: 4963 entries, 16 rules, unchanged; Linux alone,
stale rules 22 -> 27 (the five Watson rules have nothing to match off Windows, as the rules
they sit beside already do not). Not run live: a rule ignores values, so the dump is the test.

**Cost:** nothing to build, works on every platform at once, 72 lines. And the blindness stays.

## Recommendation

**Option 1, both patches**, then delete the six dead rules. The finding is that a rule cannot
see a value, and option 2 answers it with ten more rules. Option 1 is the smallest thing that
makes the harness able to notice: 152 + 39 rows stop being blessed, they become entries that
re-open by themselves, and the control proves the differ fails when it should. Its price is
real -- a special case in `triage`, 217 entries, a re-triage on the Mac and on arm64 if they
list pointers elsewhere -- and it is paid once.

If the harness change is unwelcome, option 2 is honest about what it is and costs nothing; take
it knowing the rows are then recorded, not watched.

Either way `difftest/upstream-drafts-2026-11-13.md` (f) is the report to file; it would be the
first netcoredbg issue from this project whose repro is four lines.

## Taking one

```
git apply wip/pointer-rules-2026-11-13/option1-harness.patch
git apply wip/pointer-rules-2026-11-13/option1-entries.patch     # or: option2-rules.patch alone
cd difftest && python tests/test_diffing.py
python -m difftest.run scenarios/*.json scenarios/ported/*.json
python -m difftest.run scenarios/*.json scenarios/ported/*.json --from-dump captures-win-x64
```

then `README.md`'s "Address noise is rules, and there are seven of them" rewritten (the patch
adds the mechanism under "Adjudications" and leaves that history paragraph alone), and the Mac's
and the arm64 container's runs.

## Not done, not measured

- The Mac and linux-arm64, in every respect.
- Neither option's whole suite live (option 1: three scenarios live; option 2: dumps only).
- netcoredbg's tracker was not searched.
- Draft (g), the `long` enum, was run on linux-x64 only; draft (h)'s exit on `void*` was not
  traced to a line.
- Six rule notes say "Both arms read the same field the same way" (rules 4, 5 and 6 of the two
  exception-breakpoint stores). Option 2 replaces four of them (the rules it re-grades);
  option 1 leaves all six, on rules that then match only netcoredbg against netcoredbg (4) or
  nothing (5 and 6).
- hexdbg shows a function pointer local (`delegate*<int, int>`) as `{nint}`, typed `nint`, with
  no address. Not an oracle's defect and not changed here (the engine was not touched);
  reported, with the scratch program in draft (h).
