//! `cargo xtask bundle-plugins`: builds one binary per exported plugin and lays each out as a
//! `.clap` and a `.vst3` bundle under `<target>/bundled/`.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The source of the plugin table; its `export!` lines are read at run time so that this tool
/// does not build the plugins to learn their names.
const TABLE: &str = include_str!("../../plugins/ow-plugins/src/lib.rs");

const USAGE: &str = "usage: cargo xtask bundle-plugins [--target <triple>]... [--only <slug>]...
Two macOS targets give universal bundles.";

#[derive(Debug, Clone, PartialEq, Eq)]
struct Plugin {
    slug: String,
    name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Os {
    Linux,
    Mac,
    Windows,
}

fn plugins(table: &str) -> Vec<Plugin> {
    table
        .lines()
        .filter_map(|line| line.trim().strip_prefix("export!("))
        .filter_map(|rest| {
            let mut quoted = rest.split('"');
            let slug = quoted.nth(1)?.to_owned();
            let name = quoted.nth(1)?.to_owned();
            Some(Plugin { slug, name })
        })
        .collect()
}

fn os_of(triple: &str) -> Result<Os, String> {
    if triple.contains("windows") {
        Ok(Os::Windows)
    } else if triple.contains("apple") {
        Ok(Os::Mac)
    } else if triple.contains("linux") {
        Ok(Os::Linux)
    } else {
        Err(format!("no plugin bundles for {triple}"))
    }
}

/// The folder inside a VST3 bundle's `Contents` that holds the binary, and its extension.
fn vst3_binary(triple: &str, os: Os) -> (String, &'static str) {
    let arm = triple.starts_with("aarch64");
    match os {
        Os::Mac => ("MacOS".to_owned(), ""),
        Os::Windows => {
            let arch = if arm { "arm64" } else { "x86_64" };
            (format!("{arch}-win"), ".vst3")
        }
        Os::Linux => {
            let arch = if arm { "aarch64" } else { "x86_64" };
            (format!("{arch}-linux"), ".so")
        }
    }
}

fn info_plist(plugin: &Plugin, format: &str) -> String {
    let (name, slug, version) = (&plugin.name, &plugin.slug, env!("CARGO_PKG_VERSION"));
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleExecutable</key><string>{name}</string>
    <key>CFBundleIdentifier</key><string>studio.openwave.{slug}.{format}</string>
    <key>CFBundleName</key><string>{name}</string>
    <key>CFBundlePackageType</key><string>BNDL</string>
    <key>CFBundleSignature</key><string>????</string>
    <key>CFBundleShortVersionString</key><string>{version}</string>
    <key>CFBundleVersion</key><string>{version}</string>
    <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
"#
    )
}

