"""Clips one after another, as one: `join.py <out> <clip.pk>...`, each to begin with a key. `<clip.pk>:20` is its first 20 packets."""
import re, struct, sys

names = [re.fullmatch(r"(.+?)(?::(\d+))?", name).groups() for name in sys.argv[2:]]
parts = [(open(path, "rb").read(), int(most or 1 << 30)) for path, most in names]
packets, count, at = b"", 0, 0
for data, most in parts:
    here, last = 20 + struct.unpack_from("<I", data, 12)[0], 0
    for _ in range(min(most, struct.unpack_from("<I", data, 16)[0])):
        pts, key, size = struct.unpack_from("<qII", data, here)
        packets += struct.pack("<qII", at + pts, key, size) + data[here + 16 : here + 16 + size]
        last, here, count = max(last, pts), here + 16 + size, count + 1
    at += last + 1000000
open(sys.argv[1], "wb").write(parts[0][0][:16] + struct.pack("<I", count) + packets)
