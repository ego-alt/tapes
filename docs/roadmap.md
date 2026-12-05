# Tapes roadmap

What's left to do. What's built is in the README; how it got there is in git history.

## Next

- **Keep an album or artist on this device**, as a tape can be (offline.js keeps songs by id; it needs only the menu item and a way to follow the album). *Small.*
- **Recently played / Recently added rows** at the top of Music (the remembered sort covers it for now). *Small.*
- **Search podcasts from the shelf too.** The shelf searches the whole music library; episodes are only searchable inside a show. Move search to the server if libraries outgrow the browser. *Medium.*

## Backlog

- **`--prune-covers`**: housekeeping for orphaned cover thumbnails.
- **More tests** for the cleanup, sort and browse logic (the API's safety nets are covered).
- **Hash-based track identity**, only if something starts reorganising existing files: switch identity from `file_path` to `file_hash`, which already exists.
- **beets** (shelved): possibly a future interactive enrichment tool, never automated.
