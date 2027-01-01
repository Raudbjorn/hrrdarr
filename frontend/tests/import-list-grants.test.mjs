// Account grants beyond Trakt (#121): plex.tv PINs, Simkl device codes and MyAnimeList redirects.
// Pure status text, redirect-answer parsing, the completion route, and the panel's affordances.
import test from 'node:test';
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import {describeAuthorization,describeSession,describeError,grantLabel,redirectAnswer,completionInSection,landsAuthorizationAnswer,SESSION_ERRORS} from '../src/lib/import-list-draft.ts';
import {completeImportListAuthorization} from '../src/lib/api.ts';

const ID='0b6c0d7e-6a2e-4f5b-9d3c-1a2b3c4d5e6f';
const STATE='a'.repeat(32)+'0123456789abcdef0123456789abcdef';
const authz=(over={})=>({list_id:ID,method:'device',state:'none',reason:null,connected_at:null,refreshed_at:null,expires_at:null,refresh_after:null,session:null,server_time:1000,...over});
const pending=(over={})=>({status:'pending',user_code:'UC1',verification_url:'https://simkl.com/pin/',interval_seconds:5,expires_at:1600,next_poll_at:1005,error_code:null,created_at:1000,...over});
async function withFetch(stub,run){const original=globalThis.fetch;globalThis.fetch=stub;try{await run();}finally{globalThis.fetch=original;}}

test('grant text names the service and says when a token never expires',()=>{
  assert.deepEqual(['trakt','plex','simkl','mal','imdb'].map(grantLabel),['Trakt','Plex','Simkl','MyAnimeList','the service']);
  assert.match(describeAuthorization(authz({method:'pin',state:'connected'}),'Plex'),/^Connected with Plex\. This authorization does not expire/);
  assert.match(describeAuthorization(authz({method:'redirect',state:'connected',refresh_after:1_700_000_000}),'MyAnimeList'),/Connected with MyAnimeList\. The token is refreshed automatically/);
  assert.match(describeAuthorization(authz({method:'device'}),'Simkl'),/Not connected\. Syncs use a saved Simkl token/);
  const unreadable=describeAuthorization(authz({state:'reconnect_required',reason:'refresh_rejected'}),'MyAnimeList');
  assert.match(unreadable,/MyAnimeList refused the stored refresh token/);
  assert.doesNotMatch(unreadable,/Trakt/);
  // Sync errors no longer name Trakt for every provider.
  assert.doesNotMatch(describeError('reconnect_required'),/Trakt/);
});

test('sessions describe device codes, plex.tv PINs and MyAnimeList redirects',()=>{
  assert.equal(describeSession(authz({session:pending()}),'Simkl'),'Enter code UC1 at https://simkl.com/pin/. Waiting for approval.');
  assert.equal(describeSession(authz({method:'pin',session:pending({user_code:'pincode1'})}),'Plex'),'Sign in on Plex and approve PIN pincode1. Waiting for approval.');
  assert.equal(describeSession(authz({method:'redirect',session:pending({user_code:'browser'})}),'MyAnimeList'),'Approve access on MyAnimeList, then complete it here. Waiting for MyAnimeList to send you back.');
  assert.match(describeSession(authz({method:'redirect',server_time:1600,session:pending()}),'MyAnimeList'),/expired before it was completed/);
  assert.match(describeSession(authz({session:pending({status:'denied'})}),'Simkl'),/denied on Simkl/);
  // Failures state the class in the service's own name and never echo remote content.
  for(const code of ['account_mismatch','account_unavailable','code_rejected','client_rejected','completion_interrupted']){
    const text=describeSession(authz({method:'redirect',session:pending({status:'failed',error_code:code})}),'MyAnimeList');
    assert.equal(text,SESSION_ERRORS[code].replaceAll('Trakt','MyAnimeList'));
    assert.doesNotMatch(text,/Trakt/);
  }
  assert.match(describeSession(authz({session:pending({status:'failed',error_code:'account_mismatch'})}),'MyAnimeList'),/different account.*Nothing was changed/);
});

test('a MyAnimeList answer is read from a pasted address or a query string, never guessed',()=>{
  assert.deepEqual(redirectAnswer(`https://hrrdarr.example/?code=def502&state=${STATE}#/settings`),{state:STATE,code:'def502'});
  assert.deepEqual(redirectAnswer(`?state=${STATE}&code=c1`),{state:STATE,code:'c1'});
  assert.deepEqual(redirectAnswer(`  state=${STATE}&code=c1  `),{state:STATE,code:'c1'});
  for(const bad of ['',`https://x/?code=c1`,`https://x/?state=${STATE}`,`?state=${STATE.slice(1)}&code=c1`,`?state=${'g'.repeat(64)}&code=c1`,`?state=${STATE}&code=has%20space`,`?state=${STATE}&code=${'c'.repeat(2049)}`,'x'.repeat(4097)])
    assert.equal(redirectAnswer(bad),null,bad.slice(0,80));
});

test('completion posts the state and code to the documented route',async()=>{
  const calls=[];
  await withFetch(async(url,init)=>{calls.push([String(url),init?.method,init?.body]);return new Response(JSON.stringify(authz({state:'connected'})),{status:200});},async()=>{
    const r=await completeImportListAuthorization(STATE,'c1');
    assert.equal(r.ok,true);
  });
  assert.deepEqual(calls,[['/api/v1/importlist/authorization/complete','POST',JSON.stringify({state:STATE,code:'c1'})]]);
});

