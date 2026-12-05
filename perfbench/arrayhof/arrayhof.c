/* Reference for `arrayhof.js`: the same sweeps written as plain loops, which is
 * what the callback-taking methods do internally. The gap to the engine is the
 * cost of re-entering compiled JavaScript per element plus the intermediate
 * arrays `map` and `filter` build.
 */
#include <stdio.h>
#include <stdlib.h>

static unsigned int state = 2463534242u;

static long long next(void) {
    state = state ^ (state << 13);
    state = state ^ (state >> 17);
    state = state ^ (state << 5);
    return (long long)state;
}

int main(void) {
    const long long n = 200000;
    const long long passes = 8;
    long long *a = malloc(sizeof(long long) * (size_t)n);
    long long *b = malloc(sizeof(long long) * (size_t)n);
    if (a == NULL || b == NULL) {
        return 1;
    }
    for (long long i = 0; i < n; i += 1) {
        a[i] = next() % 1000;
    }

    long long acc = 0;
    for (long long p = 0; p < passes; p += 1) {
        /* map, then filter */
        long long mapped = 0;
        for (long long i = 0; i < n; i += 1) {
            mapped = (a[i] * 3) % 1000;
            if ((mapped & 1) == 0) {
                b[i] = mapped;
            } else {
                b[i] = -1;
            }
        }
        long long length = 0;
        for (long long i = 0; i < n; i += 1) {
            if (b[i] >= 0) {
                b[length] = b[i];
                length += 1;
            }
        }
        /* reduce */
        long long sum = 0;
        for (long long i = 0; i < length; i += 1) {
            sum = (sum + b[i]) % 65536;
        }
        acc = (acc + sum) % 65536;
        /* forEach */
        for (long long i = 0; i < n; i += 1) {
            acc = (acc + (a[i] ^ (i & 255))) % 65536;
        }
        /* every, some */
        int every = 1;
        for (long long i = 0; i < n; i += 1) {
            if (!(a[i] < 1000)) {
                every = 0;
            }
        }
        if (every) {
            acc = (acc + 1) % 65536;
        }
        int some = 0;
        for (long long i = 0; i < n; i += 1) {
            if (a[i] == 999) {
                some = 1;
            }
        }
        if (some) {
            acc = (acc + 2) % 65536;
        }
        /* findIndex */
        long long found = -1;
        for (long long i = 0; i < n; i += 1) {
            if (a[i] > 998) {
                found = i;
                break;
            }
        }
        acc = (acc + found) % 65536;
    }

    printf("%lld\n", (acc + n) % 256);
    free(a);
    free(b);
    return 0;
}
