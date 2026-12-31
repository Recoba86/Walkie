// SPDX-License-Identifier: GPL-3.0-or-later
//
// Compile `res/walkie.rc` into every Windows binary of this package, so the icon,
// version strings, and PerMonitorV2 DPI-awareness manifest are embedded directly.
//
// `embed-resource` is declared under `[target.'cfg(windows)'.build-dependencies]`,
// so calling it must be compile-gated by `#[cfg(windows)]` (not only checked at
// runtime) so non-Windows hosts (macOS/Linux) can compile `build.rs`.

fn main() {
    println!("cargo:rerun-if-changed=res/walkie.rc");
    println!("cargo:rerun-if-changed=res/walkie.ico");
    println!("cargo:rerun-if-changed=res/walkie.manifest");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        #[cfg(windows)]
        {
            embed_resource::compile("res/walkie.rc", embed_resource::NONE)
                .manifest_required()
                .expect("failed to compile res/walkie.rc");
        }
    }
}
