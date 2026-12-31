#!/usr/bin/env bash
# Runtime security regression checks for RT-01, RT-02, RT-03.
# Builds the runtime with GCC/Clang in default, release (-DNDEBUG), and
# ASan/UBSan/LSan modes. Optional TSan section runs the existing concurrency
# harnesses when Clang's ThreadSanitizer is usable in this environment.
set -uo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

TIMEOUT="${TEST_TIMEOUT:-180}"
CCS=()
for cc in gcc clang; do
    if command -v "$cc" >/dev/null 2>&1; then CCS+=("$cc"); fi
done
if [ "${#CCS[@]}" -eq 0 ]; then
    echo "SKIP security runtime suite: no gcc/clang available"
    exit 77
fi
if ! command -v timeout >/dev/null 2>&1; then
    echo "SKIP security runtime suite: timeout(1) required"
    exit 77
fi

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
fail=0
san_re='runtime error:|AddressSanitizer|LeakSanitizer|UndefinedBehaviorSanitizer'

run_bounded() { timeout -k 5 "$TIMEOUT" "$@"; }

run_checked() {
    local label="$1"; shift
    local out="$work/out.log"
    local rc=0
    run_bounded "$@" >"$out" 2>&1 || rc=$?
    if [ $rc -ne 0 ]; then
        echo "FAIL $label (exit $rc)"
        head -40 "$out"
        fail=1
        return 1
    fi
    if grep -Eq "$san_re" "$out"; then
        echo "FAIL $label (sanitizer diagnostic)"
        head -40 "$out"
        fail=1
        return 1
    fi
    echo "ok   $label"
    return 0
}

