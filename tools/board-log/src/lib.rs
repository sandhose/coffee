//! Decodes the board's `GET /log` answer: the header of
//! [`coffee_core::log_ring::Report`], then the defmt frames of the last boots,
//! each boot's needing the ELF file of the build that ran.

use std::fmt::Write as _;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use addr2line::Loader;
use anyhow::{Context, Result, bail};
use coffee_core::log_ring::MAGIC;
use coffee_core::time;
use defmt_decoder::{DecodeError, Table};
use sha2::{Digest, Sha256};

/// A parsed answer.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Answer<'a> {
    /// Bytes the ring holds.
    pub capacity: u64,
    /// The running boot's uptime when it answered.
    pub uptime_ms: u64,
    /// Bytes overwritten since the ring was last empty.
    pub overwritten: u64,
    /// Frames too long to keep.
    pub dropped: u64,
    /// Oldest first; the last one is running.
    pub boots: Vec<BootLog<'a>>,
}

/// One boot's part of an [`Answer`].
#[derive(Debug, PartialEq, Eq)]
pub struct BootLog<'a> {
    /// The board's boot counter.
    pub count: u32,
    /// The chip's code for the reset that preceded it.
    pub reset: u32,
    /// The first 16 hex digits of the ELF file's SHA-256.
    pub elf: &'a str,
    /// `git describe` of the checkout it was built from.
    pub build: &'a str,
    /// Its encoded frames.
    pub frames: &'a [u8],
}

/// Splits an answer into its boots.
pub fn parse(answer: &[u8]) -> Result<Answer<'_>> {
    let split = answer.windows(2).position(|pair| pair == b"\n\n");
    let split = split.context("no header: is this a /log answer?")?;
    let header = str::from_utf8(&answer[..split]).context("the header is not text")?;
    let mut frames = &answer[split + 2..];

    let mut lines = header.lines();
    if lines.next() != Some(MAGIC) {
        bail!("the answer does not start with `{MAGIC}`");
    }
    let mut parsed = Answer::default();
    for line in lines {
        let fields: Vec<&str> = line.split(' ').collect();
        match fields[..] {
            ["capacity", n] => parsed.capacity = n.parse()?,
            ["uptime_ms", n] => parsed.uptime_ms = n.parse()?,
            ["overwritten", n] => parsed.overwritten = n.parse()?,
            ["dropped", n] => parsed.dropped = n.parse()?,
            ["boot", count, reset, elf, build, length] => {
                let (own, rest) = frames
                    .split_at_checked(length.parse()?)
                    .context("the answer is cut short")?;
                frames = rest;
                parsed.boots.push(BootLog {
                    count: count.parse()?,
                    reset: reset.parse()?,
                    elf,
                    build,
                    frames: own,
                });
            }
            _ => bail!("unknown header line `{line}`"),
        }
    }
    Ok(parsed)
}

/// Finds the ELF file whose SHA-256 starts with `hash`: a file in `dir` with
/// the hash in its name, or else one of `candidates`.
pub fn find_elf(hash: &str, dir: &Path, candidates: &[PathBuf]) -> Option<PathBuf> {
    let named = fs::read_dir(dir).ok().and_then(|entries| {
        entries
            .flatten()
            .find(|entry| entry.file_name().to_string_lossy().contains(hash))
            .map(|entry| entry.path())
    });
    named.or_else(|| {
        let matches = |path: &&PathBuf| fs::read(path).is_ok_and(|elf| elf_hash(&elf) == hash);
        candidates.iter().find(matches).cloned()
    })
}

/// The first 16 hex digits of the SHA-256 of `elf`.
pub fn elf_hash(elf: &[u8]) -> String {
    Sha256::digest(elf)[..8]
        .iter()
        .fold(String::new(), |mut hex, byte| {
            let _ = write!(hex, "{byte:02x}");
            hex
        })
}

