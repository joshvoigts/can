use optz::{Opt, Optz};
use shared::*;
use std::env;
use std::env::consts;
use std::process;

mod dsstore;
mod fail;
mod linux;
mod macos;
mod shared;

fn main() {
  let optz = Optz::from_args("can", env::args().collect())
    .option(
      Opt::flag("verbose")
        .short("-v")
        .description("Run verbosely"),
    )
    .option(
      Opt::flag("list")
        .short("-l")
        .description("List trash contents"),
    )
    .option(
      Opt::flag("restore")
        .short("-r")
        .description("Put back the named items"),
    )
    .option(
      Opt::flag("undo")
        .short("-u")
        .description("Put back the most recent items"),
    )
    .option(Opt::flag("empty").short("-E").description("Empty trash"))
    .option(
      Opt::flag("purge")
        .short("-P")
        .description("Empty trash and forget it (macOS)"),
    )
    .parse()
    .unwrap();

  let verbose = match optz.get::<bool>("verbose") {
    Ok(Some(v)) => v,
    Ok(None) => false,
    Err(_) => false,
  };

  if optz.has("list").unwrap_or(false) {
    list(&optz, verbose);
    process::exit(0);
  }

  let emptying = optz.has("empty").unwrap_or(false);
  let purging = optz.has("purge").unwrap_or(false);
  let restoring = optz.has("restore").unwrap_or(false);
  let undoing = optz.has("undo").unwrap_or(false);

  // Purging empties the trash itself, so it replaces emptying rather
  // than following it. Both act on the whole trash, so a name or a
  // restore flag alongside them is a mistake, not something to ignore.
  if emptying || purging {
    let action = if purging { "--purge" } else { "--empty" };
    if restoring || undoing || !optz.rest.is_empty() {
      fail!("can: {} takes no names or other actions", action);
    }
    if purging {
      purge(&optz, verbose);
    } else {
      empty(&optz, verbose);
    }
    process::exit(0);
  }

  if restoring && undoing {
    fail!("can: --restore and --undo do different things");
  }

  if restoring {
    restore(&optz.rest, verbose);
    process::exit(0);
  }

  if undoing {
    if !optz.rest.is_empty() {
      fail!("can: --undo takes no names (did you mean --restore?)");
    }
    undo(verbose);
    process::exit(0);
  }

  // Get file arguments (non-option arguments)
  if !optz.rest.is_empty() {
    move_files_to_trash(&optz, verbose);
  } else {
    help(&optz);
  }
}

fn help(optz: &Optz) {
  println!("Usage: can [options] file ...");
  for opt in &optz.options {
    let short_str = opt.short.as_deref().unwrap_or("");
    println!(
      "  {}, {:<10} {}",
      short_str,
      opt.long,
      opt.description.as_deref().unwrap_or("")
    )
  }
  if consts::OS == "macos" {
    println!();
    println!(
      "On macOS this only sees ~/.Trash. Items trashed from another \
       volume live in that volume's trash, out of reach of --list, \
       --restore, --undo and --purge."
    );
  }
}
