//! Minimal reader for the put-back records Finder keeps in a Trash
//! directory's `.DS_Store`.
//!
//! A `.DS_Store` is an undocumented B-tree: an allocator block whose
//! offset table is padded out to "the next multiple of 256 entries",
//! followed by pages holding records. That framing is described
//! slightly differently by every write-up, and getting it wrong fails
//! silently (we'd find no records), so instead of rebuilding the tree
//! this scans the file for well-formed records:
//!
//!     u32 char_count | UTF-16BE key | 4-byte property | 4-byte type | payload
//!
//! `char_count` counts UTF-16 code units and nothing else; no
//! terminator is included.
//!
//! A record is only believed when its property is four printable
//! characters, its type is one we know and its payload fits in the
//! file. Anything else advances the scan by a single byte, so a bad
//! length or an unknown type costs us one record rather than the whole
//! file. Every read is bounds checked; `parse` cannot panic.
//!
//! Finder writes `ptbL` (the original parent directory) and `ptbN`
//! (the original name) for each item, and those are what make "Put
//! Back" work. Both are written even when the name didn't change.
//! Writes are lazy, so an item trashed moments ago may not have its
//! records on disk yet, and emptying the trash leaves records behind
//! for items that are gone — which is why we enumerate the trash and
//! look records up, rather than the other way round. A name trashed
//! before can also carry an older record pointing somewhere else, so
//! a caller needs the store's write time to tell a current record from
//! a leftover one.

use std::collections::HashMap;
use std::fs;
use std::path::Path;

/// Longest key, in UTF-16 code units, that we'll believe. Finder allows
/// 255 bytes of filename; this is generous slack.
const MAX_KEY_CHARS: u32 = 1024;

#[derive(Debug, Default, Clone, PartialEq)]
pub struct PutBack {
  /// Original parent directory as Finder stored it, or `None` when
  /// there was no `ptbL` record at all. It may be relative to the
  /// volume root and may be missing its leading `/`. An empty string
  /// is the volume root itself: Finder stores a file trashed from `/`
  /// that way.
  pub location: Option<String>,
  /// Original name, which differs from the in-trash name when Finder
  /// had to rename the item to avoid a collision.
  pub original_name: String,
}

impl PutBack {
  /// The original path of `trashed_name`, or `None` when Finder left no
  /// usable location record.
  pub fn path(&self, trashed_name: &str) -> Option<String> {
    // No trimming: a leading space is a legal first component of a
    // relative location, and the value can't end in whitespace since
    // it ends in `/`.
    let location = self.location.as_deref()?;
    let name = if self.original_name.is_empty() {
      trashed_name
    } else {
      self.original_name.as_str()
    };
    let mut path =
      String::with_capacity(location.len() + name.len() + 2);
    if !location.starts_with('/') {
      path.push('/');
    }
    path.push_str(location);
    if !path.ends_with('/') {
      path.push('/');
    }
    path.push_str(name);
    Some(path)
  }
}

/// Read the put-back records of a Trash `.DS_Store`, keyed by the name
/// the item has *inside* the trash.
pub fn put_back_records(ds_store: &Path) -> HashMap<String, PutBack> {
  match fs::read(ds_store) {
    Ok(data) => parse(&data),
    Err(_) => HashMap::new(),
  }
}

fn parse(data: &[u8]) -> HashMap<String, PutBack> {
  let mut records: HashMap<String, PutBack> = HashMap::new();
  let mut pos = 0;
  while pos < data.len() {
    match record_at(data, pos) {
      Some(record) => {
        if let Some(property) = record.put_back_property() {
          // Finder only writes these as `ustr`. A `ptbL` of some
          // other type is a false positive and must not overwrite a
          // record we already have.
          if let Some(value) = record.value {
            let entry = records.entry(record.key).or_default();
            if property == *b"ptbL" {
              entry.location = Some(value);
            } else {
              entry.original_name = value;
            }
          }
        }
        pos = record.end;
      }
      None => pos += 1,
    }
  }
  records
}

struct Record {
  key: String,
  property: [u8; 4],
  /// Payload string, for the types that carry text.
  value: Option<String>,
  end: usize,
}

impl Record {
  fn put_back_property(&self) -> Option<[u8; 4]> {
    match &self.property {
      prop @ b"ptbL" | prop @ b"ptbN" => Some(*prop),
      _ => None,
    }
  }
}

