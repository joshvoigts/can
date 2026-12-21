use crate::dsstore;
use crate::fail;
use crate::shared::Outcome;
use crate::shared::TrashEntry;
#[cfg(target_os = "macos")]
use objc2::rc::{autoreleasepool, Retained};
#[cfg(target_os = "macos")]
use objc2_foundation::{NSFileManager, NSURL};
use std::env;
use std::ffi::OsStr;
use std::fs;
use std::io::{self, ErrorKind};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process;
use std::process::{Command, Stdio};
use std::str::from_utf8;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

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
    let trashed_at = trashed_at(&dir_entry.path());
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
/// Finder records no deletion date anywhere, but the filesystem keeps
/// the "date added" its Trash window shows: the time the item was
/// created or renamed into its directory, which the move to the trash
/// sets. Failing that, moving an item updates its inode's change time,
/// so that is the move. The change time is only a proxy: any later
/// metadata change (a permissions tweak, a new extended attribute)
/// moves it forward too, which can make the item look newer than the
/// `.DS_Store` record that describes it and send `--list`/`--restore`
/// to `unknown`.
fn trashed_at(path: &Path) -> Option<SystemTime> {
  added_at(path).or_else(|| {
    let metadata = fs::symlink_metadata(path).ok()?;
    changed_at(&metadata)
  })
}

/// When the item was added to the directory it sits in, which for an
/// item in the trash is when it was trashed.
///
/// `stat` carries no such field, so it takes a `getattrlist` call, and
/// only filesystems that record one answer. Symlinks are not followed,
/// since it is the link that was trashed, not whatever it points at.
#[cfg(target_os = "macos")]
fn added_at(path: &Path) -> Option<SystemTime> {
  use std::ffi::CString;
  use std::os::unix::ffi::OsStrExt;

  let path = CString::new(path.as_os_str().as_bytes()).ok()?;
  let mut request = libc::attrlist {
    bitmapcount: libc::ATTR_BIT_MAP_COUNT,
    reserved: 0,
    commonattr: libc::ATTR_CMN_ADDEDTIME,
    volattr: 0,
    dirattr: 0,
    fileattr: 0,
    forkattr: 0,
  };

  // getattrlist packs its reply with the length up front and the
  // fields four-byte aligned, so a `timespec` does not land where
  // `libc::timespec` would put it.
  #[repr(C, packed(4))]
  struct Reply {
    length: u32,
    added: libc::timespec,
  }

  let mut reply = Reply {
    length: 0,
    added: libc::timespec {
      tv_sec: 0,
      tv_nsec: 0,
    },
  };
  let size = size_of::<Reply>();
  // SAFETY: `path` is a valid NUL-terminated string, `request` and
  // `reply` are live and sized as the call is told they are.
  let listed = unsafe {
    libc::getattrlist(
      path.as_ptr(),
      (&raw mut request).cast(),
      (&raw mut reply).cast(),
      size,
      libc::FSOPT_NOFOLLOW,
    )
  };

  // A filesystem that keeps no added time reports only the length,
  // leaving the caller to fall back to the change time.
  if listed != 0 || reply.length as usize != size {
    return None;
  }
  let added = reply.added;
  let secs = u64::try_from(added.tv_sec).ok()?;
  let nanos = u32::try_from(added.tv_nsec).ok()?;
  UNIX_EPOCH.checked_add(Duration::new(secs, nanos))
}

#[cfg(not(target_os = "macos"))]
fn added_at(_path: &Path) -> Option<SystemTime> {
  None
}

/// The inode's change time: when its metadata last changed.
fn changed_at(metadata: &fs::Metadata) -> Option<SystemTime> {
  let secs = u64::try_from(metadata.ctime()).ok()?;
  let nanos = u32::try_from(metadata.ctime_nsec()).ok()?;
  UNIX_EPOCH.checked_add(Duration::new(secs, nanos))
}

