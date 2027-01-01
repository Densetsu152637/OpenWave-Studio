import assert from 'node:assert/strict'
import test from 'node:test'
import { proofName, runPromotion, verifyRun } from './promote.mjs'

const sha = (digit) => digit.repeat(40)
const tuple = { promotion_pr: '42', promotion_head: sha('1'), promotion_base: sha('2'), promotion_tree: sha('3') }
const required = [
  'promotion candidate', 'detect', 'docs', 'workflows', 'source branch', 'rust (ubuntu-22.04)', 'rust (windows-latest)', 'rust (macos-latest)',
  'VST3 SDK examples (ubuntu-22.04)', 'VST3 SDK examples (windows-latest)', 'VST3 SDK examples (macos-latest)',
  'deny', 'plugins (ubuntu-22.04)', 'plugins (windows-latest)', 'plugins (macos-latest)', 'auval', 'web', 'CI gate',
]
const successful = () => [
  ...required.map((name) => ({ name, status: 'completed', conclusion: 'success' })),
  { name: proofName(tuple), status: 'completed', conclusion: 'success', check_run_url: 'https://api.github.test/repos/owner/repo/check-runs/1' },
]
const run = (overrides = {}) => ({ id: 77, path: '.github/workflows/ci.yml', event: 'workflow_dispatch', head_branch: 'experimental', head_sha: tuple.promotion_head, status: 'completed', conclusion: 'success', run_attempt: 1, ...overrides })
const github = (jobs) => ({
  getWorkflowRunJobs: async () => jobs,
  getCheckRun: async () => ({ name: proofName(tuple), status: 'completed', conclusion: 'success' }),
})

function promotionFixture(overrides = {}) {
  const repo = 'owner/repo'
  const sourceSha = sha('5')
  const sourceHead = sha('6')
  const mainSha = sha('7')
  const mergeSha = sha('8')
  const mergeTree = sha('9')
  const source = { number: 17, state: 'closed', merged: true, merge_commit_sha: sourceSha, head: { sha: sourceHead, repo: { full_name: repo } }, base: { ref: 'experimental', repo: { full_name: repo } } }
  const promotion = { number: 42, state: 'open', draft: false, head: { ref: 'experimental', sha: sourceSha, repo: { full_name: repo } }, base: { ref: 'main', sha: mainSha, repo: { full_name: repo } }, merge_commit_sha: mergeSha }
  const inputTuple = { promotion_pr: '42', promotion_head: sourceSha, promotion_base: mainSha, promotion_tree: mergeTree }
  const dispatchedRun = { id: 99, path: '.github/workflows/ci.yml', event: 'workflow_dispatch', head_branch: 'experimental', head_sha: sourceSha, status: 'completed', conclusion: 'success', run_attempt: 1 }
  const calls = []
  const state = { source, promotion, runs: [dispatchedRun], jobs: successful().map((job) => job.name === proofName(tuple) ? { ...job, name: proofName(inputTuple) } : job), tips: { experimental: sourceSha, main: mainSha }, ...overrides }
  const client = {
    getPullRequest: async (number) => number === source.number ? state.source : state.promotion,
    getBranchHeads: async () => state.tips,
    listOpenPullRequests: async () => state.candidates ?? (state.promotion ? [state.promotion] : []),
    getCommit: async (commit) => ({ sha: commit, tree: { sha: commit === mergeSha ? mergeTree : commit === mainSha ? sha('a') : sha('b') } }),
    createPullRequest: async () => state.promotion,
    dispatchWorkflow: async (value) => { calls.push(['dispatch', value]) },
    listWorkflowRuns: async () => state.runs,
    getWorkflowRunJobs: async () => state.jobs,
    getCheckRun: async () => ({ name: proofName(inputTuple), status: 'completed', conclusion: 'success' }),
    getWorkflowRun: async () => state.runs.at(-1),
    mergePullRequest: async (...args) => { calls.push(['merge', ...args]); return { sha: sourceSha } },
  }
  const event = { eventName: 'pull_request', action: 'closed', repository: { full_name: repo }, pull_request: source }
  const deps = { repository: repo, github: client, now: () => 1, sleep: async () => {}, polls: 2, pollDelay: 0 }
  return { calls, state, event, deps, sourceSha, mainSha, mergeTree, inputTuple }
}

test('binds proof name to every promotion tuple field', () => {
  assert.equal(proofName(tuple), `promotion proof pr=42 head=${sha('1')} base=${sha('2')} tree=${sha('3')}`)
  assert.notEqual(proofName({ ...tuple, promotion_tree: sha('4') }), proofName(tuple))
})

