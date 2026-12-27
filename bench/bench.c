#include <stdio.h>
#include <stdint.h>
static int64_t fib(int64_t n) { if (n < 2) return n; return fib(n - 1) + fib(n - 2); }
int main(void) {
    int64_t s = 0;
    for (int64_t i = 0; i < 200000000; i++) s += i % 7;
    int64_t f = fib(34);
    printf("%lld %lld\n", (long long)s, (long long)f);
    return 0;
}
