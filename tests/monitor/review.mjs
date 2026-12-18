// Populate real loopback state for Hallmark's app-scope render checks.
import {spawnSync} from 'node:child_process';
import {homedir} from 'node:os';
import {join} from 'node:path';
import {twin} from './twin.mjs';

const lint = join(process.env.HALLMARK_DIR ?? join(homedir(), '.agents/skills/hallmark'), 'scripts/sloplint.mjs');
const local = await twin();
try {
  for (let i = 0; i < 4; i++) await local.step(i);
  const args = [lint, 'src/runtime/live/monitor', '--scope', 'app', '--genre', 'modern-minimal', '--render',
    '--url', local.url, '--url', local.url + '?view=saved&step=4&detail=1'];
  console.log('node', ...args);
  const run = spawnSync(process.execPath, args, {stdio: 'inherit', timeout: 90000});
  if (run.error) throw run.error;
  process.exitCode = run.status ?? 1;
} finally {
  await local.close();
}
