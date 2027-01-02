// Independent expectations from registered health migrations. 0127 adds Jackett,
// import roots and movie Slack URLs. 0129 adds both outage predicates. Both
// scopes exceed one page. 0136 adds two readiness checks per domain and two
// movie-only settings checks. 0153 adds eight common, one TV and two movie
// checks. 0181 adds TV season folders. system_health_scope moves the eleven installation checks to
// system (TV 21, movies 24, system 11). Keep this inventory independent of API responses.
import assert from 'node:assert/strict';

const common = [
  'download_client_automatic_removal','download_client_sorting',
  'completed_download_handling','download_client_backoff','download_client_communication',
  'download_client_root_folder','import_list_root','import_list_status','indexer_download_client',
  'indexer_failures','indexer_rss','indexer_search','indexer_status','jackett_all','mount_read_only',
  'notification_status','recycle_bin','remote_path_mapping','removed_metadata','root_folder',
];
const system = ['allowed_hosts','api_key','app_data_location','oidc','package_message','password_reset_token',
  'proxy','release_branch','sqlite_version','system_time','update'];
export const identities = ['movies','tv'].flatMap(domain=>common.map(key=>domain+':'+key))
  .concat('movies:collection_root_folder','movies:movie_folder_naming','movies:ptp_old_settings','movies:slack_url',
    'tv:season_folder_naming',...system.map(key=>'system:'+key)).sort();
const keyOf = value => value.scope+':'+value.check_key;
const expected = scope => identities.filter(value=>scope==='all'||value.startsWith(scope+':'));
export const identity = check => keyOf(check.identity);
export function checkAdmission(admission,scope) {
  assert.deepEqual(admission.selection.map(identity).sort(),expected(scope));
  return admission;
}
export function observed(snapshot,admission) {
  return !snapshot.active_command && snapshot.summary.current===snapshot.total &&
    admission.selection.every(token=>snapshot.checks.some(check=>
      identity(check)===identity(token) && check.evaluation==='current' && check.last_error===null &&
      check.observed_epoch===snapshot.lifecycle.epoch && check.observed_generation>=token.generation));
}
export async function readHealth(get,scope='all') {
  const registry=expected(scope);
  const pages=[];
  for(let offset=0;offset<registry.length;offset+=16) {
    const page=await get('/api/v1/health?scope='+scope+'&limit=16&offset='+offset);
    assert.equal(page.offset,offset);
    assert.equal(page.limit,16);
    assert.equal(page.total,registry.length);
    assert.equal(page.summary.total,registry.length);
    assert.deepEqual(page.coverage.identities.map(keyOf),registry);
    assert.deepEqual(page.checks.map(identity),registry.slice(offset,offset+16));
    assert.ok(page.issues.every(issue=>page.checks.some(check=>identity(check)===identity(issue))));
    if(offset) assert.equal(page.lifecycle.epoch,pages[0].lifecycle.epoch);
    pages.push(page);
  }
  return {...pages[0],checks:pages.flatMap(page=>page.checks),issues:pages.flatMap(page=>page.issues)};
}
const label = value => {
  const [domain,key]=value.split(':');
  return ({tv:'TV',movies:'Movies',system:'System'})[domain]+' · '+key.replace('remote_path_mapping','download and import folders').replaceAll('_',' ').replace(/\brss\b/g,'RSS');
};
export function healthRow(health,domain,key) {
  return health.getByRole('article',{name:label(domain+':'+key),exact:true});
}
export async function assertIssue(row,issue) {
  await row.getByText(issue.severity+': '+issue.message,{exact:true}).waitFor();
  const details=row.locator('details');
  assert.equal(await details.getByText(issue.reason,{exact:true}).isVisible(),false);
  await details.locator('summary').press('Enter');
  await details.getByText(issue.reason,{exact:true}).waitFor();
  await details.getByText(identity(issue),{exact:true}).waitFor();
  await details.locator('summary').press('Enter');
}
// New startup checks can move a later restoration beyond the first 16 rows.
// Traverse the retained journal (1024 events) through its actual UI controls.
export async function assertTransition(health,kind,domain,key) {
  const region=health.getByRole('region',{name:'Health diagnostic transitions'});
  const target=region.getByText(new RegExp(kind+' — '+domain+':'+key+',')).first();
  const oldest=region.getByRole('button',{name:'Oldest retained events',exact:true});
  const next=region.getByRole('button',{name:'Newer events',exact:true});
  if(await oldest.isEnabled())await oldest.click();
  for(let n=0;n<64;n++){
    await region.getByText(/^Oldest retained:/).waitFor();
    if(await target.isVisible())return;
    if(!await next.isEnabled())break;
    await next.click();
  }
  assert.fail('Missing retained '+kind+' transition for '+domain+':'+key);
}
// Read the actual UI pages independently of HTTP inventory assertions. Issues
// sort ahead of healthy checks within each page, so compare sorted names.
export async function assertCoverage(health,scope) {
  const registry=expected(scope);
  const region=health.getByRole('region',{name:'Registered check coverage'});
  const pages=Math.ceil(registry.length/16);
  for(let page=1;page<=pages;page++) {
    if(page>1) {
      // Paging replaces the pressed button. Keyboard users need a stable return point.
      await region.getByRole('button',{name:'Next checks',exact:true}).press('Enter');
    }
    if(pages>1)await region.getByText('Page '+page+' of '+pages,{exact:true}).waitFor();
    if(page>1)await region.locator('h2:focus').waitFor();
    const names=await region.getByRole('article').evaluateAll(rows=>rows.map(row=>row.getAttribute('aria-label')));
    assert.deepEqual(names.sort(),registry.slice((page-1)*16,page*16).map(label).sort());
  }
  if(pages>1)assert.equal(await region.getByRole('button',{name:'Next checks',exact:true}).isDisabled(),true);
  else assert.equal(await region.getByRole('navigation',{name:'Check pages'}).count(),0);
}

// The scoped page changes when a new predicate sorts before the requested row.
// Find its position in the independently asserted server registry.
export async function openCheckPage(health,snapshot,key) {
  const index=snapshot.checks.findIndex(check=>check.identity.check_key===key);
  assert.ok(index>=0,key+' must be registered');
  for(let page=2;page<=Math.floor(index/16)+1;page++){
    await health.getByRole('button',{name:'Next checks',exact:true}).click();
    await health.getByText('Page '+page+' of '+Math.ceil(snapshot.total/16),{exact:true}).waitFor();
  }
}