/// Move the batch to the trash through `NSFileManager`, one item at a
/// time.
///
/// `trashItemAtURL` is the call behind `/usr/bin/trash`: items land
/// in their own volume's trash and the first item of a batch gets the
/// put-back record Finder's "Put Back" needs. That record is the
/// platform's limit — `trashItemAtURL` keeps a record for only the
/// first item it sees per process — so `--undo` still refuses a batch
/// whose items can't all be placed. What the call gives back is a
/// per-item answer: a failure carries the reason to quote, so there
/// is no command to spawn, no stderr to read and no filesystem to
/// probe to learn what became of each item.
///
/// The one thing it refuses is an item in a File Provider's folder,
/// which Finder can move. Those are handed to Finder instead.
pub fn move_file_to_trash(files: &[PathBuf]) -> Vec<Outcome> {
  let home = canonical_home();
  let mut outcomes = Vec::with_capacity(files.len());
  let mut cloud = Vec::new();

  for (index, file) in files.iter().enumerate() {
    match trash_item(file) {
      Ok(()) => outcomes.push(Outcome::Trashed),
      Err(reason) => {
        let in_provider = home
          .as_deref()
          .is_some_and(|home| in_file_provider_domain(file, home));
        if in_provider {
          cloud.push((index, reason.clone()));
        }
        outcomes.push(Outcome::Failed(reason));
      }
    }
  }

  if cloud.is_empty() {
    return outcomes;
  }

  // Finder can fail partway, having trashed some of them already, so
  // its error only explains what is still in place. When it reports no
  // error, an item it left behind keeps the reason the system call
  // gave.
  let paths: Vec<PathBuf> = cloud
    .iter()
    .map(|&(index, _)| files[index].clone())
    .collect();
  let finder_error = trash_with_finder(&paths).err();

  for (index, reason) in cloud {
    outcomes[index] = if still_there(&files[index]) {
      Outcome::Failed(finder_error.clone().unwrap_or(reason))
    } else {
      Outcome::Trashed
    };
  }

  outcomes
}

/// Move one item to the trash, or say why it would not go.
///
/// Each call gets its own autorelease pool so the URL and the error
/// it may return are freed straight away rather than at the end of a
/// long batch.
#[cfg(target_os = "macos")]
fn trash_item(file: &Path) -> Result<(), String> {
  autoreleasepool(|_| {
    let url = file_url(file)?;
    NSFileManager::defaultManager()
      .trashItemAtURL_resultingItemURL_error(&url, None)
      .map_err(|error| error.localizedDescription().to_string())
  })
}

#[cfg(not(target_os = "macos"))]
fn trash_item(_file: &Path) -> Result<(), String> {
  Err("not macOS".to_string())
}

/// A file URL for `path`, built from the file system's own bytes
/// rather than from text, so a name that is not valid UTF-8 still
/// names the file it is.
#[cfg(target_os = "macos")]
fn file_url(path: &Path) -> Result<Retained<NSURL>, String> {
  use std::ffi::CString;
  use std::os::unix::ffi::OsStrExt;
  use std::ptr::NonNull;

  let bytes = CString::new(path.as_os_str().as_bytes())
    .map_err(|_| "the path holds a NUL byte".to_string())?;
  let ptr = NonNull::new(bytes.as_ptr().cast_mut())
    .expect("a CString's pointer is never null");
  // SAFETY: `bytes` is NUL-terminated and outlives the call, and the
  // URL copies the path rather than borrowing it.
  Ok(unsafe {
    NSURL::fileURLWithFileSystemRepresentation_isDirectory_relativeToURL(
      ptr, false, None,
    )
  })
}

/// The home directory as canonical paths see it: the paths to trash
/// are canonical, so a home reached through a symlink would never
/// match otherwise, and the miss would be silent.
fn canonical_home() -> Option<PathBuf> {
  let home = env::var_os("HOME")?;
  let given = Path::new(&home).to_path_buf();
  Some(fs::canonicalize(&given).unwrap_or(given))
}

/// Whether the item is still where it was: a trashed item is gone
/// from there, and a dangling symlink still counts as there.
fn still_there(path: &Path) -> bool {
  match fs::symlink_metadata(path) {
    Ok(_) => true,
    Err(e) => e.kind() != ErrorKind::NotFound,
  }
}

/// Whether `path` sits inside a File Provider's folder, the place
/// macOS hands items to a File Provider extension. `NSFileManager`
/// refuses to trash those with a permission error, while Finder moves
/// them to `~/.Trash` and records where they came from.
///
/// A provider's own folder is excluded: trashing one of those through
/// Finder would remove the whole provider rather than an item in it.
/// Cloud services nest a folder of their own under `CloudStorage`, so
/// a provider is a level down and an item two; iCloud Drive's folder
/// *is* the provider, so its items are one level down.
fn in_file_provider_domain(path: &Path, home: &Path) -> bool {
  let library = home.join("Library");
  let cloud_storage = library.join("CloudStorage");
  let icloud =
    library.join("Mobile Documents").join("com~apple~CloudDocs");

  let inside = |root: &Path, depth: usize| {
    path
      .strip_prefix(root)
      .is_ok_and(|within| within.components().count() >= depth)
  };

  inside(&cloud_storage, 2) || inside(&icloud, 1)
}

