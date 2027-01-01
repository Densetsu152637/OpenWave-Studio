import assert from 'node:assert/strict'
import { readFile } from 'node:fs/promises'
import test from 'node:test'
import { assertTrustedMainHelper, collectPages, proofName, promotionRunTitle, resolveMergedSource, runPromotion, verifyRun } from './promote.mjs'

const sha = (digit) => digit.repeat(40)
const tuple = { promotion_pr: '42', promotion_head: sha('1'), promotion_base: sha('2'), promotion_merge_sha: sha('4'), promotion_tree: sha('3') }
const workflowHead = sha('c')
const ciWorkflow = (await readFile(new URL('../../.github/workflows/ci.yml', import.meta.url), 'utf8')).replace(/\r\n/g, '\n')
const bootstrapPaths = [
  '.github/workflows/ci.yml', '.github/workflows/promote.yml', 'crates/ow-engine/src/record/mod.rs',
  'docs/promotion.md', 'docs/releasing.md', 'scripts/ci/promote.mjs', 'scripts/ci/promote.test.mjs',
]
const inventoryName = ({ rust = true, web = true, vst3 = false, plugins = false, au = false } = {}) =>
  `source inventory full=true rust=${rust} web=${web} vst3=${vst3} plugins=${plugins} au=${au}`
const required = [
  'promotion candidate', 'detect', inventoryName(), 'docs', 'workflows', 'promotion fixtures (ubuntu-latest)', 'promotion fixtures (windows-latest)', 'source branch', 'rust (ubuntu-22.04)', 'rust (windows-latest)', 'rust (macos-latest)',
  'VST3 SDK examples (ubuntu-22.04)', 'VST3 SDK examples (windows-latest)', 'VST3 SDK examples (macos-latest)',
  'deny', 'plugins (ubuntu-22.04)', 'plugins (windows-latest)', 'plugins (macos-latest)', 'auval', 'web', 'CI gate',
]
const successful = (source = {}) => {
  const inventory = inventoryName(source)
  const rust = source.rust ?? true
  const web = source.web ?? true
  const enabled = {
    rust,
    web,
    vst3: source.vst3 ?? false,
    plugins: source.plugins ?? false,
    au: source.au ?? false,
  }
  const matrixNames = { rust: 'rust', vst3: 'VST3 SDK examples', plugins: 'plugins' }
  const selected = required.flatMap((name) => {
    for (const [group, prefix] of Object.entries(matrixNames)) {
      if (!enabled[group] && name.startsWith(`${prefix} (`)) {
        return name.endsWith('(ubuntu-22.04)') ? [prefix] : []
      }
    }
    return [name]
  })
  const jobs = selected.map((baseName) => {
    const name = baseName.startsWith('source inventory ') ? inventory : baseName
    const isSkipped = (
      ((name === 'rust' || name.startsWith('rust (') || name === 'deny') && !rust) ||
        (name === 'web' && !web) ||
        ((name === 'VST3 SDK examples' || name.startsWith('VST3 SDK examples (')) && !enabled.vst3) ||
        ((name === 'plugins' || name.startsWith('plugins (')) && !enabled.plugins) ||
        (name === 'auval' && !enabled.au)
    )
    return { name, status: 'completed', conclusion: isSkipped ? 'skipped' : 'success' }
  })
  return [
    ...jobs,
  { name: proofName(tuple), status: 'completed', conclusion: 'success', check_run_url: 'https://api.github.test/repos/owner/repo/check-runs/1' },
  ]
}
const run = (overrides = {}) => ({ id: 77, path: '.github/workflows/ci.yml', event: 'workflow_dispatch', head_branch: 'main', head_sha: workflowHead, display_title: promotionRunTitle(tuple), status: 'completed', conclusion: 'success', run_attempt: 1, ...overrides })
const github = (jobs) => ({
  getWorkflowRunJobs: async () => jobs,
  getCheckRun: async () => ({ name: proofName(tuple), status: 'completed', conclusion: 'success' }),
})