fn record_at(data: &[u8], pos: usize) -> Option<Record> {
  let key_chars = be_u32(data, pos)?;
  if key_chars == 0 || key_chars > MAX_KEY_CHARS {
    return None;
  }
  let key_start = pos.checked_add(4)?;
  let key_end = key_start.checked_add(key_chars as usize * 2)?;
  let key = decode_key(data.get(key_start..key_end)?)?;

  let property_at = key_end;
  let property: [u8; 4] =
    data.get(property_at..property_at + 4)?.try_into().ok()?;
  if !property.iter().all(|b| b.is_ascii_graphic()) {
    return None;
  }

  let type_at = property_at + 4;
  let ty: [u8; 4] =
    data.get(type_at..type_at + 4)?.try_into().ok()?;
  let body = type_at + 4;
  let end = payload_end(data, &ty, body)?;

  let value = if &ty == b"ustr" {
    decode_utf16_be(data.get(body + 4..end)?)
  } else {
    None
  };

  Some(Record {
    key,
    property,
    value,
    end,
  })
}

/// Offset just past the payload of a record whose type starts at
/// `type_at`, or `None` if the type is unknown or the payload would run
/// past the end of the file.
fn payload_end(
  data: &[u8],
  ty: &[u8; 4],
  body: usize,
) -> Option<usize> {
  let end = match ty {
    b"long" | b"shor" | b"type" => body.checked_add(4)?,
    b"bool" => body.checked_add(1)?,
    // `comp` is an f64, `dutc` a Mac timestamp.
    b"comp" | b"dutc" => body.checked_add(8)?,
    b"blob" => {
      let len = be_u32(data, body)? as usize;
      body.checked_add(4)?.checked_add(len)?
    }
    b"ustr" => {
      let chars = be_u32(data, body)? as usize;
      body.checked_add(4)?.checked_add(chars.checked_mul(2)?)?
    }
    _ => return None,
  };
  if end > data.len() {
    return None;
  }
  Some(end)
}

fn be_u32(data: &[u8], at: usize) -> Option<u32> {
  let bytes = data.get(at..at.checked_add(4)?)?;
  Some(u32::from_be_bytes(bytes.try_into().ok()?))
}

/// Decode big-endian UTF-16, rejecting odd lengths and lone
/// surrogates.
fn decode_utf16_be(bytes: &[u8]) -> Option<String> {
  if !bytes.len().is_multiple_of(2) {
    return None;
  }
  let units: Vec<u16> = bytes
    .chunks(2)
    .map(|pair| u16::from_be_bytes([pair[0], pair[1]]))
    .collect();
  String::from_utf16(&units).ok()
}

/// A record key. Real Finder keys never contain control characters,
/// so rejecting them makes false positives much likelier to fail.
/// Values are exempt: filenames may legitimately contain newlines.
fn decode_key(bytes: &[u8]) -> Option<String> {
  let text = decode_utf16_be(bytes)?;
  if text.chars().any(|c| c.is_control()) {
    return None;
  }
  Some(text)
}

#[cfg(test)]
mod tests {
  use super::*;

  fn utf16_be(text: &str) -> Vec<u8> {
    text.encode_utf16().flat_map(|u| u.to_be_bytes()).collect()
  }

