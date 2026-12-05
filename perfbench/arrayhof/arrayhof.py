"""Reference for `arrayhof.js`: the sweeps as plain loops, which is what the
callback-taking methods amount to without the per-element call."""

MASK = 0xFFFFFFFF
N = 200000
PASSES = 8


def fill(n):
    a = []
    state = 2463534242
    for _ in range(n):
        state = (state ^ (state << 13)) & MASK
        state = (state ^ (state >> 17)) & MASK
        state = (state ^ (state << 5)) & MASK
        a.append(state % 1000)
    return a


def main():
    a = fill(N)
    acc = 0
    for _ in range(PASSES):
        b = [v for v in ((x * 3) % 1000 for x in a) if (v & 1) == 0]
        acc = (acc + sum(b)) % 65536
        for i, v in enumerate(a):
            acc = (acc + (v ^ (i & 255))) % 65536
        if all(v < 1000 for v in a):
            acc = (acc + 1) % 65536
        if any(v == 999 for v in a):
            acc = (acc + 2) % 65536
        found = next((i for i, v in enumerate(a) if v > 998), -1)
        acc = (acc + found) % 65536
    print((acc + len(a)) % 256)


if __name__ == "__main__":
    main()
