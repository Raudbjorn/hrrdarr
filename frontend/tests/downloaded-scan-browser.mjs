import { watchConfirms } from './playwright.mjs';
// Owned fresh library_ui_fixture + Vite proxy only. Every scan runs through the real HTTP API and
// worker against the fixture's isolated scratch tree. One disclosed overlay: the 409 check replays
// an earlier REAL children response so the UI holds a stale resume generation; the 409 itself is
// produced by the real backend. One disclosed seed: the fixture hook stores an observed tracked
// receipt (no download client is contacted), then the tracked scan, handback and successor are real.
import assert from 'node:assert/strict';
import { navigate, catalogDirectory } from './workspace.mjs';
import {existsSync, readFileSync, writeFileSync} from 'node:fs';
import {join} from 'node:path';
const { launchChromium } = await import('./playwright.mjs');
const origin=process.env.UI_URL,scratch=process.env.UI_SCRATCH,tvRoot=process.env.UI_TV_ROOT,movieRoot=process.env.UI_MOVIE_ROOT;
assert.ok(origin&&scratch&&tvRoot&&movieRoot);assert.equal(new URL(origin).hostname,'127.0.0.1');
const sources=join(scratch,'downloaded-scan');assert.ok(existsSync(sources),'Fixture must provide the isolated downloaded-scan tree');
const KEY='hrrdarr.downloaded-scan.pending.v1';
const browser=await launchChromium(),page=await browser.newPage();page.setDefaultTimeout(20000);
void watchConfirms(page);
const errors=[];page.on('pageerror',error=>errors.push(error.message));
const scanPosts=[],scanReads=[],resumeBodies=[];
page.on('request',request=>{
 const url=new URL(request.url());if(!url.pathname.includes('/downloaded-scan-commands'))return;
 if(request.method()==='POST'&&/\/downloaded-scan-commands$/.test(url.pathname))scanPosts.push({path:url.pathname,body:request.postDataJSON()});
 else if(request.method()==='POST'&&url.pathname.endsWith('/resume'))resumeBodies.push(request.postDataJSON());
 else if(request.method()==='GET')scanReads.push(url.pathname);
});
const panel=page.getByRole('region',{name:'Scan downloaded files',exact:true});
const detail=panel.getByRole('article',{name:'Scan detail',exact:true}),pathInput=panel.getByLabel('Downloaded file or folder',{exact:true});
const scanButton=panel.getByRole('button',{name:'Scan and import',exact:true}),libraryDetail=page.getByRole('article',{name:'Library detail'});
async function api(method,path,data,status=200){const response=await page.request[method](`${origin}${path}`,data===undefined?{}:{data});assert.equal(response.status(),status,`${method} ${path}: ${await response.text()}`);return status===204?null:response.json();}
async function until(read,accept,label,timeoutMs=30000){const end=Date.now()+timeoutMs;let last;while(Date.now()<end){last=await read();if(accept(last))return last;await page.waitForTimeout(150);}assert.fail(`${label}: ${JSON.stringify(last)}`);}
const libraryPath=domain=>domain==='tv'?'/api/v1/tv/series':'/api/v1/movies';
async function libraryType(domain){await navigate(page, 'Library');await page.getByRole('navigation',{name:'Library type'}).getByRole('button',{name:domain==='tv'?'TV':'Movies',exact:true}).click();}
async function addLibrary(domain){
 await libraryType(domain);await page.getByRole('button',{name:domain==='tv'?'Add series':'Add movie',exact:true}).click();
 await page.getByLabel('Search catalogue',{exact:true}).fill('Fixture');await page.getByRole('button',{name:'Search',exact:true}).click();
 const title=domain==='tv'?'Fixture series':'Fixture movie';
 await page.getByRole('button',{name:new RegExp(`^${title} `)}).click();
 await (await catalogDirectory(page)).fill(domain==='tv'?tvRoot:movieRoot);
 // Use a flat series folder so the destination assertions below match the explicit layout.
 if(domain==="tv")await page.getByLabel("Use season folders",{exact:true}).uncheck();
 await page.getByRole('button',{name:'Add to library',exact:true}).click();await libraryDetail.getByRole('heading',{name:title,exact:true}).waitFor();
 const item=(await api('get',libraryPath(domain))).items.find(row=>row.title===title);assert.ok(item);
 // Scan decisions require a configured profile; WEBDL-1080p (catalog quality 3) is allowed.
 const profile=await api('post',`/api/v1/${domain}/quality-profiles`,{name:`Scan browser ${domain}`,items:[{kind:'quality',quality_id:3,allowed:true,min_size:0}],policy:{upgrade_allowed:false,cutoff:{kind:'quality',quality_id:3},min_format_score:0,cutoff_format_score:0,min_upgrade_format_score:1,language_id:domain==='movies'?-2:null,format_items:[]}},201);
 await api('put',`${libraryPath(domain)}/${item.id}`,{quality_profile_id:profile.id,...(domain==='tv'?{series_type:'standard',use_scene_numbering:false}:{minimum_availability:'released'})});
 return item;
}
async function setForm(path,mode='copy',priority='normal'){await pathInput.fill(path);await panel.getByLabel('Scan transfer mode',{exact:true}).selectOption(mode);await panel.getByLabel('Scan priority',{exact:true}).selectOption(priority);}
const summary=text=>detail.getByText(text,{exact:false}).first().waitFor();
const entry=name=>detail.getByRole('article',{name:`Entry ${name}`,exact:true});
const escape=text=>text.replace(/[.*+?^${}()|[\]\\]/g,'\\$&');
const pendingStored=()=>page.evaluate(key=>localStorage.getItem(key),KEY);
try {
 await page.goto(origin);await page.locator('details > summary').filter({hasText:/^Downloaded scan$/}).click();
 // Loading and navigating never authorizes a scan.
 await panel.getByText('No TV scans yet.',{exact:true}).waitFor();
 await navigate(page, 'Queue');await navigate(page, 'Library');
 assert.equal(scanPosts.length,0);
 const movie=await addLibrary('movies');const series=await addLibrary('tv');

 // 1. TV success with in-place library refresh: copy keeps the source and the selected
 // series' episode row picks up the new file without a reload.
 // Library titles are links (#327): they navigate, so new-tab clicks and address copying must work.
 await page.getByRole('complementary',{name:'Library collection'}).getByRole('link',{name:/^Fixture series/}).click();
 await libraryDetail.getByRole('button',{name:'Import Pilot',exact:true}).waitFor();
 assert.match(await panel.getByText('Copy leaves every downloaded file in place.',{exact:true}).textContent(),/Copy/);
 await panel.getByLabel('Scan transfer mode',{exact:true}).selectOption('auto');
 await panel.getByText('Auto moves files for downloads that are not tracked',{exact:false}).waitFor();
 const tvFolder=join(sources,'tv','Fixture.series.S01E01.1080p.WEB-DL'),tvFile='Fixture.series.S01E01.1080p.WEB-DL.flv';
 await setForm(tvFolder,'copy');await scanButton.click();
 await summary('Finished: 1 imported, 1 rejected, 0 already imported, 0 failed.');
 assert.equal(scanPosts.length,1);const tvScan=scanPosts[0];assert.equal(tvScan.path,'/api/v1/tv/downloaded-scan-commands');
 assert.deepEqual(Object.keys(tvScan.body).sort(),['id','mode','path','priority']);assert.match(tvScan.body.id,/^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/);
 assert.deepEqual({...tvScan.body,id:undefined},{id:undefined,path:tvFolder,mode:'copy',priority:'normal'});
 const tvDestination=join(tvRoot,tvFile);
 await entry(tvFile).getByText(`${tvDestination} (copy)`,{exact:true}).waitFor();
 await entry(tvFile).getByText('complete',{exact:true}).waitFor();
 // Entry reasons now display the user-facing explanation instead of the API code.
 await entry('readme.nfo').getByText('Not a supported media file',{exact:true}).waitFor();
 assert.ok(existsSync(tvDestination)&&existsSync(join(tvFolder,tvFile)),'Copy imports the file and keeps the source');
 assert.deepEqual(readFileSync(tvDestination),readFileSync(join(tvFolder,tvFile)));
 // Library detail collapses absolute paths under the relative filename.
 await libraryDetail.locator('details').filter({hasText:tvDestination}).locator('summary').filter({hasText:/^Full path$/}).click();
 await libraryDetail.getByText(tvDestination,{exact:true}).waitFor();
 const tvParent=await api('get',`/api/v1/tv/downloaded-scan-commands/${tvScan.body.id}`);
 assert.deepEqual([tvParent.status,tvParent.outcome,tvParent.counts.imported],['succeeded','success',1]);
 assert.equal((await api('get',`/api/v1/movies/downloaded-scan-commands/${tvScan.body.id}`,undefined,404)).error.code,'downloaded_scan_not_found');
 assert.equal(await pendingStored(),null,'A confirmed admission leaves no pending identity');

 // 2. Domain change keeps an edited form until the user chooses explicitly.
 await pathInput.fill('/unsent/draft');await libraryType('movies');
 await panel.getByText('This scan form still targets TV.',{exact:false}).waitFor();assert.equal(await pathInput.inputValue(),'/unsent/draft');
 await panel.getByRole('button',{name:'Use Movies scans',exact:true}).click();
 await panel.getByRole('heading',{name:'New Movies scan',exact:true}).waitFor();assert.equal(await pathInput.inputValue(),'');

 // 3. Movies: the 202 is committed on the server but lost in the browser. The identity was
 // saved before sending; reload reconciles it by GET of the same ID and never POSTs again.
 const movieFolder=join(sources,'movies','Fixture.movie.2021.1080p.WEB-DL.English'),movieFile='Fixture.movie.2021.1080p.WEB-DL.English.flv';
 let capture;const held=new Promise(resolve=>capture=resolve);const pattern='**/api/v1/movies/downloaded-scan-commands';
 await page.route(pattern,route=>route.request().method()==='POST'?capture(route):route.continue());
 await setForm(movieFolder,'copy');await scanButton.click();
 const lost=await held;const lostBody=lost.request().postDataJSON();
 const saved=JSON.parse(await pendingStored());assert.deepEqual(saved,{version:1,entries:[{domain:'movies',input:lostBody}]},'Identity persisted before the POST left the browser');
 const committed=await lost.fetch();assert.equal(committed.status(),202);await lost.abort('failed');
 await panel.getByText('Admission outcome unknown.',{exact:false}).first().waitFor();
 await panel.getByRole('article',{name:`Unconfirmed scan ${movieFolder}`,exact:true}).waitFor();
 await page.unroute(pattern);
 const postsBeforeReload=scanPosts.length;assert.equal(postsBeforeReload,2);
 await page.reload();
 await until(pendingStored,value=>value===null,'Reload did not reconcile the retained identity');
 // Readback is automatic; inspecting the reconciled scan is an explicit Library action.
 await page.locator('details > summary').filter({hasText:/^Downloaded scan$/}).click();
 await panel.getByText('A retained scan request was found on the server.',{exact:true}).waitFor();
 assert.ok(scanReads.includes(`/api/v1/movies/downloaded-scan-commands/${lostBody.id}`),'Readback used the same ID');
 assert.equal(scanPosts.length,postsBeforeReload,'Reconciliation never re-sends the POST');
 await libraryType('movies');
 const movieRow=panel.getByRole('button',{name:new RegExp(`^${escape(movieFolder)}`)});
 await movieRow.focus();await page.keyboard.press('Enter');
 await summary('Finished: 1 imported, 0 rejected, 0 already imported, 0 failed.');
 await entry(movieFile).getByText(`${join(movieRoot,movieFile)} (copy)`,{exact:true}).waitFor();
 assert.ok(existsSync(join(movieRoot,movieFile)));
 await until(async()=>(await api('get',`/api/v1/movies/${movie.id}`)).statistics.file_count,count=>count===1,'Movie file was not associated');
 // The count and monitoring status share a row. Require the imported movie, not an unrelated count.
 await page.getByRole('complementary',{name:'Library collection'}).getByRole('link',{name:/^Fixture movie.*\b1 file\b/}).waitFor();

 // 4. Zero-import outcomes stay successful commands with visible reasons; keyboard submission.
 await libraryType('tv');await panel.getByRole('heading',{name:'New TV scan',exact:true}).waitFor();
 await pathInput.fill(join(sources,'unmatched'));await pathInput.press('Enter');
 await summary('Finished without importing anything (0 imported, 2 rejected');
 await entry('Unknown.Show.S01E01.1080p.WEB-DL.flv').getByText('No title in the library matches this name',{exact:true}).waitFor();
 await entry('notes.txt').getByText('Not a supported media file',{exact:true}).waitFor();
 await pathInput.fill(join(sources,'does-not-exist'));await scanButton.click();
 await summary('Finished: the path does not exist. Nothing was imported.');
 await detail.getByText('The path was not found, so there are no entries.',{exact:true}).waitFor();
 await pathInput.fill(join(sources,'empty'));await scanButton.click();
 await summary('Finished without importing anything (0 imported, 0 rejected');
 await detail.getByText('This scan found no entries.',{exact:true}).waitFor();
 // Every visible parent is terminal: no further poll cycle is scheduled (5s interval).
 const readsWhenSettled=scanReads.length;await page.waitForTimeout(6500);
 assert.equal(scanReads.length,readsWhenSettled,'Polling continued after every visible scan settled');
 await pathInput.fill('relative/path');await scanButton.click();
 await panel.getByText('Use an absolute path that starts with /.',{exact:true}).waitFor();
 assert.equal(scanPosts.length,5,'Invalid input never reaches the network');

 // 5. Cancel a genuinely queued scan behind the fixture's stopped-worker barrier.
 await api('post','/api/fixture/stop-command-worker',undefined,204);
 const cancelPath=join(sources,'cancel');
 await setForm(cancelPath,'auto','high');await scanButton.click();
 await detail.getByText('queued · Queued',{exact:true}).waitFor();
 const cancelId=scanPosts.at(-1).body.id;
 await detail.getByRole('button',{name:'Stop scan after current file',exact:true}).click();
 await panel.getByText('Scan cancelled. Files already imported stay imported.',{exact:true}).waitFor();
 await summary('Cancelled: 0 imported');await detail.getByText('No entries were discovered.',{exact:true}).waitFor();
 assert.equal(await detail.getByRole('button',{name:'Stop scan after current file',exact:true}).count(),0);
 await api('post','/api/fixture/start-command-worker',undefined,204);
 await page.waitForTimeout(1500);
 const cancelled=await api('get',`/api/v1/tv/downloaded-scan-commands/${cancelId}`);
 assert.deepEqual([cancelled.status,cancelled.cancel_requested,cancelled.attempts,cancelled.counts.entries],['cancelled',true,0,0]);
 assert.ok(existsSync(join(cancelPath,'Fixture.series.S01E02.1080p.WEB-DL.flv')),'Auto never moved a cancelled scan source');
 assert.equal((await api('post',`/api/v1/tv/downloaded-scan-commands/${cancelId}/cancel`)).status,'cancelled','Cancel is idempotent');
 await panel.getByLabel('Scan priority',{exact:true}).selectOption('normal');await panel.getByLabel('Scan transfer mode',{exact:true}).selectOption('copy');

 // 6. Explicit same-child recovery. The fixture trigger fails the import-history write after
 // the transfer started, so the real engine leaves an unresolved operation.
 await api('post','/api/fixture/fail-import-history?enabled=1',undefined,204);
 const recoveryFolder=join(sources,'tv-recovery','Fixture.series.S01E02.1080p.WEB-DL'),recoveryFile='Fixture.series.S01E02.1080p.WEB-DL.flv';
 await setForm(recoveryFolder,'copy');await scanButton.click();
 await detail.getByText('An import was interrupted after it started changing files.',{exact:false}).waitFor();
 const recoveryId=scanPosts.at(-1).body.id,childrenPath=`/api/v1/tv/downloaded-scan-commands/${recoveryId}/children`;
 const resumeButton=entry(recoveryFile).getByRole('button',{name:`Resume import of ${recoveryFile}`,exact:true});
 await resumeButton.waitFor();
 const stale=await api('get',`${childrenPath}?limit=25&offset=0`);const failed=stale.items[0];
 assert.deepEqual([failed.disposition,failed.recovery_required,failed.resume_generation],['failed',true,0]);
 // Hold the UI on that earlier real read while another client consumes generation 0.
 const childPattern=url=>url.pathname===childrenPath;
 await page.route(childPattern,route=>route.fulfill({status:200,contentType:'application/json',body:JSON.stringify(stale)}));
 await api('post',`${childrenPath}/${failed.id}/resume`,{operation_id:failed.operation_id,inventory_revision:1,expected_resume_generation:0});
 await until(async()=>(await api('get',`${childrenPath}`)).items[0],c=>c.resume_generation===1&&c.recovery_required&&!c.resume_requested,'Second failure did not settle');
 await panel.getByRole('button',{name:'Refresh scans',exact:true}).click();
 await until(async()=>resumeButton.isEnabled(),Boolean,'Stale resume did not unlock');
 await resumeButton.click();
 await panel.getByText('This file changed since it was read; another recovery may already have been accepted.',{exact:false}).waitFor();
 assert.deepEqual(resumeBodies.at(-1),{operation_id:failed.operation_id,inventory_revision:1,expected_resume_generation:0});
 await page.unroute(childPattern);
 await api('post','/api/fixture/fail-import-history?enabled=0',undefined,204);
 await panel.getByRole('button',{name:'Refresh scans',exact:true}).click();
 await entry(recoveryFile).getByText('Required',{exact:true}).waitFor();
 await until(async()=>resumeButton.isEnabled(),Boolean,'Resume did not unlock after a fresh read');
 await resumeButton.click();
 await panel.getByText(`Recovery requested for ${recoveryFile}.`,{exact:false}).waitFor();
 assert.deepEqual(resumeBodies.at(-1),{operation_id:failed.operation_id,inventory_revision:1,expected_resume_generation:1});
 await summary('Finished: 1 imported, 0 rejected, 0 already imported, 0 failed.');
 await entry(recoveryFile).getByText('complete',{exact:true}).waitFor();
 assert.ok(existsSync(join(tvRoot,recoveryFile)));
 const episodes=await api('get',`/api/v1/episodes?series_id=${series.id}&limit=25&offset=0`);
 assert.deepEqual(episodes.items.filter(e=>e.has_file).map(e=>e.number).sort(),[1,2]);
 // page.request calls are not page traffic: only the two UI resumes were sent by the browser.
 assert.equal(resumeBodies.length,2,'Exactly the explicit UI resumes were sent');

 // 7. Tracked receipt with incomplete coverage, then a reviewed "Scan remaining files" successor.
 const seeded=await api('post','/api/fixture/tracked-scan-receipt',{series_id:series.id});
 const trackedFolder=join(sources,'tracked','Fixture.series.S01E03.1080p.WEB-DL'),trackedFile='Fixture.series.S01E03.1080p.WEB-DL.flv';
 const trackedIdentity={provider_id:seeded.provider_id,remote_id:seeded.remote_id};
 await page.reload();await page.locator('details > summary').filter({hasText:/^Downloaded scan$/}).click();await libraryType('tv');await panel.getByRole('heading',{name:'New TV scan',exact:true}).waitFor();
 await setForm(trackedFolder,'copy');
 await panel.getByLabel('Download ID',{exact:true}).isDisabled().then(disabled=>assert.ok(disabled,'Download ID needs a chosen client'));
 await panel.getByLabel('Scan tracked client',{exact:true}).selectOption({label:'Tracked client'});
 await panel.getByLabel('Download ID',{exact:true}).fill('NOT-A-HASH');await scanButton.click();
 await panel.getByText('The download ID must be a lowercase 40- or 64-character hexadecimal hash.',{exact:true}).waitFor();
 const postsBeforeTracked=scanPosts.length;
 await panel.getByLabel('Download ID',{exact:true}).fill(seeded.remote_id);await scanButton.click();
 await summary('Finished without importing anything (0 imported, 1 rejected');
 assert.equal(scanPosts.length,postsBeforeTracked+1,'Invalid tracked input never reached the network');
 const trackedScan=scanPosts.at(-1);
 assert.deepEqual({...trackedScan.body,id:undefined},{id:undefined,path:trackedFolder,mode:'copy',priority:'normal',tracked:trackedIdentity});
 await detail.getByText('Incomplete: 0 of 1 covered; the download stays blocked.',{exact:true}).waitFor();
 const remaining=detail.getByRole('button',{name:'Scan remaining files',exact:true});await remaining.waitFor();
 // Activity/Providers: the scan-reserved receipt offers no singleton retry and links back to its scan.
 // Reasoning: #907 moved Completed downloads / Download refresh controls to Settings -> Providers (#908).
 await navigate(page, 'Providers');
 await page.getByRole('region',{name:'Download client handling and refresh settings',exact:true}).getByLabel('Download client').selectOption(seeded.provider_id);
 const processing=page.getByRole('region',{name:'Completed downloads',exact:true});
 // Rows and buttons name the title instead of internal IDs (#326).
 await processing.getByText(/^Fixture series · S\d\dE\d\d “.+”: blocked$/).waitFor();
 await processing.getByText(`Receipt ${seeded.candidate_id}`,{exact:true}).waitFor();
 await processing.getByText('A downloaded-folder scan holds this download\'s coverage.',{exact:false}).waitFor();
 assert.equal(await processing.getByRole('button',{name:/^Retry import/}).count(),0,'No singleton retry for a scan-reserved receipt');
 // The scan id moved from the link's spoken name to its address.
 await processing.getByRole('link',{name:'Open scan',exact:true}).and(page.locator(`[href="#/tv/series/scans/${trackedScan.body.id}"]`)).click();
 await detail.getByText(`${trackedScan.body.id}`,{exact:true}).waitFor();await remaining.waitFor();
 // The missing file arrives; the reviewed successor is a NEW request naming the settled scan.
 writeFileSync(join(trackedFolder,trackedFile),Buffer.concat([readFileSync(join(recoveryFolder,recoveryFile)),Buffer.from([9])]));
 await until(async()=>remaining.isEnabled(),Boolean,'Scan remaining files did not unlock');
 await remaining.click();
 await summary('Finished: 1 imported, 1 rejected, 0 already imported, 0 failed.');
 assert.equal(scanPosts.length,postsBeforeTracked+2);
 const successor=scanPosts.at(-1);assert.notEqual(successor.body.id,trackedScan.body.id,'The original inventory is never reopened');
 // Successor scans re-evaluate the transfer policy for each remaining file.
 assert.deepEqual({...successor.body,id:undefined},{id:undefined,path:trackedFolder,mode:'auto',priority:'normal',tracked:trackedIdentity,supersedes_command_id:trackedScan.body.id});
 await detail.getByText('Complete: 1 of 1 covered.',{exact:true}).waitFor();
 await entry(trackedFile).getByText('complete',{exact:true}).waitFor();
 assert.ok(existsSync(join(tvRoot,trackedFile)),'The remaining file reached the library');
 const handedBack=await api('get',`/api/v1/download-processing/${seeded.candidate_id}`);
 assert.deepEqual([handedBack.status,handedBack.scan_command_id,handedBack.scan_reserved,handedBack.reasons],['imported',successor.body.id,true,[]]);
 const original=await api('get',`/api/v1/tv/downloaded-scan-commands/${trackedScan.body.id}`);
 assert.deepEqual([original.coverage.state,original.successor_command_id,original.successor_allowed],['incomplete',successor.body.id,false]);
 await detail.getByRole('link',{name:'Open earlier scan',exact:true}).and(page.locator(`[href="#/tv/series/scans/${trackedScan.body.id}"]`)).click();
 await detail.getByRole('link',{name:'Open later scan',exact:true}).and(page.locator(`[href="#/tv/series/scans/${successor.body.id}"]`)).waitFor();
 assert.equal(await remaining.count(),0,'A continued scan offers no second successor');

 // 8. List rediscovery and mobile layout without storage: the parent list comes from the API.
 await page.evaluate(key=>localStorage.removeItem(key),KEY);await page.setViewportSize({width:390,height:844});await page.reload();
 // The address names the opened scan, so a reload opens the panel on it without a click.
 await page.locator('details[open] > summary').filter({hasText:/^Downloaded scan$/}).waitFor();
 await detail.getByText(trackedScan.body.id,{exact:true}).waitFor();
 await navigate(page, 'Library');
 await until(()=>panel.getByRole('listitem').filter({has:page.getByRole('button',{name:new RegExp(`^${escape(recoveryFolder)}`)})}).count(),n=>n===1,'Parent not rediscovered from the list');
 assert.equal(await panel.evaluate(el=>el.scrollWidth<=el.clientWidth),true,'Scan panel overflows on mobile');
 // Reasoning: step 7 adds exactly two explicit POSTs (the tracked scan and its reviewed successor).
 assert.equal(scanPosts.length,9,'One POST per explicit Scan and import or Scan remaining files click');
 assert.deepEqual(errors,[]);
 console.log('Downloaded-scan browser passed TV/movie real imports with library refresh, lost-202 same-ID readback without re-POST, zero-import/missing/empty outcomes, queued cancel, real 409 stale-generation and explicit same-child resume, tracked incomplete coverage with no singleton retry and a receipt-to-scan link, reviewed Scan remaining files successor completing coverage, list rediscovery and mobile layout.');
} finally {await browser.close();}
