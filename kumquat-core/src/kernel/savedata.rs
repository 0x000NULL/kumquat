//! The savedata utility's requests (psputility_savedata.h, SceUtilitySavedataParam), basic until
//! M6 adds the dialog: each request runs at once against the memory stick's host directory,
//! ms0:/PSP/SAVEDATA/<gameName><saveName>/. With no memory stick every request fails with its
//! mode's NO_MEMSTICK result. Where the real utility would ask the player (the LIST modes), the
//! first fitting name in the game's list is taken. Secure files are kept as written (plain): the
//! directory is Kumquat's own and never goes back to a PSP. Result numbers are from uofw's
//! `include/utility/utility_savedata.h` (documentation only, CLEAN-ROOM).

use std::fs;
use std::path::PathBuf;

use super::Ctx;
use crate::image::sfo::{Sfo, Value};

/// SceUtilitySavedataParam offsets (after the 48-byte dialog header, whose result is at 28).
const MODE: u32 = 48;
const GAME_NAME: u32 = 60;
const SAVE_NAME: u32 = 76;
const SAVE_NAME_LIST: u32 = 96;
const FILE_NAME: u32 = 100;
const DATA_BUF: u32 = 116;
const DATA_BUF_SIZE: u32 = 120;
const DATA_SIZE: u32 = 124;
const SFO_TITLE: u32 = 128;
const SFO_SAVEDATA_TITLE: u32 = 256;
const SFO_DETAIL: u32 = 384;
const SFO_PARENTAL: u32 = 1408;
/// PspUtilitySavedataFileData {buf, bufSize, size, unknown}: ICON0, ICON1, PIC1, SND0.
const FILE_DATA: [(u32, &str); 4] = [(1412, "ICON0.PNG"), (1428, "ICON1.PMF"), (1444, "PIC1.PNG"), (1460, "SND0.AT3")];
const FOCUS: u32 = 1480;
const MS_FREE: u32 = 1488;
const MS_DATA: u32 = 1492;
const UTILITY_DATA: u32 = 1496;
const ID_LIST: u32 = 1524;
const FILE_LIST: u32 = 1528;
const SIZE_INFO: u32 = 1532;

/// The files the utility writes beside the game's own.
const SYSTEM_FILES: [&str; 5] = ["PARAM.SFO", "ICON0.PNG", "ICON1.PMF", "PIC1.PNG", "SND0.AT3"];

/// The memory stick's clusters: 32 KB.
const CLUSTER: u64 = 32768;

/// Free clusters as games are told: min(host free, 1 GiB) (io::ms_free_bytes).
fn free_clusters(c: &Ctx) -> u64 {
    c.k.io.ms_root.as_deref().map_or(super::io::MS_FREE_CAP, super::io::ms_free_bytes) / CLUSTER
}

// Results (uofw utility_savedata.h).
const LOAD_NO_MS: u32 = 0x8011_0301;
const LOAD_NO_DATA: u32 = 0x8011_0307;
const LOAD_BAD_PARAMS: u32 = 0x8011_0308;
const RW_NO_MS: u32 = 0x8011_0321;
const RW_NO_DATA: u32 = 0x8011_0327;
const RW_FILE_NOT_FOUND: u32 = 0x8011_0329;
const DELETE_NO_MS: u32 = 0x8011_0341;
const DELETE_NO_DATA: u32 = 0x8011_0347;
const SAVE_NO_MS: u32 = 0x8011_0381;
const SAVE_ACCESS_ERROR: u32 = 0x8011_0385;
const SIZES_NO_MS: u32 = 0x8011_03C1;
const SIZES_NO_DATA: u32 = 0x8011_03C7;

/// The result of a mode (PspUtilitySavedataMode) with no memory stick.
fn no_ms(mode: u32) -> u32 {
    match mode {
        0 | 2 | 4 => LOAD_NO_MS,
        1 | 3 | 5 => SAVE_NO_MS,
        6 | 7 | 9 | 10 => DELETE_NO_MS,
        8 => SIZES_NO_MS,
        _ => RW_NO_MS,
    }
}

