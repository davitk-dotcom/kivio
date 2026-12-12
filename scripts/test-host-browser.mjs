// Exercise the embedded frontend with real host traffic. Never log URLs, codes or response bodies.
import { chromium, expect } from '@playwright/test'

export async function verifyHostBrowser(primary, peer, check, phase, restartPeer) {
  const lan = primary.origin.replace('127.0.0.1', 'kivio-device.lan')
  const origins = new Set([primary.origin, peer.origin, lan])
  const browser = await chromium.launch({
    executablePath: process.env.KIVIO_TEST_CHROME || undefined,
    args: ['--host-resolver-rules=MAP kivio-device.lan 127.0.0.1', '--no-proxy-server'],
  })
  async function visit(name, source, target, insecure = false) {
    phase(name + ' startup')
    const context = await browser.newContext({
      viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true, locale: 'en-US',
      serviceWorkers: 'block',
    })
    try {
      await context.route('**/*', route => origins.has(new URL(route.request().url()).origin)
        ? route.continue() : route.abort())
      const page = await context.newPage()
      page.setDefaultTimeout(15000)
      const address = insecure ? lan : target.origin
      let logins = 0
      let grants = 0
      let rpcCount = 0
      let wrongHost = false
      let liveSocket
      page.on('request', request => {
        const url = new URL(request.url())
        if (url.pathname === '/api/v1/auth/login') logins++
        if (url.pathname === '/oauth/token' && request.method() === 'POST') grants++
        if (url.pathname === '/api/v1/rpc' && url.origin !== address) wrongHost = true
      })
      page.on('response', response => {
        const url = new URL(response.url())
        if (url.pathname === '/api/v1/rpc' && url.origin === address
            && response.request().method() === 'POST' && response.ok()) rpcCount++
      })
      page.on('websocket', socket => {
        const url = new URL(socket.url())
        if (url.host === new URL(address).host && url.pathname === '/ws/v1') {
          socket.on('framereceived', () => { liveSocket = socket })
        }
      })
      const code = page.locator('form input[type=password]').first()
      const submit = page.locator('form button[type=submit]').first()
      const connected = page.locator('.remote-web-status [data-status=connected]')
      const error = page.locator('.remote-web-login [role=alert]')
      await page.goto(source, { waitUntil: 'domcontentloaded' })
      await code.waitFor()
      phase(name + ' pairing')
      let pairingCode
      if (insecure) {
        check(!await page.evaluate(() => window.isSecureContext), 'expected insecure LAN origin')
        await code.fill('not-a-one-time-pairing-code')
        await submit.click()
        await error.waitFor()
        check(logins === 0, 'sent a non-pairing credential over LAN HTTP')
        pairingCode = await target.pair()
        await page.goto(lan + '/?host=' + encodeURIComponent(peer.origin) + '#pair=' + encodeURIComponent(pairingCode),
          { waitUntil: 'domcontentloaded' })
        await error.waitFor()
        check(logins === 0 && grants === 0, 'sent a LAN pairing code with a foreign target')
        // Simulate a fresh scan even when both codes point at the same page.
        await page.goto('about:blank')
        await page.goto(lan + '/#pair=' + encodeURIComponent(pairingCode), { waitUntil: 'domcontentloaded' })
      } else {
        await page.locator('input[autocomplete=url]').fill(address)
        await code.fill('invalid-test-code')
        await submit.click()
        await error.waitFor()
        check(grants === 1 && logins === 0, 'failed DPoP request fell back to cookie authentication')
        grants = 0
        await code.fill(await target.pair())
        await submit.click()
      }
      phase(name + ' connection')
      await connected.waitFor({ state: 'attached' })
      await page.locator('.remote-web-login').waitFor({ state: 'detached' })
      await expect.poll(() => Boolean(liveSocket) && rpcCount > 0).toBe(true)
      if (target === peer) {
        phase(name + ' recovery after peer crash')
        const previous = liveSocket
        rpcCount = 0
        await restartPeer()
        await expect.poll(() => previous.isClosed() && liveSocket !== previous && !liveSocket.isClosed() && rpcCount > 0,
          { timeout: 30000 }).toBe(true)
        await connected.waitFor({ state: 'attached' })
      }
      if (insecure) {
        check(!page.url().includes(pairingCode) && !new URL(page.url()).hash.includes('pair='), 'LAN pairing fragment retained')
        check(logins === 1 && grants === 0, 'unexpected LAN pairing exchange')
        phase(name + ' cookie recovery')
        await page.reload({ waitUntil: 'domcontentloaded' })
        await connected.waitFor({ state: 'attached' })
        check(logins === 1, 'LAN reload repeated the login')
        phase(name + ' logout')
        await page.locator('.remote-web-status button').click()
        await code.waitFor()
      } else {
        phase(name + ' paired device reload')
        rpcCount = 0
        await page.reload({ waitUntil: 'domcontentloaded' })
        await connected.waitFor({ state: 'attached' })
        await expect.poll(() => rpcCount).toBeGreaterThan(0)
        check(logins === 0 && grants === 1, 'repeated pairing or downgraded authentication')
      }
      check(!wrongHost, 'RPC reached the wrong host')
    } finally {
      await context.close()
    }
  }
  try {
    await visit('A to B', primary.origin, peer)
    await visit('B to A', peer.origin, primary)
    await visit('LAN', lan, primary, true)
    await verifyWorkbench(browser, primary, peer, check, phase)
    console.log('PASS mobile browser: bidirectional pairing, host routing, peer restart, LAN QR, session recovery and logout')
  } finally {
    await browser.close()
  }
}

