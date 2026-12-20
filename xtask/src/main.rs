use std::path::Path;
use std::process::{Command, Stdio};

/// Run a cargo plugin subcommand, returning true on success.
/// A missing plugin fails the gate: skipping it would let a host without
/// the plugin report a clean run.
fn run_plugin(root: &Path, name: &str, args: &[&str]) -> bool {
  let installed = Command::new("cargo")
    .args([name, "--version"])
    .current_dir(root)
    .stdout(Stdio::null())
    .stderr(Stdio::null())
    .status()
    .expect("failed to run cargo")
    .success();
  if !installed {
    eprintln!(
      "cargo {name} is required; install it with cargo install cargo-{name} --locked"
    );
    return false;
  }

  let mut cmd = Command::new("cargo");
  cmd.arg(name);
  cmd.args(args);
  cmd.current_dir(root);
  cmd.status().expect("failed to run cargo").success()
}

fn main() {
  let root = Path::new(env!("CARGO_MANIFEST_DIR"))
    .parent()
    .expect("xtask lives at the workspace root's child");
  let mut failed = jlint::lint(root).errors > 0;

  if !run_plugin(
    root,
    "clippy",
    &[
      "--workspace",
      "--all-targets",
      "--all-features",
      "--",
      "-D",
      "clippy::all",
    ],
  ) {
    failed = true;
  }
  if !run_plugin(
    root,
    "deny",
    &["--workspace", "--locked", "check", "--hide-inclusion-graph"],
  ) {
    failed = true;
  }

  if failed {
    std::process::exit(1);
  }
}
