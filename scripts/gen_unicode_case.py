#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""Generate Unicode full case-mapping C tables for the Quill runtime.

Generated from Unicode 16.0.0 tables (Python unicodedata). DO NOT EDIT the
output file by hand; rerun this script instead.

Usage:
    python3 scripts/gen_unicode_case.py [output.inc]

Default output: <tmpdir>/quill_unicode_tables.inc
"""

import os
import sys
import tempfile
import unicodedata

EXPECTED_VERSION = "16.0.0"
DEFAULT_OUT = os.path.join(tempfile.gettempdir(), "quill_unicode_tables.inc")
MAX_CP = 0x110000
SIGMA = 0x03A3
FINAL_SIGMA = "\u03c2"


def assert_version():
    ver = unicodedata.unidata_version
    assert ver == EXPECTED_VERSION, (
        "Unicode data version mismatch: expected %s, got %s"
        % (EXPECTED_VERSION, ver)
    )
    return ver


class Tables:
    def __init__(self, lr):
        self.lr = lr
        self.single = []  # list of (cp, delta)
        self.multi = []   # list of (cp, tuple(cps))
        self.cased_ranges = []
        self.ign_ranges = []


def collect_mapping(which):
    lr = []
    for cp in range(MAX_CP):
        if 0xD800 <= cp <= 0xDFFF:
            continue
        ch = chr(cp)
        mapped = ch.lower() if which == "lower" else ch.upper()
        cps = tuple(ord(c) for c in mapped)
        if len(cps) == 1 and cps[0] != cp:
            delta = cps[0] - cp
            assert -0x80000000 <= delta <= 0x7FFFFFFF
            lr.append((cp, delta))
        elif len(cps) > 1:
            assert len(cps) in (2, 3), (
                "%s mapping for U+%04X has length %d (max 3 supported): %r"
                % (which, cp, len(cps), mapped)
            )
            lr.append((cp, cps))
    return lr


def is_cased(cp):
    return (chr(cp) + chr(SIGMA)).lower().endswith(FINAL_SIGMA)


def is_case_ignorable(cp):
    if is_cased(cp):
        return False
    return ("A" + chr(cp) + chr(SIGMA)).lower().endswith(FINAL_SIGMA)


def probe_ranges(pred, label):
    expected = {
        # sanity checks requested by the task; values follow Python's probe
        "cased": {0x41: True, 0x61: True, 0x31: False, 0x20: False,
                  0x301: False, 0x01C5: True, 0x2160: True, 0x24B6: True},
        "ign": {0x301: True, 0x27: True, 0xAD: True, 0x2019: True,
                0x2E: True, 0x31: False, 0x20: False},
    }[label]
    for cp, want in expected.items():
        got = pred(cp)
        assert got == want, (
            "%s probe mismatch at U+%04X: python gives %r, expected %r"
            % (label, cp, got, want)
        )

    ranges = []
    start = None
    prev = None
    for cp in range(MAX_CP):
        if 0xD800 <= cp <= 0xDFFF:
            if start is not None:
                ranges.append((start, prev))
                start = None
                prev = None
            continue
        val = pred(cp)
        if val:
            if start is None:
                start = cp
            prev = cp
        else:
            if start is not None:
                ranges.append((start, prev))
                start = None
                prev = None
    if start is not None:
        ranges.append((start, prev))
    return ranges


def collect_cased_ign():
    cased_ranges = probe_ranges(is_cased, "cased")
    ign_ranges = probe_ranges(is_case_ignorable, "ign")
    return cased_ranges, ign_ranges


def fmt_ranges(name, ranges):
    lines = ["static const QUniRange %s[] = {" % name]
    per = 4
    for i in range(0, len(ranges), per):
        chunk = ranges[i:i + per]
        lines.append("    " + ", ".join(
            "{0x%04X, 0x%04X}" % (lo, hi) for lo, hi in chunk
        ) + ",")
    lines.append("};")
    return "\n".join(lines)


def runs_of(entries):
    """Merge consecutive codepoints with an identical delta into runs."""
    runs = []  # (lo, count, delta)
    for cp, delta in entries:
        assert -0x800000 <= delta <= 0x7FFFFF, (
            "delta %d out of 24-bit signed range at U+%04X" % (delta, cp)
        )
        if runs and cp == runs[-1][0] + runs[-1][1] and delta == runs[-1][2]:
            lo, count, d = runs[-1]
            assert count < 256, "run too long at U+%04X" % lo
            runs[-1] = (lo, count + 1, d)
        else:
            runs.append((cp, 1, delta))
    return runs


def fmt_runs(name, entries):
    lines = ["static const QUniRun %s[] = {" % name]
    runs = runs_of(entries)
    per = 2
    for i in range(0, len(runs), per):
        chunk = runs[i:i + per]
        parts = []
        for lo, count, delta in chunk:
            # info = (delta as 24-bit two's complement) << 8 | (count - 1)
            ud = delta & 0xFFFFFF
            info = (ud << 8) | (count - 1)
            parts.append("{0x%04X, 0x%08X}" % (lo, info))
        lines.append("    " + ", ".join(parts) + ",")
    lines.append("};")
    return "\n".join(lines)


def fmt_multi(name, multi):
    lines = ["static const QUniMulti %s[] = {" % name]
    for cp, cps in multi:
        assert 0 <= cp <= 0x1FFFFF, "codepoint out of packed range"
        assert 1 <= len(cps) <= 3
        padded = list(cps) + [0] * (3 - len(cps))
        cp_n = cp | (len(cps) << 21)
        lines.append("    {0x%04X, {0x%04X, 0x%04X, 0x%04X}}," % (
            cp_n, padded[0], padded[1], padded[2]
        ))
    lines.append("};")
    return "\n".join(lines)


HELPERS = r"""
static inline bool q_uni_in_ranges(const QUniRange *r, size_t n, uint32_t cp) {
    size_t lo = 0, hi = n;
    while (lo < hi) {
        size_t mid = lo + (hi - lo) / 2;
        if (cp < r[mid].lo) {
            hi = mid;
        } else if (cp > r[mid].hi) {
            lo = mid + 1;
        } else {
            return true;
        }
    }
    return false;
}

