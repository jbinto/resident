//! Stamp the binary with the commit it was built from, so every answer can say which engine
//! produced it. Outside a git checkout (a source tarball) the commit is "unknown".

use std::process::Command;

fn git(args: &[&str]) -> Option<String> {
    let output = Command::new("git").args(args).output().ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn main() {
    let commit = git(&["rev-parse", "HEAD"]).unwrap_or_else(|| "unknown".to_owned());
    // Tracked changes only: an untracked scratch file does not change what was compiled.
    let dirty = git(&["status", "--porcelain", "--untracked-files=no"])
        .map(|status| !status.is_empty())
        .unwrap_or(false);
    println!("cargo:rustc-env=RESIDENT_COMMIT={commit}");
    println!("cargo:rustc-env=RESIDENT_DIRTY={dirty}");
    // Re-run when HEAD moves (commit, checkout), the index changes, or a source file is edited (so
    // the dirty flag follows); `--git-path` resolves the git files inside a linked worktree.
    for path in ["HEAD", "index", "logs/HEAD"] {
        if let Some(path) = git(&["rev-parse", "--git-path", path]) {
            println!("cargo:rerun-if-changed={path}");
        }
    }
    for path in [
        "build.rs",
        "src",
        "../core/src",
        "Cargo.toml",
        "../core/Cargo.toml",
    ] {
        println!("cargo:rerun-if-changed={path}");
    }
}
