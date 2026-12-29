# Torrent and Usenet Blackhole

Select **Torrent Blackhole** or **Usenet Blackhole** in Providers. Each client writes requests to an existing local handoff folder and reads finished files from a separate watch folder. An external downloader must collect each request and preserve its filename stem as the name of the completed job directory. hrrdarr never pauses, resumes, removes or moves the downloader's jobs.

For example, a TV request with receipt token `abc...` uses the following layout. Real tokens contain 64 hexadecimal digits.

```text
/downloads
+-- requests
|   +-- tv
|   |   +-- abc....torrent
|   |   +-- .hrrdarr-abc....receipt
|   +-- movies
+-- completed
    +-- tv
    |   +-- abc...
    |       +-- Harbor.S01E01.1080p.WEB-DL.mkv
    +-- movies
```

## Configuration

1. Create both roots on the host running hrrdarr. Saving the client creates each configured category subdirectory that is missing. Use absolute normalized paths without links. Keep the roots separate from one another and from library folders. Use different lowercase category names for TV and movies.
2. Run both services under the same account. Only that account should have write permission on the category directories, job directories and files. Configure the downloader to ignore hidden files and pick up only the selected public request extensions. Use a local filesystem supporting atomic no-replace rename and directory sync.
3. Configure completed files directly inside the token directory. Only regular files are accepted. Nested directories, symbolic links and special files block observation. Incomplete artifacts and recent changes keep the job pending. File and directory timestamps must have settled for 30 seconds. For a file with a second hardlink, such as an imported one, only the modification time counts.
4. Use **Test draft** to check access. A missing root, a missing category subdirectory, a file or link in the path and a permission problem each have their own message, which names the handoff or watch folder. hrrdarr never creates the roots. Save disabled until the downloader uses this layout. When enabling [owned download processing](download-processing.md), use copy mode and an explicit [path mapping](remote-path-mappings.md) for each domain on `localhost`. Both sides of the mapping must refer to the same local watch path. Redirecting to another directory is refused.

A native torrent settings object can look like this.

```json
{
  "implementation": "torrentblackhole",
  "handoff_folder": "/downloads/requests",
  "watch_folder": "/downloads/completed",
  "save_magnet_files": true,
  "tv": { "category": "tv" },
  "movies": { "category": "movies" }
}
```

For NZBs, choose `usenetblackhole` and omit `save_magnet_files`. An unused domain must be `null`. Optional scope tags participate in normal client selection. The clients do not support queue priorities or imported categories. Torrent magnet output requires explicit opt-in and uses `.magnet`. Otherwise supply torrent metainfo. Usenet submits NZB documents. The adapter uses the existing bounded HTTP transport for locators.

## Recovery and limits

The worker records the submission identity before handoff. The adapter reserves a private claim, stages the payload in an anonymous file, syncs it, publishes it with a no-replace hard link, then renames the claim into the receipt and syncs the directory. The receipt binds the provider, domain, target, payload and directory identities. Once finalized, the receipt survives immediate downloader pickup and allows reconciliation without another submission. Publication confirms handoff only. It does not prove that the downloader processed or completed a job.

Publication never replaces an existing request or media file: a competing entry is a conflict, not an overwrite. The staged bytes live in an anonymous file reached through `/proc/self/fd`, so an interrupted write leaves no named partial file behind.

Changing `save_magnet_files` only affects new submissions. Existing receipts remain valid when the setting changes.

Keep hidden receipts intact. An interruption can leave a claim or a published file without its receipt. Recovery is read-only and only accepts a claim whose device, inode and payload digest match the private record; a claim alone stays ambiguous and is never republished. Review it against the downloader and the database before intervening. A missing mount is visible as a failure rather than a silent success, and a request or media file that already exists is reported as a conflict. After an edit or a replacement of the folders, the client still lists every receipt that is in its handoff folder, and looks for the output in the current watch folder. Move the hidden receipts and the unfinished output along with the folders. Receipts that stay behind are no longer listed, and their downloads count as deleted. A submission that was not confirmed before the change needs the user to [adopt it](rss.md#execution-and-recovery): the token of the receipt covers the provider, target, payload and original folders, and the record must equal the one in the database. A refresh is bounded to 1,000 receipts and 10,000 total entries. Each job can contain up to 2,048 files. There is no automated receipt pruning.

Snapshot reconstruction imports compatible folder pairs as disabled configurations. Both source paths must end in the same supported category component. Unsupported layouts and custom magnet extensions stay in the reconciliation report. Check the downstream token-directory convention before enabling an imported client.
