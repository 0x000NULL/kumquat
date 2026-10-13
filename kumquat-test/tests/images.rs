//! Booting through each image format: the same hello.prx inside a PBP, a UMD (ISO 9660), a
//! CSO of that UMD, and bare; plus the encrypted-only report.

use kumquat_core::Psp;
use kumquat_core::image::iso9660::{self, Iso};
use kumquat_core::image::pbp::{self, Pbp};
use kumquat_core::image::{MemSource, cso};

fn hello_prx() -> Vec<u8> {
    let raw = std::fs::read(kumquat_test::own_roms().join("hello.pbp")).unwrap();
    Pbp::parse(raw).unwrap().part(pbp::DATA_PSP).to_vec()
}

fn runs_hello(mut psp: Psp) {
    for _ in 0..5 {
        psp.run_frame();
    }
    assert!(psp.tty().contains("hello: 4/4 passed"), "{}\n{:?}", psp.tty(), psp.exit());
}

#[test]
fn bare_prx() {
    let mut psp = Psp::new();
    psp.boot_elf(&hello_prx(), "ms0:/PSP/GAME/HELLO/hello.prx").unwrap();
    runs_hello(psp);
}

#[test]
fn umd_with_boot_bin() {
    let img = iso9660::build(&[("PSP_GAME/SYSDIR/BOOT.BIN", &hello_prx()), ("PSP_GAME/SYSDIR/EBOOT.BIN", b"~PSP fake")]);
    let mut psp = Psp::new();
    psp.boot_umd(Iso::open(Box::new(MemSource(img))).unwrap()).unwrap();
    assert_eq!(psp.kernel.io.cwd, "disc0:/PSP_GAME/SYSDIR");
    runs_hello(psp);
}

#[test]
fn cso_umd() {
    let img = iso9660::build(&[("PSP_GAME/SYSDIR/EBOOT.BIN", &hello_prx())]);
    let c = cso::build(&img, 0);
    let src = cso::Cso::open(std::io::Cursor::new(c)).unwrap();
    let mut psp = Psp::new();
    psp.boot_umd(Iso::open(Box::new(src)).unwrap()).unwrap();
    runs_hello(psp);
}

#[test]
fn encrypted_only_is_reported() {
    // An empty BOOT.BIN (as some retail discs carry) and an encrypted EBOOT.BIN.
    let img = iso9660::build(&[("PSP_GAME/SYSDIR/BOOT.BIN", &[0u8; 64]), ("PSP_GAME/SYSDIR/EBOOT.BIN", b"~PSP\x00\x08\x01\x01encrypted")]);
    let mut psp = Psp::new();
    match psp.boot_umd(Iso::open(Box::new(MemSource(img))).unwrap()) {
        Err(kumquat_core::BootError::Encrypted { path, header }) => {
            assert_eq!(path, "disc0:/PSP_GAME/SYSDIR/EBOOT.BIN");
            assert!(header.starts_with(b"~PSP"));
        }
        other => panic!("{other:?}"),
    }
}
