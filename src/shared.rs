use crate::fail;
use crate::linux;
use crate::macos;
use filetime::FileTime;
use jiff::ZonedDateTime;
use std::env;
use std::env::consts;
use std::ffi::OsStr;
use std::ffi::OsString;
use std::fs;
use std::io::{self, Error, ErrorKind};
use std::path::{Path, PathBuf};
use std::process;
use std::time::{Duration, SystemTime};
use xdg::BaseDirectories;

/// One item sitting in a trash directory.
#[derive(Debug, Clone)]
pub(crate) struct TrashEntry {
  pub name: String,
  /// Where the item sits inside the trash.
  pub path: PathBuf,
  /// The `.trashinfo` to drop once the item is back. Linux only.
  pub info_path: Option<PathBuf>,
  pub original_path: Option<String>,
  pub deletion_date: Option<String>,
  pub trashed_at: Option<SystemTime>,
}

pub fn empty(verbose: bool) {
  match consts::OS {
    "macos" => macos::empty_trash(&get_home_trash_path(), verbose),
    "linux" => linux::empty_trash(verbose),
    _ => fail!("can: OS not supported"),
  }
}

pub fn purge(verbose: bool) {
  match consts::OS {
    "macos" => macos::purge(&get_home_trash_path(), verbose),
    "linux" => {
      fail!("can: --purge is for macOS; Linux keeps no such records")
    }
    _ => fail!("can: OS not supported"),
  }
}

pub fn list(verbose: bool) {
  let mut entries = get_all_trash_entries();

  entries.sort_by(|a, b| a.name.cmp(&b.name));

  if entries.is_empty() {
    if verbose {
      println!("Trash is empty");
    }
    return;
  }

  for entry in entries {
    if !verbose {
      println!("{}", entry.name);
      continue;
    }
    let original =
      entry.original_path.as_deref().unwrap_or("unknown");
    match deletion_stamp(&entry) {
      Some(deleted) => println!(
        "{} (deleted: {}, original: {})",
        entry.name, deleted, original
      ),
      None => println!("{} (original: {})", entry.name, original),
    }
  }
}

fn deletion_stamp(entry: &TrashEntry) -> Option<String> {
  if let Some(date) = &entry.deletion_date {
    return Some(date.clone());
  }
  let at = entry.trashed_at?;
  let local = ZonedDateTime::try_from(at).ok()?;
  Some(local.strftime("%Y-%m-%dT%H:%M:%S").to_string())
}

pub fn get_all_trash_paths() -> Vec<PathBuf> {
  let mut trash_paths = Vec::new();

  let home_trash = get_home_trash_path();
  trash_paths.push(home_trash);

  if consts::OS == "linux" {
    trash_paths.extend(linux::get_topdir_trash_paths());
  }

  trash_paths
}

fn get_all_trash_entries() -> Vec<TrashEntry> {
  let mut entries = Vec::new();

  for trash_path in get_all_trash_paths() {
    entries.extend(trash_entries(&trash_path));
  }

  entries
}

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

#[derive(Debug)]
pub(crate) enum Outcome {
  Trashed,
  Failed(String),
}

pub fn move_files_to_trash(paths: &[OsString], verbose: bool) {
  let mut to_delete: Vec<PathBuf> = Vec::new();
  let mut names: Vec<&OsStr> = Vec::new();
  let mut failures = 0;

  for arg in paths {
    let path = Path::new(arg);

    if !path.exists() {
      eprintln!("can: {}: No such file or directory", path.display());
      failures += 1;
      continue;
    }

    // Keep paths as PathBuf so non-UTF-8 names survive.
    match fs::canonicalize(path) {
      Ok(abs_path) => {
        to_delete.push(abs_path);
        names.push(arg.as_os_str());
      }
      Err(e) => {
        eprintln!(
          "can: {}: Canonicalize failed: {}",
          path.display(),
          e
        );
        failures += 1;
      }
    }
  }

  if !to_delete.is_empty() {
    let outcomes = match consts::OS {
      "macos" => macos::move_file_to_trash(&to_delete),
      "linux" => linux::move_file_to_trash(&to_delete),
      _ => fail!("can: OS not supported"),
    };

    // Report outcomes against the names the user supplied.
    for (name, outcome) in names.iter().zip(outcomes) {
      match outcome {
        Outcome::Trashed => {
          if verbose {
            println!("{}", name.display());
          }
        }
        Outcome::Failed(reason) => {
          eprintln!(
            "can: Failed to trash {}: {}",
            name.display(),
            reason
          );
          failures += 1;
        }
      }
    }
  }

  if failures > 0 {
    process::exit(1);
  }
  process::exit(0);
}