test('routes only main candidates through heavy CI and makes the gate enforce its selected scope', () => {
  assert.match(ciWorkflow, /full: \$\{\{ github\.ref == 'refs\/heads\/main' \|\| github\.base_ref == 'main' \|\| github\.event\.merge_group\.base_ref == 'refs\/heads\/main' \}\}/)
  for (const job of ['rust', 'vst3-sdk', 'deny', 'plugins', 'auval']) {
    assert.match(ciWorkflow, new RegExp(`^  ${job}:\\n(?:(?!^  [a-z][a-z0-9-]*:\\n)[\\s\\S])*?^    if: needs\\.detect\\.outputs\\.full == 'true' && needs\\.detect\\.outputs\\.rust == 'true'`, 'm'))
  }
  assert.match(ciWorkflow, /^  web:\n(?:(?!^  [a-z][a-z0-9-]*:\n)[\s\S])*?^    if: needs\.detect\.outputs\.full == 'true' && needs\.detect\.outputs\.web == 'true'/m)
  assert.match(ciWorkflow, /vst3_sdk: \$\{\{ steps\.resolve\.outputs\.vst3_sdk \}\}/)
  assert.ok(ciWorkflow.includes("sdk_[[:alnum:]_]+[[:space:]]*\\("))
  assert.ok(ciWorkflow.includes('^[[:space:]]*(pub('))
  assert.ok(ciWorkflow.includes('async[[:space:]]+'))
  assert.ok(ciWorkflow.includes('sdk_unique='))
  assert.match(ciWorkflow, /VST3 SDK test source has duplicate markers/)
  assert.match(ciWorkflow, /plugin_validation: \$\{\{ steps\.resolve\.outputs\.plugin_validation \}\}/)
  assert.match(ciWorkflow, /au_validation: \$\{\{ steps\.resolve\.outputs\.au_validation \}\}/)
  assert.match(ciWorkflow, /Enforce detector and candidate source inventory/)
  assert.match(ciWorkflow, /promotion proof pr=\$\{\{ inputs\.promotion_pr \}\} head=/)
  assert.match(ciWorkflow, /test "\$EVENT" = workflow_dispatch/)
  assert.match(ciWorkflow, /ASIO_SDK_URL: https:\/\/download\.steinberg\.net\/sdk_downloads\/ASIO-SDK_2\.3\.4_2025-10-15\.zip/)
  assert.match(ciWorkflow, /ASIO_SDK_SHA256: d5ebf0c20dd2c5f43771fd0c1418f4b361bf52434ee670097cfa6b3a335e2eca/)
  assert.match(ciWorkflow, /BINDGEN_EXTRA_CLANG_ARGS="-I\$CPAL_ASIO_DIR"/)
  assert.match(ciWorkflow, /CXXFLAGS="\/I\$CPAL_ASIO_DIR"/)
  const guardedPaths = ciWorkflow.match(/expected=\$\(printf '%s\\n' \\\n([\s\S]*?) \| sort\)/)
  assert.ok(guardedPaths, 'bootstrap path allowlist must remain present')
  assert.deepEqual(guardedPaths[1].split('\n').map((line) => line.trim().replace(/\\$/, '').trim()).filter(Boolean), bootstrapPaths)
})

