"""Reference for `Map` at scale: `dict` keeps insertion order and deletes in
place, so the workload is the same as `maps.js` line for line."""

MASK = 0xFFFFFFFF
N = 8000

state = 2463534242


def advance():
    global state
    state = (state ^ (state << 13)) & MASK
    state = (state ^ (state >> 17)) & MASK
    state = (state ^ (state << 5)) & MASK
    return state


def main():
    m = {}
    acc = 0
    for i in range(N):
        m[i] = advance() % 1000
    for i in range(N):
        acc = (acc + m[i]) % 65536
    for i in range(N):
        acc = (acc + (1 if i in m else 0) + (2 if (i + N) in m else 0)) % 65536
    for key, value in m.items():
        acc = (acc + value + key % 7) % 65536
    for key, value in m.items():
        acc = (acc + key + value) % 65536
    for i in range(0, N, 2):
        del m[i]
    keys = list(m.keys())
    print((acc + len(m) + len(keys) + m[1]) % 256)


if __name__ == "__main__":
    main()
