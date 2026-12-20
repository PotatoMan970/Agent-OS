// Optional browser verification for Agent OS. Requires Chromium and Playwright.
// Usage: CHROME=/path/to/chrome PLAYWRIGHT_CORE=/path/to/playwright-core node scripts/browser-check.js
// This is not part of `make check`; it needs a running server on 127.0.0.1:8787
// with a fresh database (first-run owner setup).
const { chromium } = require(process.env.PLAYWRIGHT_CORE || 'playwright-core');
const BASE = process.env.BASE_URL || 'http://127.0.0.1:8787';

(async () => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROME,
    headless: true,
    args: ['--no-sandbox', '--disable-dev-shm-usage'],
  });
  const errors = [];
  const context = await browser.newContext({ viewport: { width: 1440, height: 1050 } });
  const page = await context.newPage();
  page.on('pageerror', (err) => errors.push(`pageerror: ${err}`));
  page.on('console', (msg) => {
    if (msg.type() === 'error' && !msg.text().includes('ERR_INTERNET_DISCONNECTED') && !msg.text().includes('Failed to load resource')) errors.push(`console: ${msg.text()}`);
  });

  await page.goto(BASE + '/', { waitUntil: 'networkidle' });
  await page.waitForSelector('h1:has-text("Create the owner account")');
  console.log('first-run setup screen shown');
  await page.locator('input[autocomplete="current-password"]').fill('correct horse battery staple');
  await page.locator('button.primary-button').click();
  await page.waitForSelector('h1:has-text("Who do you want to talk to?")');
  console.log('signed in, home title:', await page.title());
  await page.waitForTimeout(1200);

  const registered = await page.evaluate(async () => {
    const reg = await navigator.serviceWorker.ready;
    return { scope: reg.scope, active: !!reg.active, waiting: !!reg.waiting };
  });
  console.log('service worker:', JSON.stringify(registered));

  const nav = page.locator('button.nav-item');
  console.log('nav items:', await nav.count());
  console.log('notification prompt visible:', (await page.locator('.notify-card').count()) > 0, '-', (await page.locator('.notify-card').innerText()).split('\n')[0]);
  await context.grantPermissions(['notifications']);
  if (await page.locator('button:has-text("Enable notifications")').count()) {
    await page.locator('button:has-text("Enable notifications")').click();
    await page.waitForTimeout(500);
    console.log('notification prompt dismissed after enable:', (await page.locator('.notify-card').count()) === 0);
  }

  const cards = page.locator('.bot-card:not(.bot-add)');
  console.log('initial agent cards:', await cards.count());
  console.log('pinned section exists:', (await page.locator('.bot-section[aria-label="Pinned agents"]').count()) > 0);
  const gridColumns = await page.locator('.bot-grid').first().evaluate((el) => getComputedStyle(el).gridTemplateColumns.split(' ').length);
  console.log('home grid columns on desktop:', gridColumns);
  await page.screenshot({ path: '/tmp/agent-os-home.png', fullPage: true });

  // Open main agent chat.
  await cards.first().click();
  await page.waitForSelector('.chat-shell');
  const customClosed = await page.locator('.customize-panel').evaluate((el) => !el.open);
  console.log('customize sliders hidden by default:', customClosed);
  const selfEditToggle = page.locator('.self-edit-toggle');
  console.log('self-edit toggle shown:', (await selfEditToggle.count()) === 1);
  await selfEditToggle.click();
  console.log('self-edit toggle turns on:', (await selfEditToggle.getAttribute('aria-pressed')) === 'true');
  await selfEditToggle.click();
  console.log('self-edit toggle turns off:', (await selfEditToggle.getAttribute('aria-pressed')) === 'false');
  await page.screenshot({ path: '/tmp/agent-os-chat.png', fullPage: true });

  // Open customize panel, randomize icon, save, rename, and pin.
  await page.locator('.customize-panel summary').click();
  const sliderCount = await page.locator('.icon-slider input[type="range"]').count();
  console.log('icon sliders:', sliderCount);
  const firstPath = await page.locator('.chat-avatar .bot-body').getAttribute('d');
  await page.locator('button:has-text("Randomize")').click();
  const secondPath = await page.locator('.chat-avatar .bot-body').getAttribute('d');
  console.log('randomize changes icon shape:', firstPath !== secondPath);
  await page.locator('button:has-text("Save look")').click();
  await page.waitForSelector('text=Look saved.');
  console.log('icon saved');
  await page.screenshot({ path: '/tmp/agent-os-customize.png', fullPage: true });

  await page.locator('.customize-panel input[type="text"]').fill('Captain Pixel');
  await page.locator('button:has-text("Save name")').click();
  await page.waitForSelector('text=Name saved.');
  await page.waitForSelector('h1.chat-title:has-text("Captain Pixel")');
  console.log('rename saved and header updated');

  // Send a message: it becomes a durable task for this agent.
  await page.locator('.chat-composer textarea').fill('Hello from the browser check');
  await page.locator('button.chat-send').click();
  await page.waitForSelector('.bubble-owner:has-text("Hello from the browser check")');
  console.log('owner message bubble shown');
  await page.waitForSelector('.bubble-agent', { timeout: 8000 });
  console.log('agent reply/status bubble shown:', (await page.locator('.bubble-agent').last().innerText()).slice(0, 80).replace(/\n/g, ' '));
  await page.screenshot({ path: '/tmp/agent-os-chat-active.png', fullPage: true });

  // Clear chat removes messages from the Home conversation.
  const clearButton = page.locator('.chat-actions button:has-text("Clear chat")');
  console.log('clear chat button shown:', (await clearButton.count()) === 1);
  page.once('dialog', (dialog) => dialog.accept());
  await clearButton.click();
  await page.waitForSelector('.chat-empty', { timeout: 5000 });
  console.log('clear chat removes conversation:', (await page.locator('.bubble-owner').count()) === 0);
  await page.screenshot({ path: '/tmp/agent-os-chat-cleared.png', fullPage: true });

  // Back to roster, create a new agent with its own random icon.
  await page.locator('button.chat-back').click();
  await page.waitForSelector('h1:has-text("Who do you want to talk to?")');
  await page.locator('button:has-text("+ New agent")').click();
  await page.waitForSelector('.new-agent-panel');
  await page.locator('.new-agent-panel select').selectOption('developer');
  await page.locator('.new-agent-panel input[type="text"]').fill('Builder Bot');
  await page.locator('button:has-text("Create agent")').click();
  await page.waitForSelector('h1.chat-title:has-text("Builder Bot")');
  const newPath = await page.locator('.chat-avatar .bot-body').getAttribute('d');
  console.log('new agent gets a different generated icon:', newPath !== secondPath);
  await page.locator('button.chat-back').click();
  await page.waitForSelector('h1:has-text("Who do you want to talk to?")');
  await page.waitForTimeout(500);
  console.log('agent cards after create:', await cards.count());
  await page.screenshot({ path: '/tmp/agent-os-home-after.png', fullPage: true });

  // Delete the new specialist from its chat header.
  const beforeDelete = await cards.count();
  await page.locator('.bot-card:not(.bot-add)', { hasText: 'Builder Bot' }).click();
  await page.waitForSelector('h1.chat-title:has-text("Builder Bot")');
  console.log('delete button shown for specialist:', await page.locator('.chat-actions .danger-button').count() === 1);
  page.once('dialog', (dialog) => dialog.accept());
  await page.locator('.chat-actions .danger-button').click();
  await page.waitForSelector('h1:has-text("Who do you want to talk to?")');
  await page.waitForTimeout(500);
  console.log('agent deleted from roster:', (await cards.count()) === beforeDelete - 1);
  console.log('deleted agent gone:', (await page.locator('.bot-name', { hasText: 'Builder Bot' }).count()) === 0);

  // Risky mode on the Settings screen.
  await page.locator('button.nav-item', { hasText: 'Settings' }).click();
  await page.waitForSelector('.risky-panel');
  console.log('risky mode defaults off:', (await page.locator('.risky-badge').innerText()).trim() === 'OFF');
  page.once('dialog', (dialog) => dialog.accept());
  await page.locator('button:has-text("Turn on risky mode")').click();
  await page.waitForSelector('.risky-badge.is-on');
  console.log('risky mode turns on with warning badge:', (await page.locator('.risky-badge').innerText()).trim() === 'ON');
  await page.screenshot({ path: '/tmp/agent-os-settings-risky.png', fullPage: true });
  await page.locator('button:has-text("Turn off risky mode")').click();
  await page.waitForSelector('.risky-badge:not(.is-on)');
  console.log('risky mode turns off:', (await page.locator('.risky-badge').innerText()).trim() === 'OFF');

  // Visit every other screen via the sidebar.
  for (let i = 1; i < await nav.count(); i += 1) {
    await nav.nth(i).click();
    await page.waitForTimeout(250);
  }
  const body = await page.locator('body').innerText();
  for (const expected of ['Backups', 'Local runners', 'Web Push on this device']) {
    console.log(`settings page has [${expected}]:`, body.includes(expected));
  }

  // Offline shell must load; live data is never cached.
  await context.setOffline(true);
  await page.reload({ waitUntil: 'domcontentloaded' });
  await page.waitForSelector('text=Agent OS', { timeout: 8000 });
  await page.waitForTimeout(600);
  console.log('offline shell loads:', (await page.locator('body').innerText()).includes('Agent OS'));
  await context.setOffline(false);
  await page.reload({ waitUntil: 'networkidle' });
  await page.waitForSelector('h1:has-text("Who do you want to talk to?")', { timeout: 10000 });
  console.log('back online, signed-in roster restored');

  const state = await context.storageState();
  await context.close();

  const mobile = await browser.newContext({ viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true, storageState: state });
  const m = await mobile.newPage();
  m.on('pageerror', (err) => errors.push(`mobile pageerror: ${err}`));
  await m.goto(BASE + '/', { waitUntil: 'networkidle' });
  await m.waitForSelector('h1:has-text("Who do you want to talk to?")');
  const mobileColumns = await m.locator('.bot-grid').first().evaluate((el) => getComputedStyle(el).gridTemplateColumns.split(' ').length);
  console.log('mobile grid columns:', mobileColumns);
  console.log('mobile home no horizontal overflow:', await m.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth + 1));
  await m.screenshot({ path: '/tmp/agent-os-mobile-home.png', fullPage: true });
  await m.locator('.bot-card:not(.bot-add)').first().click();
  await m.waitForSelector('.chat-shell');
  console.log('mobile chat no horizontal overflow:', await m.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth + 1));
  await m.locator('.customize-panel summary').click();
  await m.waitForTimeout(250);
  console.log('mobile slider columns:', await m.locator('.slider-grid').evaluate((el) => getComputedStyle(el).gridTemplateColumns.split(' ').length));
  console.log('mobile chat no overflow with sliders open:', await m.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth + 1));
  await m.screenshot({ path: '/tmp/agent-os-mobile-customize.png', fullPage: false });
  await m.locator('.customize-panel summary').click();
  await m.screenshot({ path: '/tmp/agent-os-mobile-chat.png', fullPage: false });
  await m.locator('.menu-button').click();
  await m.waitForTimeout(350);
  console.log('mobile drawer opens:', await m.locator('.app-shell').evaluate((el) => el.classList.contains('nav-open')));
  await m.locator('button.nav-item', { hasText: 'Tasks' }).click();
  await m.waitForSelector('h1:has-text("Tasks")');
  await m.waitForTimeout(250);
  console.log('mobile nav closes after selection:', !(await m.locator('.app-shell').evaluate((el) => el.classList.contains('nav-open'))));
  await m.screenshot({ path: '/tmp/agent-os-mobile.png', fullPage: false });
  await mobile.close();

  console.log('browser errors:', errors.length ? JSON.stringify(errors) : 'none');
  await browser.close();
  if (errors.length) process.exit(1);
})().catch((err) => {
  console.error('TEST FAILED', err);
  process.exit(1);
});