for cc in "${CCS[@]}"; do
    rt_src="$ROOT/runtime/quill_rt.c"
    inc="$ROOT/runtime"

    # RT-01 deep array/struct/direct-array/map release, release mode >=300k.
    bin="$work/${cc}_deep_release"
    if $cc -std=c11 -g -O2 -DNDEBUG -I"$inc" "$rt_src" \
        tests/security/runtime_rt01_deep_release.c -pthread -lm -o "$bin" \
        >"$work/cc.log" 2>&1; then
        run_checked "$cc deep-release 300000" "$bin" 300000 || true
    else
        echo "FAIL $cc deep-release compile"; cat "$work/cc.log"; fail=1
    fi

    bin="$work/${cc}_deep_release_o2"
    if $cc -std=c11 -g -O2 -I"$inc" "$rt_src" \
        tests/security/runtime_rt01_deep_release.c -pthread -lm -o "$bin" \
        >"$work/cc.log" 2>&1; then
        run_checked "$cc deep-default -O2 300000" "$bin" 300000 || true
    else
        echo "FAIL $cc deep-default compile"; cat "$work/cc.log"; fail=1
    fi

    bin="$work/${cc}_deep_asan"
    if $cc -std=c11 -g -O1 -fsanitize=address,undefined \
        -fno-sanitize-recover=all -fno-omit-frame-pointer -I"$inc" "$rt_src" \
        tests/security/runtime_rt01_deep_release.c -pthread -lm -o "$bin" \
        >"$work/cc.log" 2>&1; then
        run_checked "$cc deep-asan 40000" env \
            ASAN_OPTIONS=detect_leaks=1 UBSAN_OPTIONS=halt_on_error=1 \
            "$bin" 40000 || true
    else
        echo "FAIL $cc deep-asan compile"; cat "$work/cc.log"; fail=1
    fi

    # RT-02 cycle rejection must be active with -DNDEBUG, including under LSan.
    bin="$work/${cc}_cycle_release"
    if $cc -std=c11 -g -O1 -DNDEBUG -fsanitize=address,undefined \
        -fno-sanitize-recover=all -fno-omit-frame-pointer -I"$inc" "$rt_src" \
        tests/security/runtime_rt02_cycle_release.c -pthread -lm -o "$bin" \
        >"$work/cc.log" 2>&1; then
        run_checked "$cc cycle-release-asan" env \
            ASAN_OPTIONS=detect_leaks=1 UBSAN_OPTIONS=halt_on_error=1 \
            "$bin" || true
    else
        echo "FAIL $cc cycle-release compile"; cat "$work/cc.log"; fail=1
    fi

    # RT2-01 C API: NULL child rejected in both JSON setters, typed null works.
    for mode in default release asan; do
        bin="$work/${cc}_null_${mode}"
        case "$mode" in
            default) flags=(-std=c11 -g -O2) ;;
            release) flags=(-std=c11 -g -O2 -DNDEBUG) ;;
            asan) flags=(-std=c11 -g -O1 -fsanitize=address,undefined -fno-sanitize-recover=all -fno-omit-frame-pointer) ;;
        esac
        if $cc "${flags[@]}" -I"$inc" "$rt_src" \
            tests/security/runtime_rt2_null_json.c -pthread -lm -o "$bin" \
            >"$work/cc.log" 2>&1; then
            if [ "$mode" = "asan" ]; then
                run_checked "$cc json-null-${mode}" env \
                    ASAN_OPTIONS=detect_leaks=1 UBSAN_OPTIONS=halt_on_error=1 \
                    "$bin" || true
            else
                run_checked "$cc json-null-${mode}" "$bin" || true
            fi
        else
            echo "FAIL $cc json-null-${mode} compile"; cat "$work/cc.log"; fail=1
        fi
    done

    # RT3-01 C API: NULL container/key rejected with a diagnostic, not SIGSEGV.
    for mode in default release asan; do
        bin="$work/${cc}_null_parent_${mode}"
        case "$mode" in
            default) flags=(-std=c11 -g -O2) ;;
            release) flags=(-std=c11 -g -O2 -DNDEBUG) ;;
            asan) flags=(-std=c11 -g -O1 -fsanitize=address,undefined -fno-sanitize-recover=all -fno-omit-frame-pointer) ;;
        esac
        if $cc "${flags[@]}" -I"$inc" "$rt_src" \
            tests/security/runtime_rt3_null_parent.c -pthread -lm -o "$bin" \
            >"$work/cc.log" 2>&1; then
            if [ "$mode" = "asan" ]; then
                run_checked "$cc json-null-parent-${mode}" env \
                    ASAN_OPTIONS=detect_leaks=1 UBSAN_OPTIONS=halt_on_error=1 \
                    "$bin" || true
            else
                run_checked "$cc json-null-parent-${mode}" "$bin" || true
            fi
        else
            echo "FAIL $cc json-null-parent-${mode} compile"; cat "$work/cc.log"; fail=1
        fi
    done

    # Cycle 9: strict decimal float parsing and POSIX fd-range validation.
    for mode in default release asan; do
        bin="$work/${cc}_float_syntax_${mode}"
        case "$mode" in
            default) flags=(-std=c11 -g -O2) ;;
            release) flags=(-std=c11 -g -O2 -DNDEBUG) ;;
            asan) flags=(-std=c11 -g -O1 -fsanitize=address,undefined -fno-sanitize-recover=all -fno-omit-frame-pointer) ;;
        esac
        if $cc "${flags[@]}" -I"$inc" "$rt_src" \
            tests/security/runtime_float_syntax.c -pthread -lm -o "$bin" \
            >"$work/cc.log" 2>&1; then
            if [ "$mode" = "asan" ]; then
                run_checked "$cc float-syntax-${mode}" env \
                    ASAN_OPTIONS=detect_leaks=1 UBSAN_OPTIONS=halt_on_error=1 \
                    "$bin" || true
            else
                run_checked "$cc float-syntax-${mode}" "$bin" || true
            fi
        else
            echo "FAIL $cc float-syntax-${mode} compile"; cat "$work/cc.log"; fail=1
        fi

        bin="$work/${cc}_net_fd_range_${mode}"
        if $cc "${flags[@]}" -I"$inc" "$rt_src" \
            tests/security/runtime_net_fd_range.c -pthread -lm -o "$bin" \
            >"$work/cc.log" 2>&1; then
            if [ "$mode" = "asan" ]; then
                run_checked "$cc net-fd-range-${mode}" env \
                    ASAN_OPTIONS=detect_leaks=1 UBSAN_OPTIONS=halt_on_error=1 \
                    "$bin" || true
            else
                run_checked "$cc net-fd-range-${mode}" "$bin" || true
            fi
        else
            echo "FAIL $cc net-fd-range-${mode} compile"; cat "$work/cc.log"; fail=1
        fi
    done

    # RT-03 strict JSON UTF-8 / surrogate handling in default and release modes.
    for mode in default release asan; do
        bin="$work/${cc}_utf8_${mode}"
        case "$mode" in
            default) flags=(-std=c11 -g -O2) ;;
            release) flags=(-std=c11 -g -O2 -DNDEBUG) ;;
            asan) flags=(-std=c11 -g -O1 -fsanitize=address,undefined -fno-sanitize-recover=all -fno-omit-frame-pointer) ;;
        esac
        if $cc "${flags[@]}" -I"$inc" "$rt_src" \
            tests/security/runtime_rt03_json_unicode.c -pthread -lm -o "$bin" \
            >"$work/cc.log" 2>&1; then
            if [ "$mode" = "asan" ]; then
                run_checked "$cc json-unicode-${mode}" env \
                    ASAN_OPTIONS=detect_leaks=1 UBSAN_OPTIONS=halt_on_error=1 \
                    "$bin" || true
            else
                run_checked "$cc json-unicode-${mode}" "$bin" || true
            fi
        else
            echo "FAIL $cc json-unicode-${mode} compile"; cat "$work/cc.log"; fail=1
        fi
    done

    # Hardened runtime: embedded-NUL rejection, atomic-write invariants, JSON
    # depth boundary and TLS pool cleanup in default, release and sanitizer modes.
    for t in nul_paths atomic_write json_depth tls_pools; do
        for mode in default release asan; do
            bin="$work/${cc}_${t}_${mode}"
            case "$mode" in
                default) flags=(-std=c11 -g -O2) ;;
                release) flags=(-std=c11 -g -O2 -DNDEBUG) ;;
                asan) flags=(-std=c11 -g -O1 -fsanitize=address,undefined -fno-sanitize-recover=all -fno-omit-frame-pointer) ;;
            esac
            if $cc "${flags[@]}" -I"$inc" "$rt_src" \
                "tests/security/runtime_${t}.c" -pthread -lm -o "$bin" \
                >"$work/cc.log" 2>&1; then
                if [ "$mode" = "asan" ]; then
                    run_checked "$cc ${t}-${mode}" env \
                        ASAN_OPTIONS=detect_leaks=1 UBSAN_OPTIONS=halt_on_error=1 \
                        "$bin" || true
                else
                    run_checked "$cc ${t}-${mode}" "$bin" || true
                fi
            else
                echo "FAIL $cc ${t}-${mode} compile"; cat "$work/cc.log"; fail=1
            fi
        done
    done
