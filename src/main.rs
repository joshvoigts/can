use optz::{Opt, Optz};
use shared::*;
use std::env;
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

  if optz.has("empty").unwrap_or(false) {
    empty(&optz, verbose);
    process::exit(0);
  }

  let restoring = optz.has("restore").unwrap_or(false);
  let undoing = optz.has("undo").unwrap_or(false);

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
}
