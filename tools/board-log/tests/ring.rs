//! Real defmt frames through the firmware's ring and back out of the decoder,
//! against an ELF file with just enough in it to be a defmt table.

use std::fs;
use std::path::{Path, PathBuf};

use board_log::{elf_hash, find_elf, parse, print};
use coffee_core::log_ring::{Boot, Ring, Store};
use defmt::Encoder;
use object::SymbolScope;
use object::write::{Object, Symbol, SymbolSection};
use object::{Architecture, BinaryFormat, Endianness, SectionKind, SymbolFlags, SymbolKind};

const RING: usize = 2048;

/// Indices into the table [`write_elf`] makes.
const INFO: u16 = 0x101;
const ERROR: u16 = 0x102;

/// Writes an ELF file whose messages say which build it is.
fn write_elf(dir: &Path, build: &str) -> (PathBuf, [u8; 8]) {
    let mut file = Object::new(BinaryFormat::Elf, Architecture::Riscv32, Endianness::Little);
    let section = file.add_section(Vec::new(), b".defmt".to_vec(), SectionKind::Metadata);
    file.append_section_data(section, &[0; 0x200], 1);
    let mut add = |name: String, value: u64, section: SymbolSection| {
        file.add_symbol(Symbol {
            name: name.into_bytes(),
            value,
            size: 1,
            kind: SymbolKind::Data,
            scope: SymbolScope::Linkage,
            weak: false,
            section,
            flags: SymbolFlags::None,
        });
    };
    add("_defmt_version_ = 4".into(), 0, SymbolSection::Absolute);
    add(
        "_defmt_encoding_ = rzcobs".into(),
        0,
        SymbolSection::Absolute,
    );
    let entries = [
        (INFO, "defmt_info", format!("{build} counted {{=u32}}")),
        (ERROR, "defmt_error", format!("{build} says {{=str}}")),
        (0x103, "defmt_timestamp", "{=u64:ms}".into()),
    ];
    for (index, tag, data) in entries {
        let name = format!(
            r#"{{"package":"t","disambiguator":"{index}","tag":"{tag}","data":"{data}","crate_name":"t"}}"#
        );
        add(name, index.into(), SymbolSection::Section(section));
    }
    let bytes = file.write().unwrap();
    let hash = elf_hash(&bytes);
    let path = dir.join(format!("{build}-{hash}.elf"));
    fs::write(&path, &bytes).unwrap();
    let hash = u64::from_str_radix(&hash, 16).unwrap().to_be_bytes();
    (path, hash)
}

/// Logs one frame as the firmware's logger does.
fn log(ring: &mut Ring<'_, RING>, index: u16, uptime_ms: u64, args: &[&[u8]]) {
    let mut encoder = Encoder::new();
    encoder.start_frame(|_| ());
    let head: [&[u8]; 2] = [&index.to_le_bytes(), &uptime_ms.to_le_bytes()];
    for bytes in head.iter().chain(args) {
        encoder.write(bytes, |bytes| ring.write(bytes));
    }
    encoder.end_frame(|bytes| ring.write(bytes));
    ring.commit();
}

fn count(ring: &mut Ring<'_, RING>, n: u32) {
    log(ring, INFO, u64::from(n) * 1000, &[&n.to_le_bytes()]);
}

/// The answer the firmware would send, read in pieces.
fn answer(ring: &Ring<'_, RING>, uptime_ms: u64) -> Vec<u8> {
    let report = ring.report(uptime_ms);
    let mut answer = report.to_string().into_bytes();
    let mut cursor = report.cursor;
    let mut piece = [0; 100];
    while cursor.remaining() > 0 {
        let read = ring.read(&mut cursor, &mut piece);
        answer.extend_from_slice(&piece[..read]);
    }
    answer
}

fn scratch(test: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(test);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn decode(boot: &board_log::BootLog<'_>, dir: &Path, started: Option<i64>) -> Vec<String> {
    let elf = find_elf(boot.elf, dir, &[]).expect("the ELF file is in the directory");
    let mut out = Vec::new();
    print(boot, &elf, started, &mut out).unwrap();
    let text = String::from_utf8(out).unwrap();
    text.lines().map(str::to_owned).collect()
}

#[test]
fn the_tail_of_a_wrapped_ring_decodes() {
    let dir = scratch("wrapped");
    let (_, hash) = write_elf(&dir, "one");
    let mut store = Store::EMPTY;
    let mut ring = Ring::open(&mut store, Boot::new(7, 1, hash, "one"));
    for n in 0..1000 {
        count(&mut ring, n);
    }

    let answer = answer(&ring, 999_500);
    let answer = parse(&answer).unwrap();
    assert!(answer.overwritten > 0);
    let lines = decode(&answer.boots[0], &dir, None);
    assert!(lines.len() > 100, "{} lines", lines.len());
    for (line, n) in lines.iter().rev().zip((0..1000).rev()) {
        assert_eq!(*line, format!("+{:>8}.000 INFO  one counted {n}", n));
    }
}

#[test]
fn each_boot_decodes_with_its_own_build() {
    let dir = scratch("boots");
    let (_, old) = write_elf(&dir, "old");
    let (_, new) = write_elf(&dir, "new");
    let mut store = Store::EMPTY;
    let mut ring = Ring::open(&mut store, Boot::new(7, 1, old, "old"));
    count(&mut ring, 1);
    let message = b"panicked at brew.rs";
    let length = (message.len() as u32).to_le_bytes();
    log(&mut ring, ERROR, 61_002, &[&length, message]);
    // A frame the reset cuts short.
    ring.write(&[1, 2, 3]);
    let mut ring = Ring::open(&mut store, Boot::new(8, 7, new, "new"));
    count(&mut ring, 2);

    let answer = answer(&ring, 2500);
    let answer = parse(&answer).unwrap();
    let [before, running] = &answer.boots[..] else {
        panic!("{answer:?}");
    };
    assert_eq!((before.count, before.build), (7, "old"));
    assert_eq!((running.count, running.reset), (8, 7));
    assert_eq!(
        decode(before, &dir, None),
        [
            "+       1.000 INFO  old counted 1",
            "+      61.002 ERROR old says panicked at brew.rs",
        ]
    );
    // 2026-12-24 20:00:00 UTC, an hour behind the board's local time.
    assert_eq!(
        decode(running, &dir, Some(1_798_142_400_000)),
        ["2026-12-24 21:00:02.000 INFO  new counted 2"]
    );
}

#[test]
fn an_elf_file_is_found_by_name_or_by_content() {
    let dir = scratch("find");
    let (path, _) = write_elf(&dir, "one");
    let hash = elf_hash(&fs::read(&path).unwrap());
    assert_eq!(find_elf(&hash, &dir, &[]), Some(path.clone()));
    let elsewhere = dir.join("missing");
    let candidates = [path];
    assert_eq!(
        find_elf(&hash, &elsewhere, &candidates).as_ref(),
        candidates.first()
    );
    assert_eq!(find_elf("0000000000000000", &dir, &candidates), None);
}

#[test]
fn a_cut_answer_is_refused() {
    let mut store = Store::EMPTY;
    let mut ring = Ring::open(&mut store, Boot::new(1, 1, [0; 8], "one"));
    count(&mut ring, 1);
    let answer = answer(&ring, 0);
    assert!(parse(&answer).is_ok());
    assert!(parse(&answer[..answer.len() - 1]).is_err());
    assert!(parse(b"unauthorized\n").is_err());
}
