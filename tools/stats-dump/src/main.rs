//! Prints the baselines and events stored on the board, one JSON object per
//! line, from a raw dump of its `stats` partition. A summary goes to stderr.
//!
//! ```sh
//! espflash read-flash 0x410000 0x200000 stats.bin   # with the board on USB
//! espflash reset                                    # it is left halted
//! cargo run -p stats-dump -- stats.bin > records.jsonl
//! ```

mod flash;
mod print;

use std::process::ExitCode;

use coffee_core::history::History;
use coffee_core::layout::{self, Region, SECTOR_SIZE};
use coffee_core::record::{MAX_LEN, RecordView, Ring};
use embassy_futures::block_on;
use sequential_storage::cache::Cache;
use sequential_storage::queue::{QueueConfig, QueueStorage};

use crate::flash::Image;

/// The records of one ring, encoded, oldest first.
struct Records {
    items: Vec<Vec<u8>>,
    /// Why reading stopped before the end of the ring, if it did.
    error: Option<String>,
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [path] = args.as_slice() else {
        eprintln!("usage: stats-dump <stats.bin>");
        return ExitCode::FAILURE;
    };
    let dump = match std::fs::read(path) {
        Ok(dump) => dump,
        Err(e) => {
            eprintln!("{path}: {e}");
            return ExitCode::FAILURE;
        }
    };
    let (lines, report) = decode(&dump);
    for line in lines {
        println!("{line}");
    }
    let mut complete = true;
    for ring in report {
        complete &= ring.is_ok();
        eprintln!("{}", ring.unwrap_or_else(|e| e));
    }
    if complete {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

/// The JSON lines of both rings and a remark on each, `Err` when some of it
/// could not be read.
fn decode(dump: &[u8]) -> (Vec<String>, Vec<Result<String, String>>) {
    let mut history = Box::new(History::new());
    let mut lines = Vec::new();
    let mut report = Vec::new();
    // The Baseline ring holds the anchors that date the uptime stamps of both.
    for ring in [Ring::Baseline, Ring::Events] {
        let records = match read_ring(dump, ring) {
            Ok(records) => records,
            Err(e) => {
                report.push(Err(format!("{}: {e}", ring.as_str())));
                continue;
            }
        };
        let views: Vec<_> = records
            .items
            .iter()
            .filter_map(|bytes| RecordView::decode(bytes).ok())
            .collect();
        if ring == Ring::Baseline {
            for view in &views {
                history.replay_record(ring, *view);
            }
        }
        lines.extend(views.iter().map(|v| print::record(ring, *v, &history)));
        let summary = print::summary(ring, &views, records.items.len(), &history);
        report.push(match records.error {
            None => Ok(summary),
            Some(e) => Err(format!("{summary}; reading stopped early: {e}")),
        });
    }
    (lines, report)
}

fn read_ring(dump: &[u8], ring: Ring) -> Result<Records, String> {
    let Region { offset, size } = layout::region(ring);
    let region = dump
        .get(offset as usize..(offset + size) as usize)
        .ok_or("the dump ends before this ring; is it the whole partition?")?;
    if !region.starts_with(&layout::identity(ring)) {
        return Err(
            "no identity sector; does the dump start where the stats partition does?".into(),
        );
    }
    let queue = region[SECTOR_SIZE as usize..].to_vec();
    Ok(block_on(read_queue(queue)))
}

async fn read_queue(bytes: Vec<u8>) -> Records {
    let mut records = Records {
        items: Vec::new(),
        error: None,
    };
    let range = 0..bytes.len() as u32;
    let mut queue = QueueStorage::new(Image(bytes), QueueConfig::new(range), Cache::new_uncached());
    let mut iterator = match queue.iter().await {
        Ok(iterator) => iterator,
        Err(e) => {
            records.error = Some(format!("{e:?}"));
            return records;
        }
    };
    let mut buf = [0u8; MAX_LEN.next_multiple_of(4)];
    loop {
        match iterator.next(&mut buf).await {
            Ok(Some(entry)) => records.items.push(entry.to_vec()),
            Ok(None) => return records,
            Err(e) => {
                records.error = Some(format!("{e:?}"));
                return records;
            }
        }
    }
}

#[cfg(test)]
mod tests;