/// Restore items by the names shown in the trash.
pub fn restore(names: &[OsString], verbose: bool) {
  if names.is_empty() {
    fail!("can: --restore needs the name of something in the trash");
  }

  let entries = get_all_trash_entries();
  let mut wanted: Vec<&TrashEntry> = Vec::new();
  let mut failures = 0;

  for name in names {
    let wanted_name = name.as_os_str().to_string_lossy();
    let matches: Vec<&TrashEntry> = entries
      .iter()
      .filter(|entry| entry.name == wanted_name)
      .collect();
    if matches.is_empty() {
      eprintln!("can: {}: no such item in the trash", wanted_name);
      failures += 1;
    }
    wanted.extend(matches);
  }

  failures += restore_entries(&wanted, verbose);
  if failures > 0 {
    process::exit(1);
  }
}

/// Restore the newest item's batch.
pub fn undo(verbose: bool) {
  let entries = get_all_trash_entries();
  let wanted = newest(&entries);
  if wanted.is_empty() {
    fail!("can: Nothing in the trash to undo");
  }
  if let Some(reason) = undo_refusal(&wanted) {
    fail!("can: {}", reason);
  }
  if restore_entries(&wanted, verbose) > 0 {
    process::exit(1);
  }
}

fn undo_refusal(entries: &[&TrashEntry]) -> Option<String> {
  let unplaced = entries
    .iter()
    .filter(|entry| entry.original_path.is_none())
    .count();
  match unplaced {
    0 => None,
    1 => Some(
      "--undo put nothing back: 1 item has no record of where it \
       came from"
        .to_string(),
    ),
    many => Some(format!(
      "--undo put nothing back: {} items have no record of where \
       they came from",
      many
    )),
  }
}

/// macOS has no batch stamp, so group items within one second.
const UNDO_WINDOW: Duration = Duration::from_secs(1);

fn newest(entries: &[TrashEntry]) -> Vec<&TrashEntry> {
  let anchor = entries
    .iter()
    .filter(|entry| entry.trashed_at.is_some())
    .max_by_key(|entry| entry.trashed_at);
  let Some(anchor) = anchor else {
    return Vec::new();
  };

  entries
    .iter()
    .filter(|entry| same_batch(entry, anchor))
    .collect()
}

/// Whether entry belongs to anchor's batch.
fn same_batch(entry: &TrashEntry, anchor: &TrashEntry) -> bool {
  if let (Some(date), Some(anchor_date)) =
    (&entry.deletion_date, &anchor.deletion_date)
  {
    return date == anchor_date;
  }

  match (entry.trashed_at, anchor.trashed_at) {
    (Some(at), Some(anchor_at)) => anchor_at
      .duration_since(at)
      .is_ok_and(|age| age < UNDO_WINDOW),
    _ => false,
  }
}

fn restore_entries(entries: &[&TrashEntry], verbose: bool) -> usize {
  let mut failures = 0;
  let mut unplaced = 0;
  for entry in entries {
    match restore_entry(entry) {
      Ok(target) => {
        if verbose {
          println!("{}", target.display());
        }
      }
      Err(e) => {
        failures += 1;
        if entry.original_path.is_none() {
          unplaced += 1;
          continue;
        }
        eprintln!("can: {}: {}", entry.name, e);
      }
    }
  }

  match unplaced {
    0 => {}
    1 => eprintln!("can: 1 item had no record of where it came from"),
    many => eprintln!(
      "can: {} items had no record of where they came from",
      many
    ),
  }

  failures
}

