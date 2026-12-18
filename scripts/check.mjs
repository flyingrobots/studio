import { execFileSync } from 'node:child_process';
import { cpSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import assert from 'node:assert/strict';

const root = fileURLToPath(new URL('../lawpacks/', import.meta.url));
if (process.argv.length !== 3) throw new Error('Usage: node scripts/check.mjs TOOLCHAIN');
const kit = resolve(process.argv[2]);

function build(cwd, target) {
  const settings = {
    schema: 'edict.compiler.settings/v1', type: 'compilerSettings', operation: 'build', ...target,
  };
  const result = execFileSync(join(kit, 'amblicit'), [], {
    input: JSON.stringify(settings) + '\n', cwd, encoding: 'utf8', timeout: 120000,
  });
  const status = JSON.parse(result.trim().split('\n').at(-1));
  assert.equal(status.status, 'ok');
  assert.equal(status.checked, 1);
}

for (const [name, example] of [['synth', 'track'], ['instrument', 'sub-pad'], ['ambient', 'mood']]) {
  const dir = join(root, name);
  const cwd = mkdtempSync(join(tmpdir(), 'studio-'));
  try {
    cpSync(join(dir, 'lawpack.json'), join(cwd, 'lawpack.json'));
    build(cwd, { lawpack: 'lawpack.json' });
    const pin = readFileSync(join(cwd, 'vendor', name, 'manifest.sha256'), 'utf8').trim();
    const source = readFileSync(join(dir, example + '.ambyte'), 'utf8');
    assert.ok(source.includes('use lawpack studio.' + name + '@1 digest "' + pin + '"'), name + ' manifest pin');
    const app = readFileSync(join(dir, 'application.json'), 'utf8');
    writeFileSync(join(cwd, 'application.json'), app);
    writeFileSync(join(cwd, JSON.parse(app).sources[0]), source);
    cpSync(join(kit, 'provider'), join(cwd, 'provider'), { recursive: true });
    build(cwd, { application: 'application.json' });
    console.log(JSON.stringify({ lawpack: 'studio.' + name + '@1', pin, example, status: 'ok' }));
  } finally {
    rmSync(cwd, { recursive: true, force: true });
  }
}
