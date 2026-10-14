//! The headless runner end to end: `kumquat --headless --frames N --dump out.png hello.pbp`
//! exits 0, prints the game's TTY and writes the 480x272 picture; `--bench` prints its one line;
//! a broken image exits 2, and so does a missing one.

use std::process::Command;

const HELLO: &[u8] = include_bytes!("../../tests/roms/bin/hello.pbp");

fn scratch(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("kumquat-{tag}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn headless_dumps_the_picture() {
    let dir = scratch("headless");
    let pbp = dir.join("hello.pbp");
    std::fs::write(&pbp, HELLO).unwrap();
    let png = dir.join("out.png");
    let out =
        Command::new(env!("CARGO_BIN_EXE_kumquat")).args(["--headless", "--frames", "30", "--dump"]).arg(&png).arg(&pbp).output().unwrap();
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(stdout.contains("hello"), "the TTY: {stdout:?}");
    let dec = png::Decoder::new(std::io::BufReader::new(std::fs::File::open(&png).unwrap()));
    let info = dec.read_info().unwrap();
    assert_eq!((info.info().width, info.info().height), (480, 272));
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn bench_prints_one_line() {
    let dir = scratch("bench");
    let pbp = dir.join("hello.pbp");
    std::fs::write(&pbp, HELLO).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_kumquat")).args(["--bench", "90"]).arg(&pbp).output().unwrap();
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let line = String::from_utf8(out.stdout).unwrap();
    assert!(line.starts_with("bench \"hello\" frames=90 fps=") && line.contains(" p99=") && line.contains(" hash="), "{line}");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn bad_or_missing_image_exits_2() {
    let dir = scratch("badrom");
    let iso = dir.join("short.iso");
    std::fs::write(&iso, [0u8; 16]).unwrap();
    let st = Command::new(env!("CARGO_BIN_EXE_kumquat")).arg("--headless").arg(&iso).status().unwrap();
    assert_eq!(st.code(), Some(2));
    let st = Command::new(env!("CARGO_BIN_EXE_kumquat")).arg("--headless").status().unwrap();
    assert_eq!(st.code(), Some(2));
    std::fs::remove_dir_all(&dir).ok();
}