fn run(command: &mut Command) -> Result<(), String> {
    let status = command
        .status()
        .map_err(|e| format!("cannot start {command:?}: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("{command:?} failed: {status}"))
    }
}

fn io<T>(path: &Path, result: std::io::Result<T>) -> Result<T, String> {
    result.map_err(|e| format!("{}: {e}", path.display()))
}

fn copy(from: &Path, to: &Path) -> Result<(), String> {
    if let Some(folder) = to.parent() {
        io(folder, fs::create_dir_all(folder))?;
    }
    io(to, fs::copy(from, to)).map(drop)
}

fn root() -> PathBuf {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest.parent().unwrap_or(manifest).to_path_buf()
}

fn target_dir() -> PathBuf {
    env::var_os("CARGO_TARGET_DIR").map_or_else(|| root().join("target"), PathBuf::from)
}

fn host_triple() -> Result<String, String> {
    let output = Command::new("rustc")
        .arg("-vV")
        .output()
        .map_err(|e| format!("cannot run rustc: {e}"))?;
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .find_map(|line| line.strip_prefix("host: "))
        .map(str::to_owned)
        .ok_or_else(|| "rustc names no host target".to_owned())
}

/// Builds `plugin` for `triple` and returns the built library.
fn build(plugin: &Plugin, triple: &str) -> Result<PathBuf, String> {
    let cargo = env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    run(Command::new(cargo)
        .current_dir(root())
        .env("OW_PLUGIN", &plugin.slug)
        .args(["build", "--locked", "--profile", "plugin"])
        .args(["-p", "ow-plugins", "--lib", "--target", triple]))?;
    let file = match os_of(triple)? {
        Os::Windows => "ow_plugins.dll",
        Os::Mac => "libow_plugins.dylib",
        Os::Linux => "libow_plugins.so",
    };
    Ok(target_dir().join(triple).join("plugin").join(file))
}

/// Writes the two bundles of `plugin` from the binaries built for `triples`.
fn bundle(plugin: &Plugin, triples: &[String], binaries: &[PathBuf]) -> Result<(), String> {
    let triple = triples.first().ok_or("no target")?;
    let os = os_of(triple)?;
    let out = target_dir().join("bundled");
    let clap = out.join(format!("{}.clap", plugin.name));
    let vst3 = out.join(format!("{}.vst3", plugin.name));
    for path in [&clap, &vst3] {
        if path.is_dir() {
            io(path, fs::remove_dir_all(path))?;
        } else if path.exists() {
            io(path, fs::remove_file(path))?;
        }
    }
    let (folder, extension) = vst3_binary(triple, os);
    let vst3_file = vst3
        .join("Contents")
        .join(folder)
        .join(format!("{}{extension}", plugin.name));
    if os != Os::Mac {
        let binary = binaries.first().ok_or("nothing was built")?;
        copy(binary, &clap)?;
        return copy(binary, &vst3_file);
    }
    let clap_file = clap.join("Contents/MacOS").join(&plugin.name);
    for (bundle, file, format) in [(&clap, &clap_file, "clap"), (&vst3, &vst3_file, "vst3")] {
        if let Some(folder) = file.parent() {
            io(folder, fs::create_dir_all(folder))?;
        }
        run(Command::new("lipo")
            .arg("-create")
            .args(binaries)
            .arg("-output")
            .arg(file))?;
        let plist = bundle.join("Contents/Info.plist");
        io(&plist, fs::write(&plist, info_plist(plugin, format)))?;
        let pkg = bundle.join("Contents/PkgInfo");
        io(&pkg, fs::write(&pkg, "BNDL????"))?;
        // Ad-hoc: enough for the code-signing requirement of Apple silicon, not notarization.
        run(Command::new("codesign")
            .args(["--force", "--sign", "-"])
            .arg(bundle))?;
    }
    Ok(())
}

fn bundle_plugins(args: &[String]) -> Result<(), String> {
    let mut triples = Vec::new();
    let mut only = Vec::new();
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let list = match arg.as_str() {
            "--target" => &mut triples,
            "--only" => &mut only,
            _ => return Err(USAGE.to_owned()),
        };
        list.push(args.next().ok_or(USAGE)?.clone());
    }
    if triples.is_empty() {
        triples.push(host_triple()?);
    }
    if triples.len() > 1 && triples.iter().any(|t| os_of(t) != Ok(Os::Mac)) {
        return Err(USAGE.to_owned());
    }
    let all = plugins(TABLE);
    if let Some(unknown) = only.iter().find(|s| !all.iter().any(|p| p.slug == **s)) {
        return Err(format!("no plugin `{unknown}`"));
    }
    for plugin in all
        .iter()
        .filter(|p| only.is_empty() || only.contains(&p.slug))
    {
        let binaries = triples
            .iter()
            .map(|triple| build(plugin, triple))
            .collect::<Result<Vec<_>, _>>()?;
        bundle(plugin, &triples, &binaries)?;
        println!("bundled {}", plugin.name);
    }
    Ok(())
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let result = match args.split_first() {
        Some((command, rest)) if command == "bundle-plugins" => bundle_plugins(rest),
        Some((command, [])) if command == "plugin-names" => {
            for plugin in plugins(TABLE) {
                println!("{}", plugin.name);
            }
            Ok(())
        }
        _ => Err(USAGE.to_owned()),
    };
    if let Err(error) = result {
        eprintln!("{error}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_table_read_from_the_source_is_the_exported_one() {
        let read: Vec<(String, String)> = plugins(TABLE)
            .into_iter()
            .map(|p| (p.slug, p.name))
            .collect();
        let exported: Vec<(String, String)> = ow_plugins::EXPORTS
            .iter()
            .map(|e| (e.slug.to_owned(), e.name.to_owned()))
            .collect();
        assert_eq!(read, exported);
    }

    #[test]
    fn vst3_binaries_go_where_hosts_look() {
        let of = |triple| vst3_binary(triple, os_of(triple).unwrap());
        assert_eq!(of("x86_64-pc-windows-msvc"), ("x86_64-win".into(), ".vst3"));
        assert_eq!(of("aarch64-pc-windows-msvc"), ("arm64-win".into(), ".vst3"));
        assert_eq!(
            of("x86_64-unknown-linux-gnu"),
            ("x86_64-linux".into(), ".so")
        );
        assert_eq!(
            of("aarch64-unknown-linux-gnu"),
            ("aarch64-linux".into(), ".so")
        );
        assert_eq!(of("aarch64-apple-darwin"), ("MacOS".into(), ""));
    }
}
