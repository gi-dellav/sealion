// `Array.prototype` higher-order methods driven by JavaScript callbacks.
//
// `sortnum` covers `push`, indexing and `sort`; `map`, `filter`, `forEach`,
// `reduce`, `some`, `every` and `findIndex` have no benchmark at all. Each one
// re-enters compiled code through the generic indirect call per element, and
// `map`/`filter` build an intermediate array per chain step.
//
// The array is filled once and then swept several times, so that the sweep —
// and not the `push` growth that `sortnum` already measures — is what the run
// spends its time on.

function fill(n) {
    let a = [];
    let x = 2463534242;
    for (let i = 0; i < n; i = i + 1) {
        x = (x ^ (x << 13)) >>> 0;
        x = (x ^ (x >>> 17)) >>> 0;
        x = (x ^ (x << 5)) >>> 0;
        a.push(x % 1000);
    }
    return a;
}

let N = 200000;
let PASSES = 8;
let a = fill(N);
let acc = 0;

for (let p = 0; p < PASSES; p = p + 1) {
    let b = a
        .map(function (v) { return (v * 3) % 1000; })
        .filter(function (v) { return (v & 1) === 0; });

    acc = (acc + b.reduce(function (sum, c) { return (sum + c) % 65536; }, 0)) % 65536;

    a.forEach(function (v, i) {
        acc = (acc + (v ^ (i & 255))) % 65536;
    });

    if (a.every(function (v) { return v < 1000; })) {
        acc = (acc + 1) % 65536;
    }
    if (a.some(function (v) { return v === 999; })) {
        acc = (acc + 2) % 65536;
    }
    acc = (acc + a.findIndex(function (v) { return v > 998; })) % 65536;
}

let result = (acc + a.length) % 256;
result;
