#!/usr/bin/env python3
"""Moves a board on USB to the partition table in partitions.csv.

    source .envrc                       # OTA_TOKEN
    scripts/repartition.py              # asks before it writes anything
    scripts/repartition.py --dry-run    # reads and backs up, writes nothing

It backs up the whole flash, copies the `stats` partition to its new place,
flashes the firmware with the new table, checks what it wrote and restarts the
board. `nvs` (Wi-Fi credentials, tokens) stays where it is and is never
written. See docs/repartition.md, also for how to go back.

The backup holds the Wi-Fi password and the tokens in clear.
"""

import argparse
import datetime
import os
import pathlib
import struct
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
ELF = ROOT / "target/riscv32imac-unknown-none-elf/release/firmware"
FLASH_SIZE = 0x80_0000
TABLE_OFFSET = 0x8000
TABLE_SIZE = 0x1000


def parse_table(data):
    """The partitions of a binary table, as {label: (offset, size)}."""
    table = {}
    for at in range(0, len(data) - 31, 32):
        magic, _, _, offset, size, label = struct.unpack_from("<HBBII16s", data, at)
        if magic != 0x50AA:
            break
        table[label.rstrip(b"\0").decode()] = (offset, size)
    return table


def overlaps(a, b):
    return a[0] < b[0] + b[1] and b[0] < a[0] + a[1]


def show(title, table):
    print(title)
    for label, (offset, size) in table.items():
        print(f"  {label:<9} 0x{offset:06x} + 0x{size:06x}  {size // 1024:>5} KiB")


def refuse(message):
    sys.exit(f"repartition: {message}")


def run(*command, cwd=ROOT):
    subprocess.run([str(c) for c in command], check=True, cwd=cwd)


class Board:
    def __init__(self, port):
        # Without `no-reset` the firmware runs between two steps and writes to
        # the partitions being copied.
        self.connect = ["--chip", "esp32c6", "--port", port, "--non-interactive"]
        self.hold = [*self.connect, "--after", "no-reset"]

    def read(self, offset, size, path):
        run("espflash", "read-flash", *self.hold, hex(offset), hex(size), path)
        data = path.read_bytes()
        if len(data) != size:
            refuse(f"{path} is {len(data)} bytes, expected {size}")
        return data

    def write(self, offset, path):
        run("espflash", "write-bin", *self.hold, hex(offset), path)

    def flash(self):
        run(
            "espflash", "flash", *self.hold,
            "--partition-table", "partitions.csv", "--erase-parts", "otadata", ELF,
        )  # fmt: skip

    def reset(self):
        run("espflash", "reset", *self.connect)


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("--port", default="/dev/cu.usbmodem2101")
    parser.add_argument("--backup-dir", type=pathlib.Path, help="must not exist yet")
    parser.add_argument(
        "--drop-history",
        action="store_true",
        help="do not copy `stats`; the firmware erases the rings on its first boot",
    )
    parser.add_argument("--dry-run", action="store_true", help="stop before the first write")
    args = parser.parse_args()

    if not os.environ.get("OTA_TOKEN"):
        refuse("OTA_TOKEN is not set; an image without it may have no /update route")
    os.environ["ESPFLASH_SKIP_UPDATE_CHECK"] = "true"
    os.umask(0o077)
    # In step with what the commands print.
    sys.stdout.reconfigure(line_buffering=True)

    # Outside the checkout, where jj would snapshot it.
    stamp = datetime.datetime.now().strftime("%Y%m%d-%H%M%S")
    backup = (args.backup_dir or pathlib.Path.home() / f"coffee-board-{stamp}").absolute()
    if backup.is_relative_to(ROOT):
        refuse("the backup holds secrets; put it outside the checkout")

    run("cargo", "build", "--release", cwd=ROOT / "firmware")
    backup.mkdir(parents=True)
    run("espflash", "partition-table", "--to-binary", "partitions.csv", "-o", backup / "new-table.bin")
    new = parse_table((backup / "new-table.bin").read_bytes())

    board = Board(args.port)
    try:
        print(f"repartition: backing up the whole flash to {backup}/flash.bin")
        flash = board.read(0, FLASH_SIZE, backup / "flash.bin")
        old = parse_table(flash[TABLE_OFFSET:][:TABLE_SIZE])
        show("on the board:", old)
        show("partitions.csv:", new)
        if not old:
            refuse("no partition table on the board")
        if old == new:
            refuse("the board has this table already")
        for label in ("nvs", "otadata"):
            if old.get(label) != new.get(label):
                refuse(f"{label} would move")

        stats = backup / "stats.bin"
        if not args.drop_history:
            if "stats" not in old:
                refuse("no stats partition on the board; use --drop-history")
            for label, place in old.items():
                if overlaps(new["stats"], place):
                    refuse(f"the new stats partition overlaps {label} on the board")
            offset, size = old["stats"]
            stats.write_bytes(flash[offset:][: min(size, new["stats"][1])])
            with open(backup / "records.jsonl", "wb") as records:
                command = ["cargo", "run", "-q", "-p", "stats-dump", "--", str(stats)]
                if subprocess.run(command, cwd=ROOT, stdout=records).returncode != 0:
                    refuse("the history does not decode; use --drop-history to go on without it")

        if args.dry_run:
            print("repartition: dry run, nothing written")
            return
        if input("Write the new table and firmware? [yes/no] ") != "yes":
            refuse("nothing written")

        print(f"repartition: if this is interrupted, see docs/repartition.md; backup in {backup}")
        if not args.drop_history:
            board.write(new["stats"][0], stats)
        board.flash()

        written = board.read(TABLE_OFFSET, TABLE_SIZE, backup / "table-after.bin")
        if parse_table(written) != new:
            refuse(f"the table read back is not the new one; restore {backup}/flash.bin")
        offset, size = new["nvs"]
        if board.read(offset, size, backup / "nvs-after.bin") != flash[offset:][:size]:
            refuse(f"nvs changed; restore {backup}/flash.bin")
        print("repartition: done; the table and nvs read back as expected")
    finally:
        board.reset()


if __name__ == "__main__":
    try:
        main()
    except subprocess.CalledProcessError as e:
        refuse(f"`{' '.join(e.cmd[:2])}` failed with status {e.returncode}")
