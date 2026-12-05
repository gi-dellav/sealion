// Property access across many shapes, plus shape churn.
//
// `objprops` keeps one object with four fixed names, so every access site is
// monomorphic and its inline cache always hits. Here one site (`read`) serves
// eight shapes, so the cache misses and refills on nearly every call, and the
// churn phases exercise the two paths that allocate a fresh `Shape` per
// operation: `delete` (whose result is not memoised) and property-by-property
// transitions.

function mk1(v) { return { a: v, b: v, c: v, d: v }; }
function mk2(v) { return { d: v, c: v, b: v, a: v }; }
function mk3(v) { return { a: v, b: v, c: v, d: v, e: v }; }
function mk4(v) { return { b: v, a: v, d: v, c: v }; }
function mk5(v) { return { a: v, b: v, c: v, d: v, e: v, f: v }; }
function mk6(v) { return { q: v, a: v, b: v, c: v, d: v }; }
function mk7(v) { return { a: v, x: v, b: v, y: v, c: v, d: v }; }
function mk8(v) { return { d: v, a: v, b: v, c: v }; }

function read(o) {
    return o.a + o.b + o.c + o.d;
}

function populate(makers, n, mask) {
    let objs = [];
    for (let i = 0; i < n; i = i + 1) {
        objs.push(makers[i & mask](i % 97));
    }
    return objs;
}

function sweep(objs, passes) {
    let acc = 0;
    let n = objs.length;
    for (let p = 0; p < passes; p = p + 1) {
        for (let i = 0; i < n; i = i + 1) {
            acc = (acc + read(objs[i])) % 65536;
        }
    }
    return acc;
}

// One shape: every `read` site hits its cache.
function monomorphic() {
    let objs = populate([mk1], 4096, 0);
    return sweep(objs, 150);
}

// Eight shapes behind one site: a cache miss on almost every call.
function megamorphic() {
    let objs = populate([mk1, mk2, mk3, mk4, mk5, mk6, mk7, mk8], 4096, 7);
    return sweep(objs, 150);
}

// `delete` drops a slot, and the resulting shape is rebuilt rather than looked up.
function deletes(n) {
    let acc = 0;
    for (let i = 0; i < n; i = i + 1) {
        let o = { a: i, b: i, c: i, d: i };
        delete o.b;
        acc = (acc + o.a + o.c + o.d) % 65536;
    }
    return acc;
}

// Adding properties one at a time walks a transition per property.
function transitions(n, width) {
    let acc = 0;
    for (let i = 0; i < n; i = i + 1) {
        let o = {};
        for (let j = 0; j < width; j = j + 1) {
            o["p" + j] = j + i;
        }
        acc = (acc + o.p0 + o["p" + (width - 1)]) % 65536;
    }
    return acc;
}

let result = (monomorphic() + megamorphic() + deletes(60000) + transitions(2000, 8)) % 256;
result;
