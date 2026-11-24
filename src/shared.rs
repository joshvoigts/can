use crate::fail;
use crate::linux;
use crate::macos;
use optz::Optz;
use std::env;
use std::env::consts;
use std::fs;
use std::path::{Path, PathBuf};
use std::process;
use xdg::BaseDirectories;

/// One item sitting in a trash directory.
///
/// Linux learns everything from the item's `.trashinfo` file. macOS
/// learns the original path from Finder's `.DS_Store` put-back
/// records, which carry no deletion date, so `deletion_date` is always
/// `None` there and `original_path` appears only once Finder has
/// flushed the record to disk.
#[derive(Debug, Clone)]
pub(crate) struct TrashEntry {
  pub name: String,
  pub original_path: Option<String>,
  pub deletion_date: Option<String>,
}

pub fn empty(_optz: &Optz, verbose: bool) {
  match consts::OS {
    "macos" => macos::empty_trash(verbose),
    "linux" => linux::empty_trash(verbose),
    _ => fail!("can: OS not supported"),
  }
}

pub fn list(_optz: &Optz, verbose: bool) {
  let mut entries = get_all_trash_entries();

  // Sort entries by name for consistent output
  entries.sort_by(|a, b| a.name.cmp(&b.name));

  if entries.is_empty() {
    println!("Trash is empty");
    return;
  }

  for entry in entries {
    if !verbose {
      println!("{}", entry.name);
      continue;
    }
    let original =
      entry.original_path.as_deref().unwrap_or("unknown");
    match entry.deletion_date.as_deref() {
      Some(deletion_date) => println!(
        "{} (deleted: {}, original: {})",
        entry.name, deletion_date, original
      ),
      None => println!("{} (original: {})", entry.name, original),
    }
  }
}

pub fn get_all_trash_paths() -> Vec<PathBuf> {
  let mut trash_paths = Vec::new();

  // Always include home trash
  let home_trash = get_home_trash_path();
  trash_paths.push(home_trash);

  if consts::OS == "linux" {
    // Add per-device trash directories
    trash_paths.extend(linux::get_topdir_trash_paths());
  }

  trash_paths
}

/// Every item in every trash this platform knows about.
fn get_all_trash_entries() -> Vec<TrashEntry> {
  let mut entries = Vec::new();

  for trash_path in get_all_trash_paths() {
    entries.extend(trash_entries(&trash_path));
  }

  entries
}

/// The items in a single trash directory, read however that platform
/// records them.
fn trash_entries(trash_path: &Path) -> Vec<TrashEntry> {
  match consts::OS {
    "macos" => macos::get_entries(trash_path),
    "linux" => linux::get_entries(trash_path),
    _ => fail!("can: OS not supported"),
  }
}

pub fn get_home_trash_path() -> PathBuf {
  match consts::OS {
    "macos" => {
      let home = env::var("HOME").unwrap_or_else(|_| {
        fail!("can: HOME not set");
      });
      PathBuf::from(home).join(".Trash")
    }
    "linux" => {
      let xdg = BaseDirectories::new();
      let home = xdg
        .get_data_home()
        .unwrap_or_else(|| fail!("can: Can't find HOME directory"));
      home.join("Trash")
    }
    _ => fail!("can: OS not supported"),
  }
}

pub fn move_files_to_trash(optz: &Optz, verbose: bool) {
  let mut to_delete: Vec<String> = Vec::new();

  // Validate all paths before processing
  for arg in &optz.rest {
    let path = Path::new(&arg);

    if !path.exists() {
      fail!("can: {}: No such file or directory", arg);
    }

    // Canonicalize to resolve symlinks and relative components
    match fs::canonicalize(path) {
      Ok(abs_path) => to_delete.push(abs_path.display().to_string()),
      Err(e) => fail!("can: {}: Canonicalize failed: {}", arg, e),
    }
  }

  // Early exit if no valid files to delete
  if to_delete.is_empty() {
    if verbose {
      println!("No valid files to delete");
    }
    process::exit(0);
  }

  match consts::OS {
    "macos" => {
      macos::move_file_to_trash(&to_delete);
    }
    "linux" => {
      linux::move_file_to_trash(&to_delete);
    }
    _ => fail!("can: OS not supported"),
  }

  if verbose {
    for arg in &optz.rest {
      println!("{}", arg);
    }
  }

  process::exit(0);
}
