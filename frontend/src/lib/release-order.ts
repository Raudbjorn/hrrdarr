import type { EvaluatedRelease } from './api.generated';

export const columns = ['Best match','Title','Quality','Score','Age','Size','Seeders','Indexer'] as const;
export type Column = typeof columns[number];
type Offer = EvaluatedRelease & {indexer:string};

export function compareOffers(a:Offer,b:Offer,column:Column):number {
  const x=a.decision,y=b.decision;
  switch(column){
    case 'Title': return (a.metadata.title??'').localeCompare(b.metadata.title??'');
    case 'Indexer': return a.indexer.localeCompare(b.indexer);
    case 'Quality': return (y.preference?.[0][0][0]??-1)-(x.preference?.[0][0][0]??-1)
      || (x.parsed?.quality_name??'').localeCompare(y.parsed?.quality_name??'');
    case 'Score': return (y.custom_formats?.score??0)-(x.custom_formats?.score??0);
    case 'Age': return Date.parse(b.metadata.published_at)-Date.parse(a.metadata.published_at);
    case 'Size': return (b.metadata.size_bytes??0)-(a.metadata.size_bytes??0);
    case 'Seeders': return (b.metadata.seeders??0)-(a.metadata.seeders??0);
  }
  const eligible=Number(y.disposition==='accept')-Number(x.disposition==='accept');
  if(eligible)return eligible;
  if(!x.preference||!y.preference)return Number(!!y.preference)-Number(!!x.preference)||compareOffers(a,b,'Score');
  // Mirror Rust's tuple ordering, followed by the ascending command fingerprint.
  const [left,tie]=x.preference,[right,other]=y.preference;
  for(let i=0;i<4;i++)if(left[0][i]!==right[0][i])return right[0][i]-left[0][i];
  for(let i=1;i<left.length;i++)if(left[i]!==right[i])return Number(right[i])-Number(left[i]);
  return tie.localeCompare(other);
}
