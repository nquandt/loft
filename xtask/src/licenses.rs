//! The licence texts of everything inside the desktop program. They must go with it.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

/// Prints them. `target` is where a build has put libWebRTC with its own notices.
pub fn print(target: &Path) -> Result<(), String> {
    // One line for each crate, as `name v1.2.3|MIT OR Apache-2.0`.
    let tree = run(&[
        "tree",
        "--locked",
        "-p",
        "loft-desktop",
        "--no-default-features",
        "-e",
        "normal",
        "--target",
        "all",
        "--prefix",
        "none",
        "--no-dedupe",
        "--format",
        "{p}|{l}",
    ])?;
    let inside: BTreeSet<(String, String)> = tree
        .lines()
        .filter_map(|line| {
            let mut words = line.split('|').next()?.split(' ');
            let version = |v: &str| v.trim_start_matches('v').to_owned();
            Some((words.next()?.to_owned(), version(words.next()?)))
        })
        .collect();
    let all: Value =
        serde_json::from_str(&run(&["metadata", "--locked", "--format-version", "1"])?)
            .map_err(|e| e.to_string())?;

    // Many crates have the same text.
    let mut texts: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let (mut only_named, mut refused) = (Vec::new(), Vec::new());
    for package in all["packages"].as_array().into_iter().flatten() {
        let text = |name: &str| package[name].as_str().unwrap_or_default().to_owned();
        let (name, version, license) = (text("name"), text("version"), text("license"));
        if name.starts_with("loft-") || !inside.contains(&(name.clone(), version.clone())) {
            continue;
        }
        if is_refused(&license) {
            refused.push(format!("{name} {version}: {license}"));
        }
        let title = format!("{name} {version} ({license})");
        let manifest = PathBuf::from(text("manifest_path"));
        let found = notices(manifest.parent().unwrap_or(Path::new(".")));
        if found.is_empty() {
            only_named.push(title);
            continue;
        }
        for text in found {
            texts.entry(text).or_default().push(title.clone());
        }
    }
    if !refused.is_empty() {
        return Err(format!("these licences do not fit loft:\n{}", refused.join("\n")));
    }
    let webrtc = find(target, "LICENSE.md", "livekit_webrtc")
        .ok_or("no libWebRTC in the target folder: build loft-desktop first")?;
    let webrtc = fs::read_to_string(webrtc).map_err(|e| e.to_string())?;

    println!("loft contains the work of many people. These are their licences.\n");
    for (text, names) in &texts {
        println!("{}\n{}\n\n{}\n", "=".repeat(80), names.join("\n"), text.trim());
    }
    println!("{}\nWithout a text of their own:\n{}\n", "=".repeat(80), only_named.join("\n"));
    println!("{}\nlibWebRTC and what it contains. FFmpeg and OpenH264, named", "=".repeat(80));
    println!("here too, are not in loft.\n\n{}", webrtc.trim());
    eprintln!("licences: {} crates, {} texts", inside.len(), texts.len());
    Ok(())
}

/// All rights are reserved in loft, so nothing may ask to open it.
fn is_refused(license: &str) -> bool {
    license.contains("GPL") && !license.contains(" OR ")
}

fn notices(folder: &Path) -> Vec<String> {
    let mut files: Vec<PathBuf> = fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            let name = path.file_name().unwrap_or_default().to_string_lossy().to_uppercase();
            ["LICENSE", "LICENCE", "COPYING", "NOTICE"].iter().any(|start| name.starts_with(start))
        })
        .collect();
    files.sort();
    files.iter().filter_map(|path| fs::read_to_string(path).ok()).collect()
}

/// The first file with this name below a folder whose name is `below`.
fn find(folder: &Path, name: &str, below: &str) -> Option<PathBuf> {
    fn walk(folder: &Path, name: &str, below: &str, inside: bool) -> Option<PathBuf> {
        for entry in fs::read_dir(folder).ok()?.flatten() {
            let path = entry.path();
            if entry.file_type().ok()?.is_dir() {
                let inside = inside || entry.file_name() == *below;
                if let Some(found) = walk(&path, name, below, inside) {
                    return Some(found);
                }
            } else if inside && entry.file_name() == *name {
                return Some(path);
            }
        }
        None
    }
    walk(folder, name, below, false)
}

fn run(args: &[&str]) -> Result<String, String> {
    let output =
        Command::new(env!("CARGO")).args(args).output().map_err(|error| error.to_string())?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).into_owned());
    }
    String::from_utf8(output.stdout).map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::is_refused;

    #[test]
    fn only_a_licence_without_a_choice_is_refused() {
        for bad in ["GPL-3.0-or-later", "LGPL-2.1", "MIT AND AGPL-3.0"] {
            assert!(is_refused(bad), "{bad}");
        }
        for good in ["MIT", "MPL-2.0", "MIT OR Apache-2.0 OR LGPL-2.1-or-later"] {
            assert!(!is_refused(good), "{good}");
        }
    }
}