fn cstr(c: &Ctx, a: u32, max: usize) -> String {
    c.mem.cstr(a, max)
}

/// The save directory of `game` + `save`, if a memory stick is in (resolved as every stick path
/// is: case-insensitive, inside the stick).
fn dir(c: &Ctx, game: &str, save: &str) -> Option<PathBuf> {
    c.k.io.ms_path(&format!("PSP/SAVEDATA/{game}{save}"))
}

/// A file of that save directory.
fn file_in(c: &Ctx, game: &str, save: &str, file: &str) -> Option<PathBuf> {
    c.k.io.ms_path(&format!("PSP/SAVEDATA/{game}{save}/{file}"))
}

/// Reads a file of a save directory.
fn read_in(c: &Ctx, game: &str, save: &str, file: &str) -> Option<Vec<u8>> {
    fs::read(file_in(c, game, save, file)?).ok()
}

/// Writes a file of a save directory (straight to the OS; counted when it succeeds).
fn write_in(c: &mut Ctx, game: &str, save: &str, file: &str, data: &[u8]) -> bool {
    let ok = file_in(c, game, save, file).is_some_and(|p| fs::write(p, data).is_ok());
    c.k.io.ms_writes += ok as u64;
    ok
}

/// The game's list of save names (20 bytes each, ended by an empty one).
fn name_list(c: &Ctx, p: u32) -> Vec<String> {
    let list = c.mem.peek32(p + SAVE_NAME_LIST);
    if list == 0 {
        return Vec::new();
    }
    (0..100).map(|i| cstr(c, list + 20 * i, 20)).take_while(|s| !s.is_empty()).collect()
}

/// Runs the request at `p`; returns the result for the dialog header.
pub fn request(c: &mut Ctx, p: u32) -> u32 {
    let mode = c.mem.read32(p + MODE);
    if c.k.io.ms_root.is_none() {
        return no_ms(mode);
    }
    let game = cstr(c, p + GAME_NAME, 13);
    let mut save = cstr(c, p + SAVE_NAME, 20);
    // The list modes: the first existing save to load, the first name (or first unused one, by
    // the focus) to save.
    if mode == 4 || mode == 5 || mode == 6 {
        let names = name_list(c, p);
        let exists = |c: &Ctx, n: &str| dir(c, &game, n).is_some_and(|d| d.is_dir());
        let focus = c.mem.read32(p + FOCUS);
        let pick = match mode {
            5 if focus == 7 || focus == 8 => names.iter().find(|n| !exists(c, n)).or(names.first()).cloned(),
            5 => names.first().cloned(),
            _ => names.iter().find(|n| exists(c, n)).cloned(),
        };
        if let Some(n) = pick {
            save = n;
            c.mem.write_cstr(p + SAVE_NAME, &save, 20);
        }
    }
    let result = match mode {
        0 | 2 | 4 => load(c, p, &game, &save, LOAD_NO_DATA),
        15 | 16 => load(c, p, &game, &save, RW_NO_DATA),
        1 | 3 | 5 | 13 | 14 => save_all(c, p, &game, &save),
        17 | 18 => write_file(c, p, &game, &save),
        6 | 7 | 9 | 10 => delete_dir(c, &game, &save),
        19..=21 => delete_file(c, p, &game, &save),
        8 => sizes(c, p, &game, &save),
        11 => list(c, p, &game),
        12 => files(c, p, &game, &save),
        22 => size_info(c, p),
        _ => 0,
    };
    if let Some(t) = c.k.trace.as_mut() {
        t.push(format!("  savedata mode {mode} {game}{save}: {result:#x}"));
    }
    result
}

