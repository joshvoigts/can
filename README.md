# can

Command line tool for moving files to the trash as an alternative
to `rm`.

## Install

### Cargo

    cargo install can-cli

### Homebrew

    brew tap joshvoigts/can
    brew install can

## Usage

    $ can --help
    usage: can [options] file ...
        -v, --verbose                    Run verbosely
        -l, --list                       List trash contents
        -r, --restore                    Put back the named items
        -u, --undo                       Put back the most recent items
        -E, --empty                      Empty trash
        -h, --help                       Show this message

### Listing

    $ can --list
    $ can --list --verbose

On Linux the verbose listing includes the deletion date and original
path from each item's `.trashinfo` file. On macOS the original path
comes from the put-back records Finder keeps in `~/.Trash/.DS_Store`,
which are written lazily — an item trashed moments ago may not have
one yet, and there is no deletion date to show.

### Restoring

    $ can --restore "notes.txt 7.52.59 PM"
    $ can --undo

`--restore` puts back the items you name, using the name each one has
*inside* the trash, which is what `--list` prints. `--undo` puts back
everything that went into the trash along with the most recent item,
so `can a b c` followed by `can --undo` returns all three; it groups
by the second, so items from separate commands a second apart stay
separate.

Restoring never overwrites. If something now sits at the original
path, or the original path's folder is gone, that item stays in the
trash and `can` exits non-zero. On macOS the item is moved back with
the original name Finder recorded, but Finder's put-back record is
left behind, since rewriting a `.DS_Store` is out of scope; Finder
will show the item in the trash until it refreshes.

On macOS, `can` trashes through the system `/usr/bin/trash` command
(macOS 15 and later), one path at a time: the underlying system call
records where each item came from, so Put Back and `--restore` work
straight away — but it does so only for the first item of a batch,
which is why `can` never passes it more than one path. Earlier
releases have no such command, and `can` stops rather than trashing
an item that couldn't be put back.

Records are still lazy for items trashed by Finder itself, and names
get reused, so a record read moments after a trash can be an older one
for a different item that happened to have the same name. `can` only
trusts a record when `.DS_Store` has been written since the item was
trashed; when it hasn't, `--list` shows `unknown` and restoring
refuses rather than guessing. Finder rewrites the store only when its
own UI gets an event — switching spaces, opening the Trash — not on a
timer and not in answer to an AppleScript request, so an item dragged
to the Trash seconds ago may need the Trash opened in Finder before it
can be put back.

### Emptying

    $ can --empty

On macOS `can` asks Finder to empty the trash, because Finder clears
every volume's trash rather than just `~/.Trash`, and copes with
locked files.

Once the trash is empty, `can` also removes `~/.Trash/.DS_Store`,
which otherwise keeps the name and original folder of every item ever
trashed, long after the file itself is gone. It only does this when
the trash really is empty, so records for items that survived a failed
empty are kept, and it tolerates failure: Finder holds that file in
memory and can write it back, so treat this as hygiene rather than
erasure.

### Release Instructions

    cargo build --release
    cd ~/builds/release
    tar -czf can-0.1.0-x86_64-apple-darwin.tar.gz can
    shasum -a 256 can-0.1.0-x86_64-apple-darwin.tar.gz