/// Prints `boot`'s frames, one per line. `started` is when it booted, in unix
/// milliseconds; without it the lines carry the uptime.
pub fn print(
    boot: &BootLog<'_>,
    elf_path: &Path,
    started: Option<i64>,
    out: &mut impl Write,
) -> Result<()> {
    let elf = fs::read(elf_path).with_context(|| format!("reading {}", elf_path.display()))?;
    let table = Table::parse(&elf)?.context("the ELF file has no defmt table")?;
    // Both are extras: a line without its place in the source is still a line.
    let locations = table.get_locations(&elf).unwrap_or_default();
    let symbols = Loader::new(elf_path).ok();

    let mut decoder = table.new_stream_decoder();
    decoder.received(boot.frames);
    loop {
        let frame = match decoder.decode() {
            Ok(frame) => frame,
            Err(DecodeError::UnexpectedEof) => return Ok(()),
            Err(DecodeError::Malformed) => {
                writeln!(out, "(a frame that does not decode)")?;
                continue;
            }
        };
        let uptime = frame.display_timestamp().map(|t| t.to_string());
        let level = frame.level().map_or("", |level| level.as_str());
        let message = frame.display_message().to_string();
        write!(
            out,
            "{} {:<5} {message}",
            stamp(uptime.as_deref().unwrap_or(""), started),
            level.to_uppercase()
        )?;
        if let Some(name) = symbols.as_ref().and_then(|s| symbolise(s, &message)) {
            write!(out, " {name}")?;
        }
        if let Some(location) = locations.get(&frame.index()) {
            write!(out, "  [{}:{}]", place(&location.module), location.line)?;
        }
        writeln!(out)?;
    }
}

/// `module` without the segments the compiler made up for blocks and futures.
fn place(module: &str) -> String {
    let named = |segment: &&str| !segment.starts_with('{') && !segment.contains("__");
    module
        .split("::")
        .filter(named)
        .collect::<Vec<_>>()
        .join("::")
}

/// When a frame was logged. `uptime` is in seconds with three decimals, as the
/// firmware's `{=u64:ms}` timestamp displays.
fn stamp(uptime: &str, started: Option<i64>) -> String {
    let millis = uptime.replace('.', "").parse::<i64>().ok();
    match (started, millis) {
        (Some(started), Some(millis)) => {
            let at = started + millis;
            local_time(at.div_euclid(1000)) + &format!(".{:03}", at.rem_euclid(1000))
        }
        _ => format!("+{uptime:>12}"),
    }
}

/// `unix` as the board's local date and time.
pub fn local_time(unix: i64) -> String {
    let t = time::local(unix);
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        t.year, t.month, t.day, t.hour, t.minute, t.second
    )
}

/// The function and line behind a message that is nothing but a code address,
/// as each frame of esp-backtrace's backtrace is.
fn symbolise(symbols: &Loader, message: &str) -> Option<String> {
    let address = u64::from_str_radix(message.strip_prefix("0x")?, 16).ok()?;
    let mut name = String::new();
    if let Some(frame) = symbols.find_frames(address).ok()?.next().ok()?
        && let Some(function) = frame.function
    {
        name.push_str(&function.demangle().ok()?);
    }
    if let Some(at) = symbols.find_location(address).ok()? {
        let _ = write!(
            name,
            " ({}:{})",
            at.file.unwrap_or("?"),
            at.line.unwrap_or(0)
        );
    }
    (!name.is_empty()).then_some(name)
}

/// The name of a reset reason: esp-hal's `SocResetReason` for the ESP32-C6.
pub fn reset_name(code: u32) -> &'static str {
    match code {
        0x01 => "power on",
        0x03 | 0x0C => "software",
        0x05 => "deep sleep",
        0x06 => "SDIO",
        0x07 | 0x0B => "watchdog (MWDT0)",
        0x08 | 0x11 => "watchdog (MWDT1)",
        0x09 | 0x0D | 0x10 => "watchdog (RTC)",
        0x0F => "brown-out",
        0x12 => "super watchdog",
        0x14 => "eFuse CRC",
        0x15 | 0x16 => "USB",
        0x18 => "JTAG",
        _ => "unknown",
    }
}
