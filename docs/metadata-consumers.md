# Local metadata files

Migration 0121 creates two disabled settings. Migration 0122 preserves these settings and adds six more disabled records. An enabled writer keeps its files current automatically after imports and metadata refreshes (migration 0172, below) and permits a user-requested export. Enabling, disabling and previewing leave media files alone.

| Domain | Implementation | Target ID | Output |
| --- | --- | --- | --- |
| tv | plex | Series | `.plexmatch` |
| movies | mediabrowser | Library movie | `movie.xml` |
| tv | kodi | Series | `tvshow.nfo` |
| tv | kodi | Series and episode | Media basename with `.nfo` |
| tv | wdtv or roksbox | Series and episode | Media basename with `.xml` |
| movies | kodi | Library movie | `movie.nfo` or media basename with `.nfo` |
| movies | wdtv or roksbox | Library movie | Media basename with `.xml` |

The optional `episode_id` selects one linked episode in the specified series. For a shared file, selecting any linked episode exports one sidecar containing all linked episodes in season and episode order. Kodi, WDTV and Roksbox use consecutive XML fragments with no wrapper. Read them as a sequence, since an XML document parser expects a single root. The optional `use_movie_filename` applies only to Kodi movies and selects the media basename when true. Relative names may include one season subdirectory. File-based naming requires an existing regular media file and binds the preview to that inode. WDTV and Roksbox use the same XML pathname with different formats. Choose one per file. A conflicting export stops without replacing the first one.

Use the domain prefix `/api/v1/{domain}/metadata-consumers`.

1. GET the catalog. PUT `/{implementation}` with the current revision, enabled flag and episode_mappings flag. Only Plex accepts episode mappings. Use the returned revision for the next step.
2. POST `/{implementation}/preview` with library_id, root_folder_id and revision. The registered root must directly contain the unique series or movie directory. The service accepts no custom output path or markup. Inspect the filename and content.
3. Explicitly confirm with POST `/{implementation}/write` containing the original target object under `target` and the returned `proof`. The proof checks freshness. Host authorization remains required. A changed target, different file or changed settings requires a fresh preview. If the call times out, check the file and preview again before another write.

Preview and write require local database ownership, a symlink-free directory walk, directory creation timestamps and at most 1 MiB of rendered content. Plex mappings use up to 10,000 linked episodes and reject ambiguous multi-season files or combined specials. The movie writer uses available title, year, IMDb ID, runtime, status and genres. These exports do not contact a server or download artwork.

Publication uses a synchronized Linux anonymous temporary file and an atomic link through `/proc/self/fd`. Unsupported filesystems fail closed. An identical single-link regular file is accepted without modification. A different file requires manual reconciliation. The export never overwrites or deletes it. A created or identical file is recorded as hrrdarr's (below), so later automatic writes keep it current. As with imports, operate with exclusive control of library paths. A concurrent external rename during the final link cannot redirect that link away from the pinned directory, but can detach the directory from its expected path.

## Document fields

The following fields describe the native writers. Optional values depend on catalog data and writer options. A refresh or new catalog add populates the series facts added in migration 0175. A sparse refresh keeps previously recorded facts. The writer never guesses a premiere date from a year.

| Writer | Document | Fields |
| --- | --- | --- |
| Plex | Series | Title, year, TVDB and IMDb IDs and optional episode mappings |
| Kodi | Series | Title, TVDB ID, TVDB/IMDb/TMDb unique IDs, genres, status, year, plot, premiere date, network as studio, certification as mpaa, TVDB rating out of ten, optional episode guide and TVDB URL |
| Kodi | Episode | Title, season, episode, air date, plot and TVDB unique ID |
| WDTV | Episode | ID, title, series and episode names, season and episode numbers, first air date, genre, series cast with character names and overview |
| Roksbox | Episode | Series and episode title with numbering, air date in year, genre, first three series actors with character names, certification (UNRATED if missing or unsupported), description and length |
| Media Browser | Movie | Local title, overview, production year, IMDb identifiers, TMDb rating (zero if absent), library added date when available, running time, status, genres and lock flag |
| Kodi | Movie | Title, genres, TMDb ID, TMDb/IMDb unique IDs, year, runtime, plot, studio, certification, optional collection and URLs |
| WDTV | Movie | ID, title, genre and overview |
| Roksbox | Movie | Title, year, genre, certification, description and length |

Plex writes one mapping per file. A file spanning seasons uses the first season in episode order. A shared specials file uses only the first special. Series cast comes from TV adds and refreshes starting with migration 0271. Refresh older series to populate it.

Kodi writes ordered cast, named seasons and the last air date of ended series. Episodes can carry display numbering, directors and writers. File-bound documents can include aspect ratio, bitrate, frame rate, scan type, runtime and HDR information. Movie documents can include outline, tagline, countries, trailer, critic and user ratings, top-250 rank, collection overview and preview links. New renders start with zero plays and an empty last-played field because no player history is available. Player compatibility remains unverified.

