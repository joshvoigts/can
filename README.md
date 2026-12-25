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
    that volume's trash, out of reach of --list, --restore and --undo.
    --empty and --purge empty those trashes too, but leave their records behind.

Short options cluster, so `can -vl` is `can --verbose --list`. Use `--` to trash a file whose name begins with a dash: `can -- -weird-name`.

The actions reject each other: `--list`, `--restore`, `--undo`, `--empty` and `--purge` are one at a time, and only `--restore` takes names, so `can -lE` and `can --undo notes.txt` are refused instead of one flag quietly winning. Nothing is touched when `can` refuses an argument.

With no action, `can` trashes the files you name. A name that cannot be trashed is reported and the rest carry on, as with `rm`; `can` exits non-zero if any of them failed.

### Listing

    $ can --list
    $ can --list --verbose

`--verbose` adds the deletion date and the original path of each item, or `unknown` where `can` can't say where it came from. An empty trash lists nothing, the same as the other actions staying quiet; `--verbose` on an empty trash says `Trash is empty`.

On macOS `can` only sees `~/.Trash`. Items trashed from another volume go to that volume's trash, where `--list`, `--restore` and `--undo` don't reach them.

### Restoring

    $ can --restore "notes.txt 7.52.59 PM"
    $ can --undo

`--restore` puts back the items you name, using the name each one has *inside* the trash, which is what `--list` prints. `--undo` puts back everything that went into the trash along with the newest item, provided every item has a record of where it came from.

Restoring never overwrites. If something now sits at the original path, or the original path's folder is gone, that item stays in the trash and `can` exits non-zero.

On macOS the item comes back with the name Finder recorded, but Finder's put-back record is left behind, so the Trash window may still show the item until Finder refreshes.

### Emptying

    $ can --empty

On macOS `can` asks Finder to empty `~/.Trash`, then empties other volumes' and iCloud Drive's trashes directly. It checks the trashes afterward and exits non-zero if anything survives. An already-empty trash is not an error.

### Purging

    $ can --purge

macOS only. `--purge` empties every trash that `--empty` reaches, quits Finder, and removes the home trash's put-back records. It leaves other volumes' `.DS_Store` records behind. Quitting Finder closes and reopens its windows and interrupts anything it was copying.

If something survives the emptying — locked, or owned by another user — `can` keeps the records and exits non-zero.

## Docs

- [Design](docs/design.md) — why `can` refuses rather than guesses, how it groups a batch, and why restoring never overwrites.
- [The Linux trash](docs/linux-trash.md) — trash layout, `.trashinfo` records, and moving items between filesystems.
- [The macOS trash](docs/macos-trash.md) — how macOS records where an item came from, what `can` reads to find out, and how to inspect those records by hand.

## Release Instructions

Run from the repo root. Each tarball holds a single `can` at its root, which is what the tap formula installs. Derive the version from `Cargo.toml` so the names can't drift from it:

    version=$(grep -m1 '^version' Cargo.toml | cut -d'"' -f2)
    rustup target add aarch64-apple-darwin x86_64-apple-darwin
    cargo build --release --target aarch64-apple-darwin
    cargo build --release --target x86_64-apple-darwin
    mkdir -p ~/builds/release
    tar -czf ~/builds/release/can-$version-aarch64-apple-darwin.tar.gz -C target/aarch64-apple-darwin/release can
    tar -czf ~/builds/release/can-$version-x86_64-apple-darwin.tar.gz -C target/x86_64-apple-darwin/release can
    shasum -a 256 ~/builds/release/can-$version-*.tar.gz

Tag the release `v$version` and check the asset names on it match the formula's URLs before publishing. Then put each hash under the matching architecture block in `can.rb` in the `joshvoigts/can` tap, and bump its `version`.