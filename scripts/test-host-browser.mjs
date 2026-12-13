// Exercise the embedded frontend with real host traffic. Never log URLs, codes or response bodies.
import { chromium, expect } from '@playwright/test'

export async function verifyHostBrowser(primary, peer, check, phase, restartPeer, transfer) {
  const lanHost = 'kivio-device.local'
  const lan = primary.origin.replace('127.0.0.1', lanHost)
  const origins = new Set([primary.origin, peer.origin, lan])
  const browser = await chromium.launch({
    executablePath: process.env.KIVIO_TEST_CHROME || undefined,
    args: [`--host-resolver-rules=MAP ${lanHost} 127.0.0.1`, '--no-proxy-server'],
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
    await verifyWorkbench(browser, primary, peer, check, phase, restartPeer, transfer)
    console.log('PASS mobile browser: bidirectional pairing, host routing, peer restart, LAN QR, session recovery and logout')
  } finally {
    await browser.close()
  }
}

// Two tabs share a credential store but own independent views. The only
// configured model is the loopback fixture in test-standalone-host.
async function verifyWorkbench(browser, a, b, check, phase, restartPeer, transfer) {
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
    phase('start collaboration from a remote Bot without switching projects')
    await first.locator('.kv-bot-sidebar-row').filter({ hasText: 'Device Beta' }).first().click({ button: 'right' })
    await first.getByRole('menuitem', { name: /Collaborate across devices|跨设备协作/ }).click()
    const dialog = first.getByRole('dialog', { name: /Device workbench|多设备工作台/i })
    await expect(dialog.getByRole('button', { name: /Source Bot|来源 Bot/ })).toContainText('Device Beta')
    await expect(dialog.getByRole('button', { name: /Destination Bot|接收 Bot/ })).toContainText('Device Alpha')
    check(first.url() === bookmark.href && !writes.length, 'opening a Bot action changed the active route or sent a message')
    await dialog.getByRole('button', { name: /Directory|目录/ }).click()
    await dialog.getByRole('button', { name: /Device Alpha/ }).first().waitFor()
    await dialog.getByRole('button', { name: /Device Beta/ }).first().waitFor()
    phase('keep projects independent even when both devices have the same Git remote')
    await dialog.getByRole('button', { name: /^Alpha workspace/ }).waitFor()
    await dialog.getByRole('button', { name: /^Beta workspace/ }).waitFor()
    await expect(dialog.getByText(/Repo · 2 devices|同仓 · 2 台/)).toHaveCount(0)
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
    phase('preserve a quoted draft across tab changes and a source restart')
    await dialog.getByRole('button', { name: /Collaborate|协作/ }).click()
    async function choose(label, value) {
      await dialog.getByRole('button', { name: label }).click()
      await dialog.getByRole('option', { name: value }).click()
    }
    const forward = dialog.getByRole('button', { name: /Forward to Bot|转交给接收方/ })
    const delegate = dialog.getByRole('button', { name: /Delegate task|委派任务/ })
    await dialog.getByRole('button', { name: /Quote from source|从来源话题引用/ }).click()
    await choose(/Select message|选择原文/, /Pending question fixture/)
    await delegate.click()
    await dialog.locator('textarea').fill('Keep the original requirements')
    await dialog.getByRole('button', { name: /Directory|目录/ }).click()
    await dialog.getByRole('button', { name: /Collaborate|协作/ }).click()
    await expect(dialog.locator('textarea')).toHaveValue('Keep the original requirements')
    await expect(delegate).toHaveAttribute('aria-pressed', 'true')
    await expect(forward).toBeEnabled()
    await restartPeer(async () => { await expect(forward).toBeDisabled({ timeout: 15000 }) })
    await expect(forward).toBeEnabled({ timeout: 30000 })
    await expect(dialog.getByRole('button', { name: /Source Bot|来源 Bot/ })).toContainText('Device Beta')
    await expect(dialog.getByRole('button', { name: /Destination Bot|接收 Bot/ })).toContainText('Device Alpha')
    await expect(dialog.locator('blockquote')).toContainText('Pending question fixture')
    await expect(dialog.locator('textarea')).toHaveValue('Keep the original requirements')
    phase('delegate from A to B')
    await choose(/Source Bot|来源 Bot/, /Device Alpha/)
    await choose(/Destination Bot|接收 Bot/, /Device Beta/)
    await expect(dialog.locator('blockquote')).toHaveCount(0)
    await dialog.locator('textarea').fill('Please check this local fixture.')
    await forward.click()
    phase('automatically return the reply from B to A')
    await dialog.getByText(/Reply delivered to the source|来源话题已收到答复/).waitFor()
    check(writes.length === 2 && writes[0] === b.origin && writes[1] === a.origin, 'unexpected Bot delivery targets')
    phase('reload the only active controller while the destination Bot is working')
    await second.goto('about:blank')
    await dialog.getByRole('button', { name: /New transfer|新建转交/ }).click()
    await dialog.locator('textarea').fill(transfer.request)
    await forward.click()
    await expect.poll(() => transfer.started, { timeout: 15000 }).toBe(true)
    await first.setViewportSize({ width: 1280, height: 800 })
    await first.reload({ waitUntil: 'domcontentloaded' })
    await ready(first)
    transfer.release()
    phase('verify automatic recovery before reopening the workbench')
    const count = (page, id, text) => page.evaluate(async ([conversationId, marker]) => {
      const { conversation } = await window.__TAURI_INTERNALS__.invoke('chat_get_conversation', { conversationId })
      return conversation.messages.filter(m => m.role === 'user' && m.content.includes(marker)).length
    }, [id, text])
    await expect.poll(() => count(first, aId, transfer.reply), { timeout: 20000 }).toBe(1)
    await second.goto(secondUrl.href)
    await ready(second)
    check(await count(second, bId, transfer.request) === 1, 'destination task was replayed')
    await first.bringToFront()
    await workbench.click()
    await dialog.getByRole('button', { name: /Collaborate|协作/ }).click()
    const receipt = dialog.locator('.dw-receipt').first()
    await receipt.getByText(/Reply delivered to the source|来源话题已收到答复/).waitFor()
    check(writes.length === 4 && writes[2] === b.origin && writes[3] === a.origin, 'unexpected Bot recovery writes')
    phase('navigate directly to the destination topic')
    await receipt.getByRole('button', { name: /Destination topic|接收话题/ }).click()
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
    phase('create a Bot on B from a project on A')
    await first.getByRole('button', { name: /^(New Bot|新建 Bot)$/ }).first().click()
    const modal = first.locator('.kv-bot-create-modal')
    await modal.locator('input[maxlength="64"]').fill('Remote placement')
    const device = modal.getByRole('button', { name: /Runs on|运行设备/ })
    const initialDevice = await device.innerText()
    await device.click()
    const choices = first.getByRole('option')
    await expect(choices).toHaveCount(2)
    const other = (await choices.allInnerTexts()).findIndex(text => text.trim() !== initialDevice.trim())
    check(other >= 0, 'expected a second device')
    await choices.nth(other).click()
    await modal.getByText(/使用该设备的默认智能体|device.s default agent/).waitFor()
    const created = first.waitForResponse(response => {
      const url = new URL(response.url())
      return url.pathname === '/api/v1/rpc' && response.request().method() === 'POST'
        && response.request().postDataJSON().cmd === 'bots_create'
    })
    await modal.locator('button[type=submit]').click()
    const response = await created
    check(response.ok() && new URL(response.url()).origin === b.origin, 'Bot created on wrong host')
    const home = await second.evaluate(async () => {
      const result = await window.__TAURI_INTERNALS__.invoke('bots_get_snapshot')
      return result.bots.find(bot => bot.name === 'Remote placement')?.homeConversationId
    })
    check(home, 'created Bot has no home on B')
    await expect.poll(() => {
      const current = new URL(first.url())
      return current.searchParams.get('env') === secondUrl.searchParams.get('env')
        && current.hash === '#chat/' + encodeURIComponent(home)
    }).toBe(true)
    phase('keep new chat drafts separate across projects and devices')
    const editor = first.locator('.chat-composer-editor:visible').first()
    const project = async name => {
      await workbench.click()
      await dialog.getByRole('button', { name: new RegExp('^' + name) }).click()
      await dialog.waitFor({ state: 'hidden' })
      await first.getByText(name, { exact: true }).last().waitFor()
    }
    await project('Alpha workspace')
    await editor.fill('For Alpha only')
    await project('Gamma workspace')
    await expect(editor).toHaveText('')
    await editor.fill('For Gamma only')
    await project('Beta workspace')
    await expect(editor).toHaveText('')
    await project('Alpha workspace')
    await expect(editor).toHaveText('For Alpha only')
    await project('Gamma workspace')
    await expect(editor).toHaveText('For Gamma only')

    phase('lose both chat response and status response after committing on the original host')
    const priorWrites = writes.length
    let lostStatus = false
    let saved
    const dropResponses = async route => {
      const r = route.request()
      if (r.method() !== 'POST') return route.fallback()
      const { cmd, args, commandId } = r.postDataJSON()
      if (cmd === 'chat_send_message' && !saved) {
        const response = await route.fetch()
        if (response.ok() && (await response.json()).success) saved = { ...args, commandId }
        return route.abort('failed')
      }
      if (cmd === 'kivio_command_status' && saved && args.commandId === saved.commandId) {
        lostStatus = true
        return route.abort('failed')
      }
      if (cmd === 'chat_get_conversation_window' && saved && args.anchorMessageId === saved.userMessageId) {
        return route.abort('failed')
      }
      return route.fallback()
    }
    await first.route('**/api/v1/rpc', dropResponses)
    await editor.press('Enter')
    await expect.poll(() => lostStatus, { timeout: 15000 }).toBe(true)
    const pending = first.getByRole('button', { name: /Check delivery|核对消息/ })
    await pending.waitFor()
    await expect(editor).toHaveText('')
    await first.reload({ waitUntil: 'domcontentloaded' })
    await ready(first)
    await pending.waitFor()
    await first.unroute('**/api/v1/rpc', dropResponses)
    await first.evaluate(() => window.dispatchEvent(new Event('online')))
    await pending.waitFor({ state: 'hidden' })
    await expect(editor).toHaveText('')
    check(writes.length === priorWrites + 1 && writes.at(-1) === a.origin, 'ambiguous chat was resent')
    const committed = await first.evaluate(async ({ conversationId, userMessageId }) => {
      const { conversation } = await window.__TAURI_INTERNALS__.invoke('chat_get_conversation', { conversationId })
      return (conversation.project_id ?? conversation.projectId) === 'proj_gamma'
        && conversation.messages.filter(m => m.role === 'user' && m.id === userMessageId && m.content === 'For Gamma only').length === 1
    }, saved)
    check(committed, 'wrong draft, project or saved message')

    phase('retire an interrupted transfer after a receiver crash')
    await workbench.click()
    await dialog.getByRole('button', { name: /Collaborate|协作/ }).click()
    await choose(/Source Bot|来源 Bot/, /Device Alpha/)
    await choose(/Destination Bot|接收 Bot/, /Device Beta/)
    await dialog.locator('textarea').fill(transfer.interrupt)
    await forward.click()
    await expect.poll(() => transfer.running, { timeout: 15000 }).toBe(true)
    check(writes.length === priorWrites + 2 && writes.at(-1) === b.origin, 'receiver already returned before crash')
    await restartPeer(async () => transfer.stop())
    const stopped = receipt.getByText(/Destination run interrupted|接收方执行中断/)
    await stopped.waitFor({ timeout: 30000 })
    await first.reload({ waitUntil: 'domcontentloaded' })
    await ready(first)
    await workbench.click()
    await dialog.getByRole('button', { name: /Collaborate|协作/ }).click()
    await stopped.waitFor()
    check(writes.length === priorWrites + 2 && writes.at(-1) === b.origin, 'interrupted transfer was replayed or returned')
    await first.keyboard.press('Escape')
    await dialog.waitFor({ state: 'hidden' })
    console.log('PASS recovery: project drafts, lost response and status, interrupted destination')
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