## Automatic writes

Before the first import, a refresh can finish without writing anything. If the registered root is accessible, the title folder is absent and the title has no file records, the worker skips the title without creating a directory or scheduling retries. The first import queues a new write. A missing root or a missing folder with recorded media still requires attention.

Migration 0172 adds two tables.

* `metadata_write_jobs` holds one durable job per series or movie. A committed import (`import_history`) and a metadata refresh that succeeds queue a job, but only while a writer in that domain is enabled. Repeated events coalesce into the one job, and each enqueue bumps its `generation`.
* `metadata_files` records the sidecars hrrdarr wrote, by path, writer and owner, with a content hash.

The command worker runs one due job per tick, and only when no command is waiting. A job runs under the same library permit as imports and explicit exports. A pass renders every enabled writer's documents for the title through the same planner as preview. Kodi movies are named after the media file, as Radarr's default is; a `movie.nfo` an explicit export created or adopted is kept current as well. A document is written only next to an existing regular media file.

Ownership is content-addressed. A file at a sidecar path is hrrdarr's only while its bytes hash to the recorded `sha256`, or to the `pending_sha256` recorded before a write that may not have finished. The rules follow from that:

* **Missing file:** created from an anonymous inode and linked. It is never partial.
* **Identical file:** left untouched. Repeated passes do not rewrite. An identical file hrrdarr never recorded stays the user's: an automatic pass does not adopt it (only an explicit export does), so once the render changes, that write fails as `metadata_file_user_owned`.
* **hrrdarr's own file:** replaced by `renameat2(RENAME_EXCHANGE)`. The file exchanged out is then checked. If it changed since it was read, it is the user's edit, so it is exchanged back and the new document is dropped. If yet another save landed before that exchange back, it comes out instead; it is kept beside the document as `<name>.hrrdarr-kept-<id>` rather than deleted. A long name is shortened so the kept name fits 255 bytes.
* **Recognized external document**. A successful disk rescan queues the enabled writers for that title. At their expected NFO and XML paths, they can register matching UTF-8 documents in `metadata_imports` (migration 0305). The importer checks the document type, identifiers or title, and episode numbering for every part of a shared file. Recognition is tracked separately for each writer. Read errors preserve the prior observation for retry. The file stays externally owned. Later writes skip an unchanged match and a fresh rescan can recognize edits. This does not read arbitrary filenames or import player history into the library.
* **Anything else:** left exactly as it is. This includes a file that was there first, a file of ours that the user edited, a symbolic link or a hard-linked file. The job fails as `metadata_file_user_owned` and drops the ownership record. The pass still writes the title's other documents.

### Artwork

A worker pass also copies the title's artwork for the Kodi, WDTV and Roksbox writers. Plex and MediaBrowser write no images. The copies come from the artwork cache (`src/artwork`), whose sources are the covers the last metadata refresh recorded in `artwork_sources`. Names follow the upstream writers, and the extension follows the cached image type (`jpg`, `png`, `gif` or `webp`):

| Writer | Files in the title folder |
| --- | --- |
| Kodi | every recorded cover by type: `poster`, `fanart`, `banner`, `clearlogo`, `logo`, `landscape` |
| WDTV | the poster (or the first recorded cover) as `folder` |
| Roksbox | the poster (or the first recorded cover) named after the title folder |

