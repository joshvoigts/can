use crate::shared::copy_path;
use crate::shared::get_all_trash_paths;
use crate::shared::get_home_trash_path;
use crate::shared::move_path;
use crate::shared::remove_path;
use crate::shared::Outcome;
use crate::shared::TrashEntry;
use jiff::ZonedDateTime;
use std::collections::HashMap;
use std::collections::HashSet;
use std::env::consts;
use std::ffi::OsString;
use std::fs;
use std::fs::{File, OpenOptions};
use std::io::{self, BufWriter, Write};
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::time::SystemTime;
use urlencoding::{decode, encode};

pub fn empty_trash(verbose: bool) {
  let mut trash_paths = get_all_trash_paths();
  // Home trash may also appear as a per-device trash.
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

  if verbose {
    println!("Trash emptied");
  }
}

pub fn get_topdir_trash_paths() -> Vec<PathBuf> {
  let mut trash_paths = Vec::new();
  if consts::OS != "linux" {
    return trash_paths;
  }

  let Ok(mounts) = read_mounts() else {
    return trash_paths;
  };
  let uid = get_current_uid();
  for (mount_point, fs_type) in mounts {
    if is_pseudo_filesystem(&fs_type) {
      continue;
    }
    if let Some(trash_path) = trash_path_at(&mount_point, uid) {
      trash_paths.push(trash_path);
    }
  }

  trash_paths
}

fn decode_mount_field(field: &str) -> PathBuf {
  let bytes = field.as_bytes();
  let mut decoded = Vec::with_capacity(bytes.len());
  let mut index = 0;
  while index < bytes.len() {
    if bytes[index] == b'\\' && index + 3 < bytes.len() {
      let digits = &bytes[index + 1..index + 4];
      if digits.iter().all(|b| (b'0'..=b'7').contains(b)) {
        let value = u16::from(digits[0] - b'0') * 64
          + u16::from(digits[1] - b'0') * 8
          + u16::from(digits[2] - b'0');
        if value <= u16::from(u8::MAX) {
          decoded.push(value as u8);
          index += 4;
          continue;
        }
      }
    }
    decoded.push(bytes[index]);
    index += 1;
  }
  PathBuf::from(OsString::from_vec(decoded))
}

fn read_mounts() -> io::Result<Vec<(PathBuf, String)>> {
  let content = fs::read_to_string("/proc/mounts")?;
  Ok(
    content
      .lines()
      .filter_map(|line| {
        let mut parts = line.split_whitespace();
        let _device = parts.next()?;
        let mount_point = parts.next()?;
        let fs_type = parts.next()?;
        Some((decode_mount_field(mount_point), fs_type.to_string()))
      })
      .collect(),
  )
}

fn is_pseudo_filesystem(fs_type: &str) -> bool {
  matches!(
    fs_type,
    "proc"
      | "sysfs"
      | "tmpfs"
      | "devpts"
      | "devtmpfs"
      | "cgroup"
      | "cgroup2"
      | "securityfs"
      | "pstore"
      | "bpf"
      | "tracefs"
      | "debugfs"
      | "hugetlbfs"
      | "mqueue"
      | "autofs"
      | "configfs"
      | "fusectl"
      | "selinuxfs"
      | "rpc_pipefs"
      | "binfmt_misc"
  )
}

fn mount_point_for_path(
  path: &Path,
  mounts: &[(PathBuf, String)],
) -> Option<PathBuf> {
  mounts
    .iter()
    .filter(|(mount_point, fs_type)| {
      !is_pseudo_filesystem(fs_type) && path.starts_with(mount_point)
    })
    .max_by_key(|(mount_point, _)| mount_point.components().count())
    .map(|(mount_point, _)| mount_point.clone())
}

fn trash_path_at(topdir: &Path, uid: u32) -> Option<PathBuf> {
  let trash_method1 = topdir.join(".Trash").join(uid.to_string());
  if trash_method1.exists() && is_valid_trash_dir(&trash_method1) {
    return Some(trash_method1);
  }

  let trash_method2 = topdir.join(format!(".Trash-{}", uid));
  if trash_method2.exists() {
    return Some(trash_method2);
  }

  None
}

fn get_trash_path_for_file(file_path: &Path) -> Option<PathBuf> {
  let canonical_path = file_path.canonicalize().ok()?;
  let home_trash = get_home_trash_path();
  let mounts = read_mounts().unwrap_or_default();
  Some(select_trash_path(
    &canonical_path,
    &home_trash,
    &mounts,
    get_current_uid(),
  ))
}

