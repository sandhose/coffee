//! What the firmware and the bootloader require of `partitions.csv`, whatever
//! numbers it holds.

use coffee_core::layout::{self, SECTOR_SIZE};

const TABLE: &str = include_str!("../../partitions.csv");

/// The flash size `espflash.toml` writes into the bootloader header.
const FLASH_SIZE: u32 = 0x80_0000;

/// The bootloader maps an app in pages of this size.
const MMU_PAGE: u32 = 0x1_0000;

/// The flash window esp-hal's linker script gives an ESP32-C6 image.
const MAX_IMAGE: u32 = 0x40_0000;

struct Partition {
    name: &'static str,
    kind: &'static str,
    offset: u32,
    size: u32,
}

fn table() -> Vec<Partition> {
    let number = |s: &str| u32::from_str_radix(s.strip_prefix("0x").unwrap(), 16).unwrap();
    TABLE
        .lines()
        .filter(|line| !line.starts_with('#') && !line.trim().is_empty())
        .map(|line| {
            let fields: Vec<_> = line.split(',').map(str::trim).collect();
            Partition {
                name: fields[0],
                kind: fields[1],
                offset: number(fields[3]),
                size: number(fields[4]),
            }
        })
        .collect()
}

fn find(name: &str) -> Partition {
    let mut found = table().into_iter().filter(|p| p.name == name);
    let partition = found.next().unwrap_or_else(|| panic!("no {name}"));
    assert!(found.next().is_none(), "two of {name}");
    partition
}

#[test]
fn partitions_are_aligned_in_order_and_inside_the_flash() {
    // The table itself is the sector at 0x8000.
    let mut end = 0x9000;
    for p in table() {
        assert!(p.offset >= end, "{} overlaps the one before it", p.name);
        assert!(p.size > 0 && p.size.is_multiple_of(SECTOR_SIZE));
        let unit = if p.kind == "app" {
            MMU_PAGE
        } else {
            SECTOR_SIZE
        };
        assert!(p.offset.is_multiple_of(unit), "{} is misaligned", p.name);
        end = p.offset + p.size;
    }
    assert!(end <= FLASH_SIZE);
}

#[test]
fn the_app_slots_are_equal_and_no_larger_than_an_image_can_be() {
    let (a, b) = (find("ota_0"), find("ota_1"));
    assert_eq!(a.size, b.size);
    assert!(a.size <= MAX_IMAGE);
}

#[test]
fn the_configuration_and_otadata_stay_where_boards_have_them() {
    let (nvs, otadata) = (find("nvs"), find("otadata"));
    assert_eq!((nvs.offset, nvs.size), (0x9000, 0x4000));
    assert_eq!((otadata.offset, otadata.size), (0xd000, 0x2000));
}

#[test]
fn the_rings_fit_the_stats_partition() {
    assert!(find("stats").size >= layout::SIZE);
}
