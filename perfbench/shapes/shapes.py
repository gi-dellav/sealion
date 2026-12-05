"""Reference for `shapes.js`: the same objects, passes and reads, with Python
objects standing in for the engine's shapes."""


def sweep(objs, passes):
    acc = 0
    for _ in range(passes):
        for o in objs:
            acc = (acc + o.a + o.b + o.c + o.d) % 65536
    return acc


class Obj:
    __slots__ = ("a", "b", "c", "d")


def populate(n):
    objs = []
    for i in range(n):
        o = Obj()
        v = i % 97
        o.a = v
        o.b = v
        o.c = v
        o.d = v
        objs.append(o)
    return objs


def monomorphic():
    return sweep(populate(4096), 150)


def megamorphic():
    return sweep(populate(4096), 150)


def deletes(n):
    acc = 0
    for i in range(n):
        o = Obj()
        o.a = i
        o.b = i
        o.c = i
        o.d = i
        del o.b
        acc = (acc + o.a + o.c + o.d) % 65536
    return acc


def transitions(n, width):
    acc = 0
    for i in range(n):
        o = {}
        for j in range(width):
            o["p%d" % j] = j + i
        acc = (acc + o["p0"] + o["p%d" % (width - 1)]) % 65536
    return acc


if __name__ == "__main__":
    total = (
        monomorphic() + megamorphic() + deletes(60000) + transitions(2000, 8)
    ) % 256
    print(total)
