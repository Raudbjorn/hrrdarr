import test from 'node:test';
import assert from 'node:assert/strict';
import {
  describeHostSettings,describeHostError,describeHostResult,sourceLabel,LIMITS_WORDING,
  hostWriteError,validHostPreferences,
} from '../src/lib/general-settings.ts';
import {enableInstalledSession,getHostSettings,getHostPreferences,saveHostPreferences} from '../src/lib/api.ts';
const base=()=>({authentication:'none',configured_bind:'127.0.0.1:8760',bound_address:'127.0.0.1:8760',bind_source:'default',
  allowed_hosts:[],allowed_hosts_source:'default',filtering_enabled:false,trusted_networks:[],trusted_networks_source:'default',forwarding_enabled:false,
  mutability:'deployment',apply_mode:'process_restart',capabilities:{persisted_edits:false,tls:false,url_base:false,trusted_forwarding:true}});
const ready=raw=>{const s=describeHostSettings(raw);assert.equal(s.kind,'ready');return s.view;};
test('default config shows defaults, no auth and filtering/forwarding disabled',()=>{
  const v=ready(base());
  assert.match(v.authentication,/^None/);
  assert.equal(v.bind.configured,'127.0.0.1:8760');assert.match(v.bind.source,/Built-in default/);
  assert.deepEqual(v.allowedHosts.entries,[]);assert.match(v.allowedHosts.source,/Built-in default/);
  assert.match(v.trustedNetworks.summary,/Forwarding disabled/);
  assert.deepEqual(v.limits,[...LIMITS_WORDING]);
  assert.match(v.limits.join(' '),/do not restrict client IP addresses/);
  assert.match(v.limits.join(' '),/restart the process externally/);
});
test('configured lists, sources and bound port 0 are rendered',()=>{
  const raw={...base(),configured_bind:'127.0.0.1:0',bound_address:'127.0.0.1:41235',bind_source:'environment',
    allowed_hosts:['a.test','b.test'],allowed_hosts_source:'environment',filtering_enabled:true,
    trusted_networks:['10.0.0.0/8'],trusted_networks_source:'environment',forwarding_enabled:true};
  const v=ready(raw);
  assert.equal(v.bind.bound,'127.0.0.1:41235');assert.equal(v.bind.source,'Environment variable HRRDARR_BIND');
  assert.deepEqual(v.allowedHosts.entries,['a.test','b.test']);assert.match(v.allowedHosts.summary,/enabled.*2 entries/);
  assert.equal(v.allowedHosts.source,'Environment variable HRRDARR_ALLOWED_HOSTS');
  assert.match(v.trustedNetworks.summary,/1 entry/);assert.equal(v.trustedNetworks.source,'Environment variable HRRDARR_TRUSTED_NETWORKS');
});
test('source labels',()=>{
  assert.match(sourceLabel('default','X'),/Built-in default/);assert.equal(sourceLabel('environment','X'),'Environment variable X');
});
test('explicitly empty environment list means filtering disabled but source environment',()=>{
  const v=ready({...base(),allowed_hosts_source:'environment'});
  assert.match(v.allowedHosts.summary,/Filtering disabled/);assert.match(v.allowedHosts.source,/Environment variable/);assert.deepEqual(v.allowedHosts.entries,[]);
});
test('unimplemented settings are listed as unavailable and no editable claim is made',()=>{
  const v=ready(base());
  for(const k of ['API key','Log level','SSL / TLS','URL base'])assert.ok(v.unavailable.includes(k),k);
  assert.ok(!JSON.stringify(v).match(/can be saved|Save changes/));
});
test('error and malformed responses yield error state',()=>{
  assert.deepEqual(describeHostError('boom'),{kind:'error',message:'boom'});
  assert.match(describeHostError('  ').message,/failed/);
  assert.equal(describeHostResult({ok:false,error:'API request failed (500).'}).kind,'error');
  for(const bad of [null,'x',{},{...base(),authentication:'basic'},{...base(),bind_source:'file'},{...base(),allowed_hosts:[1]},{...base(),capabilities:null},{...base(),mutability:'editable'}])
    assert.equal(describeHostSettings(bad).kind,'error');
});
test('getHostSettings issues a bare GET and surfaces failures as results',async()=>{
  const old=globalThis.fetch,calls=[];
  try{
    globalThis.fetch=async(path,options)=>{calls.push({path,options});return new Response(JSON.stringify({error:{code:'host_not_allowed',message:'Host not allowed.'}}),{status:403});};
    const r=await getHostSettings();
    assert.equal(calls[0].path,'/api/v1/config/host');assert.equal(calls[0].options.method,undefined);assert.equal(calls[0].options.body,undefined);
    assert.equal(r.ok,false);assert.equal(describeHostResult(r).kind,'error');
  }finally{globalThis.fetch=old;}
});