/// LOAD and READDATA: the data file into dataBuf, and the SFO and pictures the game asked for.
fn load(c: &mut Ctx, p: u32, game: &str, save: &str, no_data: u32) -> u32 {
    if !dir(c, game, save).is_some_and(|d| d.is_dir()) {
        return no_data;
    }
    let file = cstr(c, p + FILE_NAME, 13);
    let (buf, buf_size) = (c.mem.read32(p + DATA_BUF), c.mem.read32(p + DATA_BUF_SIZE));
    if !file.is_empty() && buf != 0 {
        let Some(data) = read_in(c, game, save, &file) else { return if no_data == LOAD_NO_DATA { no_data } else { RW_FILE_NOT_FOUND } };
        let n = data.len().min(buf_size as usize);
        c.mem.write_bytes(buf, &data[..n]);
        c.mem.write32(p + DATA_SIZE, data.len() as u32);
    }
    if let Some(b) = read_in(c, game, save, "PARAM.SFO")
        && let Ok(sfo) = Sfo::parse(&b)
    {
        for (key, off, max) in
            [("TITLE", SFO_TITLE, 0x80), ("SAVEDATA_TITLE", SFO_SAVEDATA_TITLE, 0x80), ("SAVEDATA_DETAIL", SFO_DETAIL, 0x400)]
        {
            if let Some(s) = sfo.str(key) {
                c.mem.write_cstr(p + off, s, max);
            }
        }
        if let Some(v) = sfo.int("PARENTAL_LEVEL") {
            c.mem.write8(p + SFO_PARENTAL, v as u8);
        }
    }
    for (off, name) in FILE_DATA {
        let (fb, fsize) = (c.mem.read32(p + off), c.mem.read32(p + off + 4));
        if fb != 0
            && let Some(data) = read_in(c, game, save, name)
        {
            let n = data.len().min(fsize as usize);
            c.mem.write_bytes(fb, &data[..n]);
            c.mem.write32(p + off + 8, data.len() as u32);
        }
    }
    0
}

/// SAVE and MAKEDATA: the directory, the data file, PARAM.SFO and the pictures.
fn save_all(c: &mut Ctx, p: u32, game: &str, save: &str) -> u32 {
    let Some(d) = dir(c, game, save) else { return SAVE_NO_MS };
    if !d.is_dir() {
        if fs::create_dir_all(&d).is_err() {
            return SAVE_ACCESS_ERROR;
        }
        c.k.io.ms_writes += 1;
    }
    let file = cstr(c, p + FILE_NAME, 13);
    if !file.is_empty() {
        let (buf, size) = (c.mem.read32(p + DATA_BUF), c.mem.read32(p + DATA_SIZE));
        let data = c.mem.read_bytes(buf, size as usize);
        if !write_in(c, game, save, &file, &data) {
            return SAVE_ACCESS_ERROR;
        }
    }
    let sfo = Sfo {
        entries: vec![
            ("CATEGORY".into(), Value::Str("MS".into())),
            ("PARENTAL_LEVEL".into(), Value::Int(c.mem.read8(p + SFO_PARENTAL) as u32)),
            ("SAVEDATA_DETAIL".into(), Value::Str(cstr(c, p + SFO_DETAIL, 0x400))),
            ("SAVEDATA_DIRECTORY".into(), Value::Str(format!("{game}{save}"))),
            ("SAVEDATA_FILE_LIST".into(), Value::Str(file.clone())),
            ("SAVEDATA_TITLE".into(), Value::Str(cstr(c, p + SFO_SAVEDATA_TITLE, 0x80))),
            ("TITLE".into(), Value::Str(cstr(c, p + SFO_TITLE, 0x80))),
        ],
    };
    if !write_in(c, game, save, "PARAM.SFO", &sfo.build()) {
        return SAVE_ACCESS_ERROR;
    }
    for (off, name) in FILE_DATA {
        let (fb, size) = (c.mem.read32(p + off), c.mem.read32(p + off + 8));
        if fb != 0 && size != 0 {
            let data = c.mem.read_bytes(fb, size as usize);
            if !write_in(c, game, save, name, &data) {
                return SAVE_ACCESS_ERROR;
            }
        }
    }
    0
}

