use crate::shared::copy_path;
use crate::shared::get_all_trash_paths;
use crate::shared::get_home_trash_path;
use crate::shared::remove_path;
use crate::shared::Outcome;
use crate::shared::TrashEntry;
use jiff::ZonedDateTime;
use std::collections::HashMap;
use std::collections::HashSet;
use std::env::consts;
use std::fs;
use std::fs::{File, OpenOptions};
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;
use urlencoding::{decode, encode};

pub fn empty_trash(verbose: bool) {
  let mut trash_paths = get_all_trash_paths();
  // Deduplicate paths (home trash may also be listed as a
  // per-device trash).
  trash_paths.sort_by_key(|p| {
    p.as_os_str()
      .to_os_string()
      .into_string()
      .unwrap_or_default()
  });
  trash_paths.dedup_by_key(|p| {
    p.as_os_str()
      .to_os_string()
      .into_string()
      .unwrap_or_default()
  });

  let mut had_errors = false;

  for trash_path in trash_paths {
    let files_dir = trash_path.join("files");
    let info_dir = trash_path.join("info");

    if files_dir.exists() {
      // Recursively remove all files and directories
      if let Ok(entries) = fs::read_dir(&files_dir) {
        for entry in entries.flatten() {
          let path = entry.path();
          let result = if path.is_dir() {
            fs::remove_dir_all(&path)
          } else {
            fs::remove_file(&path)
          };

          match result {
            Ok(_) => {}
            Err(e) => {
              if verbose {
                eprintln!(
                  "Warning: Failed to remove {}: {}",
                  path.display(),
                  e
                );
              }
              had_errors = true;
            }
          }
        }
      }
    }

    if info_dir.exists() {
      // Remove all trashinfo files
      if let Ok(entries) = fs::read_dir(&info_dir) {
        for entry in entries.flatten() {
          let path = entry.path();
          if path.is_file() {
            match fs::remove_file(&path) {
              Ok(_) => {}
              Err(e) => {
                if verbose {
                  eprintln!(
                    "Warning: Failed to remove {}: {}",
                    path.display(),
                    e
                  );
                }
                had_errors = true;
              }
            }
          }
        }
      }
    }

    // Remove directorysizes cache if it exists
    let sizes_path = trash_path.join("directorysizes");
    if sizes_path.exists() {
      match fs::remove_file(&sizes_path) {
        Ok(_) => {}
        Err(e) => {
          if verbose {
            eprintln!(
              "Warning: Failed to remove directorysizes cache: {}",
              e
            );
          }
          had_errors = true;
        }
      }
    }
  }

  if had_errors {
    eprintln!("Warning: Some items could not be removed from trash");
  }

  if verbose || !had_errors {
    println!("Trash emptied");
  }
}

pub fn get_topdir_trash_paths() -> Vec<PathBuf> {
  let mut trash_paths = Vec::new();
  let uid = get_current_uid();
  // Only applicable on Linux
  if consts::OS != "linux" {
    return trash_paths;
  }

  // Get all mount points
  if let Ok(mounts) = fs::read_to_string("/proc/mounts") {
    for line in mounts.lines() {
      let parts: Vec<&str> = line.split_whitespace().collect();
      if parts.len() >= 2 {
        let mount_point = PathBuf::from(parts[1]);
        let fs_type = parts[2];

        // Skip pseudo filesystems
        if fs_type == "proc"
          || fs_type == "sysfs"
          || fs_type == "tmpfs"
          || fs_type == "devpts"
          || fs_type == "devtmpfs"
          || fs_type == "cgroup"
          || fs_type == "cgroup2"
          || fs_type == "securityfs"
          || fs_type == "pstore"
          || fs_type == "bpf"
          || fs_type == "tracefs"
          || fs_type == "debugfs"
          || fs_type == "hugetlbfs"
          || fs_type == "mqueue"
          || fs_type == "autofs"
          || fs_type == "configfs"
          || fs_type == "fusectl"
          || fs_type == "selinuxfs"
          || fs_type == "rpc_pipefs"
          || fs_type == "binfmt_misc"
        {
          continue;
        }

        // Try method (1): $topdir/.Trash/$uid
        let trash_method1 =
          mount_point.join(".Trash").join(uid.to_string());
        if trash_method1.exists()
          && is_valid_trash_dir(&trash_method1)
        {
          trash_paths.push(trash_method1);
          continue;
        }

        // Try method (2): $topdir/.Trash-$uid
        let trash_method2 =
          mount_point.join(format!(".Trash-{}", uid));
        if trash_method2.exists() {
          trash_paths.push(trash_method2);
        }
      }
    }
  }

  trash_paths
}