test('accepts the exact full candidate suite and explicit detector-controlled skips', async () => {
  const jobs = successful().map((job) => ['rust (macos-latest)', 'web'].includes(job.name) ? { ...job, conclusion: 'skipped' } : job)
  assert.equal(await verifyRun(run(), tuple, tuple.promotion_head, github(jobs)), true)
})

test('rejects stale workflow, event, branch, source SHA, attempt, or failed run', async (t) => {
  const cases = [
    ['wrong workflow', { path: '.github/workflows/release.yml' }],
    ['wrong event', { event: 'push' }],
    ['wrong branch', { head_branch: 'main' }],
    ['wrong source', { head_sha: sha('9') }],
    ['not completed', { status: 'in_progress' }],
    ['failed', { conclusion: 'failure' }],
    ['invalid attempt', { run_attempt: 0 }],
  ]
  for (const [name, override] of cases) await t.test(name, async () => assert.equal(await verifyRun(run(override), tuple, tuple.promotion_head, github(successful())), false))
})

test('rejects missing, duplicate, failed and wrong proof evidence', async (t) => {
  const cases = [
    ['missing proof', (jobs) => jobs.filter((job) => job.name !== proofName(tuple))],
    ['duplicate proof', (jobs) => [...jobs, jobs.at(-1)]],
    ['failed proof', (jobs) => jobs.map((job) => job.name === proofName(tuple) ? { ...job, conclusion: 'failure' } : job)],
    ['wrong proof tuple', (jobs) => jobs.map((job) => job.name === proofName(tuple) ? { ...job, name: proofName({ ...tuple, promotion_head: sha('9') }) } : job)],
    ['missing gate', (jobs) => jobs.filter((job) => job.name !== 'CI gate')],
    ['skipped unconditional docs', (jobs) => jobs.map((job) => job.name === 'docs' ? { ...job, conclusion: 'skipped' } : job)],
    ['partial detector-controlled matrix skip', (jobs) => jobs.map((job) => job.name === 'rust (macos-latest)' ? { ...job, conclusion: 'skipped' } : job)],
    ['failed full matrix leg', (jobs) => jobs.map((job) => job.name === 'plugins (windows-latest)' ? { ...job, conclusion: 'failure' } : job)],
    ['cancelled job', (jobs) => jobs.map((job) => job.name === 'auval' ? { ...job, conclusion: 'cancelled' } : job)],
  ]
  for (const [name, mutate] of cases) await t.test(name, async () => assert.equal(await verifyRun(run(), tuple, tuple.promotion_head, github(mutate(successful()))), false))
})

test('rejects an absent, unsuccessful or wrong-name live proof check run', async () => {
  const jobs = successful()
  const broken = { ...github(jobs), getCheckRun: async () => ({ name: 'promotion proof other tree', status: 'completed', conclusion: 'success' }) }
  assert.equal(await verifyRun(run(), tuple, tuple.promotion_head, broken), false)
})

test('valid merged source dispatches the exact tuple then merges with the expected head', async () => {
  const f = promotionFixture()
  const result = await runPromotion(f.event, f.deps)
  assert.equal(result.status, 'merged')
  assert.deepEqual(f.calls[0], ['dispatch', { workflow: 'ci.yml', ref: 'experimental', inputs: f.inputTuple }])
  assert.deepEqual(f.calls[1], ['merge', 42, { sha: f.sourceSha, method: 'merge' }])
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

test('only a serialized latest successful attempt is eligible after an earlier failed run', async () => {
  const f = promotionFixture()
  f.state.runs = [{ ...f.state.runs[0], id: 98, conclusion: 'failure' }, ...f.state.runs]
  const result = await runPromotion(f.event, f.deps)
  assert.equal(result.status, 'merged')
})

test('duplicate exact proof runs fail closed', async () => {
  const f = promotionFixture()
  f.state.runs = [...f.state.runs, { ...f.state.runs[0], id: 100 }]
  await assert.rejects(runPromotion(f.event, f.deps), (error) => error.code === 'duplicate_proof')
  assert.equal(f.calls.some(([kind]) => kind === 'merge'), false)
})

test('an active duplicate proof run makes an otherwise successful proof ambiguous', async () => {
  const f = promotionFixture()
  f.state.runs = [...f.state.runs, { ...f.state.runs[0], id: 100, status: 'in_progress', conclusion: null }]
  await assert.rejects(runPromotion(f.event, f.deps), (error) => error.code === 'duplicate_proof')
  assert.equal(f.calls.some(([kind]) => kind === 'merge'), false)
})
