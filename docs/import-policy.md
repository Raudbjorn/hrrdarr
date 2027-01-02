# Import policy settings

Media management → Import policy edits separate TV and movie configuration through
`GET /api/v1/{tv|movies}/import-policy` and `PUT` on the same route. Responses include
`media_type`, `revision`, `skip_free_space_check_when_importing`,
`minimum_free_space_mib`, `download_client_working_folders`, `use_hardlinks`, `import_extra_files` and
`extra_file_extensions`. Updates include the saved revision and all six settings, without a
media-type member.

Minimum free space is an integer from 100 through 2,147,483,647 **MiB**. One MiB is
1,048,576 bytes. Enabling “Skip free-space check when importing” retains the minimum
value; it does not remove validation of that value. Working-folder prefixes are
case-sensitive literals separated by `|`. Whitespace and empty segments are retained
exactly. Only an entirely empty value restores `_UNPACK_|_FAILED_`. The limit is
4096 UTF-8 bytes, rather than 4096 characters. The editor submits the empty value
unchanged and displays the server's normalized response after saving.

The panel retains its draft and pending request across workspace navigation.
Changing media domain or explicitly reloading a dirty draft asks before discarding
it. Writes use the saved revision. A stale revision retains the draft and requires
reload; a missing, unreadable, or server-error response likewise locks further
writes until explicit readback succeeds. Failed readback leaves that lock in place.
There is no automatic write retry. Loading and saving responses are guarded by the
component lifetime and request epoch. A response for another domain is not adopted.

This singleton uses the existing settings-write states independently of unrelated
revision, naming, and quality settings. No new dependency is introduced.

“Use hardlinks instead of copy” is on by default and decides how completed torrents are imported when
their download client has no setting of its own. Usenet downloads are moved out of the folder hrrdarr
named for them, and copied from anywhere else. A Usenet watch folder (blackhole) follows this setting as a
torrent does. See
[transfer modes](download-processing.md). An imported Sonarr or Radarr `CopyUsingHardlinks` value is
applied, and the V3 media management settings read and write it as `copyUsingHardlinks`.

A hardlink is a second name for the same file. Whoever can write to the download, such as the torrent
client, can therefore also change the imported file. Turn the setting off, or choose Copy for one
client, if a program that writes to the download folder is not trusted with the library.

## Extra files

`import_extra_files` is off by default, as in Sonarr and Radarr. When it is on, a file whose extension
is in `extra_file_extensions` is imported with the video it belongs to, by the same transfer: copy,
hardlink or move. The list is normalized to lower case without dots, and an empty list restores
`srt`. Video extensions are refused. V3 reads and writes the settings as `importExtraFiles` and
`extraFileExtensions`, and an imported Sonarr or Radarr value is applied. An extension that is not
supported is left out of an imported list and reported.

A file belongs to a video in these cases:

- Its name starts with the video's name: `Film.en.forced.srt` beside `Film.mkv`.
- It is in a `Subs`, `Subtitles` or `Sub` folder beside the video, and either has the video's name, is
  in a folder with the video's name, or there is no other video in that folder. A video that the same
  scan or manual batch found there counts, even after it was moved away.

It takes the video's name in the library and keeps its language and flag tags. In a subtitle folder,
`2_English (SDH).srt` becomes `.en.sdh.srt`. If that name is taken by different contents, the file gets
a number, such as `Film.2.en.srt`. A library file is never replaced. An upgrade therefore keeps the old
subtitles beside the new ones. The client's own list of files is not consulted, so an unfinished file
that has a matching name is imported as well. A copy is skipped when it would leave less than the minimum free space.

The files follow after the video is committed. A failure is logged as `import_extra_file_failed` and
does not fail the import. A folder scan lists extra files as `extra_file`, or as `extra_files_off`
while the setting is off. After a restart they are only
looked for while the imported video is still at its original path.

## Where it applies

Every import checks the policy of its media type before it touches the library. A file is refused
when the filesystem that holds the title's folder has less available than the file's size plus the
minimum (`minimum_free_space`), or when a folder above the file starts with a working-folder prefix
(`working_folder`). The space is only measured, not reserved. If it cannot be measured, the import
continues. The check is the same for copy, move and hardlink, as in Sonarr and Radarr.

- Downloaded-folder scans reject the file and list the reason.
- A completed download is blocked with `quality_rejected` and the reason. Its receipt page explains
  it. Retry the import after making space or changing the policy.
  The policy is checked again when the import starts, because other imports may have used the space
  while it waited. If it no longer fits, the import stays prepared, its receipt shows the reason, and
  it is checked again every minute.
