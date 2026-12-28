import {listProviders} from './api';
import type {MediaTarget,Provider} from './api.generated';
import {eligibleInteractiveIndexer} from './provider-draft';

export async function interactiveIndexers(target:MediaTarget,alive:()=>boolean){
  const found=new Map<string,Provider>();
  const domain=target.media_type==='episode'?'tv':'movies';
  for(let offset=0;alive()&&offset<=10000;){
    const response=await listProviders(offset,target);
    if(!response.ok)return response;
    const page=response.data;
    for(const provider of page.items)if(eligibleInteractiveIndexer(provider,domain))found.set(provider.id,provider);
    offset+=page.limit;
    if(offset>=page.total)return {ok:true as const,items:[...found.values()]};
    if(!page.limit)break;
  }
  return {ok:false as const,error:'Could not finish reading the indexer list.'};
}
