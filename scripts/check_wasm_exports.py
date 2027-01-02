#!/usr/bin/env python3
"""Refuse a browser module that repeats its constructors on every call.

    scripts/check_wasm_exports.py <module.wasm>...

A module whose start function does not call `lunco_worker_transport::run_constructors`
gets a call to all constructors in front of every exported function. It gives
the right results, many times slower. Only the linked file shows this, so the
build scripts check it here.
"""
import sys
from collections import Counter


class Reader:
    def __init__(self, data, at=0):
        self.data, self.at = data, at

    def byte(self):
        self.at += 1
        return self.data[self.at - 1]

    def number(self):
        value = shift = 0
        while True:
            byte = self.byte()
            value |= (byte & 127) << shift
            shift += 7
            if byte < 128:
                return value

    def skip_bytes(self):
        length = self.number()
        self.at += length

    def skip_limits(self):
        flags = self.byte()
        self.number()
        if flags & 1:
            self.number()


def sections(data):
    if data[:4] != b"\0asm":
        raise ValueError("not a wasm module")
    reader = Reader(data, 8)
    found = {}
    while reader.at < len(data):
        kind, length = reader.byte(), reader.number()
        found[kind] = reader.at
        reader.at += length
    return found


def imported_functions(data, at):
    reader, functions = Reader(data, at), 0
    for _ in range(reader.number()):
        reader.skip_bytes()
        reader.skip_bytes()
        kind = reader.byte()
        if kind == 0:
            reader.number()
            functions += 1
        elif kind == 1:
            reader.byte()
            reader.skip_limits()
        elif kind == 2:
            reader.skip_limits()
        elif kind == 3:
            reader.at += 2
        else:
            raise ValueError(f"import of an unknown kind {kind}")
    return functions


def exported_functions(data, at):
    reader = Reader(data, at)
    for _ in range(reader.number()):
        reader.skip_bytes()
        kind, index = reader.byte(), reader.number()
        if kind == 0:
            yield index


def bodies(data, at):
    reader = Reader(data, at)
    result = []
    for _ in range(reader.number()):
        length = reader.number()
        result.append(reader.at)
        reader.at += length
    return result


def first_call(data, body):
    """The function that a body calls before anything else, if it does."""
    reader = Reader(data, body)
    for _ in range(reader.number()):
        reader.number()
        reader.byte()
    return reader.number() if reader.byte() == 0x10 else None


def does_nothing(data, code, imports, index, depth=4):
    """Whether a function is empty or only calls such ones. wasm-bindgen puts one in
    front of its exports, and the compiler does not always remove the call."""
    if index < imports or depth == 0:
        return False
    reader = Reader(data, code[index - imports])
    if reader.number():
        return False
    while (step := reader.byte()) == 0x10:
        if not does_nothing(data, code, imports, reader.number(), depth - 1):
            return False
    return step == 0x0b


def repeated(path):
    with open(path, "rb") as file:
        data = file.read()
    at = sections(data)
    imports = imported_functions(data, at[2]) if 2 in at else 0
    code = bodies(data, at[10])
    exports = [index - imports for index in exported_functions(data, at[7]) if index >= imports]
    calls = Counter(first_call(data, code[index]) for index in exports)
    most = max((count for callee, count in calls.items()
                if callee is not None and callee >= imports
                and not does_nothing(data, code, imports, callee)), default=0)
    return most, len(exports)


def main():
    failed = False
    for path in sys.argv[1:]:
        most, exports = repeated(path)
        if most * 2 > exports > 1:
            print(f"error: {path}: {most} of {exports} exported functions run all constructors first; "
                  "call lunco_worker_transport::run_constructors() in its start function", file=sys.stderr)
            failed = True
    sys.exit(failed or len(sys.argv) < 2)


if __name__ == "__main__":
    main()