fn select_trash_path(
  source: &Path,
  home_trash: &Path,
  mounts: &[(PathBuf, String)],
  uid: u32,
) -> PathBuf {
  let home_path = fs::canonicalize(home_trash)
    .unwrap_or_else(|_| home_trash.to_path_buf());
  let (Some(source_topdir), Some(home_topdir)) = (
    mount_point_for_path(source, mounts),
    mount_point_for_path(&home_path, mounts),
  ) else {
    return home_trash.to_path_buf();
  };

  if source_topdir == home_topdir {
    return home_trash.to_path_buf();
  }

  trash_path_at(&source_topdir, uid)
    .unwrap_or_else(|| home_trash.to_path_buf())
}

fn is_valid_trash_dir(trash_dir: &Path) -> bool {
  let files_dir = trash_dir.join("files");
  let info_dir = trash_dir.join("info");
  files_dir.is_dir() && info_dir.is_dir()
}

fn get_current_uid() -> u32 {
  unsafe { libc::getuid() }
}

pub fn move_file_to_trash(files: &[PathBuf]) -> Vec<Outcome> {
  let deletion_date = ZonedDateTime::now()
    .strftime("%Y-%m-%dT%H:%M:%S")
    .to_string();

  files
    .iter()
    .map(|source_path| trash_one(source_path, &deletion_date))
    .collect()
}

fn trash_one(source_path: &Path, deletion_date: &str) -> Outcome {
  // .trashinfo can only record UTF-8 paths.
  if source_path.to_str().is_none() {
    return Outcome::Failed("its name is not valid UTF-8".into());
  }

  let Some(trash_path) = get_trash_path_for_file(source_path) else {
    return Outcome::Failed("no trash directory for it".into());
  };

  trash_one_into(source_path, &trash_path, deletion_date)
}

fn trash_one_into(
  source_path: &Path,
  trash_path: &Path,
  deletion_date: &str,
) -> Outcome {
  if let Err(e) = create_trash_directories(trash_path) {
    return Outcome::Failed(format!("could not make a trash: {e}"));
  }

  let files_dir = trash_path.join("files");
  let info_dir = trash_path.join("info");

  let Some(file_name) =
    source_path.file_name().and_then(|name| name.to_str())
  else {
    return Outcome::Failed("it has no file name".into());
  };

  let dest_name = find_unique_name(&files_dir, &info_dir, file_name);
  let dest_path = files_dir.join(&dest_name);
  let info_path = info_dir.join(format!("{}.trashinfo", dest_name));

  if info_path.exists() || dest_path.exists() {
    return Outcome::Failed("a name in the trash is taken".into());
  }

  let source_is_dir = source_path.is_dir();
  if let Err(e) = move_into_trash(source_path, &dest_path) {
    return Outcome::Failed(format!("could not move it in: {e}"));
  }

  if let Err(err) = create_atomic_trashinfo(
    &info_path,
    source_path,
    trash_path,
    deletion_date,
  ) {
    return match restore_after_failed_info(source_path, &dest_path) {
      Ok(()) => Outcome::Failed(format!(
        "could not record it: {err}; restored the original"
      )),
      Err(restore_err) => Outcome::Failed(format!(
        "could not record it: {err}; could not restore the original: {restore_err}; trashed copy remains at {}",
        dest_path.display()
      )),
    };
  }

  if source_is_dir {
    update_directorysizes_cache(trash_path, &dest_name);
  }

  Outcome::Trashed
}

fn restore_after_failed_info(
  source: &Path,
  trashed: &Path,
) -> Result<(), String> {
  match fs::symlink_metadata(source) {
    Ok(_) => {
      return Err(format!("{} already exists", source.display()));
    }
    Err(e) if e.kind() == io::ErrorKind::NotFound => {}
    Err(e) => return Err(e.to_string()),
  }

  if let Some(parent) = source.parent() {
    if !parent.is_dir() {
      return Err(format!("{} no longer exists", parent.display()));
    }
  }

  move_path(trashed, source).map_err(|e| e.to_string())
}

fn move_into_trash(source: &Path, dest: &Path) -> io::Result<()> {
  if fs::rename(source, dest).is_ok() {
    return Ok(());
  }

  copy_path(source, dest)?;

  // Avoid leaving the item in both places.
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

  let home_trash = get_home_trash_path();
  let is_home_trash = trash_path == home_trash;

  let original_path_str = if is_home_trash {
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
    original_path.display().to_string()
  };

  let encoded_path = encode(&original_path_str);

  let info_content = format!(
    "[Trash Info]\nPath={}\nDeletionDate={}\n",
    encoded_path, deletion_date
  );

  if let Some(parent_dir) = info_path.parent() {
    fs::create_dir_all(parent_dir)?;
  }

  let file = OpenOptions::new()
    .write(true)
    .create_new(true)
    .open(&temp_path)?;

  let result = (|| -> io::Result<()> {
    let mut writer = BufWriter::new(file);
    writer.write_all(info_content.as_bytes())?;
    writer.flush()?;
    fs::rename(&temp_path, info_path)
  })();

  if result.is_err() {
    let _ = fs::remove_file(&temp_path);
  }
  result
}

