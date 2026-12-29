// Node 22+. No provider credentials, application settings or third-party code.
import { readFile, readdir, writeFile, mkdir } from 'node:fs/promises';
import { createHash } from 'node:crypto';
import { isDeepStrictEqual } from 'node:util';
import { pathToFileURL } from 'node:url';

const assets = new URL('../assets/', import.meta.url);
const today = () => new Date().toISOString().slice(0, 10);
const positive = x => Number.isSafeInteger(x) && x > 0;
const rate = x => Number.isFinite(x) && x >= 0;
const clean = obj => Object.fromEntries(Object.entries(obj).filter(([,v]) => v != null));

export function pricing(raw, router) {
  if (!raw) return;
  const unit = value => {
    if (value == null) return;
    if (router && typeof value === 'string' && value.trim()) value = Number(value);
    if (!rate(value)) throw Error('Invalid token price');
    return router ? Number((value * 1e6).toPrecision(12)) : value;
  };
  const input = router ? raw.prompt : raw.input;
  const output = router ? raw.completion : raw.output;
  // Negative values are routing sentinels, not discounts. Never infer free access.
  if (input == null || output == null || input < 0 || output < 0) return;
  const card = clean({input: unit(input), output: unit(output),
    cacheRead: unit(router ? raw.input_cache_read : raw.cache_read),
    cacheWrite: unit(router ? raw.input_cache_write : raw.cache_write)});
  if (raw.context_over_200k) {
    const tier = pricing(raw.context_over_200k, false);
    if (tier) card.longContext = {...tier, inputThreshold: 200000};
  }
  return card;
}

export function merge(provider, entries, report) {
  const router = provider.source === 'openrouter';
  if (!Array.isArray(entries) || !entries.length) throw Error(`Missing feed: ${provider.id}`);
  const seen = new Set();
  const changes = [];
  for (const m of entries) {
    const id = m.id;
    const input = router ? m.architecture?.input_modalities : m.modalities?.input;
    const output = router ? m.architecture?.output_modalities : m.modalities?.output;
    if (!Array.isArray(input) || !input.includes('text') || !output?.includes('text') ||
        /embed|whisper|rerank|transcribe|moderation|realtime|:batch$/i.test(id)) continue;
    if (typeof id !== 'string' || !id || id.length > 256 || /[\s\p{C}`<>]/u.test(id) || id in Object.prototype || seen.has(id)) throw Error(`Invalid model ID in ${provider.id}`);
    seen.add(id);
    const old = provider.models[id];
    if (m.status === 'deprecated') { if (old) changes.push(`${id}: deprecated (retained)`); continue; }
    const contextWindow = router ? m.context_length : m.limit?.context;
    const maxTokens = router ? m.top_provider?.max_completion_tokens : m.limit?.output;
    if (!positive(contextWindow) && !old) continue;
    const params = m.supported_parameters;
    const card = pricing(router ? m.pricing : m.cost, router);
    const priced = card && (card.input || card.output || id.endsWith(':free'));
    const next = {...old, ...clean({name: old?.name ?? (m.name?.trim() || id),
      contextWindow: positive(contextWindow) ? contextWindow : undefined,
      maxTokens: positive(maxTokens) ? maxTokens : undefined, input,
      reasoning: router ? params?.includes('reasoning') : m.reasoning,
      tools: router ? params?.includes('tools') : m.tool_call,
      pricing: priced ? {...old?.pricing, ...card} : undefined})};
    if (next.reasoning === false) delete next.efforts;
    if (isDeepStrictEqual(old, next)) continue;
    const diff = !old ? 'new' : [...new Set([...Object.keys(old), ...Object.keys(next)])]
      .filter(k => !isDeepStrictEqual(old[k], next[k]))
      .map(k => `${k}: ${JSON.stringify(old[k])} → ${JSON.stringify(next[k])}`).join('; ');
    changes.push(`${id}: ${diff}`);
    provider.models[id] = next;
  }
  if (!seen.size) throw Error(`No text models for ${provider.id}`);
  const missing = Object.keys(provider.models).filter(id => !seen.has(id));
  report.push(`## ${provider.id}: ${changes.length} changes, ${missing.length} unlisted`,
    ...changes.map(s => `    ${s}`), ...missing.map(id => `    ${id}: unlisted (retained)`), '');
}

async function feed(url) {
  const response = await fetch(url, {redirect:'error', signal:AbortSignal.timeout(30000)});
  if (!response.ok) throw Error(`${url}: ${response.status}`);
  return response.json();
}

export async function run(mode, root = assets) {
  if (!['--check','--write','--pack'].includes(mode)) throw Error('Use --check, --write or --pack');
  const dir = new URL('providers/', root);
  const dateFile = new URL('catalog-date.txt', root);
  const date = (await readFile(dateFile,'utf8')).trim();
  const models = Object.create(null);
  const updates = [];
  const report = ['# Model catalog review', '', 'Unlisted does not mean discontinued. Confirm removals, defaults, and pricing tiers manually.', ''];
  const [db, router] = mode === '--pack' ? [] : await Promise.all([
    feed('https://models.dev/api.json'), feed('https://openrouter.ai/api/v1/models')]);
  for (const file of (await readdir(dir)).sort()) {
    if (!file.endsWith('.json')) continue;
    const path = new URL(file, dir);
    const p = JSON.parse(await readFile(path, 'utf8'));
    if (!p.source) continue;
    if (file !== `${p.id}.json` || !p.models[p.defaults.model]?.contextWindow) throw Error(`Invalid default: ${file}`);
    if (mode !== '--pack') {
      if (p.source === 'account') {report.push(`## ${p.id}: account discovery only`, ''); continue;}
      const before = JSON.stringify(p.models);
      merge(p, p.source === 'openrouter' ? router.data : Object.values(db[p.source]?.models ?? {}), report);
      if (before !== JSON.stringify(p.models)) updates.push([path, JSON.stringify(p, null, 2)+'\n']);
    }
    models[p.id] = p.models;
  }
  if (!Object.keys(models).length) throw Error('Empty catalog');
  if (mode === '--pack') {
    const body = JSON.stringify({date, models, license:await readFile(new URL('LICENSE',dir),'utf8')});
    if (Buffer.byteLength(body) > 4*1024*1024) throw Error('Catalog exceeds client limit');
    await mkdir('catalog-dist',{recursive:true});
    await writeFile('catalog-dist/models.json', body);
    await writeFile('catalog-dist/index.json', JSON.stringify({date, sha256:createHash('sha256').update(body).digest('hex')}));
    return;
  }
  if (mode === '--write' && updates.length) {
    for (const [path, text] of updates) await writeFile(path,text);
    await writeFile(dateFile,today()+'\n');
  }
  console.log(`${updates.length} providers changed.\n\n${report.join('\n')}`);
}
if (import.meta.url === pathToFileURL(process.argv[1]).href) await run(process.argv[2] ?? '--check');
