import type {FileDeletion, MediaDomain, RenameInput} from './api.generated';
import {deleteMediaFiles, getRecycleBin, listMediaFiles, type Result} from './api.ts';
import {deletionPlan, describeDeletions, MAX_DELETE_FILES, type DeletionPlan} from './recycle-bin-draft.ts';

export function selectionRename(domain: MediaDomain, ids: number[]): RenameInput {
  const tv = domain === 'tv';
  return {
    name: tv ? 'rename_series' : 'rename_movie', priority: 'normal',
    target: {media_type: domain, series_ids: tv ? ids : [], movie_ids: tv ? [] : ids, file_ids: []}
  };
}

type PreparedDeletion = {domain: MediaDomain; fileIds: number[]; plan: DeletionPlan};
const changed = 'The selection or file list changed. Review the selection again.';

export async function prepareDeletion(domain: MediaDomain, ids: number[], current: () => boolean): Promise<Result<PreparedDeletion>> {
  const files = new Set<number>();
  for (const id of ids) {
    let offset = 0, total: number | undefined;
    do {
      if (!current()) return {ok:false, error:changed};
      const page = await listMediaFiles(domain, id, offset);
      if (!page.ok) return page;
      total ??= page.data.total;
      if (total !== page.data.total) return {ok:false, error:changed};
      for (const file of page.data.items) {
        if (files.has(file.id)) return {ok:false, error:changed};
        files.add(file.id);
      }
      offset += page.data.items.length;
    } while (offset < total);
  }
  if (!files.size) return {ok:false, error:'No files are attached to the selected titles.'};
  const bin = await getRecycleBin(domain);
  if (!bin.ok) return bin;
  if (bin.data?.media_type !== domain || (bin.data.path !== null && !bin.data.path))
    return {ok:false, error:'Could not verify the recycle bin settings.'};
  const fileIds = [...files];
  return {ok:true, data:{domain, fileIds, plan:deletionPlan(bin.data, fileIds)}};
}

export async function deleteSelection({domain,fileIds,plan}: PreparedDeletion, current: () => boolean): Promise<Result<string>> {
  const deleted: FileDeletion[] = [];
  for (let start = 0; start < fileIds.length; start += MAX_DELETE_FILES) {
    if (!current()) return {ok:false, error:changed};
    const result = await deleteMediaFiles(domain, fileIds.slice(start,start+MAX_DELETE_FILES), plan.mode);
    if (!result.ok) return {ok:false, error:`${result.error} Some files may already have been removed. Check the file list before trying again.`};
    deleted.push(...result.data.deletions);
  }
  return {ok:true, data:describeDeletions(deleted)};
}
