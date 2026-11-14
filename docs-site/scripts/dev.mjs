import { spawn } from 'node:child_process';
import { createRequire } from 'node:module';

// The managed preview passes Vite-style host/port flags. Translate those that
// differ in Next.js; ordinary `npm run dev` still uses Next's normal defaults.
const args = process.argv.slice(2).flatMap((arg) => {
  if (arg === '--strictPort') return [];
  if (arg === '--host') return ['--hostname'];
  if (arg.startsWith('--host=')) return [arg.replace('--host=', '--hostname=')];
  return [arg];
});
const require = createRequire(import.meta.url);
const child = spawn(process.execPath, [require.resolve('next/dist/bin/next'), 'dev', ...args], { stdio: 'inherit' });
for (const signal of ['SIGINT', 'SIGTERM']) process.on(signal, () => child.kill(signal));
child.on('error', (error) => { console.error(error); process.exitCode = 1; });
child.on('exit', (code, signal) => { process.exitCode = code ?? (signal ? 1 : 0); });
