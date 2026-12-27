#include "quill_rt.h"
#include <stdio.h>
#if defined(__SANITIZE_ADDRESS__)
#include <sanitizer/lsan_interface.h>
#endif

__attribute__((noinline)) static void build_and_drop_cycle(void) {
    QJson *a = q_json_arrv();
    QJson *b = q_json_arrv();
    q_json_arr_push(a, q_json_retain(b));
    q_json_arr_push(b, q_json_retain(a));
    printf("built cycle: len(a)=%lld len(b)=%lld\n",
           (long long)q_json_len(a), (long long)q_json_len(b));
    q_json_release(a); /* external refs dropped; cycle keeps both alive */
    q_json_release(b);
    a = NULL;
    b = NULL;
    __asm__ volatile("" ::: "memory");
}

int main(void) {
    build_and_drop_cycle();
    puts("cycle dropped");
#if defined(__SANITIZE_ADDRESS__)
    __lsan_do_leak_check();
#endif
    return 0;
}