test('classifies renamed SDK test markers and rejects partial or ambiguous families', () => {
  const classify = (source) => {
    const marker = /^[ \t]*(?:(?:pub(?:[ \t]*\([^)]*\))?|async|unsafe|const|extern(?:[ \t]+"[^"]+")?)[ \t]+)*fn[ \t]+(sdk_[A-Za-z0-9_]+)[ \t]*\(/gm
    const names = [...source.matchAll(marker)].map((match) => match[1])
    if (new Set(names).size !== names.length) throw new Error('duplicate markers')
    if (names.length === 0) return false
    if (names.length < 4) throw new Error('partial SDK test source')
    return true
  }
  assert.equal(classify('  async fn sdk_alpha() {}\n    pub(crate) async fn sdk_beta() {}\n\tunsafe fn sdk_gamma() {}\n  extern "C" fn sdk_delta() {}'), true)
  assert.throws(() => classify('fn sdk_alpha() {}\nfn sdk_beta() {}\nfn sdk_gamma() {}'), /partial/)
  assert.throws(() => classify('fn sdk_alpha() {}\nfn sdk_alpha() {}\nfn sdk_beta() {}\nfn sdk_gamma() {}'), /duplicate/)
})

function promotionFixture(overrides = {}) {
  const repo = 'owner/repo'
  const sourceSha = sha('5')
  const sourceHead = sha('6')
  const mainSha = sha('7')
  const mergeSha = sha('8')
  const mergeTree = sha('9')
  const source = { number: 17, state: 'closed', merged: true, merged_at: '2027-01-01T00:00:00Z', merge_commit_sha: sourceSha, head: { sha: sourceHead, repo: { full_name: repo } }, base: { ref: 'experimental', repo: { full_name: repo } } }
  const promotion = { number: 42, state: 'open', draft: false, head: { ref: 'experimental', sha: sourceSha, repo: { full_name: repo } }, base: { ref: 'main', sha: mainSha, repo: { full_name: repo } }, merge_commit_sha: mergeSha }
  const inputTuple = { promotion_pr: '42', promotion_head: sourceSha, promotion_base: mainSha, promotion_merge_sha: mergeSha, promotion_tree: mergeTree }
  const dispatchedRun = { id: 99, path: '.github/workflows/ci.yml', event: 'workflow_dispatch', head_branch: 'main', head_sha: mainSha, display_title: promotionRunTitle(inputTuple), status: 'completed', conclusion: 'success', run_attempt: 1, created_at: '1970-01-01T00:00:02.600Z' }
  const calls = []
  const state = { source, promotion, runs: [dispatchedRun], jobs: successful().map((job) => job.name === proofName(tuple) ? { ...job, name: proofName(inputTuple) } : job), tips: { experimental: sourceSha, main: mainSha }, ...overrides }
  const client = {
    getPullRequest: async (number) => number === state.source.number ? state.source : state.promotion,
    getBranchHeads: async () => state.tips,
    listOpenPullRequests: async () => state.candidates ?? (state.promotion ? [state.promotion] : []),
    getCommit: async (commit) => ({ sha: commit, tree: { sha: commit === mergeSha ? mergeTree : commit === mainSha ? sha('a') : sha('b') } }),
    getPullRequestsForCommit: async () => [{ number: state.source.number }],
    createPullRequest: async () => state.promotion,
    dispatchWorkflow: async (value) => { calls.push(['dispatch', value]) },
    listWorkflowRuns: async ({ createdAfter }) => state.runs.filter((run) => createdAfter === undefined || Math.floor(Date.parse(run.created_at ?? '1970-01-01T00:00:00.000Z') / 1_000) >= Math.floor(createdAfter / 1_000)),
    getWorkflowRunJobs: async (id) => state.jobsByRun?.[id] ?? state.jobs,
    getCheckRun: async () => ({ name: proofName(inputTuple), status: 'completed', conclusion: 'success' }),
    getWorkflowRun: async () => state.runs.at(-1),
    mergePullRequest: async (...args) => { calls.push(['merge', ...args]); return { sha: sourceSha } },
  }
  const event = { eventName: 'pull_request', action: 'closed', repository: { full_name: repo }, pull_request: source }
  const deps = { repository: repo, github: client, now: () => 2_500, sleep: async () => {}, polls: 2, pollDelay: 0 }
  return { calls, state, event, deps, sourceSha, mainSha, mergeTree, inputTuple }
}

test('binds proof name to every promotion tuple field', () => {
  assert.equal(proofName(tuple), `promotion proof pr=42 head=${sha('1')} base=${sha('2')} merge=${sha('4')} tree=${sha('3')}`)
  assert.notEqual(proofName({ ...tuple, promotion_tree: sha('4') }), proofName(tuple))
  assert.notEqual(proofName({ ...tuple, promotion_merge_sha: sha('5') }), proofName(tuple))
})

test('trusted writer requires the helper on refs/heads/main', async (t) => {
  assertTrustedMainHelper('refs/heads/main', true)
  for (const [name, ref, present] of [
    ['missing helper', 'refs/heads/main', false],
    ['experimental checkout', 'refs/heads/experimental', true],
  ]) await t.test(name, async () => assert.throws(() => assertTrustedMainHelper(ref, present), (error) => error.code === 'missing_trusted_helper'))
})

test('accepts exact main-base proof and classifier-controlled source-family skips', async () => {
  assert.equal(await verifyRun(run(), tuple, workflowHead, github(successful())), true)
  assert.equal(await verifyRun(run(), tuple, workflowHead, github(successful({ vst3: true, plugins: true, au: true }))), true)
  const jobs = successful({ rust: false, web: false })
  assert.equal(await verifyRun(run(), tuple, workflowHead, github(jobs)), true)
})

test('rejects stale workflow, event, branch, source SHA, attempt, or failed run', async (t) => {
  const cases = [
    ['wrong workflow', { path: '.github/workflows/release.yml' }],
    ['wrong event', { event: 'push' }],
    ['wrong branch', { head_branch: 'experimental' }],
    ['wrong trusted workflow head', { head_sha: sha('9') }],
    ['candidate branch workflow', { path: '.github/workflows/ci.yml@refs/heads/experimental' }],
    ['wrong tuple title', { display_title: promotionRunTitle({ ...tuple, promotion_tree: sha('4') }) }],
    ['wrong tuple merge commit', { display_title: promotionRunTitle({ ...tuple, promotion_merge_sha: sha('5') }) }],
    ['missing title', { display_title: '' }],
    ['not completed', { status: 'in_progress' }],
    ['failed', { conclusion: 'failure' }],
    ['invalid attempt', { run_attempt: 0 }],
  ]
  for (const [name, override] of cases) await t.test(name, async () => assert.equal(await verifyRun(run(override), tuple, workflowHead, github(successful())), false))
})

test('rejects missing, duplicate, failed and wrong proof evidence', async (t) => {
  const cases = [
    ['missing proof', (jobs) => jobs.filter((job) => job.name !== proofName(tuple))],
    ['duplicate proof', (jobs) => [...jobs, jobs.at(-1)]],
    ['failed proof', (jobs) => jobs.map((job) => job.name === proofName(tuple) ? { ...job, conclusion: 'failure' } : job)],
    ['wrong proof tuple', (jobs) => jobs.map((job) => job.name === proofName(tuple) ? { ...job, name: proofName({ ...tuple, promotion_head: sha('9') }) } : job)],
    ['missing gate', (jobs) => jobs.filter((job) => job.name !== 'CI gate')],
    ['missing Linux promotion fixtures', (jobs) => jobs.filter((job) => job.name !== 'promotion fixtures (ubuntu-latest)')],
    ['missing Windows promotion fixtures', (jobs) => jobs.filter((job) => job.name !== 'promotion fixtures (windows-latest)')],
    ['failed Linux promotion fixtures', (jobs) => jobs.map((job) => job.name === 'promotion fixtures (ubuntu-latest)' ? { ...job, conclusion: 'failure' } : job)],
    ['failed Windows promotion fixtures', (jobs) => jobs.map((job) => job.name === 'promotion fixtures (windows-latest)' ? { ...job, conclusion: 'failure' } : job)],
    ['skipped Linux promotion fixtures', (jobs) => jobs.map((job) => job.name === 'promotion fixtures (ubuntu-latest)' ? { ...job, conclusion: 'skipped' } : job)],
    ['skipped Windows promotion fixtures', (jobs) => jobs.map((job) => job.name === 'promotion fixtures (windows-latest)' ? { ...job, conclusion: 'skipped' } : job)],
    ['failed source inventory', (jobs) => jobs.map((job) => job.name.startsWith('source inventory ') ? { ...job, conclusion: 'failure' } : job)],
    ['missing skipped matrix job', (jobs) => jobs.filter((job) => job.name !== 'VST3 SDK examples')],
    ['successful disabled matrix job', (jobs) => jobs.map((job) => job.name === 'VST3 SDK examples' ? { ...job, conclusion: 'success' } : job)],
    ['skipped unconditional docs', (jobs) => jobs.map((job) => job.name === 'docs' ? { ...job, conclusion: 'skipped' } : job)],
    ['skipped required matrix leg', (jobs) => jobs.map((job) => job.name === 'rust (macos-latest)' ? { ...job, conclusion: 'skipped' } : job)],
    ['failed enabled plugin matrix leg', (jobs) => jobs.map((job) => job.name === 'plugins (windows-latest)' ? { ...job, conclusion: 'failure' } : job)],
    ['cancelled job', (jobs) => jobs.map((job) => job.name === 'auval' ? { ...job, conclusion: 'cancelled' } : job)],
  ]
  for (const [name, mutate] of cases) await t.test(name, async () => {
    const source = name === 'failed enabled plugin matrix leg' ? { vst3: true, plugins: true, au: true } : {}
    assert.equal(await verifyRun(run(), tuple, workflowHead, github(mutate(successful(source)))), false)
  })
})

test('rejects an absent, unsuccessful or wrong-name live proof check run', async () => {
  const jobs = successful()
  const broken = { ...github(jobs), getCheckRun: async () => ({ name: 'promotion proof other tree', status: 'completed', conclusion: 'success' }) }
  assert.equal(await verifyRun(run(), tuple, workflowHead, broken), false)
})

test('valid merged source dispatches the exact tuple then merges with the expected head', async () => {
  const f = promotionFixture()
  const result = await runPromotion(f.event, f.deps)
  assert.equal(result.status, 'merged')
  assert.equal(result.candidateSha, sha('8'))
  assert.equal(f.calls.find(([kind]) => kind === 'dispatch')[1].inputs.promotion_merge_sha, sha('8'))
  assert.deepEqual(f.calls[0], ['dispatch', { workflow: 'ci.yml', ref: 'main', inputs: f.inputTuple }])
  assert.deepEqual(f.calls[1], ['merge', 42, { sha: f.sourceSha, method: 'merge' }])
})

test('rejects a changed synthetic merge commit even when its tree is unchanged', async (t) => {
  await t.test('initial commit response SHA mismatch', async () => {
    const f = promotionFixture()
    f.deps.github.getCommit = async (commit) => ({
      sha: commit === sha('8') ? sha('d') : commit,
      tree: { sha: commit === sha('8') ? f.mergeTree : commit === f.mainSha ? sha('a') : sha('b') },
    })
    await assert.rejects(runPromotion(f.event, f.deps), (error) => error.code === 'missing_candidate_identity')
    assert.equal(f.calls.some(([kind]) => kind === 'merge'), false)
  })
  await t.test('live PR changes to another commit with the same tree', async () => {
    const f = promotionFixture()
    const originalGetPullRequest = f.deps.github.getPullRequest
    let promotionReads = 0
    f.deps.github.getPullRequest = async (number) => {
      const pr = await originalGetPullRequest(number)
      if (number === 42 && ++promotionReads > 1) return { ...pr, merge_commit_sha: sha('d') }
      return pr
    }
    f.deps.github.getCommit = async (commit) => ({
      sha: commit,
      tree: { sha: commit === sha('8') || commit === sha('d') ? f.mergeTree : commit === f.mainSha ? sha('a') : sha('b') },
    })
    await assert.rejects(runPromotion(f.event, f.deps), (error) => error.code === 'merge_race')
    assert.equal(f.calls.some(([kind]) => kind === 'merge'), false)
  })
})

test('rejects event, source identity, stale base or ambiguous promotion candidates', async (t) => {
  const cases = [
    ['wrong event', (f) => { f.event.action = 'opened' }],
    ['fork source', (f) => { f.event.pull_request.head.repo.full_name = 'someone/fork' }],
    ['stale source head', (f) => { f.state.source = { ...f.state.source, head: { sha: sha('4'), repo: { full_name: 'owner/repo' } } } }],
    ['base moved', (f) => { f.state.promotion = { ...f.state.promotion, base: { ...f.state.promotion.base, sha: sha('4') } } }],
    ['duplicate candidates', (f) => { f.state.candidates = [f.state.promotion, { ...f.state.promotion, number: 43 }] }],
  ]
  for (const [name, mutate] of cases) await t.test(name, async () => {
    const f = promotionFixture(); mutate(f)
    await assert.rejects(runPromotion(f.event, f.deps))
    assert.equal(f.calls.some(([kind]) => kind === 'merge'), false)
  })
})

test('no tree change does not dispatch or merge', async () => {
  const f = promotionFixture()
  f.deps.github.getCommit = async (commit) => ({ tree: { sha: commit === f.mainSha ? sha('b') : sha('b') } })
  assert.equal((await runPromotion(f.event, f.deps)).status, 'no_change')
  assert.equal(f.calls.length, 0)
})

test('same-second admission selects only the serialized latest successful exact proof', async () => {
  const f = promotionFixture()
  f.state.runs = [{ ...f.state.runs[0], run_attempt: 1, conclusion: 'failure', created_at: '1970-01-01T00:00:02.000Z' }, { ...f.state.runs[0], run_attempt: 2, created_at: '1970-01-01T00:00:02.600Z' }]
  const result = await runPromotion(f.event, f.deps)
  assert.equal(result.status, 'merged')
})

test('a successful earlier attempt cannot override the current higher failed attempt', async () => {
  const f = promotionFixture()
  f.state.runs = [{ ...f.state.runs[0], run_attempt: 1, created_at: '1970-01-01T00:00:02.000Z' }, { ...f.state.runs[0], run_attempt: 2, conclusion: 'failure', created_at: '1970-01-01T00:00:02.600Z' }]
  await assert.rejects(runPromotion(f.event, f.deps), (error) => error.code === 'proof_timeout')
  assert.equal(f.calls.some(([kind]) => kind === 'merge'), false)
})

test('a second distinct run ID for the exact tuple fails closed', async () => {
  const f = promotionFixture()
  f.state.runs = [...f.state.runs, { ...f.state.runs[0], id: 100 }]
  await assert.rejects(runPromotion(f.event, f.deps), (error) => error.code === 'duplicate_proof')
  assert.equal(f.calls.some(([kind]) => kind === 'merge'), false)
})

test('distinct canceled exact-tuple run titles fail before either proof job starts', async () => {
  const f = promotionFixture()
  f.state.runs = [
    { ...f.state.runs[0], status: 'completed', conclusion: 'cancelled' },
    { ...f.state.runs[0], id: 100, status: 'completed', conclusion: 'cancelled' },
  ]
  f.state.jobsByRun = { 99: [], 100: [] }
  await assert.rejects(runPromotion(f.event, f.deps), (error) => error.code === 'duplicate_proof')
  assert.equal(f.calls.some(([kind]) => kind === 'merge'), false)
})

test('paged PR, run and job identities fail closed on duplicate or incomplete later pages', async (t) => {
  await t.test('page-two PR duplicate', async () => assert.rejects(collectPages(async (path) => path === '/pulls?page=1'
    ? { pulls: [{ number: 4 }], nextPage: '/pulls?page=2' }
    : { pulls: [{ number: 4 }], nextPage: null }, '/pulls?page=1', { itemsKey: 'pulls', idKey: 'number' }), (error) => error.code === 'pagination_duplicate'))
  await t.test('page-two workflow-run duplicate', async () => assert.rejects(collectPages(async (path) => path === '/runs?page=1'
    ? { workflow_runs: [{ id: 7 }], total_count: 2, nextPage: '/runs?page=2' }
    : { workflow_runs: [{ id: 7 }], total_count: 2, nextPage: null }, '/runs?page=1', { itemsKey: 'workflow_runs', idKey: 'id', totalKey: 'total_count' }), (error) => error.code === 'pagination_duplicate'))
  await t.test('page-two job duplicate', async () => assert.rejects(collectPages(async (path) => path === '/jobs?page=1'
    ? { jobs: [{ id: 11 }], total_count: 2, nextPage: '/jobs?page=2' }
    : { jobs: [{ id: 11 }], total_count: 2, nextPage: null }, '/jobs?page=1', { itemsKey: 'jobs', idKey: 'id', totalKey: 'total_count' }), (error) => error.code === 'pagination_duplicate'))
  await t.test('missing page-two job despite total_count', async () => assert.rejects(collectPages(async () => ({ jobs: [{ id: 11 }], total_count: 2, nextPage: null }), '/jobs?page=1', { itemsKey: 'jobs', idKey: 'id', totalKey: 'total_count' }), (error) => error.code === 'pagination_incomplete'))
  await t.test('incomplete last-page declaration', async () => assert.rejects(collectPages(async () => ({ jobs: [{ id: 11 }], total_count: 1, lastPage: 2, nextPage: null }), '/jobs?page=1', { itemsKey: 'jobs', idKey: 'id', totalKey: 'total_count' }), (error) => error.code === 'pagination_incomplete'))
  await t.test('malformed page fails closed', async () => assert.rejects(collectPages(async () => ({ workflow_runs: 'not-an-array', total_count: 1 }), '/runs?page=1', { itemsKey: 'workflow_runs', idKey: 'id', totalKey: 'total_count' }), (error) => error.code === 'pagination_malformed'))
  await t.test('malformed next-page link fails closed', async () => assert.rejects(collectPages(async () => ({ pulls: [], nextPage: {} }), '/pulls?page=1', { itemsKey: 'pulls', idKey: 'number' }), (error) => error.code === 'pagination_malformed'))
})

test('resolves only a successful default-branch workflow_run for the exact merged experimental PR', async (t) => {
  const repo = 'owner/repo'
  const commit = sha('a')
  const pull = { number: 9, state: 'closed', merged: true, merged_at: '2027-01-01T00:00:00Z', merge_commit_sha: commit, head: { sha: sha('b'), repo: { full_name: repo } }, base: { ref: 'experimental', repo: { full_name: repo } } }
  const event = { eventName: 'workflow_run', action: 'completed', workflow_run: { name: 'CI', event: 'push', conclusion: 'success', head_branch: 'experimental', head_sha: commit, repository: { full_name: repo }, head_repository: { full_name: repo }, pull_requests: [] } }
  const client = { getPullRequestsForCommit: async () => [{ number: pull.number }], getPullRequest: async () => pull }
  assert.equal((await resolveMergedSource(event, client, repo)).pull_request.number, 9)
  for (const [name, changed] of [
    ['wrong branch', { head_branch: 'main' }],
    ['failed CI', { conclusion: 'failure' }],
    ['forged workflow name', { name: 'untrusted CI' }],
    ['wrong upstream event', { event: 'workflow_dispatch' }],
    ['foreign workflow repository', { repository: { full_name: 'fork/repo' } }],
    ['fork', { head_repository: { full_name: 'fork/repo' } }],
  ]) await t.test(name, async () => assert.rejects(resolveMergedSource({ ...event, workflow_run: { ...event.workflow_run, ...changed } }, client, repo)))
  await t.test('unmerged associated PR fails closed', async () => assert.rejects(resolveMergedSource(event, { getPullRequestsForCommit: async () => [{ number: pull.number }], getPullRequest: async () => ({ ...pull, merged: false, merged_at: null, state: 'open' }) }, repo), (error) => error.code === 'invalid_source'))
  await t.test('missing associated PR fails closed', async () => assert.rejects(resolveMergedSource(event, { getPullRequestsForCommit: async () => [], getPullRequest: async () => null }, repo), (error) => error.code === 'missing_source'))
  await t.test('multiple exact API fallback matches fail closed', async () => assert.rejects(resolveMergedSource(event, { getPullRequestsForCommit: async () => [{ number: 9 }, { number: 10 }], getPullRequest: async (number) => ({ ...pull, number }) }, repo), (error) => error.code === 'duplicate_source'))
  await t.test('forked source fails closed', async () => assert.rejects(resolveMergedSource(event, { getPullRequestsForCommit: async () => [{ number: 9 }], getPullRequest: async () => ({ ...pull, head: { ...pull.head, repo: { full_name: 'fork/repo' } } }) }, repo), (error) => error.code === 'invalid_source'))
  await t.test('wrong base fails closed', async () => assert.rejects(resolveMergedSource(event, { getPullRequestsForCommit: async () => [{ number: 9 }], getPullRequest: async () => ({ ...pull, base: { ...pull.base, ref: 'main' } }) }, repo), (error) => error.code === 'invalid_source'))
  await t.test('stale merge commit fails closed', async () => assert.rejects(resolveMergedSource(event, { getPullRequestsForCommit: async () => [{ number: 9 }], getPullRequest: async () => ({ ...pull, merge_commit_sha: sha('4') }) }, repo), (error) => error.code === 'stale_source'))
})

test('live source PR must still be merged, same-repository and target experimental before promotion effects', async (t) => {
  const cases = [
    ['unmerged now', (f) => { f.state.source = { ...f.state.source, merged: false } }],
    ['changed merge commit', (f) => { f.state.source = { ...f.state.source, merge_commit_sha: sha('4') } }],
    ['changed base', (f) => { f.state.source = { ...f.state.source, base: { ...f.state.source.base, ref: 'main' } } }],
    ['forked live head', (f) => { f.state.source = { ...f.state.source, head: { ...f.state.source.head, repo: { full_name: 'fork/repo' } } } }],
  ]
  for (const [name, mutate] of cases) await t.test(name, async () => {
    const f = promotionFixture(); mutate(f)
    await assert.rejects(runPromotion(f.event, f.deps), (error) => error.code === 'stale_source')
    assert.equal(f.calls.length, 0)
  })
})

test('an active duplicate proof run makes an otherwise successful proof ambiguous', async () => {
  const f = promotionFixture()
  f.state.runs = [...f.state.runs, { ...f.state.runs[0], id: 100, status: 'in_progress', conclusion: null }]
  await assert.rejects(runPromotion(f.event, f.deps), (error) => error.code === 'duplicate_proof')
  assert.equal(f.calls.some(([kind]) => kind === 'merge'), false)
})
