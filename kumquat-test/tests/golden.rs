//! Test-program screenshot goldens (tests/golden.toml): each of Kumquat's own programs runs and
//! the picture's hash must match at each shot, taken after a frame count or a few frames after
//! the program prints a TTY line. `KUMQUAT_GOLDEN_RECORD=1` writes each shot to
//! target/golden/<program>-<name>.png and prints its hash. A shot without a hash is awaiting
//! review: recorded and reported only.

use std::path::Path;

#[derive(serde::Deserialize)]
struct Golden {
    program: Vec<Program>,
}

#[derive(serde::Deserialize)]
struct Program {
    name: String,
    path: String,
    frames: u32,
    #[serde(default)]
    shot: Vec<Shot>,
}

#[derive(serde::Deserialize)]
struct Shot {
    name: String,
    frame: Option<u32>,
    tty: Option<String>,
    #[serde(default = "two")]
    settle: u32,
    hash: Option<String>,
}

fn two() -> u32 {
    2
}

#[test]
fn golden_programs() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let golden: Golden = toml::from_str(&std::fs::read_to_string(root.join("tests/golden.toml")).unwrap()).unwrap();
    let record = std::env::var("KUMQUAT_GOLDEN_RECORD").as_deref() == Ok("1");
    let out = root.join("target/golden");
    if record {
        std::fs::create_dir_all(&out).unwrap();
    }
    let mut pending = Vec::new();
    for p in &golden.program {
        let mut psp = kumquat_test::open(&root.join(&p.path)).unwrap_or_else(|e| panic!("{}: {e:#}", p.name));
        // When each shot is due: its frame, or `settle` frames after its TTY line.
        let mut due: Vec<Option<u32>> = p.shot.iter().map(|s| s.frame).collect();
        let mut taken = vec![false; p.shot.len()];
        let mut bad = Vec::new();
        for f in 1..=p.frames {
            psp.run_frame();
            for (i, s) in p.shot.iter().enumerate() {
                if due[i].is_none()
                    && let Some(line) = &s.tty
                    && psp.tty().lines().any(|l| l == line)
                {
                    due[i] = Some(f + s.settle);
                }
                if taken[i] || due[i] != Some(f) {
                    continue;
                }
                taken[i] = true;
                let got = format!("{:016x}", kumquat_test::frame_hash(&psp));
                if record {
                    kumquat_test::write_png(&psp, &out.join(format!("{}-{}.png", p.name, s.name))).unwrap();
                    println!("{} {} frame {f}: {got}", p.name, s.name);
                }
                match &s.hash {
                    Some(h) if *h != got => bad.push(format!("{} (frame {f}): {got}, want {h}", s.name)),
                    Some(_) => {}
                    None => pending.push(format!("{} {} (frame {f}): {got}", p.name, s.name)),
                }
            }
            if taken.iter().all(|&t| t) {
                break;
            }
        }
        let missed: Vec<&str> = p.shot.iter().zip(&taken).filter(|(_, t)| !**t).map(|(s, _)| s.name.as_str()).collect();
        assert!(missed.is_empty(), "{}: shots never taken in {} frames: {missed:?}\n{}", p.name, p.frames, psp.tty());
        assert!(bad.is_empty(), "{}: shots differ: {}", p.name, bad.join(", "));
    }
    if !pending.is_empty() {
        eprintln!("awaiting review (no hash pinned):\n{}", pending.join("\n"));
    }
}