- A manual import is refused with 409 and the reason as its code, at preview and again when it
  starts, because earlier files of the same batch may have used the space. The preview stays valid
  and can be started later.

## Verification

`frontend/tests/import-policy.test.mjs` covers numeric bounds, UTF-8 byte limits,
exact prefix preservation, domain-scoped request serialization, and conflict or
uncertain write results without automatic retries.
`frontend/tests/import-policy-browser.mjs` uses the owned loopback library fixture
and real policy routes for both-domain isolation, dirty-draft confirmation,
navigation retention, normalized empty values, concurrent-writer conflicts, and a
committed write whose response is lost. An intercepted failed readback checks that
another write remains blocked until successful readback. Run with `UI_URL` and the
locked Playwright dependency ([browser toolchain](library-ui.md#browser-toolchain)).

## Not claimed

The settings-editor tests do not establish filesystem safety under low disk space, full
Media Management parity,
or Sonarr/Radarr runtime equivalence. Browser tests use isolated local state, not
production providers or media. Adding tests does not itself establish that they ran;
record execution results separately.

### Tracking companion files

Imports record companions after the transfer and before journal cleanup. A completed rescan
reconciles local records by title-relative path. The longest matching video stem wins within a
directory. Rename commits the moved paths with the file record. Removing a video retires its
locally discovered records and detaches imported snapshot records. The inventory itself never
grants permission to delete a file from disk.

Both native file extras endpoints and Radarr V3 `GET extrafile` supplement the stored inventory
with live discovery. A stored entry can outlast a disk change until the next successful rescan.
An ambiguous or unreadable import directory needs a later rescan to establish its inventory.

## Media management at runtime

Native and V3 settings share one policy per domain. A successful metadata refresh
queues a title rescan for `always` (default). `after_manual` skips scheduled library
children but includes user-started library passes and individual refreshes.
A busy target or full command queue leaves a durable request for the worker to retry.
`never` skips that automatic step. Explicit disk scans remain available.

`create_empty_folders` creates missing title folders during refresh and rescan.
The configured root or, for a legacy title, the parent directory must already
exist. An empty root with recorded files in either domain is treated as potentially unmounted.
`delete_empty_folders` removes empty title folders and vacated subdirectories after
deletion or file rename. Committed removals leave a durable cleanup request until
the worker checks the folder. Rescans also check visible TV season folders. Cleanup uses
directory removal only, so a retained subtitle, hidden file or other entry protects
the folder. Enabling both options keeps the title directory and prunes empty
subdirectories. Movie `auto_rename_folders` applies the current movie folder format
after file renames using the same no-overwrite journal as explicit folder renames.

TV `user_rejected_extensions` applies to manual imports, completed downloads,
downloaded-folder scans and accompanying extras. Enter comma-separated extensions
with or without a leading dot. Matching ignores case. A rejected scan entry shows
`rejected_extension`.

### Import scripts

Set `use_script_import` and an absolute `script_import_path`. The executable
must be explicitly trusted in the deployment's comma-separated
`HRRDARR_ALLOWED_SCRIPT_PATHS` list. This list is shared with custom notifications.
Keep scripts and their parent directories out of writable media/download folders.
Scripts run as the service user and can perform independent actions outside
hrrdarr's recovery journal. Use idempotent decision scripts that leave files intact.

The executable receives source and destination as two arguments, without shell
expansion, before staging. Its environment contains a fixed `PATH` and variables
prefixed with `Sonarr_` for TV or `Radarr_` for movies. Both include `SourcePath`,
`DestinationPath`, `TransferMode` and `Download_Id` when known. TV includes
`Series_Id`, `Series_Title`, `Series_Path`, `Series_TvdbId` and episode file details.
Movies include `Movie_Id`, `Movie_Title`, `Movie_Year`, `Movie_Path`, `Movie_TmdbId`,
`Movie_ImdbId` and movie file paths.

Exit zero to approve. Print `import`, `defer` or `reject` on its own line for an
explicit decision. `[MoveStatus] DeferMove` defers and `MoveComplete` or
`RenameRequested` under the same prefix approves the planned native transfer.
Nonzero exit, timeout (30 seconds), stdout reaching 8 KiB or unsupported bracketed
directives block admission. A deferred or rejected operation remains in preview.
Retry explicitly after addressing the cause. Once staging starts, recovery uses
the recorded plan without rerunning the script. Scripts cannot replace the planned
path or declare success on behalf of the transfer engine.
