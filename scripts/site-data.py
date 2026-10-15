"""Kumquat's files for the Fruit Basket site (projects.ethanaldrich.net/site/fruit-basket/kumquat/).

usage: python scripts/site-data.py [--out target/site/kumquat] [--no-build] [--compat-only]
       python scripts/site-data.py --self-test

Fig's script (the template), for Kumquat. Writes:
- kumquat-win-x64-nightly.zip    the player built from HEAD with `--profile dist`, packaged as
                                 release.yml packages Windows (kumquat-<commit>-windows-x64/)
- kumquat-win-x64-nightly.zip.sha256   `sha256sum --text` format
- NIGHTLY                        build (commit), date (UTC), platform, asset
- compat.txt                     title<TAB>serial<TAB>status<TAB>notes for the launcher

It never touches the site repo or deploys: copy the files into site/fruit-basket/kumquat/ (or
hand the zip to the site's publish-build.sh), then build, sign and deploy there.

compat.txt. Each [[title]] of tests/compat.toml has its status and note in STATUS below, and the
titles docs/COMPAT.md lists without checkpoints (encrypted-only, not run yet) are in OTHERS; a
compat.toml entry without a STATUS row is an error, so every row is a decision. Entries for the
same game are one row, at the best status any of them reached, with the notes of every entry at
that status joined in file order. The title is the launcher's display_title of the image's name.
The serial is the PARAM.SFO's DISC_ID that compat.toml pins (`id`), written as the PSP prints it
(ULUS10002 -> ULUS-10002), so no image is needed. The status words are the launcher's:
playable, in-game, menus, boots, nothing. Nothing here is playable: no game has been finished on
Kumquat.
"""
import argparse, datetime, hashlib, os, re, subprocess, sys, zipfile

try:
    import tomllib
except ImportError:  # Python < 3.11 (CI's Linux container has 3.8)
    tomllib = None

root = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
RANK = {"nothing": 0, "boots": 1, "menus": 2, "in-game": 3, "playable": 4}
PACKAGE_FILES = ["README.md", "LICENSE", "QUICKSTART.md", "CHANGELOG.md"]

# compat.toml entry -> (status, note). Notes describe the furthest checked point (a reviewed
# checkpoint, or a titles.rs test; docs/COMPAT.md has the detail).
STATUS = {
    "lumines": ("in-game", "puzzle play from the menu; a save survives a restart"),
    "patapon": ("menus", "menus and the intro movie; stops at the pact screen"),
    "ridgeracer": ("menus", "the title screen; a driver profile is created and saved, then World Tours and machine selection"),
    "ratchet": ("in-game", "New Game's flight to Pokitaru, then Ratchet on the beach with the pause menu"),
    "burnout": ("in-game", "a new profile saved and loaded after a restart, then the first World Tour race"),
}

# Titles docs/COMPAT.md lists with no compat.toml checkpoints: (image, DISC_ID, status, note).
OTHERS = [
    ("Daxter (USA) (En,Fr,De,Es,It).chd", "UCUS98618", "nothing", "encrypted-only: cannot boot"),
    ("Tekken - Dark Resurrection (USA) (En,Fr,De,Es,It).chd", "ULUS10139", "nothing", "encrypted-only: cannot boot"),
    ("Crisis Core - Final Fantasy VII (USA).chd", "ULUS10336", "in-game", "New Game, the opening movie, then the first in-engine scenes"),
    ("Grand Theft Auto - Liberty City Stories (USA) (En,Fr,De,Es,It) (v1.05).chd", "ULUS10041", "in-game", "the intro movie, then Liberty City in-game"),
]


