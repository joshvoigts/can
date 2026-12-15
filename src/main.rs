use clap::{Arg, ArgAction, ArgGroup, Command};
use shared::*;
use std::env::consts;
use std::ffi::OsString;
use std::process;

mod dsstore;
mod fail;
mod linux;
mod macos;
mod shared;

/// Shown after the help on macOS, where the home trash is all `can`
/// can see. Wrapped by hand: clap only wraps when built with
/// `wrap_help`, which we leave off to keep the dependency small.
const MACOS_NOTE: &str = concat!(
  "On macOS this only sees ~/.Trash. Items trashed from another ",
  "volume live in\n",
  "that volume's trash, out of reach of --list, --restore, ",
  "--undo and --purge.",
);

fn main() {
  let matches = command().get_matches();

  let verbose = matches.get_flag("verbose");
  let files: Vec<OsString> = matches
    .get_many::<OsString>("files")
    .map(|values| values.cloned().collect())
    .unwrap_or_default();

  // The `action` group lets clap allow one action flag at a time, and
  // every action but `--restore` rejects file names, so the order
  // below never has to break a tie between what the user asked for.
  if matches.get_flag("list") {
    list(verbose);
  } else if matches.get_flag("purge") {
    purge(verbose);
  } else if matches.get_flag("empty") {
    empty(verbose);
  } else if matches.get_flag("restore") {
    restore(&files, verbose);
  } else if matches.get_flag("undo") {
    if !files.is_empty() {
      crate::fail!(
        "can: --undo takes no names (did you mean --restore?)"
      );
    }
    undo(verbose);
  } else if !files.is_empty() {
    move_files_to_trash(&files, verbose);
  } else {
    let _ = command().print_help();
  }
}

fn command() -> Command {
  let command = Command::new("can")
    .version(env!("CARGO_PKG_VERSION"))
    .about("Move files to the trash")
    .group(
      ArgGroup::new("action")
        .args(["list", "restore", "undo", "empty", "purge"]),
    )
    .arg(
      Arg::new("verbose")
        .short('v')
        .long("verbose")
        .action(ArgAction::SetTrue)
        .help("Run verbosely"),
    )
    .arg(
      Arg::new("list")
        .short('l')
        .long("list")
        .action(ArgAction::SetTrue)
        .conflicts_with("files")
        .help("List trash contents"),
    )
    .arg(
      Arg::new("restore")
        .short('r')
        .long("restore")
        .action(ArgAction::SetTrue)
        .help("Put back the named items"),
    )
    .arg(
      Arg::new("undo")
        .short('u')
        .long("undo")
        .action(ArgAction::SetTrue)
        .conflicts_with("files")
        .help("Put back the most recent items"),
    )
    .arg(
      Arg::new("empty")
        .short('E')
        .long("empty")
        .action(ArgAction::SetTrue)
        .conflicts_with("files")
        .help("Empty trash"),
    )
    .arg(
      Arg::new("purge")
        .short('P')
        .long("purge")
        .action(ArgAction::SetTrue)
        .conflicts_with("files")
        .help("Empty trash and forget it (macOS)"),
    )
    .arg(
      Arg::new("files")
        .value_name("file")
        .num_args(0..)
        .action(ArgAction::Append)
        // Names arrive as raw bytes rather than as `String`: a file
        // whose name is not valid UTF-8 is still a file the user can
        // ask to trash, and the `String` parser would refuse the
        // argument before `can` ever saw it.
        .value_parser(clap::value_parser!(OsString))
        .help("Files to move to the trash"),
    );

  if consts::OS == "macos" {
    command.after_help(MACOS_NOTE)
  } else {
    command
  }
}

#[cfg(test)]
mod tests {
  use super::command;
  use clap::error::ErrorKind;
  use clap::{ArgMatches, Error};
  use std::ffi::OsStr;
  use std::ffi::OsString;

  fn parse(args: &[&str]) -> Result<ArgMatches, Error> {
    command().try_get_matches_from(args)
  }

  fn files(matches: &ArgMatches) -> Vec<&OsStr> {
    matches
      .get_many::<OsString>("files")
      .map(|values| values.map(OsStr::new).collect())
      .unwrap_or_default()
  }

  #[test]
  fn short_flags_cluster() {
    let matches = parse(&["can", "-vl"]).unwrap();
    assert!(matches.get_flag("verbose"));
    assert!(matches.get_flag("list"));
  }

  #[test]
  fn names_collect_in_order() {
    let matches = parse(&["can", "a", "b"]).unwrap();
    assert_eq!(files(&matches), [OsStr::new("a"), OsStr::new("b")]);
  }

  #[test]
  fn a_name_that_is_not_utf8_still_arrives() {
    use std::os::unix::ffi::OsStrExt;

    let raw = OsStr::from_bytes(b"caf\xe9\xff.txt");
    // Parsed straight from the bytes, the way the shell hands them
    // over: `parse` takes `&str` and could not carry them.
    let matches = command()
      .try_get_matches_from([OsStr::new("can"), raw])
      .unwrap();

    assert_eq!(files(&matches), [raw]);
  }

  #[test]
  fn no_names_leaves_files_empty() {
    let matches = parse(&["can", "-v"]).unwrap();
    assert!(files(&matches).is_empty());
  }

  #[test]
  fn double_dash_takes_dash_names() {
    let matches = parse(&["can", "--", "-weird-name"]).unwrap();
    assert_eq!(files(&matches), ["-weird-name"]);
  }

  #[test]
  fn restore_takes_names() {
    let matches = parse(&["can", "--restore", "name"]).unwrap();
    assert!(matches.get_flag("restore"));
    assert_eq!(files(&matches), ["name"]);
  }

  #[test]
  fn actions_are_exclusive() {
    let pairs = [
      ["--list", "--restore"],
      ["--restore", "--undo"],
      ["--empty", "--purge"],
      ["--purge", "--list"],
    ];
    for pair in pairs {
      let error = parse(&["can", pair[0], pair[1]]).unwrap_err();
      assert_eq!(error.kind(), ErrorKind::ArgumentConflict);
    }
  }

  #[test]
  fn only_restore_takes_names() {
    for flag in ["--list", "--undo", "--empty", "--purge"] {
      let error = parse(&["can", flag, "name"]).unwrap_err();
      assert_eq!(error.kind(), ErrorKind::ArgumentConflict);
    }
  }

  #[test]
  fn help_and_version_are_answered() {
    assert_eq!(
      parse(&["can", "--help"]).unwrap_err().kind(),
      ErrorKind::DisplayHelp
    );
    assert_eq!(
      parse(&["can", "--version"]).unwrap_err().kind(),
      ErrorKind::DisplayVersion
    );
  }
}
