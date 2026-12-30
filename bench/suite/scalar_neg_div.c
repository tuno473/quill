#include <stdio.h>
#include <stdint.h>

int main(void) {
    int64_t s = 0;
    for (int64_t i = 0; i < 30000000; i++) {
        int64_t x = 0 - i;
        s += x / 7 + x % 7;
    }
    printf("%lld\n", (long long)s);
    return 0;
}
