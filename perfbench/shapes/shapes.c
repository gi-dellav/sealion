/* Reference for `shapes.js`: property reads over a fixed set of object layouts,
 * plus the two churn phases.
 *
 * C has no shapes, so the polymorphic phases degenerate into the same struct
 * reads; what is preserved is the amount of work — the same objects, the same
 * passes, the same properties read. The gap between this and the engine is
 * therefore the cost of the layout machinery itself.
 */
#include <stdio.h>
#include <stdlib.h>

typedef struct {
    long long a;
    long long b;
    long long c;
    long long d;
} Obj;

static long long sweep(const Obj *objs, long long n, long long passes) {
    long long acc = 0;
    for (long long p = 0; p < passes; p += 1) {
        for (long long i = 0; i < n; i += 1) {
            acc = (acc + objs[i].a + objs[i].b + objs[i].c + objs[i].d) % 65536;
        }
    }
    return acc;
}

static long long monomorphic(void) {
    const long long n = 4096;
    Obj *objs = malloc(sizeof(Obj) * (size_t)n);
    if (objs == NULL) {
        exit(1);
    }
    for (long long i = 0; i < n; i += 1) {
        long long v = i % 97;
        objs[i].a = v;
        objs[i].b = v;
        objs[i].c = v;
        objs[i].d = v;
    }
    long long acc = sweep(objs, n, 150);
    free(objs);
    return acc;
}

static long long megamorphic(void) {
    const long long n = 4096;
    Obj *objs = malloc(sizeof(Obj) * (size_t)n);
    if (objs == NULL) {
        exit(1);
    }
    for (long long i = 0; i < n; i += 1) {
        long long v = i % 97;
        objs[i].a = v;
        objs[i].b = v;
        objs[i].c = v;
        objs[i].d = v;
    }
    long long acc = sweep(objs, n, 150);
    free(objs);
    return acc;
}

/* `delete o.b` in a loop: one object's worth of allocation, then a read of the
 * three surviving properties. */
static long long deletes(long long n) {
    long long acc = 0;
    for (long long i = 0; i < n; i += 1) {
        Obj *o = malloc(sizeof(Obj));
        if (o == NULL) {
            exit(1);
        }
        o->a = i;
        o->b = i;
        o->c = i;
        o->d = i;
        acc = (acc + o->a + o->c + o->d) % 65536;
        free(o);
    }
    return acc;
}

/* One property added per step, then the first and the last read back. */
static long long transitions(long long n, long long width) {
    long long acc = 0;
    for (long long i = 0; i < n; i += 1) {
        long long *props = malloc(sizeof(long long) * (size_t)width);
        if (props == NULL) {
            exit(1);
        }
        for (long long j = 0; j < width; j += 1) {
            props[j] = j + i;
        }
        acc = (acc + props[0] + props[width - 1]) % 65536;
        free(props);
    }
    return acc;
}

int main(void) {
    long long acc = 0;
    acc = (acc + monomorphic()) % 65536;
    acc = (acc + megamorphic()) % 65536;
    acc = (acc + deletes(60000)) % 65536;
    acc = (acc + transitions(2000, 8)) % 65536;
    printf("%lld\n", acc % 256);
    return 0;
}
