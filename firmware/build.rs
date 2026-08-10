use std::process::Command;

fn main() {
    linker_be_nice();
    build_identity();
    println!("cargo:rustc-link-arg=-Tdefmt.x");
    // make sure linkall.x is the last linker script (otherwise might cause problems with flip-link)
    println!("cargo:rustc-link-arg=-Tlinkall.x");
    stack_floor();
}

/// The stack the CPU0 stack may never fall below, in bytes.
///
/// `main`'s own frame measures 8–12 KiB (see the note above `main`), and the
/// interrupt handlers and the executor loop run on this same stack; 48 KiB is
/// four times that frame and still well under the 82.6 KiB the firmware ran on
/// for its first year. It is a floor, not a target.
const STACK_FLOOR: u32 = 48 * 1024;

/// Fails the link when the CPU0 stack has been squeezed below [`STACK_FLOOR`].
///
/// esp-hal's `stack.x` places `.stack` last in RWDATA and lets it take whatever
/// `.bss` did not — so growing a `static` (most sharply, the `heap_allocator!`
/// sizes in `main`) silently shortens the stack instead of failing to link. The
/// failure mode that buys is a stack that overflows into the top of `.bss` at
/// runtime and corrupts whatever lives there, which in this firmware surfaced
/// as a fault deep inside the Wi-Fi blob with no visible connection to the
/// commit that caused it (2026-08-10).
///
/// One `ASSERT` closes that gap: the same mistake now costs a build, not a
/// board. It has to be linked *after* `linkall.x`, which is what defines the
/// two symbols, and lives in `OUT_DIR` because nothing else needs to read it.
fn stack_floor() {
    let out = std::env::var("OUT_DIR").expect("cargo always sets OUT_DIR for a build script");
    let script = format!(
        "ASSERT(_stack_start - _stack_end >= {STACK_FLOOR}, \"\
the CPU0 stack has been squeezed under {} KiB. esp-hal gives .stack whatever \
RWDATA is left after .bss, so something static grew - most likely one of the \
heap_allocator! sizes in src/bin/main.rs, which trade against the stack byte \
for byte. See the table in that file before raising STACK_FLOOR in build.rs.\")\n",
        STACK_FLOOR / 1024,
    );
    std::fs::write(std::path::Path::new(&out).join("stack-floor.x"), script)
        .expect("the build script's own OUT_DIR is writable");
    println!("cargo:rustc-link-search={out}");
    println!("cargo:rustc-link-arg=-Tstack-floor.x");
}

/// Exports `BUILD_ID`: `git describe --always --dirty`, or `unknown`.
///
/// Read back as `firmware::BUILD_ID` and shown on the display's status screen,
/// which is the only consumer — so every way this can fail is "say `unknown`
/// and carry on": a source tarball with no `.git`, a machine with no `git` on
/// `PATH`, a checkout whose `.git` is a file rather than a directory. None of
/// them may fail a build, and none of them is worth a warning either.
///
/// The `rerun-if-changed` lines below *replace* cargo's default "re-run this
/// script when any file in the package changes", which is why `build.rs` names
/// itself first — nothing else this script emits depends on the crate's
/// sources. The trade is deliberate but not free: the `-dirty` suffix then
/// follows commits rather than every uncommitted edit, so an id without it is a
/// claim about the last checkout change, not about the working tree this second.
fn build_identity() {
    println!("cargo:rerun-if-changed=build.rs");
    // `OTA_TOKEN` is baked by `config.rs`'s `option_env!`, and cargo will not
    // guess that on its own: without this line an object file built against a
    // different token is happily reused, and pushing that image leaves the
    // board answering to a token nobody knows — i.e. the next update has to go
    // over USB. Naming it here is what lets `ota.sh` just call `cargo build`.
    println!("cargo:rerun-if-env-changed=OTA_TOKEN");

    // `../.git`, because a build script runs in its own package directory. A
    // commit moves HEAD *or* the ref HEAD names, so both are watched; a branch
    // whose loose ref has been packed away leaves `packed-refs` as the only
    // file that moves.
    //
    // Watched **only if they exist**. A `rerun-if-changed` naming a missing
    // path is not "ignore it until it shows up" — cargo reads it as a stale
    // item and re-runs the script, and re-declares this crate dirty, on every
    // single build. This repo has no `packed-refs`, and that one line was
    // rebuilding the firmware from scratch every time anyone typed `cargo
    // build` (found 2026-08-10, ~13 s a go). The cost of checking first is
    // that a file appearing later is not picked up until something else marks
    // the script dirty; for the two paths here that is not a real loss, since
    // a commit that packs a loose ref moves `HEAD` too.
    for path in ["../.git/HEAD", "../.git/packed-refs"] {
        watch_if_present(path);
    }
    if let Ok(head) = std::fs::read_to_string("../.git/HEAD") {
        // `ref: refs/heads/main` on a branch, a bare object id when detached —
        // which is the state a jj-colocated checkout leaves the repo in, and
        // the one where there is no second file to watch at all.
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
/// See the note in [`build_identity`] for why the existence check is the whole
/// point: cargo treats a watched path that does not exist as permanently stale.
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