fn get_trash_path_for_file(file_path: &Path) -> Option<PathBuf> {
  let home_trash = get_home_trash_path();
  let uid = get_current_uid();

  let canonical_path = file_path.canonicalize().ok()?;
  let topdir = canonical_path.parent()?;

  let trash_method1 = topdir.join(".Trash").join(uid.to_string());
  if trash_method1.exists() && is_valid_trash_dir(&trash_method1) {
    return Some(trash_method1);
  }

  let trash_method2 = topdir.join(format!(".Trash-{}", uid));
  if trash_method2.exists() {
    return Some(trash_method2);
  }

  Some(home_trash)
}

fn is_valid_trash_dir(trash_dir: &Path) -> bool {
  let files_dir = trash_dir.join("files");
  let info_dir = trash_dir.join("info");
  files_dir.is_dir() && info_dir.is_dir()
}

fn get_current_uid() -> u32 {
  // Get current user ID
  unsafe { libc::getuid() }
}

pub fn move_file_to_trash(files: &[PathBuf]) -> Vec<Outcome> {
  // One stamp for the whole invocation, so every item of one `can`
  // command shares a DeletionDate and `--undo` can put the batch back
  // together no matter how long the trashing took.
  let deletion_date = ZonedDateTime::now()
    .strftime("%Y-%m-%dT%H:%M:%S")
    .to_string();

  files
    .iter()
    .map(|source_path| trash_one(source_path, &deletion_date))
    .collect()
}

/// Trash one item and say how it went.
///
/// Every refusal is a returned reason rather than an exit, so one item
/// that will not go leaves the rest of the batch alone.
fn trash_one(source_path: &Path, deletion_date: &str) -> Outcome {
  // The trash records where an item came from as text: the spec has
  // `.trashinfo`'s `Path=` hold a URI, and every reader decodes it as
  // UTF-8. A name that is not valid UTF-8 therefore cannot be
  // recorded, which means the item could never be put back — so refuse
  // it rather than trash it under a record that lies about it.
  if source_path.to_str().is_none() {
    return Outcome::Failed("its name is not valid UTF-8".into());
  }

  let Some(trash_path) = get_trash_path_for_file(source_path) else {
    return Outcome::Failed("no trash directory for it".into());
  };

  if let Err(e) = create_trash_directories(&trash_path) {
    return Outcome::Failed(format!("could not make a trash: {e}"));
  }

  let files_dir = trash_path.join("files");
  let info_dir = trash_path.join("info");

  // The whole path was checked as UTF-8 above, so its last component
  // is too and needs no lossy rendering.
  let Some(file_name) =
    source_path.file_name().and_then(|name| name.to_str())
  else {
    return Outcome::Failed("it has no file name".into());
  };

  // Find unique name, checking both files/ and info/ directories
  let dest_name = find_unique_name(&files_dir, &info_dir, file_name);
  let dest_path = files_dir.join(&dest_name);
  let info_path = info_dir.join(format!("{}.trashinfo", dest_name));

  // Ensure no name collision before we touch the filesystem
  if info_path.exists() || dest_path.exists() {
    return Outcome::Failed("a name in the trash is taken".into());
  }

  if let Err(e) = move_into_trash(source_path, &dest_path) {
    return Outcome::Failed(format!("could not move it in: {e}"));
  }

  // Create .trashinfo file atomically after move succeeds
  if let Err(err) = create_atomic_trashinfo(
    &info_path,
    source_path,
    &trash_path,
    deletion_date,
  ) {
    // If we cannot write the metadata, roll back the moved file
    let _ = remove_path(&dest_path);
    return Outcome::Failed(format!("could not record it: {err}"));
  }

  // Update directory‑sizes cache for moved directories
  if source_path.is_dir() {
    update_directorysizes_cache(&trash_path, &dest_name);
  }

  Outcome::Trashed
}