/// WRITEDATA: the data file into an existing save.
fn write_file(c: &mut Ctx, p: u32, game: &str, save: &str) -> u32 {
    if !dir(c, game, save).is_some_and(|d| d.is_dir()) {
        return RW_NO_DATA;
    }
    let file = cstr(c, p + FILE_NAME, 13);
    let (buf, size) = (c.mem.read32(p + DATA_BUF), c.mem.read32(p + DATA_SIZE));
    if file.is_empty() {
        return 0;
    }
    let data = c.mem.read_bytes(buf, size as usize);
    if write_in(c, game, save, &file, &data) {
        0
    } else {
        0x8011_0325 // RW_ACCESS_ERROR
    }
}

fn delete_dir(c: &mut Ctx, game: &str, save: &str) -> u32 {
    match dir(c, game, save).filter(|d| d.is_dir()) {
        Some(d) => match fs::remove_dir_all(d) {
            Ok(()) => {
                c.k.io.ms_writes += 1;
                0
            }
            Err(_) => 0x8011_0345, // DELETE_ACCESS_ERROR
        },
        None => DELETE_NO_DATA,
    }
}

fn delete_file(c: &mut Ctx, p: u32, game: &str, save: &str) -> u32 {
    if !dir(c, game, save).is_some_and(|d| d.is_dir()) {
        return RW_NO_DATA;
    }
    let file = cstr(c, p + FILE_NAME, 13);
    match file_in(c, game, save, &file).map(fs::remove_file) {
        Some(Ok(())) => {
            c.k.io.ms_writes += 1;
            0
        }
        _ => RW_FILE_NOT_FOUND,
    }
}

/// Clusters a set of file sizes take.
fn clusters(sizes: impl Iterator<Item = u64>) -> u64 {
    sizes.map(|s| s.div_ceil(CLUSTER)).sum()
}

/// A size in KB as the utility prints it ("123 KB"), in at most 8 bytes.
fn kb_string(kb: u64) -> String {
    if kb < 100_000 { format!("{kb} KB") } else { format!("{} MB", kb / 1024) }
}

/// SceUtilitySavedataUsedDataInfo: usedClusters, usedSpaceKB, usedSpaceStr[8], usedSpace32KB,
/// usedSpace32Str[8].
fn write_used(c: &mut Ctx, a: u32, n: u64) {
    let kb = n * CLUSTER / 1024;
    c.mem.write32(a, n as u32);
    c.mem.write32(a + 4, kb as u32);
    c.mem.write_cstr(a + 8, &kb_string(kb), 8);
    c.mem.write32(a + 16, kb as u32);
    c.mem.write_cstr(a + 20, &kb_string(kb), 8);
}

/// SIZES: the stick's free space, the save's use (if it exists), and what a new save needs.
fn sizes(c: &mut Ctx, p: u32, game: &str, save: &str) -> u32 {
    let free = c.mem.read32(p + MS_FREE);
    if free != 0 {
        // SceUtilitySavedataMsFreeInfo: clusterSize, freeClusters, freeSpaceKB, freeSpaceStr[8].
        let clusters = free_clusters(c);
        let kb = clusters * CLUSTER / 1024;
        c.mem.write32(free, CLUSTER as u32);
        c.mem.write32(free + 4, clusters as u32);
        c.mem.write32(free + 8, kb as u32);
        c.mem.write_cstr(free + 12, &kb_string(kb), 8);
    }
    let mut result = 0;
    let ms_data = c.mem.read32(p + MS_DATA);
    if ms_data != 0 {
        // SceUtilitySavedataMsDataInfo: gameName[13], pad, saveName[20], then the used info.
        let (g, s) = (cstr(c, ms_data, 13), cstr(c, ms_data + 16, 20));
        let (g, s) = if g.is_empty() { (game.to_string(), save.to_string()) } else { (g, s) };
        match dir(c, &g, &s).filter(|d| d.is_dir()) {
            Some(d) => {
                let sizes: Vec<u64> =
                    fs::read_dir(d).map(|r| r.flatten().filter_map(|e| e.metadata().ok()).map(|m| m.len()).collect()).unwrap_or_default();
                write_used(c, ms_data + 36, clusters(sizes.into_iter()));
            }
            None => {
                write_used(c, ms_data + 36, 0);
                result = SIZES_NO_DATA;
            }
        }
    }
    let utility = c.mem.read32(p + UTILITY_DATA);
    if utility != 0 {
        let mut sizes = vec![c.mem.read32(p + DATA_SIZE) as u64, 0x1330];
        for (off, _) in FILE_DATA {
            if c.mem.read32(p + off) != 0 {
                sizes.push(c.mem.read32(p + off + 8) as u64);
            }
        }
        write_used(c, utility, clusters(sizes.into_iter()));
    }
    result
}

