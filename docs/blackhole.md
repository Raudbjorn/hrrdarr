# Torrent and Usenet Blackhole

Select **Torrent Blackhole** or **Usenet Blackhole** in Providers. Each client writes requests to an existing local handoff folder and reads finished files from a separate watch folder. The request file is named after the cleaned release title, as in Sonarr and Radarr, so a downloader that names the finished job after the torrent or NZB is matched by name. A job directory named after the receipt token is still accepted for downloaders configured to preserve the request's filename stem. hrrdarr never pauses, resumes, removes or moves the downloader's jobs.

For example, a TV request with receipt token `abc...` uses the following layout. Real tokens contain 64 hexadecimal digits.

```text
/downloads
+-- requests
|   +-- tv
|   |   +-- Harbor.S01E01.1080p.WEB-DL.torrent
|   |   +-- .hrrdarr-abc....receipt
|   +-- movies
+-- completed
    +-- tv
    |   +-- Harbor.S01E01.1080p.WEB-DL
    |       +-- Harbor.S01E01.1080p.WEB-DL.mkv
    +-- movies
```

## Configuration

1. Create both roots on the host running hrrdarr. Saving the client creates each configured category subdirectory that is missing. Use absolute normalized paths without links. Keep the roots separate from one another and from library folders. Use different lowercase category names for TV and movies.
2. Run both services under the same account. Only that account should have write permission on the category directories, job directories and files. Configure the downloader to ignore hidden files and pick up only the selected public request extensions. Use a local filesystem supporting atomic no-replace rename and directory sync.
3. Let the downloader name the finished job after the torrent or NZB, as it normally does. hrrdarr matches a job directory whose cleaned name equals the release title, the torrent's content name or the magnet's display name, and a loose video file directly in the watch category folder whose cleaned name (with or without its extension) matches one of those. A directory named after the receipt token keeps the original convention. Regular files are listed recursively through the job's own subfolders, up to six levels and 2,048 files; group-writable files and files of another account are accepted, while the configured category directories stay private to the service account. Symbolic links and special files under an authorized name block observation; elsewhere they are skipped. Incomplete artifacts and recent changes keep the job pending. File and directory timestamps must have settled for 30 seconds. For a file with a second hardlink, such as an imported one, only the modification time counts.
4. Use **Test draft** to check access. A missing root, a missing category subdirectory, a file or link in the path and a permission problem each have their own message, which names the handoff or watch folder. hrrdarr never creates the roots. Save disabled until the downloader uses this layout. When enabling [owned download processing](download-processing.md), use copy mode and an explicit [path mapping](remote-path-mappings.md) for each domain on `localhost`. Both sides of the mapping must refer to the same local watch path. Redirecting to another directory is refused.

A native torrent settings object can look like this.

```json
{
  "implementation": "torrentblackhole",
  "handoff_folder": "/downloads/requests",
  "watch_folder": "/downloads/completed",
  "save_magnet_files": true,
  "magnet_file_extension": ".magnet",
  "read_only": true,
  "tv": { "category": "tv" },
  "movies": { "category": "movies" }
}
```

For NZBs, choose `usenetblackhole` and omit `save_magnet_files`, `magnet_file_extension` and `read_only`. An unused domain must be `null`. Optional scope tags participate in normal client selection. The clients do not support queue priorities or imported categories. Torrent magnet output requires explicit opt-in and defaults to `.magnet`; `magnet_file_extension` accepts any leading-dot ASCII alphanumeric extension up to 16 bytes except reserved/executable suffixes (`.torrent`, `.receipt`, `.claim`, `.nzb`, `.strm`, `.exe`, `.bat`, `.cmd`, `.sh`, `.com`, `.scr`, `.msi`, `.ps1`). `read_only` defaults to `true`; when set to `false`, connection tests also verify write access on the watch category directory. Otherwise supply torrent metainfo. Usenet submits NZB documents. The adapter uses the existing bounded HTTP transport for locators.

## Recovery and limits

The worker records the submission identity before handoff. The adapter reserves a private claim, stages the payload in an anonymous file, syncs it, publishes it with a no-replace hard link, then renames the claim into the receipt and syncs the directory. The receipt binds the provider, domain, target, payload and directory identities, and records the public handoff file name and the output names it authorizes. Once finalized, the receipt survives immediate downloader pickup and allows reconciliation without another submission. Receipts written before title-named handoffs carry no names and authorize only the token directory. Publication confirms handoff only. It does not prove that the downloader processed or completed a job.

Publication never replaces an existing request or media file: a competing entry is a conflict, not an overwrite. Output already on disk under a name the receipt would authorize — a token directory, a matching job folder or a matching loose video file — is reported as a preexisting download for the user to settle, never adopted as the new submission's completed data. Output names are also reserved against other pending handoffs: a submission whose names overlap an existing receipt is refused the same way, and if two receipts ever claim one watch entry (a race or an older publication), that entry completes neither of them. The staged bytes live in an anonymous file reached through `/proc/self/fd`, so an interrupted write leaves no named partial file behind.

Changing `save_magnet_files` only affects new submissions. Existing receipts remain valid when the setting changes.

Keep hidden receipts intact. An interruption can leave a claim or a published file without its receipt. Recovery is read-only and only accepts a claim whose device, inode and payload digest match the private record; a claim alone stays ambiguous and is never republished. Review it against the downloader and the database before intervening. A missing mount is visible as a failure rather than a silent success, and a request or media file that already exists is reported as a conflict. After an edit or a replacement of the folders, the client still lists every receipt that is in its handoff folder, and looks for the output in the current watch folder. Move the hidden receipts and the unfinished output along with the folders. Receipts that stay behind are no longer listed, and their downloads count as deleted. A submission that was not confirmed before the change needs the user to [adopt it](rss.md#execution-and-recovery): the token of the receipt covers the provider, target, payload and original folders, and the record must equal the one in the database. A refresh is bounded to 1,000 receipts and 10,000 total entries. Each job can contain up to 2,048 files. There is no automated receipt pruning.

Snapshot reconstruction imports compatible folder pairs as disabled configurations, preserving `readOnly` and valid `magnetFileExtension` settings. Both source paths must end in the same supported category component. Unsupported layouts and invalid magnet extensions stay in the reconciliation report. Imported clients match finished jobs by name like new ones; a downloader configured to preserve the token-directory convention keeps working.
