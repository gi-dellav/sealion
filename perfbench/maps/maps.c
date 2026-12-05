/* Reference for `Map` at scale, with the same workload as `maps.js`: insert,
 * look up, probe, iterate, then delete half the keys.
 *
 * The map is open addressing with linear probing over a power-of-two table, the
 * shape a general-purpose implementation takes, plus an insertion-order array
 * so that iteration matches `Map`'s ordering. Slots and order entries are
 * tombstoned on `delete` rather than compacted.
 */
#include <stdio.h>
#include <stdlib.h>

#define CAPACITY 65536
#define MAX_ENTRIES 16384

enum {
    SLOT_EMPTY = 0,
    SLOT_USED = 1,
    SLOT_DELETED = 2,
};

typedef struct {
    long long key;
    long long value;
    /* Where this key sits in the insertion-order arrays, so `delete` and a
     * later `set` of the same key need no scan. */
    long long position;
    int state;
} Slot;

static Slot table[CAPACITY];
static long long order_key[MAX_ENTRIES];
static long long order_value[MAX_ENTRIES];
static int order_live[MAX_ENTRIES];
static long long order_length = 0;
static long long live = 0;

static unsigned long long mix(unsigned long long x) {
    x ^= x >> 33;
    x *= 0xff51afd7ed558ccdULL;
    x ^= x >> 33;
    x *= 0xc4ceb9fe1a85ec53ULL;
    x ^= x >> 33;
    return x;
}

/* The slot holding `key`, or `-(insertion point) - 1` when it is absent. */
static int find(long long key) {
    int index = (int)(mix((unsigned long long)key) & (CAPACITY - 1));
    while (table[index].state != SLOT_EMPTY) {
        if (table[index].state == SLOT_USED && table[index].key == key) {
            return index;
        }
        index = (index + 1) & (CAPACITY - 1);
    }
    return -index - 1;
}

static void map_set(long long key, long long value) {
    int found = find(key);
    if (found >= 0) {
        table[found].value = value;
        return;
    }
    int index = -found - 1;
    table[index].key = key;
    table[index].value = value;
    table[index].state = SLOT_USED;
    table[index].position = order_length;
    order_key[order_length] = key;
    order_value[order_length] = value;
    order_live[order_length] = 1;
    order_length += 1;
    live += 1;
}

static int map_has(long long key) {
    return find(key) >= 0;
}

static long long map_get(long long key) {
    int found = find(key);
    return found >= 0 ? table[found].value : 0;
}

static void map_delete(long long key) {
    int found = find(key);
    if (found < 0) {
        return;
    }
    table[found].state = SLOT_DELETED;
    order_live[table[found].position] = 0;
    live -= 1;
}

static unsigned int state = 2463534242u;

static long long next(void) {
    state = state ^ (state << 13);
    state = state ^ (state >> 17);
    state = state ^ (state << 5);
    return (long long)state;
}

int main(void) {
    const long long n = 8000;
    long long acc = 0;

    for (long long i = 0; i < n; i += 1) {
        map_set(i, next() % 1000);
    }
    for (long long i = 0; i < n; i += 1) {
        acc = (acc + map_get(i)) % 65536;
    }
    for (long long i = 0; i < n; i += 1) {
        acc = (acc + (map_has(i) ? 1 : 0) + (map_has(i + n) ? 2 : 0)) % 65536;
    }
    for (long long i = 0; i < order_length; i += 1) {
        if (order_live[i]) {
            acc = (acc + order_value[i] + (order_key[i] % 7)) % 65536;
        }
    }
    for (long long i = 0; i < order_length; i += 1) {
        if (order_live[i]) {
            acc = (acc + order_key[i] + order_value[i]) % 65536;
        }
    }
    for (long long i = 0; i < n; i += 2) {
        map_delete(i);
    }
    long long keys = live;
    printf("%lld\n", (acc + live + keys + map_get(1)) % 256);
    return 0;
}