  /// One record: key length, UTF-16 key, property, type, payload.
  fn record(
    key: &str,
    property: &str,
    ty: &str,
    payload: &[u8],
  ) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend((key.encode_utf16().count() as u32).to_be_bytes());
    out.extend(utf16_be(key));
    out.extend(property.as_bytes());
    out.extend(ty.as_bytes());
    out.extend(payload);
    out
  }

  fn ustr(text: &str) -> Vec<u8> {
    let units = utf16_be(text);
    let mut out = Vec::new();
    out.extend(((units.len() / 2) as u32).to_be_bytes());
    out.extend(units);
    out
  }

  fn store(records: &[Vec<u8>]) -> Vec<u8> {
    // Allocation-free prefix: the scanner resyncs over the B-tree
    // framing, so a stand-in is enough.
    let mut out = vec![0u8; 32];
    for rec in records {
      out.extend(rec);
    }
    out
  }

  #[test]
  fn reads_location_and_name() {
    let data = store(&[
      record("notes.txt", "ptbL", "ustr", &ustr("/Users/josh/Dev/")),
      record("notes.txt", "ptbN", "ustr", &ustr("notes.txt")),
    ]);
    let records = parse(&data);
    let put_back = records.get("notes.txt").unwrap();
    assert_eq!(
      put_back.location.as_deref(),
      Some("/Users/josh/Dev/")
    );
    assert_eq!(put_back.original_name, "notes.txt");
    assert_eq!(
      put_back.path("notes.txt").as_deref(),
      Some("/Users/josh/Dev/notes.txt")
    );
  }

  #[test]
  fn keeps_original_name_when_finder_renamed() {
    let trashed = "db.sqlite3 7.52.59 PM";
    let data = store(&[
      record(trashed, "ptbL", "ustr", &ustr("/Users/josh/")),
      record(trashed, "ptbN", "ustr", &ustr("db.sqlite3")),
    ]);
    let records = parse(&data);
    assert_eq!(
      records.get(trashed).unwrap().path(trashed).as_deref(),
      Some("/Users/josh/db.sqlite3")
    );
  }

  #[test]
  fn adds_missing_leading_slash() {
    let data = store(&[record(
      "a.png",
      "ptbL",
      "ustr",
      &ustr("Users/josh/Desktop/"),
    )]);
    let records = parse(&data);
    assert_eq!(
      records.get("a.png").unwrap().path("a.png").as_deref(),
      Some("/Users/josh/Desktop/a.png")
    );
  }

  #[test]
  fn keeps_spaces_at_the_start_of_a_relative_location() {
    let data =
      store(&[record("a.png", "ptbL", "ustr", &ustr(" My Folder/"))]);
    let records = parse(&data);
    assert_eq!(
      records.get("a.png").unwrap().path("a.png").as_deref(),
      Some("/ My Folder/a.png")
    );
  }

  #[test]
  fn falls_back_to_trashed_name_without_a_name_record() {
    let data = store(&[record(
      "folder 10.05.24 PM",
      "ptbL",
      "ustr",
      &ustr("/Users/josh/"),
    )]);
    let records = parse(&data);
    assert_eq!(
      records
        .get("folder 10.05.24 PM")
        .unwrap()
        .path("folder 10.05.24 PM")
        .as_deref(),
      Some("/Users/josh/folder 10.05.24 PM")
    );
  }

  #[test]
  fn a_file_trashed_from_the_root_goes_back_to_the_root() {
    // Finder stores an empty `ptbL` for a file trashed from `/`, which
    // is a location, not a missing record.
    let data = store(&[record("a.png", "ptbL", "ustr", &ustr(""))]);
    let records = parse(&data);
    assert_eq!(
      records.get("a.png").unwrap().path("a.png").as_deref(),
      Some("/a.png")
    );
  }

  #[test]
  fn no_location_record_means_no_path() {
    let data =
      store(&[record("a.png", "ptbN", "ustr", &ustr("a.png"))]);
    let records = parse(&data);
    assert_eq!(records.get("a.png").unwrap().path("a.png"), None);
  }

  #[test]
  fn ignores_other_properties() {
    let data = store(&[
      record(".", "bwsp", "blob", &[0, 0, 0, 2, 1, 2]),
      record(".", "vSrn", "long", &[0, 0, 0, 1]),
      record("a.png", "ptbL", "ustr", &ustr("/tmp/")),
    ]);
    let records = parse(&data);
    assert_eq!(records.len(), 1);
    assert!(records.contains_key("a.png"));
  }

  #[test]
  fn resyncs_past_an_unknown_type() {
    let data = store(&[
      record("weird", "ptbL", "zzzz", &[0, 0, 0, 0]),
      record("a.png", "ptbL", "ustr", &ustr("/tmp/")),
    ]);
    let records = parse(&data);
    assert_eq!(
      records.get("a.png").unwrap().location.as_deref(),
      Some("/tmp/")
    );
  }

  #[test]
  fn non_ascii_properties_are_not_records() {
    let data = store(&[record(
      "a.png",
      "ptb\u{00e9}",
      "ustr",
      &ustr("/tmp/"),
    )]);
    let records = parse(&data);
    assert!(records.is_empty());
  }

  #[test]
  fn skips_the_types_finder_actually_writes() {
    let data = store(&[
      record(".", "bwsp", "blob", &[0, 0, 0, 16, 1, 2, 3]),
      record(".", "modD", "dutc", &[0; 8]),
      record(".", "vSrn", "shor", &[0, 0, 0, 1]),
      record(".", "dscl", "bool", &[1]),
      record(".", "icvp", "comp", &[0; 8]),
      record("a.png", "Iloc", "type", &[0, 0, 0, 0]),
      record("a.png", "ptbL", "ustr", &ustr("/tmp/")),
    ]);
    let records = parse(&data);
    assert_eq!(records.len(), 1);
    assert_eq!(
      records.get("a.png").unwrap().location.as_deref(),
      Some("/tmp/")
    );
  }

  #[test]
  fn non_text_put_back_records_do_not_clobber() {
    let data = store(&[
      record("a.png", "ptbL", "ustr", &ustr("/tmp/")),
      record("a.png", "ptbL", "long", &[0, 0, 0, 0]),
      record("a.png", "ptbN", "bool", &[0]),
    ]);
    let records = parse(&data);
    let put_back = records.get("a.png").unwrap();
    assert_eq!(put_back.location.as_deref(), Some("/tmp/"));
    assert_eq!(put_back.original_name, "");
  }

  #[test]
  fn values_may_contain_control_characters() {
    // A newline is legal in a macOS filename, and Finder renames the
    // item in the trash, so the name record is where it shows up.
    let trashed = "line break.txt 10.05.24 PM";
    let data = store(&[
      record(trashed, "ptbL", "ustr", &ustr("/tmp/")),
      record(trashed, "ptbN", "ustr", &ustr("line\nbreak.txt")),
    ]);
    let records = parse(&data);
    assert_eq!(
      records.get(trashed).unwrap().path(trashed).as_deref(),
      Some("/tmp/line\nbreak.txt")
    );
  }

  /// Verbatim bytes from a Trash `.DS_Store`: the `ptbN` record Finder
  /// wrote for `db.sqlite3`, which it had renamed to `db.sqlite3
  /// 7.52.59 PM` in the trash. Finder writes `ptbN` even when the name
  /// didn't change, and the key length is a plain code-unit count.
  #[test]
  fn reads_a_record_finder_actually_wrote() {
    let data: &[u8] = &[
      0x00, 0x00, 0x00, 0x0a, // key: 10 code units
      0x00, 0x64, 0x00, 0x62, 0x00, 0x2e, 0x00, 0x73, 0x00, 0x71,
      0x00, 0x6c, 0x00, 0x69, 0x00, 0x74, 0x00, 0x65, 0x00, 0x33,
      0x70, 0x74, 0x62, 0x4e, // ptbN
      0x75, 0x73, 0x74, 0x72, // ustr
      0x00, 0x00, 0x00, 0x0a, // 10 code units
      0x00, 0x64, 0x00, 0x62, 0x00, 0x2e, 0x00, 0x73, 0x00, 0x71,
      0x00, 0x6c, 0x00, 0x69, 0x00, 0x74, 0x00, 0x65, 0x00, 0x33,
    ];
    let records = parse(data);
    assert_eq!(records.len(), 1);
    let put_back = records.get("db.sqlite3").unwrap();
    assert_eq!(put_back.original_name, "db.sqlite3");
    assert_eq!(put_back.location, None);
  }

  #[test]
  fn truncated_input_never_panics() {
    let data = store(&[
      record("a.png", "ptbL", "ustr", &ustr("/One/")),
      record("b.png", "ptbN", "ustr", &ustr("b.png")),
      record(".", "bwsp", "blob", &[0, 0, 0, 16, 1, 2, 3]),
      record(".", "modD", "dutc", &[0; 8]),
      record("c.png", "Iloc", "long", &[0, 0, 0, 1]),
    ]);
    let full = parse(&data);
    assert_eq!(full.len(), 2);
    for end in 0..=data.len() {
      let records = parse(&data[..end]);
      // A prefix may cut a record in half, but what it does return
      // must be a complete record: no invented keys and no partial
      // values.
      for (key, put_back) in &records {
        let expected = full.get(key).expect("invented key");
        assert!(
          put_back.location.is_none()
            || put_back.location == expected.location
        );
        assert!(
          put_back.original_name.is_empty()
            || put_back.original_name == expected.original_name
        );
      }
    }
  }

  #[test]
  fn missing_file_yields_no_records() {
    let records =
      put_back_records(Path::new("/nonexistent/.DS_Store"));
    assert!(records.is_empty());
  }
}
