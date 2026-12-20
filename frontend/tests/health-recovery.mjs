import assert from 'node:assert/strict';
import {navigate} from './workspace.mjs';

// Control only the journal and its SSE transport. The dashboard still refetches
// the owned worker's real scoped health snapshots, with no command submissions.
export async function checkHealthRecovery(browser,origin) {
  const page=await browser.newPage();
  page.setDefaultTimeout(15_000);
  const writes=[],errors=[];
  page.on('pageerror',error=>errors.push(error.message));
  page.on('request',req=>{if(req.method()!=='GET')writes.push(req.method());});
  try {
    await page.clock.install();
    await page.goto(origin);
    await page.evaluate(()=>{
      const fetch=window.fetch.bind(window);
      const probe=window.healthProbe={
        reads:{tv:0,movies:0}, resumes:[], offline:false, latest:0, items:[],
        append(scope,kind,step=1) {
          this.latest+=step;
          const sequence=this.latest;
          this.items.push({
            sequence,event_id:'owned-'+sequence,epoch:'owned',command_id:'owned',
            kind,in_grace:false,created_at:1,
            issue:{identity:{scope,check_key:'stream_probe'},severity:'warning',message:'Owned stream '+sequence}
          });
        },
        journal(after) {
          return {gap:false,oldest_retained_sequence:this.items[0]?.sequence??null,
            latest_sequence:this.latest||null,next_cursor:this.latest,items:this.items.filter(item=>item.sequence>after)};
        },
        send(after) {
          const value=this.journal(after);
          const packet='event: transitions\nid: '+value.next_cursor+'\ndata: '+JSON.stringify(value)+'\n\n';
          // The same complete frame twice must still invalidate the snapshot once.
          this.sink.enqueue(new TextEncoder().encode(packet+packet));
        },
        disconnect(){
          this.offline=true;
          this.sink.error(new Error('Controlled health disconnect'));
        }
      };
      window.fetch=async(input,init)=>{
        const url=new URL(input,location.href);
        const after=Number(url.searchParams.get('after_sequence'));
        const scope=url.searchParams.get('scope');
        if(url.pathname==='/api/v1/health' && scope in probe.reads && url.searchParams.get('offset')==='0')probe.reads[scope]++;
        if(url.pathname==='/api/v1/health/transitions') {
          const result=probe.journal(after);
          if(result.items.length)result.items.push(result.items.at(-1));
          return Response.json(result);
        }
        if(url.pathname!=='/api/v1/health/events')return fetch(input,init);
        probe.resumes.push(after);
        if(probe.offline)return new Response('',{status:503});
        const stream=new ReadableStream({start(controller){
          probe.sink=controller;
          init.signal.addEventListener('abort',()=>{if(controller.desiredSize!==null)controller.close();},{once:true});
          probe.send(after);
        }});
        return new Response(stream,{headers:{'Content-Type':'text/event-stream'}});
      };
    });
    await navigate(page,'Health');
    const region=page.getByRole('region',{name:'Health',exact:true});
    const journal=region.getByRole('region',{name:'Health diagnostic transitions'});
    const connected=region.getByText('Live health updates connected.',{exact:true});
    const interrupted=region.getByText(/Polling every five seconds while reconnecting/);
    const stale=region.getByRole('alert').filter({hasText:'disconnected for over three minutes'});
    const reload=region.getByRole('button',{name:'Reload page',exact:true});
    const idle=()=>page.waitForFunction(()=>document.querySelector('[aria-labelledby=health-heading]')?.getAttribute('aria-busy')==='false');
    await connected.waitFor();
    for(const domain of ['tv','movies']){
      await region.getByLabel('Health scope').selectOption(domain);
      await idle();
      const [cursor,reads]=await page.evaluate(domain=>{
        const p=window.healthProbe,before=p.reads[domain];
        p.append(domain,'issue');p.send(p.latest-1);
        return [p.latest,before];
      },domain);
      const issue=journal.getByText(new RegExp('issue — '+domain+':stream_probe,'));
      await issue.waitFor();
      await idle();
      assert.equal(await issue.count(),1);
      assert.equal(await page.evaluate(domain=>window.healthProbe.reads[domain],domain),reads+1);
      await page.evaluate(domain=>{
        const p=window.healthProbe;
        p.disconnect();p.append(domain,'restored');
      },domain);
      await interrupted.waitFor();
      await page.clock.fastForward(5_500);
      // A restoration must be visible via polling while the event stream is down.
      await journal.getByText(new RegExp('restored — '+domain+':stream_probe,')).waitFor();
      await idle();
      assert.equal(await reload.count(),0);
      if(domain==='movies'){
        await page.clock.fastForward(175_000);
        await stale.waitFor();await reload.waitFor();
      }
      const next=await page.evaluate(domain=>{
        const p=window.healthProbe;
        p.offline=false;
        // Omit a sequence with gap=false so the client must notice the jump.
        p.append(domain,'issue',2);
        return p.latest;
      },domain);
      await page.clock.fastForward(30_100);
      await connected.waitFor();
      await stale.waitFor({state:'detached'});
      await journal.getByText('Retention gap observed: earlier transitions are unavailable.',{exact:true}).waitFor();
      await journal.getByText(new RegExp('^#'+next+': issue')).waitFor();
      assert.equal(await page.evaluate(()=>window.healthProbe.resumes.at(-1)),cursor,
        'Polls must not advance the event replay cursor');
      await idle();
    }
    await page.evaluate(()=>window.healthProbe.disconnect());
    await interrupted.waitFor();
    await page.clock.fastForward(180_100);
    await stale.waitFor();
    await Promise.all([page.waitForEvent('load'),reload.click()]);
    assert.deepEqual(writes,[]);
    assert.deepEqual(errors,[]);
    console.log('PASS controlled TV and movie SSE interruption, resume cursor, deduplication, gap readback, polling, stale recovery and real page reload');
  } finally {await page.close();}
}