fn restore_entry(entry: &TrashEntry) -> Result<PathBuf, String> {
  let original = entry
    .original_path
    .as_deref()
    .ok_or("original location unknown")?;
  let target = PathBuf::from(original);

  // symlink_metadata also detects dangling symlinks.
  match fs::symlink_metadata(&target) {
    Err(e) if e.kind() == ErrorKind::NotFound => {}
    Ok(_) => {
      return Err(format!("{} already exists", target.display()))
    }
    Err(e) => return Err(format!("{}: {}", target.display(), e)),
  }

  if let Some(parent) = target.parent() {
    if !parent.is_dir() {
      return Err(format!("{} no longer exists", parent.display()));
    }
  }

  move_path(&entry.path, &target).map_err(|e| e.to_string())?;

  if let Some(info_path) = &entry.info_path {
    fs::remove_file(info_path).map_err(|e| {
      format!(
        "restored, but could not remove {}: {}",
        info_path.display(),
        e
      )
    })?;
  }

  Ok(target)
}

pub(crate) fn move_path(from: &Path, to: &Path) -> io::Result<()> {
  match fs::rename(from, to) {
    Err(e) if e.kind() == ErrorKind::CrossesDevices => {
      copy_path(from, to)?;
      remove_path(from).map_err(|e| {
        Error::new(
          e.kind(),
          format!(
            "copied to {}, but could not remove the trash copy: {}",
            to.display(),
            e
          ),
        )
      })
    }
    result => result,
  }
}

pub(crate) fn remove_path(path: &Path) -> io::Result<()> {
  if path.is_dir() {
    fs::remove_dir_all(path)
  } else {
    fs::remove_file(path)
  }
}

pub(crate) fn copy_path(
  source: &Path,
  dest: &Path,
) -> io::Result<()> {
  if !source.is_dir() {
    fs::copy(source, dest)?;
    return copy_metadata(source, dest);
  }

  fs::create_dir_all(dest)?;
  copy_metadata(source, dest)?;

  for entry in fs::read_dir(source)? {
    let entry = entry?;
    let src = entry.path();
    let dst = dest.join(entry.file_name());
    if src.is_dir() {
      copy_path(&src, &dst)?;
    } else {
      fs::copy(&src, &dst)?;
      copy_metadata(&src, &dst)?;
    }
  }

  Ok(())
}

fn copy_metadata(source: &Path, dest: &Path) -> io::Result<()> {
  let metadata = fs::metadata(source)?;
  let _ = fs::set_permissions(dest, metadata.permissions());
  if let Ok(times) = metadata.modified() {
    let _ = filetime::set_file_mtime(
      dest,
      FileTime::from_system_time(times),
    );
  }
  if let Ok(times) = metadata.accessed() {
    let _ = filetime::set_file_atime(
      dest,
      FileTime::from_system_time(times),
    );
  }
  Ok(())
}

#[cfg(test)]
mod tests {
  use super::*;
  use std::time::UNIX_EPOCH;

  struct Scratch(PathBuf);

  impl Scratch {
    fn new(name: &str) -> Self {
      let path = env::temp_dir().join(format!(
        "can-test-{}-{}",
        process::id(),
        name
      ));
      let _ = fs::remove_dir_all(&path);
      fs::create_dir_all(&path).unwrap();
      // Compare canonical paths because macOS rewrites /var.
      Scratch(fs::canonicalize(&path).unwrap())
    }
  }

  impl Drop for Scratch {
    fn drop(&mut self) {
      let _ = fs::remove_dir_all(&self.0);
    }
  }

  fn trashed(
    scratch: &Scratch,
    original_dir: &Path,
    original_name: &str,
  ) -> TrashEntry {
    let original = original_dir.join(original_name);
    fs::write(&original, "contents").unwrap();

    let trash = scratch.0.join("trash");
    fs::create_dir_all(&trash).unwrap();
    let name = format!("{} 1.00.00 PM", original_name);
    let path = trash.join(&name);
    fs::rename(&original, &path).unwrap();

    TrashEntry {
      name,
      path,
      info_path: None,
      original_path: Some(original.display().to_string()),
      deletion_date: None,
      trashed_at: None,
    }
  }