static inline bool q_uni_is_cased(uint32_t cp) {
    return q_uni_in_ranges(q_uni_cased_ranges,
                           sizeof q_uni_cased_ranges / sizeof q_uni_cased_ranges[0],
                           cp);
}

static inline bool q_uni_is_ign(uint32_t cp) {
    return q_uni_in_ranges(q_uni_ign_ranges,
                           sizeof q_uni_ign_ranges / sizeof q_uni_ign_ranges[0],
                           cp);
}

static inline int q_uni_lookup(const QUniRun *tbl, size_t n,
                               const QUniMulti *mtbl, size_t mn,
                               uint32_t cp, uint32_t out[3]) {
    size_t lo = 0, hi = mn;
    while (lo < hi) {
        size_t mid = lo + (hi - lo) / 2;
        uint32_t mcp = mtbl[mid].cp_n & 0x1FFFFFu;
        if (cp < mcp) {
            hi = mid;
        } else if (cp > mcp) {
            lo = mid + 1;
        } else {
            uint8_t cnt = (uint8_t)(mtbl[mid].cp_n >> 21);
            for (uint8_t i = 0; i < cnt; i++) {
                out[i] = mtbl[mid].dst[i];
            }
            return (int)cnt;
        }
    }
    /* Runs are sorted by start codepoint: find the last run with lo <= cp. */
    lo = 0;
    hi = n;
    while (lo < hi) {
        size_t mid = lo + (hi - lo) / 2;
        if (tbl[mid].lo <= cp) {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    if (lo > 0) {
        const QUniRun *r = &tbl[lo - 1];
        uint32_t count = (r->info & 0xFFu) + 1;
        if (cp - r->lo < count) {
            uint32_t ud = r->info >> 8;
            int32_t delta = (ud & 0x00800000u)
                                ? -(int32_t)(0x01000000u - ud)
                                : (int32_t)ud;
            out[0] = (uint32_t)((int64_t)cp + delta);
            return 1;
        }
    }
    return 0;
}

#define Q_UNI_LOWER(cp, out) \
    q_uni_lookup(q_uni_lower_tbl, \
                 sizeof q_uni_lower_tbl / sizeof q_uni_lower_tbl[0], \
                 q_uni_lower_multi, \
                 sizeof q_uni_lower_multi / sizeof q_uni_lower_multi[0], \
                 (cp), (out))

#define Q_UNI_UPPER(cp, out) \
    q_uni_lookup(q_uni_upper_tbl, \
                 sizeof q_uni_upper_tbl / sizeof q_uni_upper_tbl[0], \
                 q_uni_upper_multi, \
                 sizeof q_uni_upper_multi / sizeof q_uni_upper_multi[0], \
                 (cp), (out))
"""


def generate(out_path):
    ver = assert_version()
    cased_ranges, ign_ranges = collect_cased_ign()

    lower = collect_mapping("lower")
    upper = collect_mapping("upper")

    def split(entries):
        singles, multis = [], []
        for cp, val in entries:
            if isinstance(val, tuple):
                multis.append((cp, val))
            else:
                singles.append((cp, val))
        singles.sort(key=lambda e: e[0])
        multis.sort(key=lambda e: e[0])
        for a, b in zip(singles, singles[1:]):
            assert a[0] < b[0]
        for a, b in zip(multis, multis[1:]):
            assert a[0] < b[0]
        return singles, multis

    l_single, l_multi = split(lower)
    u_single, u_multi = split(upper)

    parts = []
    parts.append("/* Generated from Unicode %s by scripts/gen_unicode_case.py. DO NOT EDIT. */" % ver)
    parts.append('#define Q_UNI_VER "%s"' % ver)
    parts.append("")
    parts.append("/* Single mappings are encoded as runs: lo plus info =")
    parts.append("   (24-bit signed delta << 8) | (run length - 1). Multi mappings pack")
    parts.append("   the byte count in bits 21.. of cp_n (cp fits in 21 bits). */")
    parts.append("typedef struct { uint32_t lo; uint32_t info; } QUniRun;")
    parts.append("typedef struct { uint32_t cp_n; uint32_t dst[3]; } QUniMulti;")
    parts.append("typedef struct { uint32_t lo; uint32_t hi; } QUniRange;")
    parts.append("")
    parts.append(fmt_runs("q_uni_lower_tbl", l_single))
    parts.append("")
    parts.append(fmt_multi("q_uni_lower_multi", l_multi))
    parts.append("")
    parts.append(fmt_runs("q_uni_upper_tbl", u_single))
    parts.append("")
    parts.append(fmt_multi("q_uni_upper_multi", u_multi))
    parts.append("")
    parts.append(fmt_ranges("q_uni_cased_ranges", cased_ranges))
    parts.append("")
    parts.append(fmt_ranges("q_uni_ign_ranges", ign_ranges))
    parts.append(HELPERS.rstrip("\n"))

    text = "\n".join(parts) + "\n"
    with open(out_path, "w", encoding="utf-8", newline="\n") as f:
        f.write(text)

    stats = {
        "version": ver,
        "lower_single": len(l_single),
        "lower_multi": len(l_multi),
        "upper_single": len(u_single),
        "upper_multi": len(u_multi),
        "cased_ranges": len(cased_ranges),
        "ign_ranges": len(ign_ranges),
        "bytes": len(text.encode("utf-8")),
        "out": out_path,
    }
    return stats


def main(argv):
    out_path = argv[1] if len(argv) > 1 else DEFAULT_OUT
    stats = generate(out_path)
    for k in ("version", "lower_single", "lower_multi", "upper_single",
              "upper_multi", "cased_ranges", "ign_ranges", "bytes", "out"):
        print("%s: %s" % (k, stats[k]))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