// Two tabs share a credential store but own independent views. The only
// configured model is the loopback fixture in test-standalone-host.
async function verifyWorkbench(browser, a, b, check, phase) {
  const context = await browser.newContext({ locale: 'en-US', serviceWorkers: 'block' })
  try {
    context.setDefaultTimeout(15000)
    await context.route('**/*', route => [a.origin, b.origin].includes(new URL(route.request().url()).origin)
      ? route.continue() : route.abort())
    const first = await context.newPage()
    const second = await context.newPage()
    let pageErrors = 0
    for (const tab of [first, second]) tab.on('pageerror', () => { pageErrors++ })
    await first.addLocatorHandler(first.getByRole('button', { name: /^(Skip|跳过)$/ }), button => button.click())
    async function ready(page) {
      await page.locator('.remote-web-status [data-status=connected]').waitFor({ state: 'attached' })
      await page.locator('.remote-web-login').waitFor({ state: 'detached' })
    }
    async function setup(page, host, name) {
      await page.goto(a.origin + '/?host=' + encodeURIComponent(host.origin) + '#pair=' + encodeURIComponent(await host.pair()),
        { waitUntil: 'domcontentloaded' })
      await ready(page)
      return page.evaluate(async botName => {
        const input = { name: botName, runtime: { providerId: 'standalone-fixture', model: 'fixture-model' }, includeSchedules: false }
        return (await window.__TAURI_INTERNALS__.invoke('bots_create', { input })).homeConversation.id
      }, name)
    }
    phase('two tabs with device-scoped conversations')
    const aId = await setup(first, a, 'Device Alpha')
    const bookmark = new URL(first.url())
    bookmark.hash = '#chat/' + encodeURIComponent(aId)
    const destinations = []
    const writes = []
    const signedOut = new Set()
    const inbox = new Set()
    first.on('response', response => {
      if (!response.ok() || response.request().method() !== 'POST') return
      const u = new URL(response.url())
      if (u.pathname === '/api/v1/auth/logout') signedOut.add(u.origin)
      if (u.pathname === '/api/v1/rpc' && response.request().postDataJSON().cmd === 'device_pending_interactions') {
        inbox.add(u.origin)
      }
    })
    first.on('request', request => {
      const u = new URL(request.url())
      if (u.pathname !== '/api/v1/rpc' || request.method() !== 'POST') return
      const { cmd, args } = request.postDataJSON()
      if (cmd === 'chat_get_conversation_window' && args.conversationId === aId) destinations.push(u.origin)
      if (cmd === 'chat_send_message') writes.push(u.origin)
    })
    await first.goto(bookmark.href)
    const bId = await setup(second, b, 'Device Beta')
    await second.evaluate(conversationId => window.__TAURI_INTERNALS__.invoke('scheduled_task_save', { task: {
      name: 'Beta timer', prompt: 'Local test', schedule: { kind: 'interval', minutes: 60 },
      target: { kind: 'conversation', conversationId }, enabled: false,
    } }), bId)
    const secondUrl = new URL(second.url())
    check(bookmark.searchParams.get('env') && bookmark.searchParams.get('env') !== secondUrl.searchParams.get('env'),
      'pairing did not bind distinct device URLs')
    destinations.length = 0
    await first.reload({ waitUntil: 'domcontentloaded' })
    await ready(first)
    await expect.poll(() => destinations.length).toBeGreaterThan(0)
    check(destinations.every(host => host === a.origin), 'conversation was read on a different host')
    phase('open the two-device directory')
    await first.bringToFront()
    const workbench = first.getByRole('button', { name: /Device workbench|多设备工作台/i })
    await workbench.click()
    const dialog = first.getByRole('dialog', { name: /Device workbench|多设备工作台/i })
    await dialog.getByRole('button', { name: /Device Alpha/ }).first().waitFor()
    await dialog.getByRole('button', { name: /Device Beta/ }).first().waitFor()
    phase('group the two copies of a Git project without merging device addresses')
    await expect(dialog.getByText(/Repo · 2 devices|同仓 · 2 台/)).toHaveCount(2)
    await dialog.getByRole('button', { name: /^Alpha workspace/ }).waitFor()
    await dialog.getByRole('button', { name: /^Beta workspace/ }).waitFor()
    await dialog.getByRole('button', { name: /^(Tasks|任务)$/ }).click()
    await dialog.getByRole('button', { name: /Beta timer/ }).waitFor()
    await expect.poll(() => inbox.has(a.origin) && inbox.has(b.origin)).toBe(true)
    await first.setViewportSize({ width: 390, height: 844 })
    await expect.poll(() => dialog.evaluate(node =>
      node.getBoundingClientRect().width <= innerWidth && node.scrollWidth <= node.clientWidth + 1,
    )).toBe(true)
    phase('resolve a pending question on its original host')
    const turn = second.evaluate(conversationId => window.__TAURI_INTERNALS__.invoke('chat_send_message', {
      conversationId, userMessageId: 'msg_' + crypto.randomUUID(), content: 'Pending question fixture', attachments: [],
    }).then(r => r.success, () => false), bId)
    const readQuestions = () => second.evaluate(() => window.__TAURI_INTERNALS__.invoke('device_pending_interactions'))
    await expect.poll(async () => (await readQuestions()).length, { timeout: 16000 }).toBe(1)
    const [question] = await readQuestions()
    check(question.kind === 'input' && question.conversationId === bId, 'incorrect pending question target')
    await dialog.getByRole('button', { name: /Inbox|待处理/ }).click()
    const refresh = dialog.getByRole('button', { name: /Refresh|刷新/ })
    await refresh.click()
    const row = dialog.getByRole('button', { name: /Question|等待回答/ })
    await row.waitFor()
    await second.evaluate(interactionId => window.__TAURI_INTERNALS__.invoke('chat_submit_user_choice', {
      interactionId, answers: { scope: { selectedOptionIds: ['full'] } }, skipped: false,
    }), question.interactionId)
    check(await turn, 'question turn failed')
    await refresh.click()
    await row.waitFor({ state: 'detached' })
    phase('delegate from A to B')
    await dialog.getByRole('button', { name: /Collaborate|协作/ }).click()
    async function choose(label, value) {
      await dialog.getByRole('button', { name: label }).click()
      await dialog.getByRole('option', { name: value }).click()
    }
    await choose(/Source Bot|来源 Bot/, /Device Alpha/)
    await choose(/Destination Bot|接收 Bot/, /Device Beta/)
    await dialog.getByRole('button', { name: /Delegate task|委派任务/ }).click()
    await dialog.locator('textarea').fill('Please check this local fixture.')
    await dialog.getByRole('button', { name: /Forward to Bot|转交给接收方/ }).click()
    phase('automatically return the reply from B to A')
    await dialog.getByText(/Reply delivered to the source|来源话题已收到答复/).waitFor()
    check(writes.length === 2 && writes[0] === b.origin && writes[1] === a.origin, 'unexpected Bot delivery targets')
    phase('navigate directly to the destination topic')
    await dialog.getByRole('button', { name: /Destination topic|接收话题/ }).click()
    await expect.poll(() => {
      const current = new URL(first.url())
      return current.searchParams.get('env') === secondUrl.searchParams.get('env') &&
        current.hash === '#chat/' + encodeURIComponent(bId)
    }).toBe(true)
    phase('back and forward across the two devices')
    await first.goBack()
    await expect.poll(() => new URL(first.url()).searchParams.get('env')).toBe(bookmark.searchParams.get('env'))
    await first.goForward()
    await expect.poll(() => new URL(first.url()).searchParams.get('env')).toBe(secondUrl.searchParams.get('env'))
    phase('open the other copy of a project in the owning workspace')
    await first.setViewportSize({ width: 1280, height: 800 })
    await workbench.click()
    await dialog.getByRole('button', { name: /^Alpha workspace/ }).click()
    await first.locator('button[aria-haspopup=menu]').filter({ hasText: 'Alpha workspace' }).first().waitFor()
    check(new URL(first.url()).searchParams.get('env') === bookmark.searchParams.get('env'),
      'project was opened in the wrong environment')
    phase('multi-tab sign-out with a full storage quota')
    await first.evaluate(() => {
      const write = Storage.prototype.setItem
      Storage.prototype.setItem = function (key, value) {
        if (key.startsWith('kivio:client-store:')) throw new DOMException('Full', 'QuotaExceededError')
        return write.call(this, key, value)
      }
    })
    await first.locator('.remote-web-status button').click()
    for (const page of [first, second]) {
      await page.locator('input[autocomplete=url]').waitFor()
      check(!new URL(page.url()).searchParams.has('env'), 'logged-out URL retained the device')
    }
    check(pageErrors === 0, 'uncaught page exception during workbench navigation')
    check(signedOut.has(a.origin) && signedOut.has(b.origin), 'missing sign-out confirmation from a host')
    console.log('PASS workbench: isolated tabs, Bot handoff and reply, scoped navigation, shared sign-out')
  } finally {
    await context.close()
  }
}