done

# Existing concurrency harnesses under TSan (best-effort if the toolchain/runtime
# supports ThreadSanitizer here).
if command -v clang >/dev/null 2>&1; then
    for p in rt_thread_join_tsan rt_refcount_tsan; do
        bin="$work/${p}"
        if clang -std=gnu11 -g -O1 -fsanitize=thread -pthread -I"$ROOT/runtime" \
            "$ROOT/runtime/quill_rt.c" "$ROOT/redteam/pocs/runtime/${p}.c" \
            -lm -o "$bin" >"$work/tsan_cc.log" 2>&1; then
            out="$work/tsan.log"
            rc=0
            TSAN_OPTIONS=halt_on_error=1 timeout -k 5 "$TIMEOUT" "$bin" >"$out" 2>&1 || rc=$?
            if [ $rc -eq 0 ] && ! grep -q "ThreadSanitizer" "$out"; then
                echo "ok   clang tsan ${p}"
            elif grep -q "unexpected memory mapping\|FATAL: ThreadSanitizer" "$out"; then
                echo "SKIP clang tsan ${p} (environment unsupported)"
            else
                echo "FAIL clang tsan ${p} (exit $rc)"
                head -40 "$out"
                fail=1
            fi
        else
            echo "SKIP clang tsan ${p} (compile failed)"
        fi
    done
fi

if [ $fail -ne 0 ]; then
    exit 1
fi
exit 0
