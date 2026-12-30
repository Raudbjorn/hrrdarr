import type {createRssCommand, listProviders} from './api';
import type {MediaDomain, Provider} from './api.generated';
import {indexerScope} from './provider-draft.ts';

export async function runAllRss(domain:MediaDomain, list:typeof listProviders, create:typeof createRssCommand, current:()=>boolean) {
  const targets = new Map<string,Provider>();
  const result = {accepted:0, error:'', uncertain:false};
  // Finish reading before submitting anything. A failed page must not start a partial sync.
  for (let offset=0; current();) {
    const response = await list(offset);
    if (!response.ok) return {...result,error:response.error};
    const page = response.data;
    for (const provider of page.items) {
      const scope = indexerScope(provider,domain);
      if (provider.enabled && scope && scope.enable_rss!==false) targets.set(provider.id,provider);
    }
    offset += page.limit;
    if (offset>=page.total) break;
    if (!page.limit || offset>10000) return {...result,error:'Could not finish reading the indexer list.'};
  }
  const errors:string[] = [];
  for (const provider of targets.values()) {
    if (!current()) break;
    const response = await create({priority:'normal',target:{media_type:domain,indexer_id:provider.id,indexer_revision:provider.revision,client_selection:{kind:'default'}}});
    if (response.ok) result.accepted++;
    else {
      errors.push(`${provider.name}: ${response.error}`);
      if (!response.status || response.status>=500) {
        result.uncertain=true;
        errors.push('Sync stopped. The last request may have committed. Check RSS status before another action.');
        break;
      }
    }
  }
  result.error=errors.join(' ');
  return result;
}