def display_title(file_name):
    """The launcher's display_title (fruitBasketLauncer/src/library.rs)."""
    stem = os.path.splitext(os.path.basename(file_name))[0]
    out, depth = [], 0
    for c in stem:
        if c in "([":
            depth += 1
        elif c in ")]":
            depth = max(depth - 1, 0)
        elif depth == 0:
            out.append(c)
    parts = []
    for p in "".join(out).split(" - "):
        p = " ".join(p.split())
        head, sep, art = p.rpartition(", ")
        parts.append(f"{art} {head}" if sep and art in ("The", "A", "An") else p)
    return ": ".join(parts)


def region(file_name):
    """The release: the image name's first parenthesis, "USA" or "Europe"."""
    m = re.search(r"\(([^)]*)\)", os.path.basename(file_name))
    return m[1] if m else ""


def norm(title):
    return "".join(c.lower() for c in title if c.isascii() and c.isalnum())


def serial(disc_id):
    """The product code as the PSP prints it: ULUS10002 -> ULUS-10002."""
    m = re.fullmatch(r"([A-Za-z]{4})-?(\d{5})", disc_id or "")
    return f"{m[1].upper()}-{m[2]}" if m else ""


def read_titles(path):
    """compat.toml's [[title]] tables: tomllib, or (before Python 3.11) the top-level
    `key = "string"` lines of each [[title]], which is all this script reads."""
    if tomllib is not None:
        with open(path, "rb") as f:
            return tomllib.load(f)["title"]
    titles = []
    with open(path, encoding="utf-8") as f:
        for line in f:
            if line.strip() == "[[title]]":
                titles.append({})
                continue
            m = re.match(r'^([A-Za-z_]+)\s*=\s*"((?:[^"\\]|\\.)*)"\s*(#.*)?$', line)
            if m and titles:
                titles[-1][m[1]] = m[2].replace('\\"', '"').replace("\\\\", "\\")
    return titles


def compat_rows(titles=None, status=STATUS, others=OTHERS):
    if titles is None:
        titles = read_titles(os.path.join(root, "tests", "compat.toml"))
    missing = [t["name"] for t in titles if t["name"] not in status]
    if missing:
        sys.exit(f"no STATUS entry for {', '.join(missing)}: add one in scripts/site-data.py")
    entries = [(t["image"], t.get("id", ""), *status[t["name"]]) for t in titles] + list(others)
    best, codes = {}, {}
    for image, disc_id, st, note in entries:
        title = display_title(image)
        key = (norm(title), region(image))
        codes.setdefault(key, serial(disc_id))
        if key not in best or RANK[st] > RANK[best[key][1]]:
            best[key] = (title, st, [note])
        elif RANK[st] == RANK[best[key][1]] and note not in best[key][2]:
            # several entries at the best status: every note, in file order
            best[key][2].append(note)
    rows = [(title, codes[k], st, "; ".join(notes)) for k, (title, st, notes) in best.items()]
    return sorted(rows, key=lambda r: (-RANK[r[2]], r[0].lower()))


def self_test():
    """The merge and serial rules, and that a title without a STATUS row is an error."""
    img = "Game, The (USA) (En,Fr).chd"
    titles = [
        {"name": "a", "image": img, "id": "ULUS01234"},
        {"name": "b", "image": img, "id": "ULUS01234"},
        {"name": "c", "image": "Other Game (Europe).iso", "id": "ULES00001"},
    ]
    status = {"a": ("menus", "menu"), "b": ("in-game", "level 1"), "c": ("in-game", "level 2")}
    got = compat_rows(titles, status, [])
    assert got == [("Other Game", "ULES-00001", "in-game", "level 2"), ("The Game", "ULUS-01234", "in-game", "level 1")], got
    both = compat_rows(titles[:2], dict(status, a=("in-game", "level 0")), [])
    assert both == [("The Game", "ULUS-01234", "in-game", "level 0; level 1")], both
    extra = compat_rows(titles[:1], status, [("New (USA).chd", "UCUS90000", "nothing", "encrypted-only")])
    assert extra[-1] == ("New", "UCUS-90000", "nothing", "encrypted-only"), extra
    assert serial("ulus10002") == "ULUS-10002" and serial("ULUS-10002") == "ULUS-10002" and serial("x") == ""
    assert display_title("Ratchet & Clank - Size Matters (USA) (En,Fr,De,Es,It).chd") == "Ratchet & Clank: Size Matters"
    try:
        compat_rows(titles + [{"name": "d", "image": img}], status, [])
    except SystemExit as e:
        assert "no STATUS entry for d" in str(e)
    else:
        raise AssertionError("a title without STATUS must be an error")
    compat_rows()  # every real compat.toml title has its row
    if tomllib is not None:  # the fallback reader agrees with tomllib on the real file
        global_tomllib, path = tomllib, os.path.join(root, "tests", "compat.toml")
        want = [{k: t[k] for k in ("name", "image", "id")} for t in read_titles(path)]
        globals()["tomllib"] = None
        try:
            got = [{k: t[k] for k in ("name", "image", "id")} for t in read_titles(path)]
        finally:
            globals()["tomllib"] = global_tomllib
        assert got == want, (got, want)
    print("site-data self-test: ok")