/// Ask Finder to move the items to the trash, so the system records
/// where each came from as it does for a drag to the Trash.
///
/// The paths go in as arguments rather than into the script, so names
/// holding quotes, backslashes or a pipe need no escaping. They are
/// absolute, so none can be mistaken for an option and no `--` is
/// needed to say where the options end.
fn trash_with_finder(paths: &[PathBuf]) -> Result<(), String> {
  const SCRIPT: &str = r#"
on run argv
  repeat with i from 1 to count of argv
    -- Convert outside the tell block: inside it Finder resolves
    -- `POSIX file` itself and fails with -1728.
    set trashItem to POSIX file (item i of argv)
    tell application "Finder"
      delete trashItem
    end tell
  end repeat
end run
"#;

  run_applescript(SCRIPT, &finder_paths(paths)).map(|_| ())
}

/// The paths Finder can be told about, as the arguments to hand
/// `osascript`.
///
/// They reach AppleScript as text, and text cannot hold a name that
/// is not valid UTF-8. Such an item is left out rather than sent under
/// a rendering of its name, which would name some other item or none
/// at all; the caller finds it still where it was and reports it.
fn finder_paths(paths: &[PathBuf]) -> Vec<&OsStr> {
  paths
    .iter()
    .map(|path| path.as_os_str())
    .filter(|path| path.to_str().is_some())
    .collect()
}

/// Empty the trash.
///
/// Finder does the emptying: it clears every volume's trash, not just
/// this one, and copes with locked files.
///
/// `empty trash` raises an error over a trash that already holds
/// nothing, since it would put up a dialog instead and a script
/// cannot answer one. `--empty` and `--purge` both run again over a
/// trash the last run left clean, so the script asks Finder for the
/// item count and guards the call with it.
///
/// Finder can still be deleting when `empty trash` returns, so the
/// caller polls the count with a deadline instead of trusting the
/// first answer. The count covers every volume's trash and excludes
/// `.DS_Store`, matching the direct filesystem check below. That check
/// also makes sure the home trash was read rather than trusted to
/// Finder, and a trash that cannot be read is a failure.
///
/// It also owns `~/.Trash/.DS_Store`, and the store is deliberately
/// left alone. Deleting it doesn't stick: Finder holds it in memory
/// and writes its copy back on its next UI event, so the records would
/// return. They are also harmless — `get_entries` only trusts a record
/// written since the item was trashed, and the items they describe are
/// gone.
pub fn empty_trash(trash_path: &Path, verbose: bool) {
  const EMPTY_SCRIPT: &str = r#"
tell application "Finder"
  set remaining to items of trash whose name is not ".DS_Store"
  if (count remaining) > 0 then
    empty trash
  end if
end tell
"#;
  const COUNT_SCRIPT: &str = r#"
tell application "Finder"
  set remaining to items of trash whose name is not ".DS_Store"
  return (count remaining)
end tell
"#;
  const EMPTY_TIMEOUT: Duration = Duration::from_secs(30);
  const POLL_INTERVAL: Duration = Duration::from_millis(200);

  if let Err(reason) = run_applescript(EMPTY_SCRIPT, &[]) {
    fail!("can: Failed to empty the trash: {}", reason);
  }

  let empty = wait_for_empty(
    || {
      run_applescript(COUNT_SCRIPT, &[])
        .and_then(|answer| remaining_items(&answer))
    },
    EMPTY_TIMEOUT,
    POLL_INTERVAL,
  );
  match empty {
    Ok(true) => {}
    Ok(false) => {
      fail!("can: Finder did not finish emptying the trash")
    }
    Err(reason) => {
      fail!("can: Could not check the trash: {}", reason)
    }
  }

  match has_items(trash_path) {
    Ok(false) => {}
    Ok(true) => fail!("can: Trash still has items"),
    Err(e) => fail!("can: Could not read the trash: {}", e),
  }

  if verbose {
    println!("Trash emptied");
  }
}

/// Wait for Finder to report an empty trash.
///
/// `Ok(true)` means Finder reported zero. `Ok(false)` means the
/// deadline expired with items still reported, so the caller fails
/// closed rather than waiting forever.
fn wait_for_empty(
  mut remaining: impl FnMut() -> Result<usize, String>,
  timeout: Duration,
  interval: Duration,
) -> Result<bool, String> {
  let start = Instant::now();
  loop {
    let count = remaining()?;
    if count == 0 {
      return Ok(true);
    }
    if start.elapsed() >= timeout {
      return Ok(false);
    }
    thread::sleep(interval);
  }
}

