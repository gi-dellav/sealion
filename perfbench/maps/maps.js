// `Map` at scale.
//
// Map has no benchmark at all today, and its implementation is a linear scan:
// `entry_index` in `jit/maps.rs` is `entries.iter().position(...)`, so every
// `get`, `set`, `has` and `delete` walks the entry vector. The four loops below
// therefore cost quadratic time in N, which the standalone timings make obvious.
// `forEach` copies the whole entry vector per call, and `entries()` allocates a
// two-element array per pair, so both appear here too.

let N = 8000;

let state = 2463534242;
function next() {
    state = (state ^ (state << 13)) >>> 0;
    state = (state ^ (state >>> 17)) >>> 0;
    state = (state ^ (state << 5)) >>> 0;
    return state;
}

let m = new Map();
let acc = 0;

for (let i = 0; i < N; i = i + 1) {
    m.set(i, next() % 1000);
}

for (let i = 0; i < N; i = i + 1) {
    acc = (acc + m.get(i)) % 65536;
}

for (let i = 0; i < N; i = i + 1) {
    acc = (acc + (m.has(i) ? 1 : 0) + (m.has(i + N) ? 2 : 0)) % 65536;
}

m.forEach(function (value, key) {
    acc = (acc + value + (key % 7)) % 65536;
});

// `for..of` reads both Node's Map iterators and the arrays this runtime returns.
function toArray(source) {
    let out = [];
    for (let item of source) {
        out.push(item);
    }
    return out;
}

let entries = toArray(m.entries());
for (let i = 0; i < entries.length; i = i + 1) {
    acc = (acc + entries[i][0] + entries[i][1]) % 65536;
}

for (let i = 0; i < N; i = i + 2) {
    m.delete(i);
}

let keys = toArray(m.keys());
let result = (acc + m.size + keys.length + m.get(1)) % 256;
result;
