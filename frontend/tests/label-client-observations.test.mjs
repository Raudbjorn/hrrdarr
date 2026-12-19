import assert from 'node:assert/strict';
import test from 'node:test';
import {assertLabelReads} from './label-client-observations.mjs';

for(const client of ['deluge','downloadstation']){
  const ds=client==='downloadstation';
  const open=ds?['login','query','getinfo','getconfig','list']:['auth.login','web.connected','daemon.get_version','core.get_config_value','label.get_labels'];
  const reads=ds?'list':'core.get_torrents_status';
  function flow(probe,labels){
    return [...open.map(rpc=>({probe,rpc,rate:rpc==='list'?probe*10:undefined})),
      ...labels.map((label,index)=>({probe,rpc:reads,label,rate:probe*10+index+1})),
      ...(ds?[{probe,rpc:'logout'}]:[])];
  }
  const snapshot=rate=>({download:{download_bytes_per_second:rate}});
  const tv=flow(1,['tv']), movies=flow(2,['movies']), both=flow(3,['tv','movies']);
  test(client+' attributes concurrent checks by response and validates the saved test',()=>{
    const rows=[...movies.slice(2),...tv.slice(0,1),...flow(4,[]),...tv.slice(1),...flow(5,['tv'])];
    assert.equal(assertLabelReads(client,rows,['tv'],[snapshot(11),snapshot(11)]),3);
    assert.equal(assertLabelReads(client,[...tv,...both],['tv','movies']),1);
  });
  test(client+' rejects mixed, missing, duplicate, misordered or mismatched command evidence',()=>{
    const invalid=(rows,rates=[11])=>assert.throws(()=>assertLabelReads(client,rows,['tv'],rates.map(snapshot)),assert.AssertionError);
    invalid(tv,[11,12]);invalid(tv,[10]);invalid(tv,[21]);invalid(tv.slice(1));invalid(tv.slice(0,-1));
    invalid([...tv,...tv]);invalid([...tv,...movies.slice().reverse()]);invalid([...tv,...both]);
    invalid(flow(1,['tv','tv']));
    if(!ds)invalid(flow(1,['movies']));
    assert.throws(()=>assertLabelReads(client,[...both,...flow(4,['tv','movies'])],['tv','movies']),assert.AssertionError);
  });
}