test('forms authentication is reflected in host settings without contradictory deployment guidance',()=>{
  const view=ready({...base(),authentication:'forms'});
  assert.match(view.authentication,/Sign-in required/);
  assert.equal(view.supportsKeys,true);
  assert.ok(!view.unavailable.includes("API key"));
  assert.doesNotMatch(view.limits.join(' '),/no credential authentication/);
});

test('external authentication and active native TLS are reflected in host settings',()=>{
  const raw=base();
  const view=ready({...raw,authentication:'external',capabilities:{...raw.capabilities,persisted_edits:true,tls:true,url_base:true}});
  assert.match(view.authentication,/External authentication/);
  assert.equal(view.supportsKeys,true);
  assert.ok(!view.unavailable.includes('API key'));
  assert.ok(!view.unavailable.includes('Built-in TLS termination'));
  assert.ok(!view.unavailable.includes('SSL / TLS'));
});

// Reasoning (#908): HostValues now includes instance_name, authentication_method,
// authentication_required, OIDC fields, proxy username/bypass fields, analytics_enabled, and launch_browser.
const defaults = {
  instance_name:'hrrdarr', bind:'127.0.0.1:0', allowed_hosts:'', trusted_networks:'', url_base:'',
  tls:'off', launch_browser:'false',
  authentication_method:'forms', authentication_required:'enabled',
  oidc_issuer:'', oidc_origin:'', oidc_client_id:'', oidc_subject:'',
  proxy:'', proxy_username:'', proxy_bypass_filter:'', proxy_bypass_local_addresses:'false',
  certificate_validation:'enabled', log_level:'off', update_channel:'stable', analytics_enabled:'false',
};
const blank = Object.fromEntries(Object.keys(defaults).map(key => [key, '']));
const current = {
  revision:1, stored:blank, active:defaults, effective:defaults, restart_required:false,
  sources:Object.fromEntries(Object.keys(defaults).map(key => [key, key === 'bind' ? 'environment' : 'default'])),
};
const write = { revision:1, stored:{ ...blank, bind:'127.0.0.1:8800', log_level:'warn' } };
const saved = {
  ...current, revision:2, stored:write.stored, effective:{...defaults, log_level:'warn'},
  sources:{...current.sources, log_level:'stored'}, restart_required:true,
};

test('installed host capabilities and stored source do not inherit deployment-only guidance', () => {
  const raw = base();
  const v = ready({...raw,authentication:'forms',bind_source:'stored',
    capabilities:{...raw.capabilities,persisted_edits:true,url_base:true}});
  assert.equal(v.bind.source,'Stored setting');
  assert.equal(v.supportsPreferences,true);
  assert.equal(ready(raw).supportsPreferences,false);
  assert.doesNotMatch(v.limits.join(' '),/restart the process externally/);
  assert.ok(!v.unavailable.includes('Log level'));
  assert.ok(v.unavailable.includes('Built-in TLS termination'));
});

