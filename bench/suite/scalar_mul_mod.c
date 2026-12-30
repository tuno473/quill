#include <stdio.h>
#include <stdint.h>

int main(void) {
    int64_t s = 1;
    for (int64_t i = 0; i < 20000000; i++) {
        s = (s * 7 + i) % 1000000007;
    }
    printf("%lld\n", (long long)s);
    return 0;
}
