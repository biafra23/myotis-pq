// Runs out/index.html (or the URL in argv[2]) in headless Chromium at a phone-sized viewport.
// CHROMIUM=<path to chrome>; playwright-core comes from out/tools (see run.sh).
const path = require('path');
const { chromium } = require(path.join(__dirname, '..', 'out', 'tools', 'node_modules', 'playwright-core'));
(async () => {
  const browser = await chromium.launch({ executablePath: process.env.CHROMIUM, args: ['--no-sandbox'] });
  const page = await browser.newPage({ viewport: { width: 412, height: 915 } });
  const requests = [];
  page.on('request', r => requests.push(r.url().slice(0, 80)));
  page.on('console', m => console.error('console:', m.text()));
  await page.goto(process.argv[2] || 'file://' + path.join(__dirname, '..', 'out', 'index.html'));
  await page.click('#run');
  await page.waitForFunction(() => window.__results, null, { timeout: 900000, polling: 1000 });
  const res = await page.evaluate(() => window.__results);
  await page.screenshot({ path: path.join(__dirname, '..', 'out', 'chromium-screenshot.png'), fullPage: true });
  console.log(JSON.stringify({ browser: browser.version(), requests: requests.filter(u => !u.startsWith('file:') && !u.startsWith('blob:')), results: res }));
  await browser.close();
})().catch(e => { console.error(e); process.exit(1); });
