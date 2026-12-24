//! Prints a `GET /log` answer. `scripts/logs.sh` fetches one and runs this.

use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};
use std::{env, fs};

use anyhow::{Context, Result, bail};
use board_log::{find_elf, local_time, parse, print, reset_name};

const USAGE: &str = "\
usage: board-log [--elfs DIR] [--elf FILE]... [ANSWER]

Prints the `GET /log` answer in the file ANSWER, or on standard input.

  --elfs DIR  where ota.sh keeps the ELF files it pushed (default: elfs)
  --elf FILE  an ELF file to use as well, if its hash matches a boot's";

fn main() -> Result<()> {
    let mut dir = PathBuf::from("elfs");
    let mut candidates = Vec::new();
    let mut input = None;
    let mut args = env::args_os().skip(1);
    while let Some(arg) = args.next() {
        let value = "the option needs a value";
        match arg.to_str() {
            Some("--elfs") => dir = args.next().context(value)?.into(),
            Some("--elf") => candidates.push(args.next().context(value)?.into()),
            Some(option) if option.starts_with('-') => bail!("{USAGE}"),
            _ if input.is_none() => input = Some(PathBuf::from(arg)),
            _ => bail!("{USAGE}"),
        }
    }

    let (answer, taken) = match input {
        Some(path) => (fs::read(&path)?, fs::metadata(&path)?.modified()?),
        None => {
            let mut answer = Vec::new();
            io::stdin().read_to_end(&mut answer)?;
            (answer, SystemTime::now())
        }
    };
    let answer = parse(&answer)?;
    let taken = i64::try_from(taken.duration_since(UNIX_EPOCH)?.as_millis())?;
    let started = taken - i64::try_from(answer.uptime_ms)?;

    let mut out = io::stdout().lock();
    writeln!(
        out,
        "ring of {} bytes, {} overwritten, {} oversized frame(s) dropped",
        answer.capacity, answer.overwritten, answer.dropped
    )?;
    for (i, boot) in answer.boots.iter().enumerate() {
        let running = i + 1 == answer.boots.len();
        write!(
            out,
            "\n== boot {}, build {}, after a reset by {} (0x{:02x}), {} bytes",
            boot.count,
            boot.build,
            reset_name(boot.reset),
            boot.reset,
            boot.frames.len()
        )?;
        if running {
            writeln!(out, ", running since {}", local_time(started / 1000))?;
        } else {
            writeln!(out, ", times are seconds of uptime")?;
        }
        match find_elf(boot.elf, &dir, &candidates) {
            Some(elf) => print(boot, &elf, running.then_some(started), &mut out)?,
            None => writeln!(
                out,
                "(no ELF file with SHA-256 {}... in {}: cannot decode)",
                boot.elf,
                dir.display()
            )?,
        }
    }
    Ok(())
}
