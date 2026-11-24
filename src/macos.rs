use crate::dsstore;
use crate::fail;
use crate::shared::TrashEntry;
use std::fs;
use std::path::Path;
use std::process;
use std::process::Command;
use std::str::from_utf8;

/// The items in a single trash directory: `~/.Trash` itself (unlike
/// Linux, macOS keeps no `files`/`info` split), enriched with the
/// put-back records Finder left behind when it trashed them.
pub fn get_entries(trash_path: &Path) -> Vec<TrashEntry> {
  let put_back =
    dsstore::put_back_records(&trash_path.join(".DS_Store"));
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
    let original_path =
      put_back.get(&name).and_then(|record| record.path(&name));
    entries.push(TrashEntry {
      name,
      original_path,
      deletion_date: None,
    });
  }

  entries
}

pub fn empty_trash(verbose: bool) {
  let as_cmd = "tell application \"Finder\" to empty trash";
  let res = run_applescript(as_cmd.to_string());
  if res.is_ok() && verbose {
    println!("Trash emptied");
  }
}

pub fn move_file_to_trash(files: &[String]) {
  let mut as_list = "{ POSIX file \"".to_owned();
  as_list.push_str(&files.join("\", POSIX file \""));
  as_list.push_str("\"}");
  let mut as_cmd =
    "tell application \"Finder\" to delete ".to_owned();
  as_cmd.push_str(&as_list);
  let res = run_applescript(as_cmd);
  if let Err(err) = res {
    fail!("can: Applescript error: {}", err);
  }
}

fn run_applescript(as_cmd: String) -> Result<String, String> {
  let res = Command::new("osascript").args(["-e", &as_cmd]).output();
  match res {
    Ok(output) => {
      if !output.stderr.is_empty() {
        let err = from_utf8(&output.stderr)
          .unwrap_or("Unknown UTF-8 error")
          .to_owned();
        return Err(err);
      }
      Ok(from_utf8(&output.stdout).unwrap_or("").to_owned())
    }
    Err(err) => Err(err.to_string()),
  }
}
