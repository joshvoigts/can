# Design

The rules `can` follows, and why they are the rules. See [macos-trash.md](macos-trash.md) for how macOS records where an item came from, which most of these rules exist to protect.

## Refuse rather than guess

The actions are one clap group, so `--list`, `--restore`, `--undo`, `--empty` and `--purge` are mutually exclusive, and every action but `--restore` conflicts with file names. `can -lE` and `can --undo notes.txt` are errors instead of one flag quietly winning: a flag that silently lost would leave the user believing something happened that didn't. Since `--restore` is the only action that takes names, the dispatch order in `main` never has to break a tie between what the user asked for.

The same instinct runs through the rest of `can`: an argument `can` refuses leaves the filesystem untouched, and an item it can't place is left in the trash rather than put back somewhere guessed at.

It cuts both ways, though. Finder says it emptied the trash even when something survives, and its `empty trash` script reaches only `~/.Trash`, so `can` empties other volumes' and iCloud Drive's trashes itself and polls `~/.Trash` on disk with a deadline rather than taking Finder's word for it. A timeout, an item still there, or an unreadable trash is a failure. The script asks Finder for the home trash item count before emptying too, since `empty trash` over a trash that already holds nothing raises an error a script cannot answer.

## Restoring never overwrites

`restore_entry` refuses when the original path is taken, and refuses when the original path's folder is gone rather than let a cross-filesystem copy recreate it — that would not be putting the item back. Only a `NotFound` from `symlink_metadata` counts as free, because `Path::exists` follows symlinks and a dangling one would read as free while the move silently replaced it.

A rename can't cross filesystems, so `move_path` copies instead and then removes the trash copy. If that removal fails the user is told, since the item is back but a copy still sits in the trash and the next attempt would be refused as "already exists".

## A batch is all or nothing

Linux writes a `DeletionDate` into each `.trashinfo`, and `can` stamps a whole invocation with one, so an exact match is one command no matter how long the trashing took. macOS records no such stamp, so `same_batch` falls back to items that landed within a second of the newest.

`undo` refuses the whole batch when any of its items has no record of where it came from. A macOS batch trashed in one go keeps a record for its first item only, so putting back what can be placed would strand the rest with nothing to say the undo was half done.

## Records outlive their items

Emptying the trash on macOS leaves the put-back records behind, and a name trashed before can be reused, so a name in the trash can carry a record pointing somewhere else entirely. That is why `get_entries` enumerates the trash and looks records up, rather than the other way round: the items that exist are the truth, and a record is only a claim about one of them.

## Only believe a fresh record

`could_know` compares the store's write time with the item's trash time and trusts the record only when the store has been written since. Unknown timestamps are trusted, since that's the only guess that doesn't throw away good records. Finder writes these records lazily and reuses names, so a record read moments after a trash can be an older one for a different item that happened to have the same name; showing `unknown` and refusing to restore is better than putting an item in the wrong folder.

## Purging is about history, not repair

Leftover records are not a correctness problem: `can` only trusts a record written since the item was trashed, and the items they describe no longer exist, so nothing can be restored to the wrong place. What they leak is history — the names of files you deleted and where they used to live. `--purge` is about that.

This is also why `purge` keeps the store when anything survived the emptying, and exits non-zero: that item's record is the only copy of where it came from.