test('validate all values including stored choices shadowed by environment overrides', () => {
  const check = (fields, model=current) => hostWriteError({revision:1,stored:{...blank,...fields}},model);
  assert.equal(check({}), '');
  assert.equal(check({certificate_validation:'disabled-local'}), '');
  assert.equal(check({certificate_validation:'disabled-everywhere'}), '');
  assert.ok(check({certificate_validation:'disabled'}));
  // Debug and trace are valid redacted request logging levels.
  for(const log_level of ['debug','trace']) assert.equal(check({log_level}), '');
  assert.equal(check({allowed_hosts:'   ', trusted_networks:' ', log_level:'warn'}), '');
  assert.match(check({tls:'proxy',allowed_hosts:'  ',trusted_networks:'::1'}),/allowed hosts/);
  assert.match(check({tls:'proxy',allowed_hosts:'host.test',trusted_networks:'  '}),/trusted networks/);
  assert.equal(check({
    instance_name:'My Media Box',
    bind:'[::1]:65535',allowed_hosts:'host.local,127.0.0.1,[::1]',trusted_networks:'::1,10.0.0.0/8',
    tls:'proxy',proxy:'https://proxy.local:8443',proxy_username:'proxyuser',
    proxy_bypass_filter:'.local,10.0.0.0/8',proxy_bypass_local_addresses:'true',
    authentication_method:'oidc',authentication_required:'disabled_for_local_addresses',
    oidc_issuer:'https://idp.example',oidc_origin:'https://media.example',
    oidc_client_id:'hrrdarr-client',oidc_subject:'admin-sub-1',
    url_base:'/library/movies-v2',log_level:'error',update_channel:'preview',
    analytics_enabled:'false',launch_browser:'true',
  }), '');
  for (const fields of [
    {bind:'0.0.0.0:1234'},{bind:'127.0.0.1:0'},{bind:'[::2]:80'},{bind:'127.0.0.1:65536'},
    {allowed_hosts:'host.test, ,x'},{trusted_networks:' ,::1'},{trusted_networks:'\t'},
    {allowed_hosts:'*.example.org'},{allowed_hosts:'media.test:80'},{allowed_hosts:'x,'.repeat(64)+'x'},
    {trusted_networks:'10.0.0.0/33'},{trusted_networks:'::1/129'},{trusted_networks:'127.0.0.1,'},
    {url_base:'//host'},{url_base:'/app/../'},{url_base:'/app/'},{url_base:'/'+'a'.repeat(128)},
    {proxy:'https://user@example.org/'},{proxy:'http://proxy.test/path'},{proxy:'https://proxy.test/?q=x'},
    {tls:'proxy'},{tls:'on'},{log_level:'verbose'},{update_channel:'daily'},
    {authentication_method:'saml'},{authentication_required:'sometimes'},
    {oidc_issuer:'http://idp.example'},{oidc_issuer:'https://idp.example?q=1'},
    {oidc_origin:'https://media.example/subpath'},{oidc_client_id:'   '},{oidc_subject:'   '},
    {proxy_bypass_local_addresses:'maybe'},{analytics_enabled:'yes'},{launch_browser:'1'},
    {proxy_username:'bad:user'},{proxy_bypass_filter:'*.wildcard.example'},
  ]) assert.ok(check(fields));
  // A refused list names the first bad entry and what to change; only a long list mentions the limit.
  for (const [change, message] of [
    [{allowed_hosts:'evil.example:80'}, /^Allowed hosts: "evil\.example:80" \(entry 1\): remove the port\.$/],
    [{allowed_hosts:'[::1]:80'}, /remove the port/],
    [{allowed_hosts:'a.test, *.example.com, b:1'}, /"\*\.example\.com" \(entry 2\): wildcards aren't supported/],
    [{allowed_hosts:'a'.repeat(300)}, /"a{60}…" \(entry 1\): a hostname can have at most 253/],
    [{allowed_hosts:'a'.repeat(64)+'.test'}, /at most 63 characters/],
    [{allowed_hosts:'https://a.test'}, /remove the scheme/], [{allowed_hosts:'a.test/x'}, /remove the path/],
    [{allowed_hosts:'::1'}, /square brackets/], [{allowed_hosts:'127.1'}, /not a valid IPv4 address/],
    [{allowed_hosts:'[zz]'}, /not a valid IPv6 address/], [{allowed_hosts:'-a.test'}, /inner hyphens/],
    [{allowed_hosts:'a.test,,b.test'}, /^Allowed hosts: entry 2 is empty/],
    [{trusted_networks:'10.0.0.0/33'}, /^Trusted networks: "10\.0\.0\.0\/33" \(entry 1\): the IPv4 prefix must be a number from 0 to 32\.$/],
    [{trusted_networks:'::1/129'}, /IPv6 prefix must be a number from 0 to 128/],
    [{trusted_networks:'10.0.0.0/8/8'}, /IPv4 prefix/], [{trusted_networks:'proxy.test'}, /not a hostname or port/],
    [{allowed_hosts:'x,'.repeat(64)+'x'}, /^Allowed hosts has 65 entries; the limit is 64\.$/],
  ]) assert.match(check(change), message, JSON.stringify(change).slice(0, 80));
  const forced = {...current,sources:{...current.sources,trusted_networks:'environment'}};
  assert.match(check({tls:'proxy',allowed_hosts:'host.test',trusted_networks:'::1'},forced),/trusted networks/);
  assert.equal(check({tls:'proxy',allowed_hosts:'host.test'}, {...forced,effective:{...defaults,trusted_networks:'::1'}}), '');
  for (const revision of [0,-1,1.5,Number.MAX_SAFE_INTEGER]) assert.ok(hostWriteError({revision,stored:blank}));
  assert.ok(hostWriteError({revision:1,stored:{bind:''}}));
  assert.ok(hostWriteError({revision:1,stored:{...blank,extra:''}}));
});

test('signed-in writes require a verified revision and a complete matching response', async t => {
  const calls = [];
  let response = current;
  const fetch = t.mock.method(globalThis,'fetch',async (path,init) => {
    calls.push([path,init.method ?? 'GET',init.body,new Headers(init.headers).get('x-csrf-token')]);
    return Response.json(response);
  });
  assert.equal(validHostPreferences(current),true);
  assert.equal(validHostPreferences(saved),true);
  for (const bad of [null,{}, {...saved,sources:{}}, {...saved,effective:{}}, {...saved,restart_required:false},
    {...saved,stored:blank}, {...saved,sources:{...saved.sources,tls:'other'}}]) assert.equal(validHostPreferences(bad),false);
  assert.equal((await getHostPreferences()).ok,false);
  assert.equal((await saveHostPreferences(write)).ok,false);
  enableInstalledSession('tab-proof',()=>{});
  assert.equal((await saveHostPreferences({revision:1,stored:{}})).ok,false);
  assert.equal(calls.length,0);
  assert.deepEqual((await getHostPreferences()).data,current);
  response = saved;
  assert.deepEqual((await saveHostPreferences(write)).data,saved);
  const path = '/api/v1/config/host/preferences';
  assert.deepEqual(calls,[[path,'GET',undefined,'tab-proof'],[path,'PUT',JSON.stringify(write),'tab-proof']]);
  response = {...saved,revision:3};
  assert.equal((await saveHostPreferences(write)).ok,false);
  response = {...saved,stored:{...write.stored,bind:'127.0.0.1:9900'}};
  assert.equal((await saveHostPreferences(write)).ok,false);
  response = {...saved,active:{...defaults,proxy:'https://user@example.org'}};
  assert.equal((await getHostPreferences()).ok,false);
  for (const status of [400,409,403]) {
    fetch.mock.mockImplementationOnce(async()=>Response.json({error:{message:'Rejected'}},{status}));
    assert.equal((await saveHostPreferences(write)).status,status);
  }
});
