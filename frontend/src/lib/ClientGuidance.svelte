<script lang="ts">
  import { useTranslation } from './i18n';
  import type {ProviderImplementation} from './api.generated';

  const tr = useTranslation();
  let {kind}:{kind:ProviderImplementation}=$props();
  const labelClient=$derived(['deluge','rtorrent','utorrent','flood'].includes(kind));
  const controlled=$derived(labelClient||['qbittorrent','transmission','aria2','downloadstation','sabnzbd','nzbget'].includes(kind));
</script>

{#if kind==='pneumatic'}
  <p>{tr("Use separate lowercase TV and movie categories. Full TV seasons and removal are unsupported.")}</p>
{:else if kind==='torrentblackhole'||kind==='usenetblackhole'}
  <p>{tr("Use separate lowercase categories. Configure the downloader to put files in a subfolder named after the handoff filename without its extension. Files must remain unchanged for 30 seconds.")}</p>
{:else if kind==='vuze'}
  <p>{tr("Vuze uses directory ownership only. Choose separate category subfolders or non-overlapping absolute directories for TV and movies.")}</p>
{:else if kind==='usenetdownloadstation'}
  <p>{tr("Choose distinct lowercase categories. Leave each directory blank to use its category under the DSM default destination, or enter a separate shared folder path such as /downloads/tv. Download Station creates a folder for each NZB there.")}</p>
{:else if kind==='nzbvortex'}
  <p>{tr("Use distinct NZBVortex groups for TV and movies. The usual group names are TV Shows and Movies.")}</p>
{:else if kind==='qbittorrent'}
  <p>{tr("Use distinct categories. No TV, movie or imported category can be a subfolder of another. First requires queueing. Sending series tags and using inactive seeding time are TV-only. Inactive timing requires Web API 2.9.2 or later.")}</p>
{:else if kind==='transmission'}
  <p>{tr("Transmission 2.40 or later uses separate category folders or non-overlapping absolute paths. An imported category requires category placement and Transmission 4.0 or later. It changes the label, not the folder.")}</p>
{:else if kind==='sabnzbd'||kind==='nzbget'}
  <p>{tr("Create distinct TV and movie categories in")} {kind==='sabnzbd'?tr('SABnzbd with job folders enabled and sorting disabled'):tr('NZBGet 12 or later')}{tr(". By default the client fetches an NZB by URL. Enable file upload to have hrrdarr fetch and send the NZB instead.")}</p>
{:else}
  <p>{tr("Use separate TV and movie")} {kind==='flood'?'tags':'labels'} {tr("with lowercase letters, digits, dots, underscores or hyphens.")}</p>
  {#if kind==='deluge'}
    <p>{tr("Deluge creates missing labels on the first grab. Use absolute, non-overlapping paths on the client. Deluge moves files to the completed directory when the download finishes, before import. A seed ratio of 150% means 1.5. Leave it blank for the client default.")}</p>
  {:else if kind==='rtorrent'}
    <p>{tr("rTorrent stores labels in d.custom1. Use absolute Unix directories with only letters, digits, slashes, dots, underscores or hyphens. First sets high priority. Add paused loads the torrent stopped.")}</p>
  {:else if kind==='utorrent'}
    <p>{tr("Use the classic Web UI. The completed directory checks where uTorrent has already placed the files. It requires an imported label and does not move files.")}</p>
  {:else if kind==='flood'}
    <p>{tr("Flood adds the imported tag alongside the download tag. It cannot move new torrents to the front of the queue.")}</p>
  {:else if kind==='downloadstation'}
    <p>{tr("Download Station requires task API v2. Add paused pauses the task after creation. Queue placement and imported labels are unavailable.")}</p>
  {:else if kind==='aria2'}
    <p>{tr("Aria2 requires version 1.34 or later with BitTorrent support. Queue order applies to waiting tasks. Imported labels are unavailable.")}</p>
  {:else if kind==='rqbit'}
    <p>{tr("RQBit 8 or later is required.")}</p>
  {/if}
{/if}
{#if controlled}
  {#if labelClient||kind==='qbittorrent'||kind==='transmission'}
    <p>{tr("Set an imported")} {kind==='flood'?'tag':labelClient?'label':'category'} {tr("to update the client automatically after a successful import. Leave it blank for no update.")}</p>
  {/if}
  <p>{tr("Activity shows pause and resume for verified jobs when their state allows it. A job can be removed before its import starts, and after it is imported or has failed. hrrdarr never deletes downloads automatically.")}
    {#if kind==='aria2'||kind==='downloadstation'||kind==='rtorrent'}
      {tr("Removal keeps the files. Deleting files through this client is unsupported.")}
    {:else if kind==='nzbget'}
      {tr("Completed history can be removed while keeping files. Failed history cannot be removed safely in keep-files mode.")}
    {:else if kind==='sabnzbd'}
      {tr("Removing completed history keeps files. Deletion for failed jobs affects incomplete data only.")}
    {:else}
      {tr("Removing a job keeps files unless you explicitly confirm deletion.")}
    {/if}
  </p>
{/if}

<style>
  p{margin:0;font-size:.9rem;max-width:75ch}
</style>
