import { createDownloadedScanCommand, type Result } from './api';
import type { MediaDomain } from './api.generated';
import { SCAN_PENDING_KEY, addPendingScan, classifyAdmission, createPendingScan, decodePendingScans, encodePendingScans, removePendingScan } from './downloaded-scan-state';

// External downloads have no receipt or trusted local path. Persist each explicit copy
// scan before dispatch so a lost acknowledgement can be reconciled in Downloaded scans.
export async function importExternal(domain: MediaDomain, path: string): Promise<Result<string>> {
  const id = crypto.randomUUID();
  const entry = createPendingScan(domain, id, { path, mode: 'copy', priority: 'normal' });
  if (!entry.ok) return entry;
  try {
    const pending = decodePendingScans(localStorage.getItem(SCAN_PENDING_KEY));
    if (!pending.ok) return pending;
    const next = addPendingScan(pending.data, entry.data);
    if (!next.ok) return next;
    const stored = encodePendingScans(next.data);
    if (!stored.ok) return stored;
    localStorage.setItem(SCAN_PENDING_KEY, stored.data);
  } catch { return {ok:false, error:'Could not save the scan request. Nothing was sent.'}; }
  const result = await createDownloadedScanCommand(domain, entry.data.input);
  const outcome = classifyAdmission(entry.data, result);
  if (outcome === 'admitted' || outcome === 'rejected') {
    try {
      const pending = decodePendingScans(localStorage.getItem(SCAN_PENDING_KEY));
      if (pending.ok) {
        const next = encodePendingScans(removePendingScan(pending.data, id));
        if (next.ok) localStorage.setItem(SCAN_PENDING_KEY, next.data);
      }
    } catch { /* The scan panel can reconcile the retained identity. */ }
    if (!result.ok) return result;
    return {ok:true, data:id};
  }
  return {ok:false, error:`Check scan ${id} in Downloaded scans before trying again. Its admission was not confirmed.`};
}
