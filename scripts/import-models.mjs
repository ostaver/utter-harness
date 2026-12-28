// Run with Node 22+. Only the normalized snapshot is used at build/run time.
import { writeFile } from 'node:fs/promises';

const revision = '114a051c3b4411f44214cdd8bde66e3f009ed968';
const source = `https://raw.githubusercontent.com/can1357/oh-my-pi/${revision}/`;
async function read(path) {
  const response = await fetch(source + path);
  if (!response.ok) throw Error(`${path}: ${response.status}`);
  return response.text();
}
const [raw, license] = await Promise.all([read('packages/catalog/src/models.json'), read('LICENSE')]);
const db = JSON.parse(raw);
if (db.version !== 1) throw Error('Unsupported oh-my-pi catalog format');

// v1 interns nested arrays/objects and packs boolean fields separately.
function decode(ref) {
  if (!Array.isArray(ref)) return ref;
  const [kind, values, shape, bits] = db.nodes[ref[0]];
  if (kind === 1) return values.map(decode);
  if (kind !== 0) throw Error(`Unknown node type ${kind}`);
  const row = Object.create(null);
  for (let i = 0; i < values.length; i += 2) row[db.keys[values[i]]] = decode(values[i + 1]);
  db.booleanShapes[shape].forEach((key, i) => {
    row[db.keys[key]] = Boolean(bits[i >> 5] & (1 << (i % 32)));
  });
  return row;
}

const providers = new Set(['openai', 'openai-codex', 'mistral', 'openrouter', 'subq', 'deepseek',
  'anthropic', 'google', 'xai', 'groq', 'moonshot', 'zai', 'together', 'fireworks', 'cerebras',
  'minimax', 'nvidia', 'github-copilot', 'opencode-zen', 'opencode-go']);
const models = {};
for (const [provider, base, entries] of db.providers) {
  if (!providers.has(provider)) continue;
  const defaults = decode(base);
  const rows = models[provider] = {};
  for (const [id, ref] of entries) {
    const m = { ...defaults, ...decode(ref) };
    if ((m.kind && m.kind !== 'chat') || !m.input?.includes('text') || id.endsWith(':batch')) continue;
    const c = m.cost;
    const priced = c && c.input >= 0 && c.output >= 0 && (c.input + c.output > 0 || id.endsWith(':free'));
    const rates = r => ({ input: r.input, output: r.output, cacheRead: r.cacheRead || undefined,
      cacheWrite: r.cacheWrite || undefined, inputThreshold: r.inputThreshold });
    rows[id] = { name: m.name, contextWindow: m.contextWindow || undefined, maxTokens: m.maxTokens || undefined,
      input: m.input, reasoning: m.reasoning, efforts: m.thinking?.efforts, tools: m.supportsTools,
      tokenizer: m.tokenizer, pricing: priced ? { ...rates(c), longContext: c.longContext && rates(c.longContext) } : undefined };
  }
}
for (const p of providers) if (!Object.keys(models[p] ?? {}).length) throw Error(`Missing ${p}`);
const output = JSON.stringify({ source, license, models }).replaceAll('},"', '},\n"');
await writeFile(new URL('../assets/models.json', import.meta.url), output + '\n');
console.log(`Imported ${Object.values(models).reduce((n, rows) => n + Object.keys(rows).length, 0)} models`);