def git(*args):
    return subprocess.run(["git", *args], cwd=root, check=True, capture_output=True, text=True).stdout.strip()


def build_zip(out, commit, build):
    if build:
        subprocess.run(["cargo", "build", "--profile", "dist", "-p", "kumquat-frontend"], cwd=root, check=True)
    exe = os.path.join(root, "target", "dist", "kumquat.exe")
    if not os.path.exists(exe):
        sys.exit(f"no {exe}: run without --no-build")
    pkg = f"kumquat-{commit}-windows-x64"
    asset = os.path.join(out, "kumquat-win-x64-nightly.zip")
    with zipfile.ZipFile(asset, "w", zipfile.ZIP_DEFLATED) as z:
        for f in PACKAGE_FILES:
            z.write(os.path.join(root, f), f"{pkg}/{f}")
        z.write(exe, f"{pkg}/kumquat.exe")
    digest = hashlib.sha256(open(asset, "rb").read()).hexdigest()
    name = os.path.basename(asset)
    with open(asset + ".sha256", "w", newline="\n") as f:
        f.write(f"{digest}  {name}\n")
    date = datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%d")
    with open(os.path.join(out, "NIGHTLY"), "w", newline="\n") as f:
        f.write(f"build\t{commit}\ndate\t{date}\nplatform\twindows-x64\nasset\t{name}\n")
    return name, digest


def main():
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--out", default=os.path.join(root, "target", "site", "kumquat"))
    ap.add_argument("--no-build", action="store_true", help="package the existing target/dist/kumquat.exe")
    ap.add_argument("--compat-only", action="store_true", help="write compat.txt only")
    ap.add_argument("--self-test", action="store_true", help="check the compat.txt rules, write nothing")
    a = ap.parse_args()
    if a.self_test:
        return self_test()
    os.makedirs(a.out, exist_ok=True)
    rows = compat_rows()
    with open(os.path.join(a.out, "compat.txt"), "w", encoding="utf-8", newline="\n") as f:
        f.write("title\tserial\tstatus\tnotes\n")
        for title, code, status, note in rows:
            f.write(f"{title}\t{code}\t{status}\t{note}\n")
    counts = {s: sum(r[2] == s for r in rows) for s in RANK}
    print(f"compat.txt: {len(rows)} titles " + ", ".join(f"{s} {n}" for s, n in counts.items() if n))
    if a.compat_only:
        return
    if git("status", "--porcelain", "--untracked-files=no"):
        print("warning: the working tree has changes; the nightly is not exactly HEAD", file=sys.stderr)
    commit = git("rev-parse", "--short=7", "HEAD")
    name, digest = build_zip(a.out, commit, not a.no_build)
    print(f"{name}: build {commit}, sha256 {digest}")
    print(f"written to {a.out}")


if __name__ == "__main__":
    main()
