use crate::dsstore;
use crate::fail;
use crate::shared::TrashEntry;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::process;
use std::process::Command;
use std::str::from_utf8;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// The items in a single trash directory: `~/.Trash` itself (unlike
/// Linux, macOS keeps no `files`/`info` split), enriched with the
/// put-back records Finder left behind when it trashed them.
pub fn get_entries(trash_path: &Path) -> Vec<TrashEntry> {
  let store_path = trash_path.join(".DS_Store");
  let put_back = dsstore::put_back_records(&store_path);
  let written =
    fs::metadata(&store_path).and_then(|m| m.modified()).ok();
  let mut entries = Vec::new();

  let dir_entries = match fs::read_dir(trash_path) {
    Ok(dir_entries) => dir_entries,
    Err(_) => return entries,
  };

  for dir_entry in dir_entries.flatten() {
    let name = dir_entry.file_name().to_string_lossy().to_string();
    if name == ".DS_Store" {
      continue;
    }
    let trashed_at = dir_entry
      .metadata()
      .ok()
      .and_then(|metadata| trashed_at(&metadata));
    // Records outlive their items, so a name that was trashed before
    // can still carry an older record pointing somewhere else. Only
    // believe one if Finder has written the store since this item was
    // trashed.
    let original_path = if could_know(written, trashed_at) {
      put_back.get(&name).and_then(|record| record.path(&name))
    } else {
      None
    };
    entries.push(TrashEntry {
      name,
      path: dir_entry.path(),
      info_path: None,
      original_path,
      deletion_date: None,
      trashed_at,
    });
  }

  entries
}

/// Whether a store last written at `written` could know about an item
/// trashed at `trashed_at`. Unknown timestamps are trusted, since
/// that's the only guess that doesn't throw away good records.
fn could_know(
  written: Option<SystemTime>,
  trashed_at: Option<SystemTime>,
) -> bool {
  match (written, trashed_at) {
    (Some(written), Some(trashed_at)) => written >= trashed_at,
    _ => true,
  }
}

/// When Finder moved the item into the trash. It records no deletion
/// date anywhere, but moving an item updates its inode's change time,
/// so that is the move.
fn trashed_at(metadata: &fs::Metadata) -> Option<SystemTime> {
  let secs = u64::try_from(metadata.ctime()).ok()?;
  let nanos = u32::try_from(metadata.ctime_nsec()).ok()?;
  UNIX_EPOCH.checked_add(Duration::new(secs, nanos))
}

/// The system trash command, added in macOS 15. It goes through the
/// same path as `FileManager.trashItem`, which records where the item
/// came from so Finder's "Put Back" works — but only for the first
/// item of a batch, so it gets fed one path at a time.
const TRASH_BIN: &str = "/usr/bin/trash";

pub fn move_file_to_trash(files: &[String]) {
  if !Path::new(TRASH_BIN).exists() {
    fail!(
      "can: {} is missing; can needs macOS 15 or later",
      TRASH_BIN
    );
  }

  for file in files {
    trash_with_command(file);
  }
}

fn trash_with_command(file: &str) {
  let output = match Command::new(TRASH_BIN).arg(file).output() {
    Ok(output) => output,
    Err(e) => fail!("can: Failed to trash {}: {}", file, e),
  };

  if output.status.success() {
    return;
  }

  let stderr = from_utf8(&output.stderr).unwrap_or("").trim();
  if stderr.is_empty() {
    fail!("can: Failed to trash {}", file);
  }
  fail!("can: Failed to trash {}: {}", file, stderr);
}

/// Empty the trash.
///
/// Finder is asked first: it empties every trash on the machine, not
/// just this one, copes with locked files, and keeps its own state
/// straight. Nothing user-supplied goes into that script, so the
/// quoting hazards of trashing don't apply. If Finder can't be asked —
/// no automation permission, or it failed — the contents are removed
/// here instead.
/// Empty the trash.
///
/// Finder does the emptying: it clears every volume's trash, not just
/// this one, and copes with locked files. It also owns
/// `~/.Trash/.DS_Store`, so the store is only removed afterwards when
/// the trash really is empty — records for items that survived would
/// be lost otherwise — and even then it is best-effort, since Finder
/// can write its cached copy back.
pub fn empty_trash(trash_path: &Path, verbose: bool) {
  let as_cmd = "tell application \"Finder\" to empty trash";
  if run_applescript(as_cmd.to_string()).is_err() {
    return;
  }

  let store = trash_path.join(".DS_Store");
  if holds_only_the_store(trash_path) && store.exists() {
    if let Err(e) = fs::remove_file(&store) {
      if verbose {
        eprintln!(
          "Warning: Failed to remove {}: {}",
          store.display(),
          e
        );
      }
    }
  }

  if verbose {
    println!("Trash emptied");
  }
}

/// Whether the trash holds nothing but its own store, so removing the
/// store cannot cost a record for an item that is still there.
fn holds_only_the_store(trash_path: &Path) -> bool {
  let Ok(entries) = fs::read_dir(trash_path) else {
    return false;
  };

  entries
    .flatten()
    .all(|entry| entry.file_name().to_str() == Some(".DS_Store"))
}

fn run_applescript(as_cmd: String) -> Result<String, String> {
  let output = Command::new("osascript")
    .args(["-e", &as_cmd])
    .output()
    .map_err(|e| e.to_string())?;

  if !output.status.success() {
    let stderr = from_utf8(&output.stderr).unwrap_or("").trim();
    return Err(stderr.to_string());
  }

  Ok(from_utf8(&output.stdout).unwrap_or("").to_owned())
}

#[cfg(test)]
mod tests {
  use super::*;

  fn at(secs: u64) -> Option<SystemTime> {
    Some(UNIX_EPOCH + Duration::from_secs(secs))
  }

  #[test]
  fn a_store_written_before_the_trash_cannot_know_it() {
    assert!(!could_know(at(10), at(20)));
  }

  #[test]
  fn a_store_written_after_the_trash_may_know_it() {
    assert!(could_know(at(20), at(10)));
    assert!(could_know(at(20), at(20)));
  }

  #[test]
  fn unknown_timestamps_are_trusted() {
    assert!(could_know(None, at(10)));
    assert!(could_know(at(10), None));
    assert!(could_know(None, None));
  }

  #[test]
  fn a_trash_holding_only_the_store_can_lose_it() {
    let dir = std::env::temp_dir()
      .join(format!("can-store-only-{}", process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join(".DS_Store"), "z").unwrap();

    assert!(holds_only_the_store(&dir));
    fs::remove_dir_all(&dir).unwrap();
  }

  #[test]
  fn a_trash_still_holding_an_item_keeps_the_store() {
    let dir = std::env::temp_dir()
      .join(format!("can-store-item-{}", process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join(".DS_Store"), "z").unwrap();
    fs::write(dir.join("a.txt"), "x").unwrap();

    assert!(!holds_only_the_store(&dir));
    fs::remove_dir_all(&dir).unwrap();
  }

  #[test]
  fn a_missing_trash_does_not_look_empty() {
    let dir = std::env::temp_dir()
      .join(format!("can-store-missing-{}", process::id()));
    let _ = fs::remove_dir_all(&dir);

    assert!(!holds_only_the_store(&dir));
  }
}