fn update_directorysizes_cache(trash_path: &Path, dir_name: &str) {
  let cache_path = trash_path.join("directorysizes");
  let dir_path = trash_path.join("files").join(dir_name);

  if let Ok(dir_size) = calculate_directory_size(&dir_path) {
    let mtime = get_trashinfo_mtime(trash_path, dir_name);

    let mut cache_entries: HashMap<String, (u64, i64)> =
      HashMap::new();
    let mut cache_names: HashMap<String, String> = HashMap::new();
    if let Ok(content) = fs::read_to_string(&cache_path) {
      for line in content.lines() {
        let mut iter = line.splitn(3, ' ');
        let size = iter.next().and_then(|s| s.parse::<u64>().ok());
        let mtime = iter.next().and_then(|s| s.parse::<i64>().ok());
        let encoded_name = iter.next().map(|s| s.to_string());
        if let (Some(size), Some(mtime), Some(encoded_name)) =
          (size, mtime, encoded_name)
        {
          let Ok(decoded_name) = decode(&encoded_name) else {
            eprintln!(
              "Warning: failed to decode directorysizes entry: {}",
              encoded_name
            );
            continue;
          };
          let decoded_name = decoded_name.into_owned();
          cache_entries.insert(decoded_name.clone(), (size, mtime));
          cache_names.insert(decoded_name, encoded_name);
        }
      }
    }

    let encoded_dir_name = encode(dir_name);
    cache_entries.insert(dir_name.to_string(), (dir_size, mtime));
    cache_names
      .insert(dir_name.to_string(), encoded_dir_name.to_string());

    let temp_path = cache_path.with_extension("tmp");
    match File::create(&temp_path).and_then(|file| {
      let mut writer = BufWriter::new(file);

      let files_dir = trash_path.join("files");
      let mut seen_entries = HashSet::new();
      if let Ok(entries) = fs::read_dir(&files_dir) {
        for entry in entries.flatten() {
          seen_entries
            .insert(entry.file_name().to_string_lossy().into_owned());
        }
      }

      for (name, (size, mtime)) in cache_entries {
        if seen_entries.contains(&name) {
          let encoded_name = cache_names.get(&name).unwrap_or(&name);
          let line = format!("{} {} {}\n", size, mtime, encoded_name);
          writer.write_all(line.as_bytes())?;
        }
      }

      writer.flush()
    }) {
      Ok(_) => {
        if let Err(e) = fs::rename(&temp_path, &cache_path) {
          eprintln!(
            "Warning: failed to update directorysizes: {}",
            e
          );
          let _ = fs::remove_file(&temp_path);
        }
      }
      Err(e) => {
        eprintln!("Warning: failed to write directorysizes: {}", e);
        let _ = fs::remove_file(&temp_path);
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
      if let Ok(duration) =
        modified.duration_since(SystemTime::UNIX_EPOCH)
      {
        return duration.as_secs() as i64;
      }
    }
  }
  0
}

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
    if let Some(value) = line.strip_prefix("Path=") {
      if original_path.is_some() {
        continue;
      }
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

  fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
      "can-{}-{}",
      tag,
      std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    // Compare canonical paths because macOS rewrites /var.
    fs::canonicalize(&dir).unwrap()
  }

  fn scratch_trash(tag: &str) -> (PathBuf, PathBuf) {
    let dir = scratch(tag);
    let trash = dir.join("trash");
    fs::create_dir_all(trash.join("files")).unwrap();
    fs::create_dir_all(trash.join("info")).unwrap();
    (dir, trash)
  }

  #[test]
  fn mount_fields_decode_octal_escapes() {
    assert_eq!(
      decode_mount_field(r"/mnt/My\040Drive\134backup"),
      PathBuf::from("/mnt/My Drive\\backup")
    );
  }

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

  #[test]
  fn nested_file_uses_its_mount_trash() {
    let dir = scratch("nested-trash");
    let volume = dir.join("volume");
    let nested = volume.join("folder");
    fs::create_dir_all(&nested).unwrap();
    let source = nested.join("a.txt");
    fs::write(&source, "contents").unwrap();
    let home_trash = dir.join("home-trash");
    let volume_trash = volume.join(".Trash-123");
    fs::create_dir_all(volume_trash.join("files")).unwrap();
    fs::create_dir_all(volume_trash.join("info")).unwrap();
    let mounts = vec![
      (PathBuf::from("/"), "ext4".to_string()),
      (volume, "ext4".to_string()),
    ];

    let selected =
      select_trash_path(&source, &home_trash, &mounts, 123);

    assert_eq!(selected, volume_trash);
    fs::remove_dir_all(&dir).unwrap();
  }

  #[test]
  fn same_filesystem_uses_home_trash() {
    let dir = scratch("home-trash-selection");
    let source_dir = dir.join("folder");
    fs::create_dir(&source_dir).unwrap();
    let source = source_dir.join("a.txt");
    fs::write(&source, "contents").unwrap();
    let home_trash = dir.join("home-trash");
    let other_trash = dir.join(".Trash-123");
    fs::create_dir_all(other_trash.join("files")).unwrap();
    fs::create_dir_all(other_trash.join("info")).unwrap();
    let mounts = vec![(dir.clone(), "ext4".to_string())];

    let selected =
      select_trash_path(&source, &home_trash, &mounts, 123);

    assert_eq!(selected, home_trash);
    fs::remove_dir_all(&dir).unwrap();
  }

  #[test]
  fn moving_a_directory_writes_its_size_cache() {
    let (dir, trash) = scratch_trash("cache-move");
    let source = dir.join("folder%20name");
    fs::create_dir_all(source.join("inside")).unwrap();
    fs::write(source.join("inside/a.txt"), "contents").unwrap();

    let outcome =
      trash_one_into(&source, &trash, "2026-01-01T00:00:00");
    assert!(matches!(outcome, Outcome::Trashed));

    let cache =
      fs::read_to_string(trash.join("directorysizes")).unwrap();
    assert!(cache.starts_with("8 "), "{}", cache);
    assert!(cache.contains("folder%2520name"), "{}", cache);
    fs::remove_dir_all(&dir).unwrap();
  }

  #[test]
  fn malformed_size_cache_does_not_fail_trashing() {
    let (dir, trash) = scratch_trash("cache-bad");
    fs::write(trash.join("directorysizes"), "1 1 %FF\n").unwrap();
    let source = dir.join("folder");
    fs::create_dir(&source).unwrap();

    let outcome =
      trash_one_into(&source, &trash, "2026-01-01T00:00:00");
    assert!(matches!(outcome, Outcome::Trashed));

    let cache =
      fs::read_to_string(trash.join("directorysizes")).unwrap();
    assert!(cache.contains("folder"), "{}", cache);
    fs::remove_dir_all(&dir).unwrap();
  }

  #[test]
  fn failed_info_rename_removes_the_temporary_file() {
    let (dir, trash) = scratch_trash("info-rename");
    let original = dir.join("a.txt");
    fs::write(&original, "contents").unwrap();
    let info_path = trash.join("info/a.txt.trashinfo");
    fs::create_dir(&info_path).unwrap();

    let result = create_atomic_trashinfo(
      &info_path,
      &original,
      &trash,
      "2026-01-01T00:00:00",
    );

    assert!(result.is_err());
    assert!(!trash.join("info/a.txt.trashinfo.tmp").exists());
    fs::remove_dir_all(&dir).unwrap();
  }

  #[test]
  fn failed_info_write_restores_the_original() {
    let (dir, trash) = scratch_trash("info-rollback");
    let source = dir.join("a.txt");
    fs::write(&source, "contents").unwrap();
    fs::create_dir(trash.join("info/a.txt.trashinfo.tmp")).unwrap();

    let outcome =
      trash_one_into(&source, &trash, "2026-01-01T00:00:00");
    let Outcome::Failed(reason) = outcome else {
      panic!("trashing unexpectedly succeeded");
    };

    assert!(reason.contains("restored the original"), "{reason}");
    assert_eq!(fs::read_to_string(&source).unwrap(), "contents");
    assert!(!trash.join("files/a.txt").exists());
    fs::remove_dir_all(&dir).unwrap();
  }

  #[test]
  fn rollback_refuses_to_overwrite_and_preserves_copy() {
    let dir = scratch("rollback-conflict");
    let source = dir.join("a.txt");
    let trashed = dir.join("trashed.txt");
    fs::write(&source, "original").unwrap();
    fs::write(&trashed, "trashed").unwrap();

    let result = restore_after_failed_info(&source, &trashed);

    assert!(result.is_err());
    assert_eq!(fs::read_to_string(&source).unwrap(), "original");
    assert_eq!(fs::read_to_string(&trashed).unwrap(), "trashed");
    fs::remove_dir_all(&dir).unwrap();
  }
}
