import test from 'node:test';
import assert from 'node:assert/strict';
import {merge, pricing} from './import-models.mjs';

test('per-token prices convert exactly once and preserve zero cache prices', () => {
  assert.deepEqual(pricing({prompt:'0.000001',completion:'0.000003',input_cache_read:'0'}, true), {input:1,output:3,cacheRead:0});
  assert.equal(pricing({input:-1,output:1}, false), undefined);
  assert.throws(() => pricing({prompt:'oops',completion:'1'}, true));
  assert.equal(pricing({input:1,output:2,context_over_200k:{input:3,output:4}},false).longContext.inputThreshold,200000);
});

test('sparse public metadata preserves provider policy, unlisted models and pricing', () => {
  const p = {id:'test',defaults:{model:'private'},models:{private:{contextWindow:1024},chat:{name:'Example',pricing:{input:2,output:3},tools:true}}};
  const row = {id:'chat',limit:{context:4096},modalities:{input:['text'],output:['text']}};
  const report=[];
  merge(p,[row,{...row,id:'new',name:'New ',tool_call:false}],report);
  assert.equal(p.models.new.name,'New');
  assert.equal(p.defaults.model,'private');
  assert.equal(p.models.private.contextWindow,1024);
  assert.equal(p.models.chat.pricing.input,2);
  assert.equal(p.models.chat.contextWindow,4096);
  assert.equal(p.models.new.tools,false);
  assert.match(report.join('\n'), /private: unlisted/);
  assert.throws(()=>merge(p,[],[]));
  assert.throws(()=>merge(p,[row,row],[]));
});
