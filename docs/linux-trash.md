# The Linux trash

## Layout and discovery

The home trash is `$XDG_DATA_HOME/Trash`, usually `~/.local/share/Trash`. Other trashes use `.Trash/<uid>` or `.Trash-<uid>`. The `.Trash/<uid>` form takes precedence, and is only valid when both `files/` and `info/` are directories.

Files on the home trash's filesystem use the home trash. Files on other mounts use an existing per-volume trash at the mount point, falling back to the home trash. To find existing trashes, `can` scans `/proc/mounts` and skips pseudo filesystems that cannot hold a user's trash. Home trash is always included, and duplicate paths are removed before emptying.

## Trash info

Each item in `files/<name>` has a corresponding `info/<name>.trashinfo`. Its `Path=` value is URL-encoded, and `DeletionDate=` records when `can` trashed it. One timestamp is shared by every item in an invocation so `--undo` can recognize the batch even when copying takes time.

Home trash paths are made relative to the XDG data home when possible; per-volume trash paths are absolute. When reading, relative paths are resolved against the trash directory's parent. The first occurrence of each key wins. The info file's modification time supplies `trashed_at`, used for undo ordering and as the listing fallback when `DeletionDate` is absent.

`.trashinfo` can only record UTF-8 paths. `can` refuses non-UTF-8 source names rather than trashing an item without an accurate put-back record.

## Moving and collisions

`can` chooses a name absent from both `files/` and `info/`, moves the item, and then writes the info file through a temporary file and rename. A cross-filesystem move copies first and removes the source afterward; if that removal fails, the copied trash item is removed so the item is not left in both places.

If writing the info file fails after the move, `can` tries to restore the original path. If restoration cannot complete, it leaves the trashed copy in place and reports its location.

After moving a directory, `can` updates `directorysizes` with its recursive size, the info file's modification time, and the URL-encoded name. The cache is rewritten through a temporary file, and entries for items no longer in `files/` are dropped. Cache failures produce warnings without failing the trash operation.
