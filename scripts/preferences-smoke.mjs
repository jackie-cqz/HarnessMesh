// Isolated receiver. No installed agent, model call, login registration or GitHub request.
import { strict as assert } from 'node:assert';
import { spawn, execFileSync } from 'node:child_process';
import { once } from 'node:events';
import { mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { createInterface } from 'node:readline';
import { chromium } from 'playwright';

const bin = resolve('target/debug', process.platform === 'win32' ? 'hmesh.exe' : 'hmesh');
const base = mkdtempSync(join(tmpdir(), 'hmesh-prefs-'));
const dir = join(base, 'node');
const args = ['--data-dir', dir, '--json'];
const cli = (...cmd) => execFileSync(bin, [...args, ...cmd], { encoding: 'utf8', timeout: 20000 });
const processes = [],
  errors = [];
let browser;
async function start(mode) {
  const child = spawn(bin, [...args, 'panel', mode, '--port', '0'], {
    stdio: ['ignore', 'pipe', 'inherit'],
  });
  processes.push(child);
  const lines = createInterface({ input: child.stdout });
  const [line] = await Promise.race([
    once(lines, 'line'),
    once(child, 'exit').then(() => {
      throw Error('Panel exited early');
    }),
    new Promise((_, reject) => setTimeout(() => reject(Error('Startup timeout')), 20000).unref()),
  ]);
  lines.close();
  return new URL(JSON.parse(line).url);
}
async function screenshot(page, name) {
  if (process.env.HMESH_PREF_SHOTS)
    await page.screenshot({
      path: join(process.env.HMESH_PREF_SHOTS, name + '.png'),
      fullPage: true,
      animations: 'disabled',
    });
}
async function visit(url, locale) {
  const page = await browser.newPage({
    locale,
    viewport: { width: 1280, height: 900 },
    colorScheme: 'light',
  });
  page.setDefaultTimeout(10000);
  page.on('pageerror', (e) => errors.push(e.message));
  let checks = 0;
  await page.route('**/api/release', (route) => {
    checks++;
    return route.fulfill({ json: { tag: 'v999.1.0' } });
  });
  await page.goto(url.href);
  const zh = locale.startsWith('zh');
  const sync = page.locator('#sync-state');
  await sync.filter({ hasText: zh ? '已同步' : 'Synced' }).waitFor();
  const prefs = page.locator('#preferences-view');
  const open = page.locator('#preferences-open');
  await open.click();
  await prefs.waitFor();
  assert.equal(await open.textContent(), zh ? '设置' : 'Settings');
  const lang = prefs.locator('#pref-language');
  assert.equal(await lang.inputValue(), 'system');
  const adminControls = prefs.locator('#pref-name,[role=switch]');
  assert.equal(await adminControls.count(), 0);
  await lang.selectOption('en');
  assert.equal(await page.locator('html').getAttribute('lang'), 'en');
  await prefs.getByRole('heading', { name: 'General' }).waitFor();
  await prefs.getByRole('heading', { name: 'About' }).waitFor();
  assert.equal(await page.locator('#refresh').getAttribute('aria-label'), 'Refresh data');
  assert.equal(checks, 0);
  await prefs.locator('#pref-update').click();
  await prefs.getByText('Update available: v999.1.0').waitFor();
  assert.equal(checks, 1);
  const headers = {
    Authorization: 'Bearer ' + new URLSearchParams(url.hash.slice(1)).get('access'),
    Origin: url.origin,
  };
  for (const path of ['/api/startup', '/api/node/display-name']) {
    assert.equal((await fetch(url.origin + path, { headers })).status, 404);
    assert.equal((await fetch(url.origin + path, { method: 'POST', headers })).status, 403);
  }
  assert.equal((await fetch(url.origin + '/assets/admin-preferences.js')).status, 404);
  await lang.selectOption('zh-CN');
  await prefs.getByRole('heading', { name: '通用' }).waitFor();
  await prefs.locator('#pref-theme').selectOption('dark');
  assert.equal(await page.locator('html').getAttribute('data-theme'), 'dark');
  await page.reload();
  await sync.filter({ hasText: '已同步' }).waitFor();
  assert.equal(await page.locator('html').getAttribute('lang'), 'zh-CN');
  assert.equal(await page.locator('html').getAttribute('data-theme'), 'dark');
  await open.click();
  await screenshot(page, 'monitor-zh');
  await lang.selectOption('en');
  await prefs.locator('#pref-theme').selectOption('light');
  await sync.filter({ hasText: 'Synced' }).waitFor();
  await screenshot(page, 'monitor-en');
  for (const width of [960, 390, 1280]) {
    await page.setViewportSize({ width, height: 900 });
    assert(
      await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth),
      'Overflow at ' + width,
    );
  }
  await page.locator('nav [data-view=progress]').click();
  await page.getByRole('button', { name: 'Current work' }).waitFor();
  cli(
    'report',
    '--agent',
    'Pi',
    '--client',
    'pi',
    '--state',
    'working',
    '--title',
    '运行中',
    '--summary',
    '已完成',
    '--thread',
    'language-test',
  );
  await page.locator('#refresh').click();
  await page.locator('summary').filter({ hasText: '运行中' }).click();
  await page.locator('.monitor-receipt').getByText('已完成', { exact: true }).waitFor();
  await page.locator('.progress-state').filter({ hasText: 'In progress' }).waitFor();
  await open.click();
  await lang.selectOption('system');
  assert.equal(await page.locator('html').getAttribute('lang'), zh ? 'zh-CN' : 'en');
}
try {
  cli('init', '--name', 'studio', '--port', '0');
  cli('daemon', 'ensure');
  cli('node', 'rename', 'Studio @ Mac');
  assert.equal(readFileSync(join(dir, 'display-name'), 'utf8'), 'Studio @ Mac');
  cli('startup', 'on-demand', 'enable');
  assert.equal(JSON.parse(cli('startup', 'status')).on_demand, true);
  cli('startup', 'on-demand', 'disable');
  assert.equal(JSON.parse(cli('startup', 'status')).on_demand, false);
  const monitor = await start('--monitor');
  browser = await chromium.launch({
    headless: true,
    ...(process.env.HMESH_CHROME ? { executablePath: process.env.HMESH_CHROME } : {}),
  });
  await visit(monitor, 'zh-CN');
  assert.deepEqual(errors, []);
  console.log(
    'PASS monitor, language, themes, rename, startup, updates, verbatim replies and role boundaries',
  );
} finally {
  if (errors.length) console.error(errors);
  await browser?.close();
  for (const child of processes.reverse()) {
    if (child.exitCode === null && child.signalCode === null) {
      const done = once(child, 'exit');
      child.kill('SIGINT');
      await done;
    }
  }
  try {
    cli('daemon', 'stop');
  } catch {}
  rmSync(base, { recursive: true, force: true });
}