/// LIST: the saves whose directory starts with the game name. SceUtilitySavedataIdListInfo:
/// maxCount, resultCount, entries; each entry (72 bytes) st_mode, three ScePspDateTimes, name[20]
/// (the save name).
fn list(c: &mut Ctx, p: u32, game: &str) -> u32 {
    let info = c.mem.read32(p + ID_LIST);
    if info == 0 {
        return LOAD_BAD_PARAMS;
    }
    let (max, entries) = (c.mem.read32(info), c.mem.read32(info + 8));
    let mut names: Vec<String> =
        c.k.io
            .ms_path("PSP/SAVEDATA")
            .and_then(|d| fs::read_dir(d).ok())
            .map(|r| r.flatten().filter(|e| e.path().is_dir()).filter_map(|e| e.file_name().into_string().ok()).collect())
            .unwrap_or_default();
    // The stick ignores case; names that are not UTF-8 were skipped above.
    names.retain(|n| n.get(..game.len()).is_some_and(|p| p.eq_ignore_ascii_case(game)));
    names.sort();
    let n = names.len().min(max as usize);
    for (i, name) in names.iter().take(n).enumerate() {
        let e = entries + 72 * i as u32;
        c.mem.fill(e, 0, 72);
        c.mem.write32(e, 0x11FF); // a directory, rwx for all
        c.mem.write_cstr(e + 52, &name[game.len()..], 20);
    }
    c.mem.write32(info + 4, n as u32);
    0
}

/// FILES: the save's files, the utility's own as "system" entries. SceUtilitySavedataFileListInfo:
/// max secure/normal/system, result counts, then the three entry arrays; each entry (80 bytes)
/// st_mode, unknown, st_size (u64), three ScePspDateTimes, name[16].
fn files(c: &mut Ctx, p: u32, game: &str, save: &str) -> u32 {
    let info = c.mem.read32(p + FILE_LIST);
    let Some(d) = dir(c, game, save).filter(|d| d.is_dir()) else { return RW_NO_DATA };
    if info == 0 {
        return 0;
    }
    let mut all: Vec<(String, u64)> = fs::read_dir(d)
        .map(|r| r.flatten().filter_map(|e| Some((e.file_name().into_string().ok()?, e.metadata().ok()?.len()))).collect())
        .unwrap_or_default();
    all.sort();
    let (normal, system): (Vec<_>, Vec<_>) = all.into_iter().partition(|(n, _)| !SYSTEM_FILES.contains(&n.as_str()));
    c.mem.write32(info + 12, 0);
    for (k, group) in [(1u32, normal), (2, system)] {
        let (max, arr) = (c.mem.read32(info + 4 * k), c.mem.read32(info + 24 + 4 * k));
        let n = group.len().min(max as usize);
        for (i, (name, size)) in group.iter().take(n).enumerate() {
            let e = arr + 80 * i as u32;
            c.mem.fill(e, 0, 80);
            c.mem.write32(e, 0x21FF); // a file
            c.mem.write32(e + 8, *size as u32);
            c.mem.write32(e + 12, (*size >> 32) as u32);
            c.mem.write_cstr(e + 64, name, 16);
        }
        c.mem.write32(info + 12 + 4 * k, n as u32);
    }
    0
}

