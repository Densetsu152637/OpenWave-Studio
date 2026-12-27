//! `OW_PLUGIN=<slug>` builds a binary that exports only that plugin (one bundle per plugin);
//! without it the binary exports all of them.

fn main() {
    println!("cargo:rerun-if-env-changed=OW_PLUGIN");
    if std::env::var_os("OW_PLUGIN").is_some() {
        println!("cargo:rustc-cfg=ow_single");
    }
}
