//! `cargo xtask layers`: checks the crate graph against `LAYERS`.
//! `cargo xtask check`: also checks that each crate compiles alone, and the wasm crates for wasm.
//! `cargo xtask licenses TARGET`: prints the licence texts for a release.

mod licenses;

use std::collections::BTreeMap;
use std::process::{Command, ExitCode};

use serde_json::Value;

/// Every workspace crate is in exactly one layer. A crate may depend only on its own
/// layer or an earlier one, and features never depend on each other.
const LAYERS: &[(&str, &[&str])] = &[
    ("base", &["loft-data", "loft-rules"]),
    (
        "adapter",
        &[
            "loft-call",
            "loft-seal",
            "loft-log",
            "loft-net",
            "loft-store",
            "loft-push",
            "loft-update",
        ],
    ),
    ("testkit", &[]),
    (FEATURE, &["loft-chat", "loft-files", "loft-people"]),
    ("client", &["loft-client"]),
    ("interface", &["loft-ui"]),
    ("program", &["loft-attic", "loft-desktop", "loft-scan", "loft-web", "loft-worker"]),
    ("e2e", &["loft-e2e"]),
];
const FEATURE: &str = "feature";
const TESTKIT: &str = "testkit";

/// Developer tools, outside the product graph.
const TOOLS: &[&str] = &["xtask"];

/// Crates that must compile for the browser.
const WASM: &[&str] = &[
    "loft-chat",
    "loft-seal",
    "loft-client",
    "loft-data",
    "loft-files",
    "loft-log",
    "loft-net",
    "loft-people",
    "loft-rules",
    "loft-ui",
    "loft-web",
    "loft-worker",
    "loft-scan",
    "loft-store",
];

struct Edge {
    from: String,
    to: String,
    dev: bool,
}

fn main() -> ExitCode {
    let task = std::env::args().nth(1).unwrap_or_default();
    let result = match task.as_str() {
        "layers" => layers().map(|_| ()),
        "check" => check(),
        "licenses" => {
            licenses::print(std::env::args().nth(2).as_deref().unwrap_or("target").as_ref())
        }
        _ => Err("usage: cargo xtask <layers|check|licenses>".into()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}

fn check() -> Result<(), String> {
    for name in layers()? {
        cargo(&["check", "--quiet", "-p", &name])?;
        cargo(&["check", "--quiet", "-p", &name, "--all-targets"])?;
    }
    for name in WASM {
        cargo(&["check", "--quiet", "-p", name, "--target", "wasm32-unknown-unknown"])?;
    }
    println!("each crate compiles alone: ok");
    Ok(())
}

fn layers() -> Result<Vec<String>, String> {
    let (names, edges) = graph()?;
    let errors = violations(LAYERS, &names, &edges);
    if errors.is_empty() {
        println!("layers: ok, {} crates, exceptions: 0", names.len());
        Ok(names)
    } else {
        Err(errors.join("\n"))
    }
}

fn violations(layers: &[(&str, &[&str])], names: &[String], edges: &[Edge]) -> Vec<String> {
    let mut errors = Vec::new();
    let mut place = BTreeMap::new();
    for (index, (layer, crates)) in layers.iter().enumerate() {
        for name in *crates {
            if place.insert(*name, (index, *layer)).is_some() {
                errors.push(format!("{name} is in more than one layer"));
            }
            if !names.iter().any(|n| n == name) {
                errors.push(format!("{name} is in a layer but not in the workspace"));
            }
        }
    }
    for name in names {
        if !place.contains_key(name.as_str()) {
            errors.push(format!("{name} is in no layer"));
        }
    }
    for Edge { from, to, dev } in edges {
        let (Some(a), Some(b)) = (place.get(from.as_str()), place.get(to.as_str())) else {
            continue;
        };
        if b.0 > a.0 {
            errors.push(format!("{from} ({}) depends on {to} ({}), a later layer", a.1, b.1));
        } else if a.1 == FEATURE && b.1 == FEATURE {
            errors.push(format!("{from} depends on {to}, another feature"));
        } else if b.1 == TESTKIT && a.1 != TESTKIT && !dev {
            errors.push(format!("{from} ships {to}, which is only for tests"));
        }
    }
    errors
}

fn graph() -> Result<(Vec<String>, Vec<Edge>), String> {
    let output = Command::new(env!("CARGO"))
        .args(["metadata", "--format-version", "1", "--no-deps"])
        .output()
        .map_err(|e| e.to_string())?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).into_owned());
    }
    let json: Value = serde_json::from_slice(&output.stdout).map_err(|e| e.to_string())?;
    let packages = json["packages"].as_array().ok_or("no packages in cargo metadata")?;
    let text = |v: &Value| v.as_str().unwrap_or_default().to_owned();
    let names: Vec<String> = packages
        .iter()
        .map(|p| text(&p["name"]))
        .filter(|n| !TOOLS.contains(&n.as_str()))
        .collect();
    let mut edges = Vec::new();
    for package in packages {
        for dependency in package["dependencies"].as_array().into_iter().flatten() {
            edges.push(Edge {
                from: text(&package["name"]),
                to: text(&dependency["name"]),
                dev: dependency["kind"] == "dev",
            });
        }
    }
    Ok((names, edges))
}

fn cargo(args: &[&str]) -> Result<(), String> {
    let status = Command::new(env!("CARGO")).args(args).status().map_err(|e| e.to_string())?;
    if status.success() { Ok(()) } else { Err(format!("failed: cargo {}", args.join(" "))) }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &[(&str, &[&str])] =
        &[("base", &["data"]), ("testkit", &["kit"]), ("feature", &["chat", "calls"])];

    fn run(edges: &[(&str, &str, bool)]) -> Vec<String> {
        let names = ["data", "kit", "chat", "calls"].map(String::from);
        let edges: Vec<Edge> = edges
            .iter()
            .map(|(a, b, dev)| Edge { from: (*a).into(), to: (*b).into(), dev: *dev })
            .collect();
        violations(SAMPLE, &names, &edges)
    }

    #[test]
    fn allows_downward_edges_and_test_kit_in_tests() {
        assert!(run(&[("chat", "data", false), ("chat", "kit", true)]).is_empty());
    }

    #[test]
    fn rejects_each_forbidden_edge() {
        for edge in [("data", "chat", false), ("chat", "calls", false), ("chat", "kit", false)] {
            assert_eq!(run(&[edge]).len(), 1, "{edge:?}");
        }
    }

    #[test]
    fn rejects_a_crate_without_a_layer() {
        assert_eq!(
            violations(SAMPLE, &["new".into()], &[])
                .iter()
                .filter(|e| e.contains("no layer"))
                .count(),
            1
        );
    }
}