/// GETSIZE: PspUtilitySavedataSizeInfo's free space and what the listed files need.
fn size_info(c: &mut Ctx, p: u32) -> u32 {
    let info = c.mem.read32(p + SIZE_INFO);
    if info == 0 {
        return 0;
    }
    let (n_secure, n_normal) = (c.mem.read32(info), c.mem.read32(info + 4));
    let (secure, normal) = (c.mem.read32(info + 8), c.mem.read32(info + 12));
    let mut sizes = vec![0x1330u64];
    for (arr, n) in [(secure, n_secure), (normal, n_normal)] {
        for i in 0..n.min(64) {
            let e = arr + 24 * i;
            sizes.push(c.mem.read32(e) as u64 | (c.mem.read32(e + 4) as u64) << 32);
        }
    }
    let need_kb = clusters(sizes.into_iter()) * CLUSTER / 1024;
    let clusters = free_clusters(c);
    let free_kb = clusters * CLUSTER / 1024;
    c.mem.write32(info + 16, CLUSTER as u32);
    c.mem.write32(info + 20, clusters as u32);
    c.mem.write32(info + 24, free_kb as u32);
    c.mem.write_cstr(info + 28, &kb_string(free_kb), 8);
    c.mem.write32(info + 36, need_kb as u32);
    c.mem.write_cstr(info + 40, &kb_string(need_kb), 8);
    c.mem.write32(info + 48, need_kb as u32);
    c.mem.write_cstr(info + 52, &kb_string(need_kb), 8);
    0
}

#[cfg(test)]
mod tests {
    use super::super::Kernel;
    use crate::cpu::Cpu;
    use crate::mem::Memory;

    /// A SAVE then a LOAD into a cleared buffer, through sceUtilitySavedataInitStart; then a LOAD
    /// of a save that does not exist.
    #[test]
    fn save_then_load() {
        let dir = std::env::temp_dir().join(format!("kumquat-savedata-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (mut k, mut cpu, mut mem) = (Kernel::new(), Cpu::default(), Memory::new());
        k.io.ms_root = Some(dir.clone());
        let (p, buf) = (0x0880_0000, 0x0881_0000);
        let setup = |mem: &mut Memory, mode: u32, save: &str| {
            mem.fill(p, 0, 1536);
            mem.write32(p, 1536);
            mem.write32(p + super::MODE, mode);
            mem.write_cstr(p + super::GAME_NAME, "ULUS99999", 13);
            mem.write_cstr(p + super::SAVE_NAME, save, 20);
            mem.write_cstr(p + super::FILE_NAME, "DATA.BIN", 13);
            mem.write32(p + super::DATA_BUF, buf);
            mem.write32(p + super::DATA_BUF_SIZE, 64);
            mem.write_cstr(p + super::SFO_TITLE, "Kumquat test", 0x80);
        };
        let run = |k: &mut Kernel, cpu: &mut Cpu, mem: &mut Memory| {
            assert_eq!(k.call(cpu, mem, "sceUtilitySavedataInitStart", &[p]), 0);
            while k.call(cpu, mem, "sceUtilitySavedataGetStatus", &[]) != 3 {}
            k.call(cpu, mem, "sceUtilitySavedataShutdownStart", &[]);
            while k.call(cpu, mem, "sceUtilitySavedataGetStatus", &[]) != 0 {}
            mem.read32(p + 28)
        };
        setup(&mut mem, 3, "0000");
        mem.write_bytes(buf, b"hello, memory stick");
        mem.write32(p + super::DATA_SIZE, 19);
        assert_eq!(run(&mut k, &mut cpu, &mut mem), 0);
        assert!(dir.join("PSP/SAVEDATA/ULUS999990000/PARAM.SFO").is_file());
        setup(&mut mem, 2, "0000");
        mem.fill(buf, 0, 64);
        assert_eq!(run(&mut k, &mut cpu, &mut mem), 0);
        assert_eq!(mem.read_bytes(buf, 19), b"hello, memory stick");
        assert_eq!(mem.read32(p + super::DATA_SIZE), 19);
        assert_eq!(mem.cstr(p + super::SFO_TITLE, 0x80), "Kumquat test");
        setup(&mut mem, 2, "0001");
        assert_eq!(run(&mut k, &mut cpu, &mut mem), super::LOAD_NO_DATA);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
