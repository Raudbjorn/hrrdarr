import type { MediaDomain } from './api.generated';
import type { ExtendedImportPolicyUpdate, FileDateMode, Result } from './api';

export const MIN_FREE_SPACE_MIB = 100;
export const MAX_FREE_SPACE_MIB = 2147483647;
export const MAX_WORKING_FOLDER_BYTES = 4096;
export const MAX_CHMOD_BYTES = 64;
export const MAX_CHOWN_GROUP_BYTES = 256;
export const DEFAULT_CHMOD_FOLDER = '755';

export const FILE_DATE_CHOICES: Record<MediaDomain, readonly { value: FileDateMode; label: string }[]> = {
  tv: [
    { value: 'none', label: 'None (keep import time)' },
    { value: 'local_air_date', label: 'Local air date' },
    { value: 'utc_air_date', label: 'UTC air date' },
  ],
  movies: [
    { value: 'none', label: 'None (keep import time)' },
    { value: 'cinemas', label: 'In cinemas date' },
    { value: 'release', label: 'Release date (physical / digital)' },
  ],
};
const ALL_FILE_DATES: readonly FileDateMode[] = ['none', 'local_air_date', 'utc_air_date', 'cinemas', 'release'];
const OCTAL_MODE = /^[0-7]{3,4}$/;
const GROUP_NAME = /^[A-Za-z0-9_.-]+$/;

export type ImportPolicyDraft = Omit<ExtendedImportPolicyUpdate, 'revision' | 'minimum_free_space_mib' | 'chown_group'> & {
  minimum_free_space_mib: number | undefined;
  chown_group?: string | null;
};

export function importPolicyUpdate(revision: number, draft: ImportPolicyDraft, domain?: MediaDomain): Result<ExtendedImportPolicyUpdate> {
  const minimum = draft.minimum_free_space_mib;
  if (minimum === undefined || !Number.isSafeInteger(minimum) || minimum < MIN_FREE_SPACE_MIB || minimum > MAX_FREE_SPACE_MIB) {
    return { ok: false, error: `Minimum free space must be a whole number from ${MIN_FREE_SPACE_MIB} to ${MAX_FREE_SPACE_MIB} MiB.` };
  }
  const encoder = new TextEncoder();
  if (encoder.encode(draft.download_client_working_folders).length > MAX_WORKING_FOLDER_BYTES) {
    return { ok: false, error: `Download-client working folder prefixes must fit within ${MAX_WORKING_FOLDER_BYTES} UTF-8 bytes.` };
  }
  const data: ExtendedImportPolicyUpdate = {
    revision,
    skip_free_space_check_when_importing: draft.skip_free_space_check_when_importing,
    minimum_free_space_mib: minimum,
    download_client_working_folders: draft.download_client_working_folders,
    use_hardlinks: draft.use_hardlinks,
    import_extra_files: draft.import_extra_files,
    extra_file_extensions: draft.extra_file_extensions,
  };
  if (draft.set_permissions_linux !== undefined) {
    data.set_permissions_linux = draft.set_permissions_linux;
  }
  if (draft.chmod_folder !== undefined) {
    const chmod = draft.chmod_folder.trim();
    if (!chmod || encoder.encode(chmod).length > MAX_CHMOD_BYTES || chmod.includes('\0') || !OCTAL_MODE.test(chmod)) {
      return { ok: false, error: 'chmod folder must be a 3- or 4-digit octal permission mode (for example 755 or 0775).' };
    }
    data.chmod_folder = chmod;
  }
  if (draft.chown_group !== undefined) {
    const rawGroup = draft.chown_group === null ? '' : draft.chown_group.trim();
    if (!rawGroup) {
      data.chown_group = null;
    } else {
      if (encoder.encode(rawGroup).length > MAX_CHOWN_GROUP_BYTES || rawGroup.includes('\0') || !GROUP_NAME.test(rawGroup)) {
        return { ok: false, error: 'chown group must be a valid POSIX group name or numeric GID.' };
      }
      data.chown_group = rawGroup;
    }
  }
  if (draft.unmonitor_deleted_files !== undefined) data.unmonitor_deleted_files = draft.unmonitor_deleted_files;
  if (draft.file_date !== undefined) {
    const allowed = domain ? FILE_DATE_CHOICES[domain].map(c => c.value) : ALL_FILE_DATES;
    if (!allowed.includes(draft.file_date)) {
      return { ok: false, error: 'Choose a valid file date policy for this media domain.' };
    }
    data.file_date = draft.file_date;
  }
  return { ok: true, data };
}
