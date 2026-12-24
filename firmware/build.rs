use std::process::Command;

fn main() {
    linker_be_nice();
    build_identity();
    println!("cargo:rustc-link-arg=-Tdefmt.x");
    // make sure linkall.x is the last linker script (otherwise might cause problems with flip-link)
    println!("cargo:rustc-link-arg=-Tlinkall.x");
    stack_floor();
    retained_layout();
    log_section();
}

/// The stack the CPU0 stack may never fall below, in bytes.
///
/// The deepest call chain found in the image is about 25 KiB, a TLS handshake
/// that verifies an RSA-4096 signature in software, and interrupt handlers run
/// on this same stack on top of it. The rest covers indirect calls that a
/// reading of the image cannot follow. docs/memory.md has the chains and the
/// low-water mark the board reports. It is a floor, not a target.
const STACK_FLOOR: u32 = 48 * 1024;

/// Fails the link when the CPU0 stack has been squeezed below [`STACK_FLOOR`].
///
/// esp-hal's `stack.x` places `.stack` last in RWDATA and lets it take whatever
/// `.bss` did not, so growing a `static` (most sharply, the `heap_allocator!`
/// sizes in `bsp::init`) silently shortens the stack instead of failing to link.
/// An overflowing stack then corrupts the top of `.bss` at runtime, which shows
/// up as faults inside the Wi-Fi blob.
///
/// The script must be linked after `linkall.x`, which defines the two symbols.
fn stack_floor() {
    let out = std::env::var("OUT_DIR").expect("cargo always sets OUT_DIR for a build script");
    let script = format!(
        "ASSERT(_stack_start - _stack_end >= {STACK_FLOOR}, \"\
the CPU0 stack has been squeezed under {} KiB. esp-hal gives .stack whatever \
RWDATA is left after .bss, so something static grew - most likely one of the \
heap_allocator! sizes in src/bsp.rs, which trade against the stack byte \
for byte. See the table in that file before raising STACK_FLOOR in build.rs.\")\n",
        STACK_FLOOR / 1024,
    );
    std::fs::write(std::path::Path::new(&out).join("stack-floor.x"), script)
        .expect("the build script's own OUT_DIR is writable");
    println!("cargo:rustc-link-search={out}");
    println!("cargo:rustc-link-arg=-Tstack-floor.x");
}

/// Fails the link unless `.rtc_fast.persistent` starts the RTC memory and holds
/// `coffee_core::retained::Retained` alone.
///
/// Each image reads there what the image before the reset wrote. A move or a
/// reordering costs the boot counter and the clock anchor at the next update.
fn retained_layout() {
    const RETAINED_SIZE: u32 = 20;
    let out = std::env::var("OUT_DIR").expect("cargo always sets OUT_DIR for a build script");
    let script = format!(
        "ASSERT(_rtc_fast_persistent_start == ORIGIN(RTC_FAST) \
&& _rtc_fast_persistent_end - _rtc_fast_persistent_start == {RETAINED_SIZE}, \"\
.rtc_fast.persistent moved or changed size, so an update would lose the boot \
counter and the clock anchor. Keep every retained value in \
coffee_core::retained::Retained, and other statics in sections after it, as \
.rtc_log is.\")\n",
    );
    std::fs::write(std::path::Path::new(&out).join("retained-layout.x"), script)
        .expect("the build script's own OUT_DIR is writable");
    println!("cargo:rustc-link-arg=-Tretained-layout.x");
}

/// Places `.rtc_log`, the log ring of src/logs.rs, in the RTC memory after
/// `.rtc_fast.persistent`, which has to stay at its start. `NOLOAD`, so the
/// image leaves its contents alone. The region's length bounds it.
fn log_section() {
    let out = std::env::var("OUT_DIR").expect("cargo always sets OUT_DIR for a build script");
    let script = "\
SECTIONS {
  .rtc_log (NOLOAD) : ALIGN(4) {
    _rtc_log_start = ABSOLUTE(.);
    KEEP(*(.rtc_log))
    _rtc_log_end = ABSOLUTE(.);
  } > RTC_FAST
}
INSERT AFTER .rtc_fast.persistent;
ASSERT(_rtc_log_start >= _rtc_fast_persistent_end && _rtc_log_end > _rtc_log_start, \"\
.rtc_log is missing or overlaps the words of coffee_core::retained::Retained.\")
";
    std::fs::write(std::path::Path::new(&out).join("rtc-log.x"), script)
        .expect("the build script's own OUT_DIR is writable");
    println!("cargo:rustc-link-arg=-Trtc-log.x");
}

