#!/bin/sh
# The firmware's rustc wrapper (see `build.rustc-wrapper` in
# firmware/.cargo/config.toml). Every panic location embeds its source path, so
# a dependency is named `/esp-hal-1.2.3/src/lib.rs` rather than by its path
# under the cargo registry, and the standard library's `/library/core/src/...`
# likewise. The leading slash keeps debuggers from resolving the path against
# the directory of the crate it was inlined into. A wrapper because those
# locations differ per machine and `rustflags` cannot expand a variable.
for prefix in \
    "${CARGO_HOME:-$HOME/.cargo}"/registry/src/*/ \
    "${RUSTUP_HOME:-$HOME/.rustup}"/toolchains/*/lib/rustlib/src/rust/; do
    set -- "$@" "--remap-path-prefix=$prefix=/"
done
exec "$@"