  #[test]
  fn restore_puts_an_item_back() {
    let scratch = Scratch::new("restore");
    let original_dir = scratch.0.join("original");
    fs::create_dir_all(&original_dir).unwrap();
    let entry = trashed(&scratch, &original_dir, "a.txt");

    let target = restore_entry(&entry).unwrap();

    assert_eq!(target, original_dir.join("a.txt"));
    assert_eq!(fs::read_to_string(&target).unwrap(), "contents");
    assert!(!entry.path.exists());
  }

  #[test]
  fn restore_refuses_to_overwrite() {
    let scratch = Scratch::new("overwrite");
    let original_dir = scratch.0.join("original");
    fs::create_dir_all(&original_dir).unwrap();
    let entry = trashed(&scratch, &original_dir, "a.txt");
    fs::write(original_dir.join("a.txt"), "in the way").unwrap();

    let err = restore_entry(&entry).unwrap_err();

    assert!(err.contains("already exists"), "{}", err);
    assert!(entry.path.exists());
    assert_eq!(
      fs::read_to_string(original_dir.join("a.txt")).unwrap(),
      "in the way"
    );
  }

  #[test]
  fn restore_drops_the_info_file() {
    let scratch = Scratch::new("info");
    let original_dir = scratch.0.join("original");
    fs::create_dir_all(&original_dir).unwrap();
    let mut entry = trashed(&scratch, &original_dir, "a.txt");

    let info = scratch.0.join("a.txt.trashinfo");
    fs::write(&info, "[Trash Info]\n").unwrap();
    entry.info_path = Some(info.clone());

    restore_entry(&entry).unwrap();

    assert!(!info.exists());
  }

  #[test]
  fn restore_refuses_a_dangling_symlink() {
    let scratch = Scratch::new("dangling");
    let original_dir = scratch.0.join("original");
    fs::create_dir_all(&original_dir).unwrap();
    let entry = trashed(&scratch, &original_dir, "a.txt");

    // exists() would miss this symlink.
    let in_the_way = original_dir.join("a.txt");
    std::os::unix::fs::symlink(scratch.0.join("gone"), &in_the_way)
      .unwrap();

    let err = restore_entry(&entry).unwrap_err();

    assert!(err.contains("already exists"), "{}", err);
    assert!(entry.path.exists());
    assert!(fs::symlink_metadata(&in_the_way).is_ok());
  }

  #[test]
  fn restore_refuses_when_the_folder_is_gone() {
    let scratch = Scratch::new("gone");
    let original_dir = scratch.0.join("original");
    fs::create_dir_all(&original_dir).unwrap();
    let entry = trashed(&scratch, &original_dir, "a.txt");
    fs::remove_dir_all(&original_dir).unwrap();

    let err = restore_entry(&entry).unwrap_err();

    assert!(err.contains("no longer exists"), "{}", err);
    assert!(entry.path.exists());
  }

  #[test]
  fn restore_needs_a_known_original_location() {
    let scratch = Scratch::new("unknown");
    let entry = TrashEntry {
      name: "a.txt".to_string(),
      path: scratch.0.join("a.txt"),
      info_path: None,
      original_path: None,
      deletion_date: None,
      trashed_at: None,
    };

    assert_eq!(
      restore_entry(&entry).unwrap_err(),
      "original location unknown"
    );
  }

  fn stamped(
    name: &str,
    trashed_at: Option<SystemTime>,
  ) -> TrashEntry {
    TrashEntry {
      name: name.to_string(),
      path: PathBuf::from(name),
      info_path: None,
      original_path: None,
      deletion_date: None,
      trashed_at,
    }
  }

  fn placed(
    name: &str,
    trashed_at: Option<SystemTime>,
  ) -> TrashEntry {
    let mut entry = stamped(name, trashed_at);
    entry.original_path = Some(format!("/tmp/{}", name));
    entry
  }

  fn dated(
    name: &str,
    deletion_date: &str,
    trashed_at: Option<SystemTime>,
  ) -> TrashEntry {
    let mut entry = stamped(name, trashed_at);
    entry.deletion_date = Some(deletion_date.to_string());
    entry
  }

  fn names(entries: &[&TrashEntry]) -> Vec<String> {
    entries.iter().map(|e| e.name.clone()).collect()
  }

