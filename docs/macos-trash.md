# The macOS trash

What macOS records about a trashed item, and what that means for `can`. See [design.md](design.md) for the rules these details drive.

## One volume at a time

`--list`, `--restore` and `--undo` only look at `~/.Trash`. Items trashed from another volume or iCloud Drive go to that volume's or iCloud Drive's trash, where those actions don't see them. `--empty` and `--purge` clear those items directly, but `--purge` only removes the home trash's put-back records. `can --help` says so too.

## Trashing

On macOS `can` trashes through `NSFileManager`'s `trashItemAtURL`, one item per call. That is the call `/usr/bin/trash` makes, so items land in their own volume's trash and the call records where the first item came from, which is what Finder's Put Back and `--restore` need. A macOS bug keeps that record for only the first item `trashItemAtURL` sees per process, so a batch trashes completely but only its first item can be placed; `--undo` refuses such a batch. Each call answers for its own item, so a failure comes with the reason to quote.

The call refuses items inside a File Provider's folder with a permission error, even though Finder moves them: cloud storage services under `~/Library/CloudStorage` (Dropbox, OneDrive, Google Drive) and iCloud Drive under `~/Library/Mobile Documents`. Those items are handed to Finder instead: Finder moves them to the trash it uses for them and records where they came from, as it does for a drag to the Trash. A provider's own folder is never handed over, so a provider can't be trashed as a whole. The hand-off needs automation permission for Finder, the same permission `--empty` needs. Non-UTF-8 paths are omitted from this hand-off.

## Put-back records

Finder keeps the original folder (`ptbL`) and original name (`ptbN`) of each item in `~/.Trash/.DS_Store`, keyed by the name the item has inside the trash. Both are written even when the name didn't change. `ptbL` may be relative to the volume root or missing its leading `/`; an empty value means the volume root itself, and leading spaces are preserved. Without a `ptbN` record, `can` uses the in-trash name as the original name.

Rewriting that store is out of scope for `can`, so a restored item keeps its record and Finder will show it in the Trash until it refreshes.

### Reading the store

A `.DS_Store` is an undocumented B-tree: an allocator block whose offset table is padded out to "the next multiple of 256 entries", followed by pages holding records. Every write-up describes that framing slightly differently, and getting it wrong fails silently — you'd find no records — so rather than rebuild the tree `src/dsstore.rs` scans the file for well-formed records:

    u32 char_count | UTF-16BE key | 4-byte property | 4-byte type | payload

`char_count` counts UTF-16 code units and nothing else; no terminator is included. A record is believed when its property is four printable characters, its type is one we know and its payload fits in the file. Anything else advances the scan by a single byte, so a bad length or an unknown type costs one record rather than the whole file. Every read is bounds checked, so `parse` cannot panic.

`bool` payloads are one byte, `long`, `shor` and `type` payloads are four bytes, and `comp` and `dutc` payloads are eight bytes. `blob` and `ustr` payloads start with a `u32` length; the string length counts UTF-16 code units. Keys reject control characters to reduce false positives, while values may contain them because filenames can contain newlines.

### Records are lazy, and names are reused

Finder writes records lazily, so an item trashed moments ago may not have one yet. It rewrites the store only when its own UI gets an event — switching spaces, opening the Trash — not on a timer and not in answer to an AppleScript request, so an item dragged to the Trash seconds ago may need the Trash opened in Finder before it can be put back.

Names get reused, so a record read moments after a trash can be an older one for a different item that happened to have the same name. `can` therefore only trusts a record when `.DS_Store` has been written since the item was trashed; when it hasn't, `--list` shows `unknown` and restoring refuses rather than guessing.

### When was it trashed

Finder records no deletion date. The filesystem's "date added" — the time the item was created or renamed into its directory, which the move to the trash sets, and the time Finder's Trash window shows — is the move. Where the filesystem keeps no such field, the inode's change time stands in: moving an item updates it.

The change time is only a proxy. Any later metadata change (a permissions tweak, a new extended attribute) moves it forward too, which can make the item look newer than the record that describes it and send `--list`/`--restore` to `unknown` until Finder rewrites the store.

Getting the added time needs a `getattrlist` call, since `stat` carries no such field, and only filesystems that record one answer. Symlinks are not followed: it is the link that was trashed, not whatever it points at.

## Emptying

`--empty` empties `~/.Trash` through Finder, each mounted volume's `.Trashes/<uid>` directly, and iCloud Drive's `.Trash` directly: Finder's `empty trash` script only reaches the home trash, and its `trash` collection does not include another volume's items.

`empty trash` raises an error when the home trash already holds nothing — Finder would put up a dialog instead, and a script cannot answer one. Since `--empty` and `--purge` both run again over a trash the last run left clean, the script asks Finder for the home trash item count and guards the call, so an empty trash is a no-op rather than a failure.

Finder's answer is not the last word: `empty trash` reports success even when a locked item or one owned by someone else survives, and Finder can acknowledge the request before deletion finishes. So `can` polls `~/.Trash` on disk with a deadline instead of trusting Finder's first answer. After the other volumes' and iCloud Drive's trashes are removed directly, every trash is checked on disk. An item still there fails the emptying. A timeout also fails it. An unreadable trash fails it too.

`~/.Trash/.DS_Store` is Finder's file and emptying leaves it alone; the store in each other volume's trash and in iCloud Drive's trash is left alone the same way. It keeps the name and original folder of every item ever trashed, long after the file itself is gone, and deleting it doesn't help on its own: Finder holds the store in memory and writes its copy straight back on its next UI event.

## Purging

`--purge` empties every trash that `--empty` reaches, quits Finder, and removes `~/.Trash/.DS_Store` for good. Other volumes' stores are left behind. The home store is deleted only once Finder is gone, so a write on the way out can't bring the file back; launchd starts Finder again by itself, with an empty store. Finder's windows close and reopen, and anything Finder was copying is interrupted.

## Inspecting the records by hand

`scripts/dsstore-records.pl` dumps the records in a store, so you can see what Finder actually wrote without building `can`. It uses the same scan-the-bytes approach as `src/dsstore.rs`:

    $ scripts/dsstore-records.pl ptb ~/.Trash/.DS_Store
    at 4172: key=notes.txt tag=ptbL type=ustr value=/Users/josh/notes/
    at 4240: key=notes.txt tag=ptbN type=ustr value=notes.txt

The first argument filters on the key (the item's name inside the trash) or the property tag, so `ptb` finds the put-back records and a name finds everything about one item. Omit it for every record. The files default to `~/.Trash/.DS_Store`.