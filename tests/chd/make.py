"""Makes the CHD fixtures for kumquat-core's CHD tests (image/chd.rs): synthetic discs, our own
data (MIT), turned into CHDs by chdman in a container. Run from the repository root:

    python -I tests/chd/make.py          # writes tests/chd/*.chd (needs Docker)

The inputs mix the kinds of sector a codec meets: text-like (compressible), random
(incompressible: stored as an uncompressed hunk), zero, and repeats of earlier sectors (stored as a
copy of another hunk). The fixtures are committed; this script only documents how they were made.
"""
import os
import random
import subprocess
import sys
import tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
IMAGE = "chdr-dev:latest"  # any image with chdman 0.264 (MAME tools)
SECTOR = 2048


def sectors(n, seed):
    rng = random.Random(seed)
    words = b"kumquat allegrex umd sector hunk zstd lzma zlib huffman flac frame queue ".split()
    out = []
    for i in range(n):
        kind = i % 10
        if kind in (0, 1, 2, 3, 4):
            s = b" ".join(rng.choice(words) for _ in range(400)) + b"%d" % i
        elif kind == 5:
            s = bytes(rng.getrandbits(8) for _ in range(SECTOR))
        elif kind == 6:
            s = b""
        elif kind in (7, 8) and len(out) > 20:
            s = out[rng.randrange(len(out) - 10)]
        else:
            s = bytes([i & 0xFF, (i >> 8) & 0xFF]) * (SECTOR // 2)
        out.append(s[:SECTOR].ljust(SECTOR, b"\0"))
    return out


def cd_frame(lba, data, rng):
    # A MODE1 raw sector: sync, address, mode 1, the user data, then EDC/ECC bytes (arbitrary:
    # the CD codecs keep them as they are when they do not check out).
    m, s, f = (lba + 150) // 4500, (lba + 150) // 75 % 60, (lba + 150) % 75
    bcd = lambda v: (v // 10) << 4 | v % 10
    head = b"\x00" + b"\xff" * 10 + b"\x00" + bytes([bcd(m), bcd(s), bcd(f), 1])
    tail = bytes(rng.getrandbits(8) for _ in range(288)) if lba % 3 == 0 else b"\0" * 288
    return head + data + tail


def chdman(tmp, *args):
    subprocess.run(["docker", "run", "--rm", "-v", tmp + ":/w", "-w", "/w", IMAGE, "chdman", *args, "-f"], check=True)


def main():
    with tempfile.TemporaryDirectory() as tmp:
        dvd = sectors(700, 1)
        with open(os.path.join(tmp, "dvd.iso"), "wb") as f:
            f.write(b"".join(dvd))
        rng = random.Random(2)
        cd = sectors(500, 3)
        with open(os.path.join(tmp, "cd.bin"), "wb") as f:
            f.write(b"".join(cd_frame(i, d, rng) for i, d in enumerate(cd)))
        with open(os.path.join(tmp, "cd.cue"), "w", newline="\n") as f:
            f.write('FILE "cd.bin" BINARY\n  TRACK 01 MODE1/2352\n    INDEX 01 00:00:00\n')
        chdman(tmp, "createdvd", "-i", "dvd.iso", "-o", "dvd-2k-zstd.chd", "-hs", "2048", "-c", "zstd,zlib,lzma,huff")
        chdman(tmp, "createdvd", "-i", "dvd.iso", "-o", "dvd-16k.chd", "-hs", "16384")
        chdman(tmp, "createcd", "-i", "cd.cue", "-o", "cd.chd")
        chdman(tmp, "createcd", "-i", "cd.cue", "-o", "cd-zs.chd", "-c", "cdzs,cdzl")
        for name in ("dvd-2k-zstd.chd", "dvd-16k.chd", "cd.chd", "cd-zs.chd"):
            with open(os.path.join(tmp, name), "rb") as f:
                data = f.read()
            with open(os.path.join(HERE, name), "wb") as f:
                f.write(data)
            print(name, len(data))
        # The plain images too, to check the CHDs' sectors against.
        for name in ("dvd.iso", "cd.bin"):
            print(name, os.path.getsize(os.path.join(tmp, name)))


if __name__ == "__main__":
    sys.exit(main())
