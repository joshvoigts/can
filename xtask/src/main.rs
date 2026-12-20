use std::path::Path;
use std::process::Command;

/// Run a cargo plugin subcommand, returning true on success.
/// If the plugin binary is not installed, print a notice and skip so the
/// gate still takes effect on hosts where the plugin is present.
fn run_plugin(name: &str, args: &[&str]) -> bool {
  let installed = Command::new("cargo")
    .args([name, "--version"])
    .status()
    .expect("failed to run cargo")
    .success();
  if !installed {
    eprintln!(
      "cargo {name} not installed; skipping (cargo install cargo-{name} --locked)"
    );
    return true;
  }

  let mut cmd = Command::new("cargo");
  cmd.arg(name);
  for a in args {
    cmd.arg(a);
  }
  cmd.status().expect("failed to run cargo").success()
}

fn main() {
  let mut failed = jlint::lint(Path::new(".")).errors > 0;

  if !run_plugin(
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
    "deny",
    &["--workspace", "--locked", "check", "--hide-inclusion-graph"],
  ) {
    failed = true;
  }

  if failed {
    std::process::exit(1);
  }
}