/// Exports `BUILD_ID`: `git describe --always --dirty`, or `unknown`.
///
/// Read back as `firmware::BUILD_ID` for display only, so every failure (no
/// `.git`, no `git` on `PATH`, a `.git` file rather than a directory) yields
/// `unknown` without failing the build or warning.
///
/// The `rerun-if-changed` lines below replace cargo's default of re-running on
/// any package file change, which is why `build.rs` names itself first. As a
/// result the `-dirty` suffix reflects the state at the last commit or checkout,
/// not every uncommitted edit since.
fn build_identity() {
    println!("cargo:rerun-if-changed=build.rs");
    // `OTA_TOKEN` is baked by `config.rs`'s `option_env!`, which cargo does not
    // track: without this, an object built against a different token is reused
    // and the pushed image answers to a token nobody knows.
    println!("cargo:rerun-if-env-changed=OTA_TOKEN");

    // `../.git`, because a build script runs in its own package directory. A
    // commit moves HEAD or the ref HEAD names, so both are watched; a branch
    // whose loose ref has been packed leaves `packed-refs` as the only file
    // that moves.
    //
    // Watched only if they exist: cargo treats a missing `rerun-if-changed`
    // path as stale and re-runs the script, dirtying the crate, on every build.
    // A file appearing later is missed until something else reruns the script,
    // but a commit that packs a loose ref moves `HEAD` too.
    for path in ["../.git/HEAD", "../.git/packed-refs"] {
        watch_if_present(path);
    }
    if let Ok(head) = std::fs::read_to_string("../.git/HEAD") {
        // `ref: refs/heads/main` on a branch, a bare object id when detached
        // (as a jj-colocated checkout leaves it), with no second file to watch.
        if let Some(reference) = head.trim().strip_prefix("ref: ") {
            watch_if_present(&format!("../.git/{reference}"));
        }
    }

    let described = Command::new("git")
        .args(["describe", "--always", "--dirty"])
        .output()
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| String::from_utf8(output.stdout).ok())
        .map(|id| id.trim().to_owned())
        .filter(|id| !id.is_empty())
        .unwrap_or_else(|| "unknown".to_owned());

    println!("cargo:rustc-env=BUILD_ID={described}");
}

/// `rerun-if-changed` for a path, but only when it is actually there.
///
/// Cargo treats a watched path that does not exist as permanently stale; see
/// [`build_identity`].
fn watch_if_present(path: &str) {
    if std::path::Path::new(path).exists() {
        println!("cargo:rerun-if-changed={path}");
    }
}

fn linker_be_nice() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() > 1 {
        let kind = &args[1];
        let what = &args[2];

        match kind.as_str() {
            "undefined-symbol" => match what.as_str() {
                what if what.starts_with("_defmt_") => {
                    eprintln!();
                    eprintln!(
                        "💡 `defmt` not found - make sure `defmt.x` is added as a linker script and you have included `use defmt_rtt as _;`"
                    );
                    eprintln!();
                }
                "_stack_start" => {
                    eprintln!();
                    eprintln!("💡 Is the linker script `linkall.x` missing?");
                    eprintln!();
                }
                what if what.starts_with("esp_rtos_") => {
                    eprintln!();
                    eprintln!(
                        "💡 `esp-radio` has no scheduler enabled. Make sure you have initialized `esp-rtos` or provided an external scheduler."
                    );
                    eprintln!();
                }
                "embedded_test_linker_file_not_added_to_rustflags" => {
                    eprintln!();
                    eprintln!(
                        "💡 `embedded-test` not found - make sure `embedded-test.x` is added as a linker script for tests"
                    );
                    eprintln!();
                }
                "free"
                | "malloc"
                | "calloc"
                | "get_free_internal_heap_size"
                | "malloc_internal"
                | "realloc_internal"
                | "calloc_internal"
                | "free_internal" => {
                    eprintln!();
                    eprintln!(
                        "💡 Did you forget the `esp-alloc` dependency or didn't enable the `compat` feature on it?"
                    );
                    eprintln!();
                }
                _ => (),
            },
            // we don't have anything helpful for "missing-lib" yet
            _ => {
                std::process::exit(1);
            }
        }

        std::process::exit(0);
    }

    println!(
        "cargo:rustc-link-arg=--error-handling-script={}",
        std::env::current_exe().unwrap().display()
    );
}
