import assert from 'node:assert/strict'
import { mkdtemp, mkdir, readFile, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { dirname, join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import { chromium } from 'playwright-core'
import { prepareProject, startRustConcierge } from '../../scripts/fixtures/rust-server.mjs'
import { LoomHttpClient } from '../../packages/node-client/src/http.js'
import { LocalNodeRunner } from '../../packages/node-client/src/runner.js'

const executable = process.env.LOOM_BROWSER_EXECUTABLE || '/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge'
const evidence = await mkdtemp(join(tmpdir(), 'loom-redesign-layout-'))
const resultFile = join(evidence, 'result.json')
const result = { overall: 'NOT RUN', desktop: {}, narrow: [], dialogs: [], evidence }
let server, context

async function saveResult() {
  await writeFile(resultFile, JSON.stringify(result, null, 2), { mode: 0o600 })
}

async function noOverflow(page, name) {
  const layout = await page.evaluate(() => {
    const offenders = [...document.querySelectorAll('body *')].flatMap(element => {
      const rect = element.getBoundingClientRect()
      if (!rect.width || !rect.height || rect.right <= innerWidth + 1 || rect.left < -1) return []
      let ancestor = element.parentElement
      while (ancestor) {
        const style = getComputedStyle(ancestor)
        if (['auto', 'scroll'].includes(style.overflowX) && ancestor.scrollWidth > ancestor.clientWidth) return []
        ancestor = ancestor.parentElement
      }
      const path = `${element.tagName.toLowerCase()}${element.id ? `#${element.id}` : ''}${typeof element.className === 'string' && element.className ? `.${element.className.trim().split(/\s+/).join('.')}` : ''}`
      return [{ path, left: rect.left, right: rect.right, width: rect.width }]
    }).slice(0, 8)
    return { viewport: innerWidth, document: document.documentElement.scrollWidth, body: document.body.scrollWidth, offenders }
  })
  assert.ok(layout.document <= layout.viewport + 1 && layout.body <= layout.viewport + 1,
    `${name} horizontal overflow: ${JSON.stringify(layout)}`)
  assert.deepEqual(layout.offenders, [], `${name} visible off-viewport elements`)
  return { name, ...layout }
}

async function checkDialogHitTarget(page, name) {
  const dialog = page.locator('.confirm-modal')
  await dialog.waitFor({ state: 'visible' })
  const geometry = await page.evaluate(() => {
    const backdrop = document.querySelector('.confirm-backdrop')
    const button = document.querySelector('.confirm-modal .button.primary')
    if (!backdrop || !button) return null
    const rect = button.getBoundingClientRect()
    const x = rect.left + rect.width / 2
    const y = rect.top + rect.height / 2
    const hit = document.elementFromPoint(x, y)
    return {
      zIndex: getComputedStyle(backdrop).zIndex,
      buttonCenter: { x, y },
      hitButton: hit === button || button.contains(hit),
      viewport: innerWidth,
      document: document.documentElement.scrollWidth,
    }
  })
  assert.ok(geometry)
  assert.equal(geometry.zIndex, '60')
  assert.equal(geometry.hitButton, true, `${name} confirmation pointer hit-test: ${JSON.stringify(geometry)}`)
  assert.ok(geometry.document <= geometry.viewport + 1)
  result.dialogs.push({ name, ...geometry })
  await page.getByRole('button', { name: '返回检查', exact: true }).click()
  await dialog.waitFor({ state: 'hidden' })
}

async function openMobilePage(page, label, selector) {
  const primary = ['对话', '活动', '设备', '项目'].includes(label)
  const navigation = page.getByRole('navigation', { name: primary ? '移动端工作空间' : '更多工作空间' })
  if (!primary) {
    await page.getByRole('navigation', { name: '移动端工作空间' }).getByRole('button', { name: '更多', exact: true }).click()
  }
  await navigation.getByRole('button', { name: label, exact: true }).click()
  await page.locator(selector).first().waitFor({ state: 'visible' })
}

try {
  const root = await mkdtemp(join(tmpdir(), 'loom-redesign-owned-'))
  try {
    const projectRoot = await prepareProject(root)
    const dist = resolve(dirname(fileURLToPath(import.meta.url)), '../../apps/web/dist')
    const index = await readFile(join(dist, 'index.html'), 'utf8')
    assert.equal((index.match(/<script\b[^>]*type="module"/g) || []).length, 1)
    assert.equal((index.match(/<link\b[^>]*rel="stylesheet"/g) || []).length, 1)

    const serverRoot = join(root, 'server')
    await mkdir(serverRoot, { mode: 0o700 })
    const wrapper = join(root, 'serve.mjs')
    const binary = resolve(dirname(fileURLToPath(import.meta.url)), '../../target/debug/loom')
    const script = `import {spawn} from 'node:child_process';const child=spawn(${JSON.stringify(binary)},[...process.argv.slice(2),'--web-dir',${JSON.stringify(dist)}],{shell:false,stdio:'inherit'});for(const signal of ['SIGTERM','SIGINT'])process.on(signal,()=>child.kill(signal));child.on('exit',(code,signal)=>process.exit(code??(signal?0:1)));`
    await writeFile(wrapper, script, { mode: 0o700 })
    server = await startRustConcierge({ root: serverRoot, env: { ...process.env, LOOM_SERVER_CMD: `${process.execPath} ${wrapper}` } })
    const admin = new LoomHttpClient({ baseUrl: server.baseUrl, clientToken: server.clientToken, timeoutMs: 10000 })
    const project = await admin.post('/api/v1/projects', { name: 'Redesign long project 项目工作区', root: projectRoot, mode: 'read_write' })
    const enrollment = await admin.post('/api/v1/enrollment-codes', {})
    const node = await LocalNodeRunner.create({
      baseUrl: server.baseUrl, stateDir: join(root, 'node-state'), artifactDir: join(root, 'artifacts'), enrollmentCode: enrollment.code,
      projectRoots: { [project.project.id]: projectRoot },
      registration: { workerId: 'default', harnessKind: 'deterministic-local-http', profileId: 'redesign-layout-profile' },
    })
    await admin.post('/api/v1/project-bindings', { project_id: project.project.id, node_id: node.nodeId, worker_id: 'default', root_scope: projectRoot })
    await admin.post('/api/v1/grants', { project_id: project.project.id, node_id: node.nodeId, worker_id: 'default', operations: ['read', 'write'] })

    context = await chromium.launchPersistentContext(join(root, 'browser-profile'), {
      executablePath: executable, headless: true, viewport: { width: 1440, height: 1000 },
      args: ['--no-first-run', '--no-default-browser-check', '--no-default-search', '--disable-sync', '--disable-default-apps', '--disable-background-networking', '--disable-component-update', '--metrics-recording-only', '--no-service-autorun', '--no-proxy-server', '--disable-features=msImplicitSignin,msEdgeSignin,msHubApps'],
      env: { PATH: process.env.PATH, HOME: root, XDG_CONFIG_HOME: join(root, 'xdg'), TMPDIR: root }, timeout: 25000,
    })
    const page = context.pages()[0]
    page.setDefaultTimeout(15000)
    const external = []
    await page.route('**/*', async route => {
      const url = new URL(route.request().url())
      if (url.origin !== server.baseUrl) { external.push(url.origin); return route.abort('blockedbyclient') }
      return route.continue()
    })
    await page.goto(server.baseUrl)
    await page.locator('.loom-app').waitFor()
    await page.getByRole('button', { name: '个人工作空间与连接设置', exact: true }).click()
    await page.locator('#client-token').fill(server.clientToken)
    await page.getByRole('button', { name: '保存并重新连接', exact: true }).click()
    await page.locator('.connection-banner').waitFor({ state: 'hidden' })
    // Default conversation page: the single focused composer, not the legacy single-ticket form.
    await page.locator('#conversation-message').waitFor()
    assert.equal(await page.locator('.legacy-composer-disclosure').count(), 0, 'the default-open legacy drawer is gone')
    assert.equal(await page.locator('.loom-app').getAttribute('data-inspector-open'), 'false', 'inspector starts collapsed when no proposal is selected')
    assert.equal(await page.locator('.context-inspector').isVisible(), false, 'collapsed inspector occupies no width')
    result.desktop = await page.evaluate(() => {
      const app = document.querySelector('.loom-app')
      const column = document.querySelector('.conversation-column')
      const inspector = document.querySelector('.context-inspector')
      const inspectorBox = inspector.getBoundingClientRect()
      return {
        display: getComputedStyle(app).display,
        sidebar: document.querySelector('.sidebar').getBoundingClientRect().width,
        header: document.querySelector('.workspace-header').getBoundingClientRect().height,
        inspectorWidth: inspectorBox.width,
        inspectorOpen: app.getAttribute('data-inspector-open'),
        composerVisible: !!document.querySelector('.composer-surface #conversation-message'),
        columnRight: column.getBoundingClientRect().right,
      }
    })
    assert.equal(result.desktop.sidebar, 232)
    assert.equal(result.desktop.header, 48)
    assert.equal(result.desktop.inspectorOpen, 'false')
    assert.equal(result.desktop.inspectorWidth, 0)
    assert.equal(result.desktop.composerVisible, true)
    await page.locator('[data-testid="toggle-inspector"]').click()
    await page.locator('.context-inspector').waitFor({ state: 'visible' })
    result.desktopOpen = await page.evaluate(() => {
      const app = document.querySelector('.loom-app')
      const column = document.querySelector('.conversation-column')
      const inspector = document.querySelector('.context-inspector')
      const right = inspector.getBoundingClientRect()
      return {
        open: app.getAttribute('data-inspector-open'),
        width: right.width,
        position: getComputedStyle(inspector).position,
        rightOfMain: right.left >= column.getBoundingClientRect().right - 1,
        sidebar: document.querySelector('.sidebar').getBoundingClientRect().width,
        header: document.querySelector('.workspace-header').getBoundingClientRect().height,
      }
    })
    assert.equal(result.desktopOpen.open, 'true')
    assert.equal(result.desktopOpen.width, 380)
    assert.equal(result.desktopOpen.position, 'sticky')
    assert.equal(result.desktopOpen.rightOfMain, true)
    assert.equal(result.desktopOpen.sidebar, 232)
    assert.equal(result.desktopOpen.header, 48)
    await page.locator('.context-inspector').getByRole('button', { name: '收起检视器', exact: true }).click()
    await page.locator('.context-inspector').waitFor({ state: 'hidden' })
    await noOverflow(page, 'desktop-conversation')
    await page.locator('.sidebar-collapse-toggle').click()
    assert.equal(await page.locator('.loom-app').getAttribute('data-sidebar-collapsed'), 'true')
    await noOverflow(page, 'desktop-sidebar-collapsed')
    await page.locator('.sidebar-collapse-toggle').click()
    assert.equal(await page.locator('.loom-app').getAttribute('data-sidebar-collapsed'), 'false')
    await page.screenshot({ path: join(evidence, 'desktop-conversation.png'), fullPage: true })

    await page.locator('.main-nav').getByRole('button', { name: '设备', exact: true }).click()
    await page.getByRole('button', { name: '打开撤销此安装的确认', exact: true }).click()
    await checkDialogHitTarget(page, 'desktop-revoke-confirmation')

    await page.setViewportSize({ width: 390, height: 844 })
    result.narrow.push(await noOverflow(page, 'devices'))
    await page.getByRole('button', { name: '打开撤销此安装的确认', exact: true }).click()
    await checkDialogHitTarget(page, 'narrow-revoke-confirmation')

    const pages = [
      ['项目', '.project-card'],
      ['部署', '.plan-draft'],
      ['记忆', '.memory-form'],
      ['技能', '.skills-view'],
      ['权限', '.grant-item'],
      ['帮助', '.help-view'],
      ['活动', '.activity-workview'],
    ]
    for (const [label, selector] of pages) {
      await openMobilePage(page, label, selector)
      result.narrow.push(await noOverflow(page, label))
    }

    await openMobilePage(page, '对话', '#conversation-message')
    result.narrow.push(await noOverflow(page, '对话'))
    // Switch to the single-ticket precise workbench, then keep the full exact-dispatch checks.
    await page.locator('[data-testid="workbench-mode-switch"]').getByRole('button', { name: '单票精确', exact: true }).click()
    await page.locator('#task-objective').waitFor({ state: 'visible' })
    result.narrow.push(await noOverflow(page, '单票精确'))
    await page.locator('.planner-entry').click()
    await page.locator('.plan-resource-fields').waitFor({ state: 'visible' })
    const planColumns = await page.locator('.plan-resource-fields').evaluate(element => getComputedStyle(element).gridTemplateColumns)
    const planResourceGeometry = await page.locator('.resource-field-group').evaluateAll(elements => elements.map(element => {
      const rect = element.getBoundingClientRect()
      return { left: rect.left, width: rect.width }
    }))
    assert.equal(planResourceGeometry.length, 6)
    assert.ok(planResourceGeometry.every(item => Math.abs(item.left - planResourceGeometry[0].left) < 1),
      `390px Plan resources must use one column: ${JSON.stringify({ planColumns, planResourceGeometry })}`)
    result.planColumns = planColumns
    result.planResourceGeometry = planResourceGeometry
    result.narrow.push(await noOverflow(page, '展开 Plan 草案'))
    await page.locator('.planner-entry').click()
    await page.locator('.source-open-button').click()
    await page.locator('.source-work-modal').waitFor({ state: 'visible' })
    assert.equal(await page.locator('.modal-backdrop:has(> .source-work-modal)').evaluate(element => getComputedStyle(element).zIndex), '49')
    result.narrow.push(await noOverflow(page, '受限 Source 模态框'))
    await page.getByRole('button', { name: '关闭 Source 面板', exact: true }).click()
    await page.screenshot({ path: join(evidence, 'narrow-conversation.png'), fullPage: true })
    assert.deepEqual(external, [], 'The production page must not request external resources')
    result.externalRequests = external
    result.overall = 'PASS'
  } finally {
    if (context) await context.close()
    if (server) await server.stop()
    await rm(root, { recursive: true, force: true })
  }
} catch (error) {
  result.overall = 'FAIL'
  result.error = error.stack || String(error)
  process.exitCode = 1
} finally {
  await saveResult()
  console.log(JSON.stringify({ overall: result.overall, narrowPages: result.narrow.length, dialogs: result.dialogs.length, resultFile }))
  if (result.error) console.error(result.error)
}
