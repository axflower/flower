//! Isolation guard. The scenario harness must never become part of the
//! product build, the product test targets, or a release package.

use std::path::{Path, PathBuf};

pub fn repo_root() -> PathBuf {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    match manifest.parent() {
        Some(parent) => parent.to_path_buf(),
        None => PathBuf::from(".."),
    }
}

/// Tokens that would mean the harness leaked into the product.
const FORBIDDEN: &[&str] = &[
    "flower-quality",
    "flower_quality",
    "flower-sim",
    "flower_sim",
    "quality/corpora",
    "quality/src",
];

pub fn check() -> Vec<String> {
    let root = repo_root();
    let mut problems = Vec::new();

    for relative in [
        "Cargo.toml",
        "build.rs",
        "scripts/package.py",
        "scripts/installer.py",
    ] {
        let path = root.join(relative);
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                for token in FORBIDDEN {
                    if text.contains(token) {
                        problems.push(format!("{relative} references {token:?}"));
                    }
                }
            }
            Err(error) => problems.push(format!("cannot read {relative}: {error}")),
        }
    }

    // Product sources and product tests must not know the harness exists.
    for directory in ["src", "tests"] {
        let path = root.join(directory);
        if let Err(error) = scan_directory(&path, &mut problems) {
            problems.push(format!("cannot scan {directory}: {error}"));
        }
    }

    match std::fs::read_to_string(root.join("quality/Cargo.toml")) {
        Ok(text) => {
            if !text.contains("[workspace]") {
                let message = "quality/Cargo.toml must declare its own [workspace] so the product build never adopts it";
                problems.push(message.to_string());
            }
        }
        Err(error) => problems.push(format!("cannot read quality/Cargo.toml: {error}")),
    }

    match std::fs::read_to_string(root.join(".gitignore")) {
        Ok(text) => {
            if !text.contains("/quality/target/") {
                problems.push(".gitignore must ignore /quality/target/".to_string());
            }
        }
        Err(error) => problems.push(format!("cannot read .gitignore: {error}")),
    }

    problems
}

fn scan_directory(path: &Path, problems: &mut Vec<String>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(path)? {
        let entry = entry?;
        let entry_path = entry.path();
        if entry_path.is_dir() {
            scan_directory(&entry_path, problems)?;
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if !(name.ends_with(".rs") || name.ends_with(".toml")) {
            continue;
        }
        let text = std::fs::read_to_string(&entry_path)?;
        for token in FORBIDDEN {
            if text.contains(token) {
                let location = entry_path.display();
                problems.push(format!("{location} references {token:?}"));
            }
        }
    }
    Ok(())
}
