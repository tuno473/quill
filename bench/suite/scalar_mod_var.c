#include <stdio.h>
#include <stdint.h>

static inline int64_t next_div(int64_t d) {
    return (d * 5 + 3) % 97 + 2;
}

int main(void) {
    int64_t s = 0;
    int64_t d = 3;
    for (int64_t i = 0; i < 20000000; i++) {
        s += i % d;
        d = next_div(d);
    }
    printf("%lld\n", (long long)s);
    return 0;
}