/// Move an item into the trash, copying instead of renaming when the
/// two sit on different filesystems, which a rename cannot cross.
fn move_into_trash(source: &Path, dest: &Path) -> io::Result<()> {
  if fs::rename(source, dest).is_ok() {
    return Ok(());
  }

  copy_path(source, dest)?;

  // The copy is in the trash, so the original has to go; failing that
  // the copy comes back out rather than leave the item in both places.
  let removed = if source.is_dir() {
    fs::remove_dir_all(source)
  } else {
    fs::remove_file(source)
  };
  if let Err(e) = removed {
    let _ = remove_path(dest);
    return Err(e);
  }

  Ok(())
}

fn create_trash_directories(trash_path: &Path) -> io::Result<()> {
  fs::create_dir_all(trash_path.join("files"))?;
  fs::create_dir_all(trash_path.join("info"))?;
  Ok(())
}

fn find_unique_name(
  files_dir: &Path,
  info_dir: &Path,
  original_name: &str,
) -> String {
  let mut name = original_name.to_string();
  let mut counter = 1;

  loop {
    let test_files_path = files_dir.join(&name);
    let test_info_path = info_dir.join(format!("{}.trashinfo", name));

    if !test_files_path.exists() && !test_info_path.exists() {
      return name;
    }

    let extension_pos = original_name.rfind('.');
    let (base_name, extension) = match extension_pos {
      Some(pos) => {
        let base = &original_name[..pos];
        let ext = &original_name[pos..];
        (base.to_string(), ext.to_string())
      }
      None => (original_name.to_string(), String::new()),
    };

    name = format!("{}({}){}", base_name, counter, extension);
    counter += 1;
  }
}

fn create_atomic_trashinfo(
  info_path: &Path,
  original_path: &Path,
  trash_path: &Path,
  deletion_date: &str,
) -> io::Result<()> {
  let temp_path = info_path.with_extension("trashinfo.tmp");

  // Determine if this is the home trash directory
  let home_trash = get_home_trash_path();
  let is_home_trash = trash_path == home_trash;

  let original_path_str = if is_home_trash {
    // For home trash, try to use relative paths as per spec
    let parent = trash_path.parent().unwrap_or(Path::new("/"));
    if let Ok(stripped) = original_path.strip_prefix(parent) {
      if stripped.as_os_str().is_empty()
        || stripped.as_os_str() == "."
      {
        original_path.display().to_string()
      } else {
        stripped.display().to_string()
      }
    } else {
      original_path.display().to_string()
    }
  } else {
    // For topdir trash, use absolute paths as per spec
    original_path.display().to_string()
  };

  // URL encode the path as required by the spec
  let encoded_path = encode(&original_path_str);

  let info_content = format!(
    "[Trash Info]\nPath={}\nDeletionDate={}\n",
    encoded_path, deletion_date
  );

  // Ensure parent directory exists
  if let Some(parent_dir) = info_path.parent() {
    fs::create_dir_all(parent_dir)?;
  }

  // Create temp file with exclusive access
  let file = OpenOptions::new()
    .write(true)
    .create_new(true)
    .open(&temp_path)?;

  let mut writer = BufWriter::new(file);

  writer.write_all(info_content.as_bytes())?;
  writer.flush()?;

  // Atomic rename
  fs::rename(&temp_path, info_path)?;
  Ok(())
}

