import assert from 'node:assert/strict';

const protocols = {
  deluge: {connect:['auth.login','web.connected','daemon.get_version','core.get_config_value','label.get_labels'],read:'core.get_torrents_status',finish:[]},
  downloadstation: {connect:['login','getinfo','getconfig','list'],read:'list',finish:['logout']},
};

// The health worker also connects to read output roots, and communication
// checks do a single-domain read. A timestamp window alone cannot distinguish
// those from the command. Use the synthetic rate copied into the command's
// snapshot to identify the exact response, then validate its whole exchange.
export function assertLabelReads(client, rows, labels, items) {
  const {connect,read,finish} = protocols[client];
  const groups = new Map();
  for (const row of rows) {
    assert.ok(Number.isSafeInteger(row.probe) && row.probe > 0, 'Missing mock login');
    if (!groups.has(row.probe)) groups.set(row.probe, []);
    groups.get(row.probe).push(row);
  }
  let owner;
  if (items !== undefined) {
    assert.equal(labels.length,1);
    const rates = new Set(items.map(item=>item.download.download_bytes_per_second));
    assert.equal(rates.size,1,'The command snapshot must come from a single response');
    const matches = rows.filter(row=>row.rpc===read && Number.isSafeInteger(row.rate) && rates.has(row.rate));
    assert.equal(matches.length,1,'Missing or ambiguous command observation');
    owner = groups.get(matches[0].probe);
    assert.equal(owner[connect.length],matches[0],'The queue must reflect the scoped read, not the connection probe');
  } else {
    // A saved Test is the only operation reading both scopes on one login.
    assert.equal(labels.length,2);
    const candidates=[...groups.values()].filter(calls=>calls.length===connect.length+labels.length+finish.length);
    assert.equal(candidates.length,1,'Expected one complete dual-scope test');
    owner=candidates[0];
  }
  assert.deepEqual(owner.map(row=>row.rpc),[...connect,...labels.map(()=>read),...finish],'Unexpected client exchange');
  // Download Station lists all folders. Its queue items are checked by domain,
  // destination and name at the call site. Deluge filters on the wire as well.
  if(client==='deluge')assert.deepEqual(owner.slice(connect.length).map(row=>row.label),labels);
  for(const calls of groups.values()) {
    if(calls===owner)continue;
    const methods=calls.map(row=>row.rpc);
    const allowed=[[...connect,...finish],[...connect,read,...finish]];
    // The capture can begin or end partway through an independent probe.
    assert.ok(allowed.some(flow=>flow.some((_,index)=>methods.every((method,n)=>method===flow[index+n]))),
      'Only connection and single-scope communication checks may overlap the operation');
  }
  return groups.size-1;
}
