use crate::dsstore;
use crate::fail;
use crate::shared::TrashEntry;
use std::fs;
use std::io::{self, ErrorKind};
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::process;
use std::process::{Command, Stdio};
use std::str::from_utf8;
use std::thread;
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

/// When Finder moved the item into the trash, as best we can tell.
///
/// Finder records no deletion date anywhere, but moving an item
/// updates its inode's change time, so that is the move. It is only a
/// proxy: any later metadata change (a permissions tweak, a new
/// extended attribute) moves the change time forward too, which can
/// make the item look newer than the `.DS_Store` record that describes
/// it and send `--list`/`--restore` to `unknown`.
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
/// Finder does the emptying: it clears every volume's trash, not just
/// this one, and copes with locked files.
///
/// It also owns `~/.Trash/.DS_Store`, and the store is deliberately
/// left alone. Deleting it doesn't stick: Finder holds it in memory
/// and writes its copy back on its next UI event, so the records would
/// return. They are also harmless — `get_entries` only trusts a record
/// written since the item was trashed, and the items they describe are
/// gone.
pub fn empty_trash(verbose: bool) {
  let as_cmd = "tell application \"Finder\" to empty trash";
  if let Err(e) = run_applescript(as_cmd.to_string()) {
    fail!("can: Failed to empty the trash: {}", e);
  }

  if verbose {
    println!("Trash emptied");
  }
}

/// Empty the trash and then remove the put-back store for good, so the
/// names and original folders of everything trashed stop being
/// recorded.
///
/// The store can't simply be deleted: Finder keeps it in memory and
/// writes its copy back on its next UI event, which is why emptying on
/// its own leaves it alone. So Finder is quit first, and the store is
/// removed only once it is gone — that way a flush on the way out
/// can't undo the removal. launchd starts Finder again on its own, and
/// the store it builds then is empty.
pub fn purge(trash_path: &Path, verbose: bool) {
  empty_trash(verbose);

  // Finder says it emptied the trash even when something in it
  // survives — locked, or owned by someone else — and that item's
  // record is the only copy of where it came from.
  match has_items(trash_path) {
    Ok(false) => {}
    Ok(true) => fail!(
      "can: Trash still has items; kept the records of where they \
       came from"
    ),
    Err(e) => fail!(
      "can: Could not read the trash, so kept its records: {}",
      e
    ),
  }

  stop_finder();

  let store = trash_path.join(".DS_Store");
  if !store.exists() {
    if verbose {
      println!("No put-back records to remove");
    }
    return;
  }

  if let Err(e) = fs::remove_file(&store) {
    fail!("can: Failed to remove {}: {}", store.display(), e);
  }

  if verbose {
    println!("Removed {}", store.display());
  }
}

/// Whether the trash holds anything besides its own store, so that
/// removing the store could cost a record for an item still there.
///
/// A trash that isn't there holds nothing; any other read failure is
/// an error, not an empty trash, so the caller can keep the records.
fn has_items(trash_path: &Path) -> io::Result<bool> {
  match fs::read_dir(trash_path) {
    Ok(entries) => Ok(
      entries
        .flatten()
        .any(|entry| entry.file_name().to_str() != Some(".DS_Store")),
    ),
    Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
    Err(e) => Err(e),
  }
}

/// Quit Finder and wait for it to be gone. Nothing has to start it
/// again: launchd keeps it alive.
fn stop_finder() {
  if !finder_running() {
    return;
  }

  // A failure here means Finder left on its own, which is the state we
  // were after anyway.
  let _ = Command::new("killall").arg("Finder").status();

  for _ in 0..50 {
    if !finder_running() {
      return;
    }
    thread::sleep(Duration::from_millis(100));
  }

  fail!("can: Finder did not quit; nothing was removed");
}

fn finder_running() -> bool {
  Command::new("killall")
    .args(["-0", "Finder"])
    .stdout(Stdio::null())
    .stderr(Stdio::null())
    .status()
    .map(|status| status.success())
    .unwrap_or(false)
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
  use std::path::PathBuf;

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

  fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
      "can-{}-{}",
      tag,
      process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
  }

  #[test]
  fn a_store_on_its_own_is_not_an_item() {
    let dir = temp_dir("store-only");
    fs::write(dir.join(".DS_Store"), "z").unwrap();

    assert!(!has_items(&dir).unwrap());
    fs::remove_dir_all(&dir).unwrap();
  }

  #[test]
  fn anything_beside_the_store_is_an_item() {
    let dir = temp_dir("store-item");
    fs::write(dir.join(".DS_Store"), "z").unwrap();
    fs::write(dir.join("a.txt"), "x").unwrap();

    assert!(has_items(&dir).unwrap());
    fs::remove_dir_all(&dir).unwrap();
  }

  #[test]
  fn a_missing_trash_holds_no_items() {
    let dir = std::env::temp_dir()
      .join(format!("can-store-missing-{}", process::id()));
    let _ = fs::remove_dir_all(&dir);

    assert!(!has_items(&dir).unwrap());
  }

  #[test]
  fn an_unreadable_trash_is_an_error_not_an_empty_one() {
    use std::fs::Permissions;
    use std::os::unix::fs::PermissionsExt;

    // Root can read anything, so there is no error to test for.
    if unsafe { libc::geteuid() } == 0 {
      return;
    }

    let dir = temp_dir("unreadable");
    fs::set_permissions(&dir, Permissions::from_mode(0o000)).unwrap();

    let result = has_items(&dir);

    fs::set_permissions(&dir, Permissions::from_mode(0o700)).unwrap();
    fs::remove_dir_all(&dir).unwrap();

    assert!(result.is_err());
  }
}