fn update_directorysizes_cache(trash_path: &Path, dir_name: &str) {
  let cache_path = trash_path.join("directorysizes");
  let dir_path = trash_path.join("files").join(dir_name);

  if let Ok(dir_size) = calculate_directory_size(&dir_path) {
    let mtime = get_trashinfo_mtime(trash_path, dir_name);

    // Read existing cache
    let mut cache_entries: HashMap<String, (u64, i64)> =
      HashMap::new();
    let mut cache_names: HashMap<String, String> = HashMap::new(); // Store URL-encoded names
    if let Ok(content) = fs::read_to_string(&cache_path) {
      for line in content.lines() {
        let mut iter = line.splitn(3, ' ');
        let size = iter.next().and_then(|s| s.parse::<u64>().ok());
        let mtime = iter.next().and_then(|s| s.parse::<i64>().ok());
        let encoded_name = iter.next().map(|s| s.to_string());
        if let (Some(size), Some(mtime), Some(encoded_name)) =
          (size, mtime, encoded_name)
        {
          let decoded_name =
            decode(&encoded_name).expect("Failed to decode path");
          cache_entries
            .insert(decoded_name.to_string(), (size, mtime));
          cache_names.insert(decoded_name.to_string(), encoded_name); // Keep the original encoded form
        }
      }
    }

    // Update entry (URL encode the directory name as per spec)
    let encoded_dir_name = encode(dir_name);
    cache_entries.insert(dir_name.to_string(), (dir_size, mtime));
    cache_names
      .insert(dir_name.to_string(), encoded_dir_name.to_string());

    // Write to temp then rename using buffered writer
    let temp_path = cache_path.with_extension("tmp");
    match File::create(&temp_path).and_then(|file| {
      let mut writer = BufWriter::new(file);

      // First pass: scan the files directory to mark seen entries
      let files_dir = trash_path.join("files");
      let mut seen_entries = HashSet::new();
      if let Ok(entries) = fs::read_dir(&files_dir) {
        for entry in entries.flatten() {
          let entry_name = entry.file_name();
          let name_str = entry_name.to_string_lossy();
          if let Ok(decoded_name) = decode(&name_str) {
            seen_entries.insert(decoded_name.to_string());
          }
        }
      }

      // Second pass: write entries, removing unseen ones per spec's algorithm
      for (name, (size, mtime)) in cache_entries {
        if seen_entries.contains(&name) {
          // Use the URL-encoded name from cache_names
          let encoded_name = cache_names.get(&name).unwrap_or(&name);
          let line = format!("{} {} {}\n", size, mtime, encoded_name);
          writer.write_all(line.as_bytes())?;
        }
        // If not seen, the entry will be removed from cache (as per spec)
      }

      writer.flush()
    }) {
      Ok(_) => {
        if let Err(e) = fs::rename(&temp_path, &cache_path) {
          eprintln!(
            "Warning: failed to update directorysizes: {}",
            e
          );
          let _ = fs::remove_file(&temp_path); // Clean up temp file
        }
      }
      Err(e) => {
        eprintln!("Warning: failed to write directorysizes: {}", e);
        let _ = fs::remove_file(&temp_path); // Clean up temp file on error
      }
    }
  }
}

fn calculate_directory_size(dir_path: &Path) -> io::Result<u64> {
  let mut total_size = 0u64;

  if let Ok(entries) = fs::read_dir(dir_path) {
    for entry in entries.flatten() {
      let path = entry.path();
      if path.is_dir() {
        match calculate_directory_size(&path) {
          Ok(size) => total_size += size,
          Err(e) => {
            // Log the error but continue with other entries
            eprintln!(
              "Warning: Failed to calculate size of {}: {}",
              path.display(),
              e
            );
          }
        }
      } else if let Ok(metadata) = fs::metadata(&path) {
        total_size += metadata.len();
      }
    }
  }

  Ok(total_size)
}

fn get_trashinfo_mtime(trash_path: &Path, dir_name: &str) -> i64 {
  let info_path = trash_path
    .join("info")
    .join(format!("{}.trashinfo", dir_name));
  if let Ok(metadata) = fs::metadata(&info_path) {
    if let Ok(modified) = metadata.modified() {
      // Convert to seconds since UNIX epoch
      if let Ok(duration) =
        modified.duration_since(SystemTime::UNIX_EPOCH)
      {
        return duration.as_secs() as i64;
      }
    }
  }
  0
}

/// The items in a single trash directory: each `files/<name>` paired
/// with the `info/<name>.trashinfo` that records where it came from.
pub fn get_entries(trash_path: &Path) -> Vec<TrashEntry> {
  let files_dir = trash_path.join("files");
  let info_dir = trash_path.join("info");
  let mut entries = Vec::new();

  if !files_dir.exists() || !info_dir.exists() {
    return entries;
  }

  let info_entries = match fs::read_dir(&info_dir) {
    Ok(info_entries) => info_entries,
    Err(_) => return entries,
  };

  for info_entry in info_entries.flatten() {
    if let Some(entry) =
      entry_from_paths(&files_dir, &info_entry.path(), trash_path)
    {
      entries.push(entry);
    }
  }

  entries
}