Artwork copies follow the same ownership rules as documents. Two writers can give an image the same name (a title folder named `poster` gives Roksbox the name of Kodi's poster, and one named `fanart` gives Roksbox's poster the name of Kodi's fanart). The copy stays while either enabled writer gives the name. Writers that give it to the same cover write the same bytes, so either updates it. For different covers, the writer that recorded it keeps it; once that writer no longer writes that very file (its cover may now have another image type, and so another extension), or has retired the copy, the other takes it over. If both give the name different bytes, the second fails as a user-owned file. When a cover changes image type, the old copy is retired, including another writer's, unless that writer still gives the name. If another writer still writes that exact file (one PNG shared by Kodi's fanart and Roksbox's poster, until the fanart turns GIF), the copy passes to that writer instead, whichever runs first. If the other writer's image type cannot be learnt at that moment, nothing is retired, that writer keeps its copy, and the job is deferred like an unavailable copy (below) rather than failing as a user-owned file. Documents are never handed over this way. A cover whose source disappears, or whose image type changes, has its old copy retired, and the worker removes it only while its bytes are still hrrdarr's. If the provider cannot answer and the cache holds no earlier copy of the same source, the copy is deferred: the pass still writes everything else, and the job retries with the transient backoff (`metadata_artwork_unavailable`). When the cache does hold an earlier copy, that copy is written and nothing is deferred, including when every download slot stays busy until the pass's artwork deadline. When the pass otherwise finishes, a fixed failure in it takes precedence: the job fails instead and waits for a retry or the next import or refresh (see the failure kinds below). A filesystem or storage error later in the same pass ends it as a transient failure, which retries even after an earlier fixed failure. A provider without the image writes nothing. A title folder that is also another title's or a root folder gets no artwork, as it gets no documents; this is checked again once the provider has answered, so a folder registered as a root meanwhile gets no copy either, and the artwork already recorded there is not retired. If the artwork cache cannot start (its HTTP client fails to build; the log shows `metadata_sidecar_artwork_disabled`), the worker writes documents only: artwork targets are skipped, nothing is deferred, and the jobs finish without `metadata_artwork_unavailable`. The copies are written by the next pass after a restart, which an import or refresh queues.

With Kodi season images enabled, a series poster also supplies `season-all-poster.jpg`. Season banners supplied by the provider produce `season01-banner.jpg`, `season02-banner.jpg` and so on, with `season-specials-banner.jpg` for season zero.

Migration 0189 records season poster and episode still sources on TV add and refresh. Automatic writes fetch them through the artwork transport and encode non-JPEG images as JPEG. A shared file uses its first episode for the still. WDTV and Roksbox locate season folders using a linked media file directly inside the season folder. A series with a flat file layout has no separate folder for those season images.

| Writer | Season poster | Episode still |
| --- | --- | --- |
| Kodi | `season01-poster.jpg` or `season-specials-poster.jpg` in the series folder | `<stem>-thumb.jpg` |
| WDTV | `folder.jpg` in the season folder | `<stem>.metathumb` |
| Roksbox | `<season folder name>.jpg` inside that folder | `<stem>.jpg` |

A pass has a 20-second budget, which keeps it inside the worker's idle deadline. It always handles at least one document. A pass that runs out records where it stopped (`resume_consumer`, `resume_target`, and `resume_episode` for an episode document or still, which finds it again if an earlier episode file was deleted meanwhile), and the next tick continues from there. The first failure is carried in `last_error` while the job stays pending. A pass that finishes deletes its job, unless its generation moved meanwhile, in which case the job runs again. Failures are handled by kind:

* **Fixed failures** fail the job at once. These are a user-owned file or a title folder that is not directly inside a root folder. The job waits for a retry or the next import or refresh.
* **Transient failures** (filesystem or storage) retry after 1, 5, 15 and 60 minutes. The fifth failure parks the job.

The catalog (`GET /api/v1/{domain}/metadata-consumers`) includes `jobs`: the queued count and up to 50 failed jobs, each with title, error, affected path and attempts. `POST /retry` with `{}` or `{"owner_id": N}` queues failed jobs again. The settings page lists failures with a retry button for each title and one for all failures.

### Writer options

Each writer offers the options Sonarr and Radarr offer for it, with their defaults (migration 0173). `GET` lists them under `options`; a `PUT` may carry `options` with the keys to change, and absent keys keep their value. A key the writer does not offer is refused with 400, even with a `null` value; `null` for an offered key keeps its value.

| Writer | Options (default) |
| --- | --- |
| Plex | `plex_match_file` (on) |
| Kodi TV | `series_metadata` (on), `series_episode_guide` (off), `series_url` (off), `episode_image_thumb` (off), `episode_metadata` (on), `series_images` (on), `season_images` (on), `episode_images` (on) |
| WDTV, Roksbox TV | `episode_metadata` (on), `series_images` (on), `season_images` (on), `episode_images` (on) |
| Media Browser | `movie_metadata` (on) |
| Kodi movies | `movie_metadata` (on), `movie_nfo` (off), `movie_metadata_language` (English), `movie_url` (off), `collection_name` (on), `movie_images` (on), `certification_country` (global) |
| WDTV, Roksbox movies | `movie_metadata` (on), `movie_images` (on), `certification_country` (global) |

* `series_url` and `movie_url` add the URL lines Kodi matches by after the XML: TheTVDB for a series, TMDb then IMDb for a movie. With the metadata option off and the URL option on, the document holds only the URL lines, as upstream writes it.
* `movie_nfo` names the automatic Kodi movie document `movie.nfo` instead of after the media file. An explicit export chooses its name with `use_movie_filename` (above) and still defaults to `movie.nfo`.
* An option that is off stops that document or image from being written, automatically or by explicit export (a preview answers 409 `metadata_option_disabled`). Like disabling a writer, turning an option off leaves files already written where they are.
* A Kodi TV writer that was enabled before migration 0173 keeps `series_episode_guide` on, since it has been writing the guide.
* Options decide which targets a pass has, so a save that changes them sends every queued job of the domain that stopped part-way back to its first target. The job's earlier partial result is dropped. The restarted pass re-evaluates the targets, so it meets that failure again only if its cause remains: turning off the option behind it removes the target. A pass that read the old position cannot settle the job. A save that changes nothing leaves the jobs where they are.

The native movie writers inherit the catalog certification by default. A selected country uses only its recorded rating. Missing regional ratings are omitted. Kodi selects translated title and plot independently, falling back to stored text. Original uses the original title and language when available. Refresh older entries to populate these facts. Kodi TV can include a validated remote still URL in the NFO independently of writing local images.

V3 keeps certification country global. Kodi movie settings expose `movieMetadataLanguage` as a language selector. The Sonarr and Radarr V3 metadata resources carry the checkbox fields under the upstream names (`seriesMetadataEpisodeGuide`, `useMovieNfo`, `addCollectionName` and so on), and saving one updates them. The settings page shows each writer's options beside its enable switch.

### Moves, renames and deletions

The ownership records follow the files. All of these triggers run inside the transaction that changes the library.

* **Folder moves and renames.** When a series' or movie's path changes, the records under the old folder move to the new one: both the document path and the path of the media file it describes. The change covers folder renames and folder moves alike, and it queues a pass with reason `rename`.
* **File renames.** Renames move same-stem sidecars with the media file, including WDTV and Roksbox XML documents, WDTV `.metathumb` images and Kodi `-thumb.jpg` images. Each move is journaled in `rename_items.sidecars_json`. Committing the item moves the matching records, and the media path change queues a pass. A Plex mapping and the documents then describe the new name.
* **Stale records at a destination.** These are dropped before records move there. The move itself guaranteed nothing was on disk at that path, and a key clash must never abort a rename.

When a media file leaves the library, the documents that describe it (its Kodi, WDTV or Roksbox file) are marked `retired`. An upgrade counts: a replaced movie file keeps its `movie_files` row with the new path, so the import retires the old file's documents first, and a replaced episode file's row moves into its `.hrrdarr-replaced-…/original` recovery artifact, where the trigger retires them instead of letting them follow. Standalone documents (`.plexmatch`, `tvshow.nfo`, MediaBrowser `movie.xml`, Kodi `movie.nfo`) describe the title, not one file, and are never retired this way. The worker settles retired records under the library permit before it runs any write job, and leaves a title's records alone while that title has a pending write job, which may claim the same path again:

* **Our file:** removed if its bytes still hash to hrrdarr's. The file is first moved aside atomically and the bytes actually moved are checked, so an edit saved in between is put back (or kept as `<name>.hrrdarr-kept-<id>` if a newer file took the name meanwhile).

Writes and retirements park bytes under a hidden name that names the document: `.hrrdarr-write.<name>` or `.hrrdarr-retire.<name>` (a name too long for that uses a hash of it instead; such a file cannot be traced back once its document is renamed, so a sweep moves it to a visible `hrrdarr-kept-<id>` instead of leaving it hidden). If hrrdarr stops partway, the next write or retirement of that document settles what was parked under either name first, before it decides whose the file at the path is. Every write and retirement also sweeps its folder for bytes parked under other names (a document renamed before the next pass, for example) and returns them to the name they were parked from, or keeps them beside it. For the parked document itself: hrrdarr's bytes are deleted, and anything else goes back to the document name, or is kept as `<name>.hrrdarr-kept-<id>` if that name is taken. Every kept or restored file is logged as `event=metadata_sidecar_edit_kept`. If even the kept name cannot be created, the bytes stay parked, and the log names the hidden file.
* **Changed file:** kept, and its record is dropped.
* **Path back in the library:** if a rescan replaced the record, or a new write claimed the path, the document is kept and the mark is cleared.
* **Folder failure:** retried after five minutes.

Removing a series or movie drops its job and ownership records and deletes no file. A removed folder takes its documents with it.

## Reader checks

Run the writer tests with `cargo test --locked --test system_suite -- metadata_consumers::`. The shared-file fixture uses one video linked to episodes One and Two in reverse database order. The automatic artwork test deliberately stops after each target and verifies that the still is written, then edits the still and checks that a second refresh preserves the edit. The provider source fixture runs with `cargo test --locked --test library_suite -- artwork_cache::series_refresh_records_skyhook_images`.

An offline Kodi 21.3 scan on 2026-12-28 used an empty library, local information only, and copies of the writer fixtures. The scan paired `movie.nfo` with a synthetic movie and renamed the shared episode NFO and thumbnail to match `Example S01E01E02.mkv`. Kodi recorded TVDB 99, two episodes on the same file, a common thumbnail, season 0 and 1 posters, and the movie's escaped title and plot, PG-13 rating and IDs. This was a single database readback. Rendering and playback were not checked.

For WDTV and Roksbox, an independent XML parser read two fragments per shared file using a temporary enclosing element. That check does not establish hardware or app compatibility. Plex and Jellyfin/Emby were not run in this check.
