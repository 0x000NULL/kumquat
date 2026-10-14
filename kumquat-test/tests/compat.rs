//! Commercial-title checkpoints (tests/compat.toml) from KUMQUAT_ROMS: each image must match
//! KUMQUAT_ROMS/MANIFEST (sha1) and carry its DISC_ID, then it runs with its input script and
//! each shot's frame hash must match. Skipped when KUMQUAT_ROMS is unset.
//! `KUMQUAT_COMPAT_ONLY=name` runs one title; `KUMQUAT_COMPAT_RECORD=1` writes each shot to
//! target/compat/<title>-<name>.png and prints its hash (PNGs are game art: never committed).
//! A shot without a hash is awaiting review: recorded and reported only.
//! `ms = true` gives the title an empty memory stick (a fresh temporary directory).

use std::collections::HashMap;
use std::path::Path;

#[derive(serde::Deserialize)]
struct Compat {
    title: Vec<Title>,
}

#[derive(serde::Deserialize)]
struct Title {
    name: String,
    image: String,
    id: String,
    input: Option<String>,
    #[serde(default)]
    ms: bool,
    #[serde(default)]
    shot: Vec<Shot>,
}

#[derive(serde::Deserialize)]
struct Shot {
    frame: u32,
    name: String,
    hash: Option<String>,
}

/// MANIFEST lines: `sha1  file name  (an id)`.
fn manifest(dir: &Path) -> HashMap<String, String> {
    let text = std::fs::read_to_string(dir.join("MANIFEST")).expect("KUMQUAT_ROMS/MANIFEST");
    text.lines()
        .filter_map(|l| l.split_once("  "))
        .map(|(sum, rest)| {
            let file = rest.rsplit_once("  (").map_or(rest, |(f, _)| f);
            (file.trim().to_string(), sum.trim().to_ascii_lowercase())
        })
        .collect()
}

fn sha1_file(p: &Path) -> String {
    use std::io::Read;
    let mut f = std::fs::File::open(p).unwrap_or_else(|e| panic!("{}: {e}", p.display()));
    let mut h = sha1_smol::Sha1::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf).unwrap();
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    h.digest().to_string()
}

#[test]
fn compat_titles() {
    let Some(dir) = kumquat_test::roms_dir() else {
        eprintln!("KUMQUAT_ROMS unset: skipping the commercial checkpoints");
        return;
    };
    let only = std::env::var("KUMQUAT_COMPAT_ONLY").ok();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let compat: Compat = toml::from_str(&std::fs::read_to_string(root.join("tests/compat.toml")).unwrap()).unwrap();
    let sums = manifest(&dir);
    let record = std::env::var("KUMQUAT_COMPAT_RECORD").as_deref() == Ok("1");
    let out = root.join("target/compat");
    if record {
        std::fs::create_dir_all(&out).unwrap();
    }
    let mut pending = Vec::new();
    for t in compat.title.iter().filter(|t| only.as_deref().is_none_or(|o| o == t.name)) {
        let path = dir.join(&t.image);
        let want = sums.get(&t.image).unwrap_or_else(|| panic!("{}: {} is not in the MANIFEST", t.name, t.image));
        assert_eq!(&sha1_file(&path), want, "{}: {} sha1", t.name, t.image);
        let mut psp = kumquat_test::open(&path).unwrap_or_else(|e| panic!("{}: {e:#}", t.name));
        let id = psp.sfo.as_ref().and_then(|s| s.str("DISC_ID")).map(str::to_string);
        assert_eq!(id.as_deref(), Some(t.id.as_str()), "{}: DISC_ID", t.name);
        let script = match &t.input {
            Some(i) => kumquat_test::InputScript::load(&root.join("tests/inputs").join(i)).unwrap(),
            None => kumquat_test::InputScript::default(),
        };
        let stick = t.ms.then(|| std::env::temp_dir().join(format!("kumquat-compat-{}-{}", std::process::id(), t.name)));
        if let Some(d) = &stick {
            std::fs::create_dir_all(d).unwrap();
            psp.kernel.io.ms_root = Some(d.clone());
        }
        let last = t.shot.iter().map(|s| s.frame).max().unwrap_or(0);
        let mut bad = Vec::new();
        for f in 0..last {
            psp.kernel.buttons = script.buttons(f).unwrap();
            psp.run_frame();
            assert!(psp.exit().is_none(), "{}: stopped at frame {}: {:?}", t.name, f + 1, psp.exit());
            for s in t.shot.iter().filter(|s| s.frame == f + 1) {
                let got = format!("{:016x}", kumquat_test::frame_hash(&psp));
                if record {
                    kumquat_test::write_png(&psp, &out.join(format!("{}-{}.png", t.name, s.name))).unwrap();
                    println!("{} {} frame {}: {got}", t.name, s.name, s.frame);
                }
                match &s.hash {
                    Some(h) if *h != got => bad.push(format!("{} (frame {}): {got}, want {h}", s.name, s.frame)),
                    Some(_) => {}
                    None => pending.push(format!("{} {} (frame {}): {got}", t.name, s.name, s.frame)),
                }
            }
        }
        if let Some(d) = &stick {
            std::fs::remove_dir_all(d).ok();
        }
        assert!(psp.kernel.missing.is_empty(), "{}: called functions Kumquat lacks: {:?}", t.name, psp.kernel.missing);
        assert!(bad.is_empty(), "{}: shots differ: {}", t.name, bad.join(", "));
        eprintln!("{}: ok", t.name);
    }
    if !pending.is_empty() {
        eprintln!("awaiting review (no hash pinned):\n{}", pending.join("\n"));
    }
}
