/* Equivalent to mem.quill: same 3M push/pop with manual ownership (strdup/free). */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

int main(void) {
    char *base = strdup("abcdefghijabcdefghijabcdefghijabcdefghij");
    char *slots[8];
    int n = 0;
    for (int i = 0; i < 3000000; i++) {
        if (n >= 8) free(slots[--n]);
        else slots[n++] = strdup(base);
    }
    printf("%d\n", n);
    free(base);
    return 0;
}