/// How many items Finder says are left in the trash.
///
/// An answer that isn't a number proves nothing about the emptying, so
/// it is an error rather than a checked trash.
fn remaining_items(answer: &str) -> Result<usize, String> {
  let answer = answer.trim();
  answer.parse().map_err(|_| {
    format!("unexpected answer from Finder: {:?}", answer)
  })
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
  empty_trash(trash_path, verbose);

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

/// Run a script through `osascript`, passing `args` to its `run`
/// handler. Anything on stderr means the script itself failed, since
/// `osascript` reports errors there and nothing else.
fn run_applescript(
  script: &str,
  args: &[&OsStr],
) -> Result<String, String> {
  let output = Command::new("osascript")
    .arg("-e")
    .arg(script)
    .args(args)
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

  #[test]
  fn finders_count_is_read_from_its_answer() {
    assert_eq!(remaining_items("0\n"), Ok(0));
    assert_eq!(remaining_items("2\n"), Ok(2));
  }

  #[test]
  fn an_answer_that_is_not_a_count_checks_nothing() {
    assert!(remaining_items("").is_err());
    assert!(remaining_items("something else").is_err());
  }

  #[test]
  fn waiting_for_empty_accepts_a_later_zero() {
    let mut counts = [2usize, 1, 0].into_iter();
    let result = wait_for_empty(
      || Ok(counts.next().unwrap()),
      Duration::from_secs(1),
      Duration::ZERO,
    );
    assert_eq!(result, Ok(true));
  }

  #[test]
  fn waiting_for_empty_fails_closed_at_the_deadline() {
    let result =
      wait_for_empty(|| Ok(1), Duration::ZERO, Duration::ZERO);
    assert_eq!(result, Ok(false));
  }

  #[test]
  fn waiting_for_empty_propagates_a_check_error() {
    let result = wait_for_empty(
      || Err("bad answer".to_string()),
      Duration::from_secs(1),
      Duration::ZERO,
    );
    assert_eq!(result, Err("bad answer".to_string()));
  }

  /// How stale a timestamp taken just now may look and still count.
  const FRESH: Duration = Duration::from_secs(5);

  fn fresh(at: SystemTime) -> bool {
    SystemTime::now()
      .duration_since(at)
      .is_ok_and(|age| age < FRESH)
  }

  #[test]
  fn trashing_an_item_moves_its_added_time() {
    let dir = temp_dir("added-move");
    let original_dir = dir.join("original");
    let trash = dir.join("trash");
    fs::create_dir_all(&original_dir).unwrap();
    fs::create_dir_all(&trash).unwrap();

    let original = original_dir.join("a.txt");
    fs::write(&original, "contents").unwrap();
    // Filesystems that keep no added time leave nothing to check.
    let Some(created) = added_at(&original) else {
      fs::remove_dir_all(&dir).unwrap();
      return;
    };
    assert!(fresh(created), "{:?} is not fresh", created);

    // The move has to land later than the creation for the test to
    // tell whether it moved the added time at all.
    thread::sleep(Duration::from_millis(20));
    let trashed = trash.join("a.txt");
    fs::rename(&original, &trashed).unwrap();

    let moved = added_at(&trashed).unwrap();
    assert!(
      moved > created,
      "{:?} did not move past {:?}",
      moved,
      created
    );
    assert_eq!(trashed_at(&trashed), Some(moved));

    fs::remove_dir_all(&dir).unwrap();
  }

  #[test]
  fn a_later_metadata_change_leaves_the_trashed_time_alone() {
    use std::os::unix::fs::PermissionsExt;

    let dir = temp_dir("added-ctime");
    let item = dir.join("a.txt");
    fs::write(&item, "contents").unwrap();
    let Some(added) = added_at(&item) else {
      fs::remove_dir_all(&dir).unwrap();
      return;
    };

    thread::sleep(Duration::from_millis(20));
    let mut permissions = fs::metadata(&item).unwrap().permissions();
    permissions.set_mode(0o600);
    fs::set_permissions(&item, permissions).unwrap();

    let metadata = fs::symlink_metadata(&item).unwrap();
    let changed = changed_at(&metadata).unwrap();
    assert!(
      changed > added,
      "{:?} did not move past {:?}",
      changed,
      added
    );
    assert_eq!(trashed_at(&item), Some(added));

    fs::remove_dir_all(&dir).unwrap();
  }

  #[test]
  fn a_dangling_symlink_still_knows_when_it_was_trashed() {
    use std::os::unix::fs::symlink;

    let dir = temp_dir("added-symlink");
    let link = dir.join("gone.txt");
    symlink(dir.join("missing"), &link).unwrap();

    let trashed = trashed_at(&link).unwrap();
    assert!(fresh(trashed), "{:?} is not fresh", trashed);

    fs::remove_dir_all(&dir).unwrap();
  }

  #[test]
  fn a_missing_item_has_no_trashed_time() {
    let dir = temp_dir("added-missing");
    let gone = dir.join("gone.txt");

    assert_eq!(trashed_at(&gone), None);

    fs::remove_dir_all(&dir).unwrap();
  }

  #[test]
  fn an_item_in_a_file_provider_folder_is_in_its_domain() {
    let home = Path::new("/Users/josh");

    assert!(in_file_provider_domain(
      Path::new("/Users/josh/Library/CloudStorage/Dropbox/a.pdf"),
      home
    ));
    assert!(in_file_provider_domain(
      Path::new("/Users/josh/Library/CloudStorage/Dropbox/sub/a.pdf"),
      home
    ));
  }

  #[test]
  fn an_item_in_icloud_drive_is_in_its_domain() {
    let home = Path::new("/Users/josh");
    let icloud =
      "/Users/josh/Library/Mobile Documents/com~apple~CloudDocs";

    // iCloud Drive's folder is the provider itself, so an item in it
    // is one level down rather than two.
    assert!(in_file_provider_domain(
      Path::new(&format!("{icloud}/a.pdf")),
      home
    ));
    assert!(in_file_provider_domain(
      Path::new(&format!("{icloud}/sub/a.pdf")),
      home
    ));
  }

  #[test]
  fn a_file_provider_folder_is_not_an_item_in_it() {
    let home = Path::new("/Users/josh");

    assert!(!in_file_provider_domain(
      Path::new("/Users/josh/Library/CloudStorage/Dropbox"),
      home
    ));
    assert!(!in_file_provider_domain(
      Path::new("/Users/josh/Library/CloudStorage"),
      home
    ));
    assert!(!in_file_provider_domain(
      Path::new(
        "/Users/josh/Library/Mobile Documents/com~apple~CloudDocs"
      ),
      home
    ));
    assert!(!in_file_provider_domain(
      Path::new("/Users/josh/Library/Mobile Documents"),
      home
    ));
    assert!(!in_file_provider_domain(
      Path::new("/Users/josh/Documents/a.pdf"),
      home
    ));
  }

  #[test]
  fn a_dangling_symlink_still_sits_where_it_was() {
    use std::os::unix::fs::symlink;

    let dir = temp_dir("still-there");
    let link = dir.join("gone.txt");
    symlink(dir.join("missing"), &link).unwrap();

    assert!(still_there(&link));

    fs::remove_file(&link).unwrap();
    assert!(!still_there(&link));
    fs::remove_dir_all(&dir).unwrap();
  }

  /// A name built from bytes that are not a UTF-8 string.
  fn raw_name(bytes: &[u8]) -> PathBuf {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStrExt;

    let mut name = OsString::new();
    name.push(OsStr::from_bytes(bytes));
    name.into()
  }

  #[test]
  fn a_name_finder_cannot_be_told_about_is_left_out() {
    let paths = [
      PathBuf::from("/Users/josh/a.pdf"),
      raw_name(b"/Users/josh/caf\xff\xe9.pdf"),
    ];

    assert_eq!(
      finder_paths(&paths),
      [OsStr::new("/Users/josh/a.pdf")]
    );
  }

  #[test]
  fn a_valid_name_is_handed_to_finder_whole() {
    let paths = [PathBuf::from("/Users/josh/Hüttenkäse.pdf")];

    assert_eq!(
      finder_paths(&paths),
      [OsStr::new("/Users/josh/Hüttenkäse.pdf")]
    );
  }

  #[cfg(target_os = "macos")]
  #[test]
  fn a_path_becomes_a_file_url_holding_its_name() {
    let path = Path::new("/Users/josh/Hüttenkäse 2.txt");

    let url = file_url(path).unwrap();

    assert_eq!(
      url.path().unwrap().to_string(),
      path.to_str().unwrap()
    );
  }
}