test('the panel offers connect, sign-in, completion and disconnect for every grant method',()=>{
  const panel=readFileSync(new URL('../src/lib/ImportListsPanel.svelte',import.meta.url),'utf8');
  // Any implementation with a grant method gets the Authorization section, labelled by service.
  assert.match(panel,/const authSupported=\(l:ImportList\)=>!!schema\.find\(s=>s\.implementation===l\.implementation\)\?\.authorization;/);
  assert.match(panel,/`Connect with \$\{authLabel\(l\.id\)\}`/);
  assert.match(panel,/auth\.method==='redirect'/);
  assert.match(panel,/auth\.method==='pin'/);
  // The redirect completion is a labelled form with a keyboard-submittable button.
  assert.match(panel,/<label>(?:\{tr\("Address after approval"\)\}|Address after approval)<input type="url"/);
  assert.match(panel,/<button type="submit" disabled=\{authBusy\|\|!authAnswer\.trim\(\)\}>\{tr\("Complete authorization"\)\}<\/button>/);
  // An answer that landed on this app is completed once and removed from the address bar.
  assert.match(panel,/window\.history\.replaceState\(window\.history\.state,'',location\.pathname\+location\.hash\)/);
  // New-tab links never give the service a handle on this window.
  assert.equal((panel.match(/target="_blank" rel="noopener noreferrer"/g)??[]).length>=4,true);
  assert.match(panel,/Disconnect "\$\{l\.name\}" from \$\{label\}\?/);
});

test('a completion outcome shows in the open section of its own list, otherwise at the top of the panel',()=>{
  assert.equal(completionInSection(ID,ID),true);
  // An answer completed from the address bar has no open section: the panel reports it.
  assert.equal(completionInSection(null,null),false);
  assert.equal(completionInSection(ID,null),false);
  assert.equal(completionInSection(null,ID),false);
  assert.equal(completionInSection('another-list',ID),false);
  const panel=readFileSync(new URL('../src/lib/ImportListsPanel.svelte',import.meta.url),'utf8');
  const body=panel.slice(panel.indexOf('async function completeAuth('),panel.indexOf('async function completeFromAddress('));
  // A failed completion with no open section of its list goes to the always-visible panel error,
  // never to the section error, which only an open section shows (and closing it clears).
  assert.match(body,/if\(!r\.ok\)\{\s*if\(id!==null&&completionInSection\(authFor,id\)\)\{authError=r\.error;/);
  assert.match(body,/\}\s*else error=r\.error;\s*return;\s*\}/);
});

test('a completed authorization is shown for the list its answer belongs to, not the section it was submitted from',()=>{
  const panel=readFileSync(new URL('../src/lib/ImportListsPanel.svelte',import.meta.url),'utf8');
  const body=panel.slice(panel.indexOf('async function completeAuth('),panel.indexOf('async function completeFromAddress('));
  // The answer's state names its list: the outcome is routed by the list the server completed.
  assert.match(body,/const done=r\.data\.list_id;/);
  assert.match(body,/if\(completionInSection\(authFor,done\)\)\{setAuth\(r\.data\);await settled\(done,r\.data\);/);
  assert.doesNotMatch(body,/authFor===id\)\{setAuth/);
  // A pasted answer does not follow the user into another list's section.
  assert.match(panel,/function closeAuth\(\) \{[^}]*authAnswer='';/);
});

test('an uncertain completion failure rereads the list authorization and never replays the answer',()=>{
  const panel=readFileSync(new URL('../src/lib/ImportListsPanel.svelte',import.meta.url),'utf8');
  const body=panel.slice(panel.indexOf('async function completeAuth('),panel.indexOf('async function completeFromAddress('));
  // A lost answer or a server error may hide a completed grant: the open section reads it again.
  assert.match(body,/\{authError=r\.error;if\(uncertainFailure\(r\)\)await rereadAuth\(id\);\}/);
  // The answer is single use: one request per submission, never retried.
  assert.equal((body.match(/completeImportListAuthorization\(/g)??[]).length,1);
});

test('a MyAnimeList answer on a fresh page at the app root opens the import lists',()=>{
  const search=`?code=c1&state=${STATE}`;
  for(const hash of ['','#','#/'])assert.equal(landsAuthorizationAnswer(search,hash),true,hash);
  // A page routed elsewhere, or a query that is not our answer, is left alone.
  assert.equal(landsAuthorizationAnswer(search,'#/activity'),false);
  assert.equal(landsAuthorizationAnswer('?code=c1&state=short',''),false);
  assert.equal(landsAuthorizationAnswer(`?state=${STATE}`,''),false);
  assert.equal(landsAuthorizationAnswer('',''),false);
  const app=readFileSync(new URL('../src/App.svelte',import.meta.url),'utf8');
  assert.match(app,/if \(landsAuthorizationAnswer\(location\.search, location\.hash\)\) history\.replaceState\(history\.state,'',location\.pathname\+location\.search\+hashFor\('import-lists'\)\);\s*applyHash\(\);/);
});
