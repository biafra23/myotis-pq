// Cargo runner for wasm32-wasip1: runs a test or example binary under Node's WASI,
// with the fixtures directory mounted at /fixtures (PQ_SYNC_FIXTURES points there).
import { readFile } from 'node:fs/promises';
import { WASI } from 'node:wasi';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));
const fixtures = resolve(process.env.PQ_SYNC_FIXTURES_HOST ?? join(here, '..', 'fixtures'));
const [wasmPath, ...args] = process.argv.slice(2);
const wasi = new WASI({
  version: 'preview1',
  args: [wasmPath, ...args],
  env: { PQ_SYNC_FIXTURES: '/fixtures', RUST_BACKTRACE: '1' },
  preopens: { '/fixtures': fixtures },
  returnOnExit: true,
});
const module = await WebAssembly.compile(await readFile(wasmPath));
const instance = await WebAssembly.instantiate(module, wasi.getImportObject());
process.exitCode = wasi.start(instance);
