"""Name the NIDs in kumquat-test's "missing Library::0xNID" lines.

A NID is the first four bytes of the SHA-1 of a function's name, little-endian. This script
computes the NID of every candidate name and matches. Candidate names come from:
  - the open pspsdk headers (BSD), listed one per line in a names file, e.g. with
    `docker run --rm <pinned image> sh -c 'cat /usr/local/pspdev/psp/sdk/include/*.h' |
     grep -oE '\\b(sce|_sce)[A-Za-z0-9_]+' | sort -u > tools/sdk-names.txt`
  - EXTRA below: names from public documentation that the headers lack (psdevwiki), each a guess
    that is only kept if its computed NID matches.
No NID table is copied from anywhere.

    python scripts/nid-names.py tools/sdk-names.txt < kumquat-test-output.txt
"""

import hashlib
import re
import sys

EXTRA = ["__sceSas" + s for s in (
    "Init Core CoreWithMix GetEndFlag SetVoice SetVoicePCM SetPitch SetVolume SetADSR SetADSRmode SetSL "
    "SetSimpleADSR SetNoise SetKeyOn SetKeyOff SetPause GetPauseFlag GetEnvelopeHeight GetAllEnvelopeHeights "
    "SetGrain GetGrain SetOutputmode GetOutputmode SetTrianglarWave SetSteepWave RevType RevParam RevEVOL RevVON "
    "GetLoopFlag Exit"
).split()]


def nid(name: str) -> int:
    return int.from_bytes(hashlib.sha1(name.encode()).digest()[:4], "little")


def main() -> None:
    names = [l.strip() for l in open(sys.argv[1], encoding="utf-8") if l.strip()] if len(sys.argv) > 1 else []
    table = {nid(n): n for n in names + EXTRA}
    for line in sys.stdin:
        m = re.search(r"missing (\S+)::0x([0-9a-fA-F]{8})( x\d+)?", line)
        if m:
            print(f"{m.group(1)}::0x{m.group(2)}{m.group(3) or ''}\t{table.get(int(m.group(2), 16), '?')}")


if __name__ == "__main__":
    main()