fn entry_from_paths(
  files_dir: &Path,
  info_path: &Path,
  trash_path: &Path,
) -> Option<TrashEntry> {
  let info_name =
    info_path.file_name()?.to_string_lossy().to_string();
  let name = info_name.strip_suffix(".trashinfo")?.to_string();

  let files_path = files_dir.join(&name);
  if !files_path.exists() {
    return None;
  }

  let content = fs::read_to_string(info_path).ok()?;
  let mut original_path = None;
  let mut deletion_date = None;

  for line in content.lines() {
    // The spec says the first occurrence of each key wins.
    if let Some(value) = line.strip_prefix("Path=") {
      if original_path.is_some() {
        continue;
      }
      // Relative paths are relative to the directory the trash
      // directory sits in; absolute ones are used as they are. Either
      // may be URL encoded.
      let decoded = match decode(value) {
        Ok(decoded) => decoded.to_string(),
        Err(_) => value.to_string(),
      };
      let full_path = if decoded.starts_with('/') {
        PathBuf::from(decoded)
      } else {
        trash_path.parent().unwrap_or(Path::new("/")).join(decoded)
      };
      original_path = Some(full_path.display().to_string());
    } else if let Some(value) = line.strip_prefix("DeletionDate=") {
      if deletion_date.is_none() {
        deletion_date = Some(value.to_string());
      }
    }
  }

  // The info file is written when the item is trashed, so its mtime
  // is when that happened. `--undo` orders by this and groups by the
  // `DeletionDate` above.
  let trashed_at =
    fs::metadata(info_path).and_then(|m| m.modified()).ok();

  Some(TrashEntry {
    name,
    path: files_path,
    info_path: Some(info_path.to_path_buf()),
    original_path,
    deletion_date,
    trashed_at,
  })
}

#[cfg(test)]
mod tests {
  use super::*;
  use std::ffi::OsStr;
  use std::os::unix::ffi::OsStrExt;

  /// A scratch directory under the system temp dir.
  fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
      "can-{}-{}",
      tag,
      std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    // macOS rewrites /var to /private/var, so only ever compare the
    // canonical spelling.
    fs::canonicalize(&dir).unwrap()
  }

  /// Refusing an item is what keeps one bad name from costing the rest
  /// of the batch, so this is also the test that trashing answers
  /// rather than exits: an earlier version called `fail!` here, which
  /// would have ended the whole test run instead of returning a reason.
  ///
  /// The refusal happens before the filesystem is touched, so the item
  /// need not exist and the test needs no trash directory of its own.
  #[test]
  fn a_name_the_trash_cannot_record_is_refused() {
    let source = PathBuf::from(OsStr::from_bytes(b"caf\xff\xe9.txt"));

    match trash_one(&source, "2026-01-01T00:00:00") {
      Outcome::Failed(reason) => {
        assert!(reason.contains("not valid UTF-8"), "{}", reason);
      }
      Outcome::Trashed => {
        panic!("trashed an item the record could not describe")
      }
    }
  }

  #[test]
  fn moving_an_item_into_the_trash_renames_it() {
    let dir = scratch("moved");
    let source = dir.join("a.txt");
    fs::write(&source, "contents").unwrap();
    let dest = dir.join("b.txt");

    move_into_trash(&source, &dest).unwrap();

    assert!(!source.exists(), "the original is still there");
    assert_eq!(fs::read_to_string(&dest).unwrap(), "contents");

    fs::remove_dir_all(&dir).unwrap();
  }

  #[test]
  fn moving_a_directory_into_the_trash_keeps_its_contents() {
    let dir = scratch("moved-dir");
    let source = dir.join("folder");
    fs::create_dir_all(source.join("inside")).unwrap();
    fs::write(source.join("inside/a.txt"), "contents").unwrap();
    let dest = dir.join("folder-trashed");

    move_into_trash(&source, &dest).unwrap();

    assert!(!source.exists(), "the original is still there");
    assert_eq!(
      fs::read_to_string(dest.join("inside/a.txt")).unwrap(),
      "contents"
    );

    fs::remove_dir_all(&dir).unwrap();
  }
}
