# Local metadata exports

Migration 0121 creates two disabled settings. Migration 0122 preserves these settings and adds six more disabled records. Enabling one permits a separate user-requested export. Enabling, disabling and previewing leave media files alone.

| Domain | Implementation | Target ID | Output |
| --- | --- | --- | --- |
| tv | plex | Series | `.plexmatch` |
| movies | mediabrowser | Library movie | `movie.xml` |
| tv | kodi | Series | `tvshow.nfo` |
| tv | kodi | Series and episode | Media basename with `.nfo` |
| tv | wdtv or roksbox | Series and episode | Media basename with `.xml` |
| movies | kodi | Library movie | `movie.nfo` or media basename with `.nfo` |
| movies | wdtv or roksbox | Library movie | Media basename with `.xml` |

The optional `episode_id` selects one linked episode in the specified series. A shared episode file cannot safely describe just one occupant, so per-episode exports require a single linked episode. The optional `use_movie_filename` applies only to Kodi movies and selects the media basename when true. Relative names may include one season subdirectory. File-based naming requires an existing regular media file and binds the preview to that inode. WDTV and Roksbox use the same XML pathname with different formats. Choose one per file. A conflicting export stops without replacing the first one.

Use the domain prefix `/api/v1/{domain}/metadata-consumers`.

1. GET the catalog. PUT `/{implementation}` with the current revision, enabled flag and episode_mappings flag. Only Plex accepts episode mappings. Use the returned revision for the next step.
2. POST `/{implementation}/preview` with library_id, root_folder_id and revision. The registered root must directly contain the unique series or movie directory. The service accepts no custom output path or markup. Inspect the filename and content.
3. Explicitly confirm with POST `/{implementation}/write` containing the original target object under `target` and the returned `proof`. The proof checks freshness. Host authorization remains required. A changed target, different file or changed settings requires a fresh preview. If the call times out, check the file and preview again before another write.

Preview and write require local database ownership, a symlink-free directory walk, directory creation timestamps and at most 1 MiB of rendered content. Plex mappings use up to 10,000 linked episodes and reject ambiguous multi-season files or combined specials. The movie writer uses available title, year, IMDb ID, runtime, status and genres. These exports do not contact a server or download artwork.

Publication uses a synchronized Linux anonymous temporary file and an atomic link through `/proc/self/fd`. Unsupported filesystems fail closed. An identical single-link regular file is accepted without modification. A different file requires manual reconciliation. The service never overwrites or deletes it. No output ownership record is created, and subsequent edits or renames do not trigger an export. As with imports, operate with exclusive control of library paths. A concurrent external rename during the final link cannot redirect that link away from the pinned directory, but can detach the directory from its expected path.
