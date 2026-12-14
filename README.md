# can

Command line tool for moving files to the trash as an alternative to `rm`.

## Install

### Cargo

    cargo install can-cli

### Homebrew

    brew tap joshvoigts/can
    brew install can

## Usage

    $ can --help
    Move files to the trash

    Usage: can [OPTIONS] [file]...

    Arguments:
      [file]...  Files to move to the trash

    Options:
      -v, --verbose  Run verbosely
      -l, --list     List trash contents
      -r, --restore  Put back the named items
      -u, --undo     Put back the most recent items
      -E, --empty    Empty trash
      -P, --purge    Empty trash and forget it (macOS)
      -h, --help     Print help
      -V, --version  Print version

    On macOS this only sees ~/.Trash. Items trashed from another volume live in
    that volume's trash, out of reach of --list, --restore, --undo and --purge.

Short options cluster, so `can -vl` is `can --verbose --list`. Use `--` to trash
a file whose name begins with a dash: `can -- -weird-name`.

The actions reject each other: `--list`, `--restore`, `--undo`, `--empty` and `--purge` are one at a time, and only `--restore` takes names, so `can -lE` and `can --undo notes.txt` are refused instead of one flag quietly winning. Nothing is touched when `can` refuses an argument.

### Listing

    $ can --list
    $ can --list --verbose

On Linux the verbose listing includes the deletion date and original path from each item’s `.trashinfo` file. On macOS the original path comes from the put-back records Finder keeps in `~/.Trash/.DS_Store`, which are written lazily — an item trashed moments ago may not have one yet, and there is no deletion date to show.

On macOS `can` only looks at `~/.Trash`. Items trashed from another volume go to that volume’s trash, where `--list`, `--restore` and `--undo` don’t see them and `--purge` doesn’t reach their records. `can --help` says so too.

### Restoring

    $ can --restore "notes.txt 7.52.59 PM"
    $ can --undo

`--restore` puts back the items you name, using the name each one has *inside* the trash, which is what `--list` prints. `--undo` puts back everything that went into the trash along with the most recent item, provided every item has a record of where it came from.

On Linux `can` stamps every item of one invocation with the same deletion date, so a batch comes back together however long it took to trash. macOS records no such stamp, so there `--undo` falls back to grouping items trashed within a second of the newest; a long batch may come back in pieces, and a batch trashed in one go is refused because only its first item has a record.

Restoring never overwrites. If something now sits at the original path, or the original path’s folder is gone, that item stays in the trash and `can` exits non-zero. On macOS the item is moved back with the original name Finder recorded, but Finder’s put-back record is left behind, since rewriting a `.DS_Store` is out of scope; Finder will show the item in the trash until it refreshes.

On macOS, `can` trashes through the system `/usr/bin/trash` command (macOS 15 and later): the underlying system call records where each item came from, so Put Back and `--restore` work straight away — but it does so only for the first item of a batch, which is why `can` hands it the whole batch at once and `--undo` refuses any batch with an item it can’t place. Earlier macOS releases have no such command, and `can` stops rather than trashing an item that couldn’t be put back.

Records are still lazy for items trashed by Finder itself, and names get reused, so a record read moments after a trash can be an older one for a different item that happened to have the same name. `can` only trusts a record when `.DS_Store` has been written since the item was trashed; when it hasn’t, `--list` shows `unknown` and restoring refuses rather than guessing. The trash time comes from the filesystem’s “date added” — the time Finder’s Trash window shows — falling back to the item’s change time where the filesystem keeps no such field. The fallback is a proxy: changing an item’s metadata after trashing — a permissions tweak, a new extended attribute — moves it forward, which can make the item look newer than its record and land it in `unknown` until Finder rewrites the store. Finder rewrites the store only when its own UI gets an event — switching spaces, opening the Trash — not on a timer and not in answer to an AppleScript request, so an item dragged to the Trash seconds ago may need the Trash opened in Finder before it can be put back.

### Emptying

    $ can --empty

On macOS `can` asks Finder to empty the trash, because Finder clears every volume’s trash rather than just `~/.Trash`, and copes with locked files.

`~/.Trash/.DS_Store` is Finder’s file and emptying leaves it alone. It keeps the name and original folder of every item ever trashed, long after the file itself is gone, and deleting it doesn’t help on its own: Finder holds the store in memory and writes its copy straight back on its next UI event.

### Purging

    $ can --purge

`--purge` empties the trash and then removes those records for good. It quits Finder first and deletes the store only once Finder is gone, so a write on the way out can’t bring the file back; launchd starts Finder again by itself, with an empty store. Finder’s windows close and reopen, and anything Finder was copying is interrupted.

If something survives the emptying — locked, or owned by another user — `can` keeps the store and exits non-zero, since that item’s record is the only copy of where it came from.

Leftover records are not a correctness problem in the meantime: `can` only trusts a record written since the item was trashed, and the items they describe no longer exist, so nothing can be restored to the wrong place. What they leak is history — the names of files you deleted and where they used to live. Purging is about that, not about repair.

### Inspecting `.DS_Store`

`scripts/dsstore-records.pl` dumps the records in a store, so you can see what Finder actually wrote without building `can`. It uses the same scan-the-bytes approach as `src/dsstore.rs`:

    $ scripts/dsstore-records.pl ptb ~/.Trash/.DS_Store
    at 4172: key=notes.txt tag=ptbL type=ustr value=/Users/josh/notes/
    at 4240: key=notes.txt tag=ptbN type=ustr value=notes.txt

The first argument filters on the key (the item’s name inside the trash) or the property tag, so `ptb` finds the put-back records and a name finds everything about one item. Omit it for every record. The files default to `~/.Trash/.DS_Store`.

### Release Instructions

Run from the repo root. Each tarball holds a single `can` at its root, which is what the tap formula installs:

    rustup target add aarch64-apple-darwin x86_64-apple-darwin
    cargo build --release --target aarch64-apple-darwin
    cargo build --release --target x86_64-apple-darwin
    mkdir -p ~/builds/release
    tar -czf ~/builds/release/can-0.9.0-aarch64-apple-darwin.tar.gz -C target/aarch64-apple-darwin/release can
    tar -czf ~/builds/release/can-0.9.0-x86_64-apple-darwin.tar.gz -C target/x86_64-apple-darwin/release can
    shasum -a 256 ~/builds/release/can-0.9.0-*.tar.gz

Put each hash under the matching architecture block in `can.rb` in the `joshvoigts/can` tap.