  #[test]
  fn undo_takes_the_whole_command() {
    let base = UNIX_EPOCH + Duration::from_secs(1_000_000);
    let now = base + Duration::from_secs(60);
    let entries = vec![
      stamped("older", Some(base)),
      stamped("a", Some(now)),
      stamped("b", Some(now + Duration::from_millis(9))),
    ];

    assert_eq!(names(&newest(&entries)), ["a", "b"]);
  }

  #[test]
  fn undo_keeps_separate_commands_separate() {
    let base = UNIX_EPOCH + Duration::from_secs(1_000_000);
    let entries = vec![
      stamped("earlier", Some(base)),
      stamped("later", Some(base + Duration::from_secs(2))),
    ];

    assert_eq!(names(&newest(&entries)), ["later"]);
  }

  #[test]
  fn undo_takes_a_slow_batch() {
    let base = UNIX_EPOCH + Duration::from_secs(1_000_000);
    let entries = vec![
      dated("a", "2026-11-25T14:00:00", Some(base)),
      dated(
        "b",
        "2026-11-25T14:00:00",
        Some(base + Duration::from_secs(9)),
      ),
    ];

    assert_eq!(names(&newest(&entries)), ["a", "b"]);
  }

  #[test]
  fn undo_keeps_different_batches_apart() {
    let base = UNIX_EPOCH + Duration::from_secs(1_000_000);
    let entries = vec![
      dated("earlier", "2026-11-25T14:00:00", Some(base)),
      dated(
        "later",
        "2026-11-25T14:00:01",
        Some(base + Duration::from_millis(500)),
      ),
    ];

    assert_eq!(names(&newest(&entries)), ["later"]);
  }

  #[test]
  fn undo_needs_a_timestamp() {
    assert!(newest(&[]).is_empty());
    assert!(newest(&[stamped("a", None)]).is_empty());
  }

  #[test]
  fn a_recorded_date_is_the_stamp() {
    let base = UNIX_EPOCH + Duration::from_secs(1_000_000);
    let entry = dated("a", "2026-11-25T14:00:00", Some(base));

    assert_eq!(
      deletion_stamp(&entry).as_deref(),
      Some("2026-11-25T14:00:00")
    );
  }

  #[test]
  fn a_stamp_falls_back_to_the_trash_time() {
    let at = UNIX_EPOCH + Duration::from_secs(1_000_000);
    let entry = stamped("a", Some(at));
    let local = ZonedDateTime::try_from(at).unwrap();

    assert_eq!(
      deletion_stamp(&entry),
      Some(local.strftime("%Y-%m-%dT%H:%M:%S").to_string())
    );
  }

  #[test]
  fn a_stamp_needs_a_time_from_somewhere() {
    assert_eq!(deletion_stamp(&stamped("a", None)), None);
  }

  #[test]
  fn undo_takes_a_batch_it_can_place() {
    let base = UNIX_EPOCH + Duration::from_secs(1_000_000);
    let entries =
      [&placed("a", Some(base)), &placed("b", Some(base))];

    assert_eq!(undo_refusal(&entries), None);
  }

  #[test]
  fn undo_refuses_a_batch_it_cannot_place() {
    let base = UNIX_EPOCH + Duration::from_secs(1_000_000);
    let entries =
      [&placed("a", Some(base)), &stamped("b", Some(base))];

    assert_eq!(
      undo_refusal(&entries).as_deref(),
      Some("--undo put nothing back: 1 item has no record of where it came from")
    );
  }

  #[test]
  fn undo_says_how_many_it_cannot_place() {
    let base = UNIX_EPOCH + Duration::from_secs(1_000_000);
    let entries = [
      &placed("a", Some(base)),
      &stamped("b", Some(base)),
      &stamped("c", Some(base)),
    ];

    assert_eq!(
      undo_refusal(&entries).as_deref(),
      Some("--undo put nothing back: 2 items have no record of where they came from")
    );
  }

  #[test]
  fn items_with_no_record_of_where_they_came_from_all_count() {
    let first = stamped("a", None);
    let second = stamped("b", None);

    assert_eq!(restore_entries(&[&first, &second], false), 2);
  }
}
