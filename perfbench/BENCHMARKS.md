# Benchmarks

Generated 2026-12-05 22:14:28 CET (UTC+0100) by `perfbench/produce_md.py`.

* commit: `2e7c07e (dirty)` updated inline caching
* branch: `main`
* host: Intel(R) Core(TM) i5-7300U CPU @ 2.60GHz, Linux-6.17.12+deb14-amd64-x86_64-with-glibc2.42, 4 CPUs
* runs: 50 per backend, 10 for Python; per-run means, each run is a fresh process so startup (~1 ms) is included
* toolchain: cc (Debian 15.2.0-11) 15.2.0 | sealionjs 0.7.0 | node v20.19.5
* C reference built with `-O2 -fno-pic -no-pie`; Sealion AOT with `sealionjs --no-pic`

## Runtime

| item | C | Sealion AOT | Sealion (Cache) | Sealion JIT | NodeJS | Python | checksums |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | --- |
| [arrayhof](arrayhof/bench.sh) | 23.5 (1.00x) | — | — | 164.5 (7.00x) | 398.1 (16.94x) | 1025.3 (43.63x) | ok |
| [charmix](charmix/bench.sh) | 4.4 (1.00x) | — | — | 52.7 (11.98x) | 160.4 (36.45x) | 253.5 (57.61x) | ok |
| [fibrec](fibrec/bench.sh) | 4.5 (1.00x) | 21.6 (4.80x) | — | 16.5 (3.67x) | 151.0 (33.56x) | 301.4 (66.98x) | ok |
| [loopmath](loopmath/bench.sh) | 46.7 (1.00x) | 39.4 (0.84x) | 37.0 (0.79x) | 41.5 (0.89x) | 178.5 (3.82x) | 2722.2 (58.29x) | ok |
| [maps](maps/bench.sh) | 5.1 (1.00x) | — | — | 21.4 (4.20x) | 151.8 (29.76x) | 47.3 (9.27x) | ok |
| [objprops](objprops/bench.sh) | 2.7 (1.00x) | — | — | 46.4 (17.19x) | 160.7 (59.52x) | 200.4 (74.22x) | ok |
| [shapes](shapes/bench.sh) | 5.9 (1.00x) | — | — | 121.7 (20.63x) | 236.6 (40.10x) | 422.1 (71.54x) | ok |
| [sortnum](sortnum/bench.sh) | 27.0 (1.00x) | — | — | 77.7 (2.88x) | 251.6 (9.32x) | 270.6 (10.02x) | ok |
| [strconcat](strconcat/bench.sh) | 2.2 (1.00x) | — | — | 51.9 (23.59x) | 159.8 (72.64x) | 67.2 (30.55x) | ok |
| [xorshift](xorshift/bench.sh) | 5.2 (1.00x) | 54.6 (10.50x) | — | 54.7 (10.52x) | 163.8 (31.50x) | 613.6 (118.00x) | ok |

Cells are ms per run, with the ratio to the C reference in parentheses. A dash means the backend does not apply to that item.

## Compile time

| item | C | Sealion AOT | Sealion (Cache) | Sealion JIT | NodeJS | Python |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| arrayhof | 88.3 ms | n/a (dynamic runtime only) | — | 16.3 ms | — | — |
| charmix | 59.5 ms | n/a (dynamic runtime only) | — | 5.8 ms | — | — |
| fibrec | 93.2 ms | 36.3 ms | — | 4.7 ms | — | — |
| loopmath | 76.3 ms | 39.3 ms | 6.1 ms | — | — | — |
| maps | 96.4 ms | n/a (dynamic runtime only) | — | 33.7 ms | — | — |
| objprops | 65.2 ms | n/a (dynamic runtime only) | — | 10.3 ms | — | — |
| shapes | 86.7 ms | n/a (dynamic runtime only) | — | 19.8 ms | — | — |
| sortnum | 116.9 ms | n/a (dynamic runtime only) | — | 13.6 ms | — | — |
| strconcat | 68.2 ms | n/a (dynamic runtime only) | — | 6.3 ms | — | — |
| xorshift | 52.3 ms | 50.3 ms | — | 7.1 ms | — | — |

## Notes

* `arrayhof`: note: AOT rejected arrayhof.js, backends limited to JIT
* `charmix`: note: AOT rejected charmix.js, backends limited to JIT
* `maps`: note: AOT rejected maps.js, backends limited to JIT
* `objprops`: note: AOT rejected objprops.js, backends limited to JIT
* `shapes`: note: AOT rejected shapes.js, backends limited to JIT
* `sortnum`: note: AOT rejected sortnum.js, backends limited to JIT
* `strconcat`: note: AOT rejected strconcat.js, backends limited to JIT
* `loopmath`: standalone `bench.sh`, not `harness.sh`: its backend names and what they time are that script's own
