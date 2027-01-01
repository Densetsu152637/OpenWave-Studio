import { access, readFile } from 'node:fs/promises'
import { resolve } from 'node:path'
import { fileURLToPath } from 'node:url'

const sha = (value) => typeof value === 'string' && /^[0-9a-f]{40}$/i.test(value)
const sameRepo = (a, b) => typeof a === 'string' && typeof b === 'string' && a.toLowerCase() === b.toLowerCase()
const fail = (code, message) => { const error = new Error(message); error.code = code; throw error }

export function proofName(tuple) {
  return `promotion proof pr=${tuple.promotion_pr} head=${tuple.promotion_head} base=${tuple.promotion_base} tree=${tuple.promotion_tree}`
}

export function assertTrustedMainHelper(checkedOutRef, helperPresent) {
  if (checkedOutRef !== 'refs/heads/main' || helperPresent !== true) fail('missing_trusted_helper', 'Promotion helper must exist on the trusted main branch.')
}

export async function resolveMergedSource(event, github, repository) {
  const run = event?.workflow_run
  if (event?.eventName !== 'workflow_run' || event.action !== 'completed' || run?.name !== 'CI' || run.event !== 'push' ||
      run.conclusion !== 'success' || run.head_branch !== 'experimental' || !sha(run.head_sha) ||
      !sameRepo(run.repository?.full_name, repository) || !sameRepo(run.head_repository?.full_name, repository)) {
    fail('invalid_source_run', 'Expected a successful same-repository CI push to experimental.')
  }
  const pulls = await github.getPullRequestsForCommit(run.head_sha)
  const merged = pulls.filter((pr) => pr.merged === true && pr.state === 'closed' && pr.merge_commit_sha === run.head_sha &&
    pr.base?.ref === 'experimental' && sameRepo(pr.head?.repo?.full_name, repository) && sameRepo(pr.base?.repo?.full_name, repository))
  if (merged.length > 1) fail('duplicate_source', 'More than one merged experimental pull request matches this CI push.')
  if (merged.length === 0) return null
  return { eventName: 'pull_request', action: 'closed', repository: run.repository, pull_request: merged[0] }
}

const fullJobs = [
  'promotion candidate', 'detect', 'docs', 'workflows', 'source branch', 'rust (ubuntu-22.04)', 'rust (windows-latest)', 'rust (macos-latest)',
  'VST3 SDK examples (ubuntu-22.04)', 'VST3 SDK examples (windows-latest)', 'VST3 SDK examples (macos-latest)',
  'deny', 'plugins (ubuntu-22.04)', 'plugins (windows-latest)', 'plugins (macos-latest)', 'auval', 'web', 'CI gate',
]
const conditionalGroups = [
  ['rust (ubuntu-22.04)', 'rust (windows-latest)', 'rust (macos-latest)', 'VST3 SDK examples (ubuntu-22.04)', 'VST3 SDK examples (windows-latest)', 'VST3 SDK examples (macos-latest)', 'deny', 'plugins (ubuntu-22.04)', 'plugins (windows-latest)', 'plugins (macos-latest)', 'auval'],
  ['web'],
]
const conditionalNames = new Set(conditionalGroups.flat())
const isExactRun = (run, workflowSha) => run && ['.github/workflows/ci.yml', '.github/workflows/ci.yml@refs/heads/main'].includes(run.path) && run.event === 'workflow_dispatch' && run.head_branch === 'main' && run.head_sha === workflowSha
const secondFloorIso = (timeMs) => new Date(Math.floor(timeMs / 1_000) * 1_000).toISOString()

export async function verifyRun(run, tuple, sourceSha, github) {
  if (!isExactRun(run, sourceSha) || run.status !== 'completed' ||
      run.conclusion !== 'success' || !Number.isSafeInteger(run.run_attempt) || run.run_attempt < 1) return false
  const jobs = await github.getWorkflowRunJobs(run.id)
  const names = new Map()
  for (const job of jobs) names.set(job.name, [...(names.get(job.name) ?? []), job])
  const proof = names.get(proofName(tuple)) ?? []
  if (proof.length !== 1 || proof[0].status !== 'completed' || proof[0].conclusion !== 'success' || !proof[0].check_run_url) return false
  for (const name of fullJobs) {
    const matches = names.get(name) ?? []
    if (matches.length !== 1) return false
    const job = matches[0]
    if (job.status !== 'completed') return false
    if (job.conclusion === 'success' || (job.conclusion === 'skipped' && conditionalNames.has(name))) continue
    return false
  }
  for (const group of conditionalGroups) {
    const outcomes = new Set(group.map((name) => names.get(name)[0].conclusion))
    if (outcomes.size !== 1 || !['success', 'skipped'].includes([...outcomes][0])) return false
  }
  const check = await github.getCheckRun(proof[0].check_run_url)
  return check?.name === proofName(tuple) && check.status === 'completed' && check.conclusion === 'success'
}

export async function runPromotion(event, deps) {
  const repo = deps.repository
  const source = event?.pull_request
  if (event?.eventName !== 'pull_request' || event.action !== 'closed' || !source) fail('invalid_event', 'Expected a closed pull request event.')
  if (!sameRepo(event.repository?.full_name, repo) || event.repository?.fork ||
      !sameRepo(source.head?.repo?.full_name, repo) || !sameRepo(source.base?.repo?.full_name, repo)) fail('foreign_repository', 'Source pull request must belong to this repository.')
  if (source.merged !== true || source.state !== 'closed' || source.base?.ref !== 'experimental' || !sha(source.merge_commit_sha) || !Number.isSafeInteger(source.number)) fail('invalid_event', 'Source pull request is not a valid merge into experimental.')
  const live = await deps.github.getPullRequest(source.number)
  if (!live?.merged || live.state !== 'closed' || live.merge_commit_sha !== source.merge_commit_sha || live.head?.sha !== source.head?.sha || live.base?.ref !== 'experimental' || !sameRepo(live.head?.repo?.full_name, repo) || !sameRepo(live.base?.repo?.full_name, repo)) fail('stale_source', 'Live source pull request does not match its event.')
  const tips = await deps.github.getBranchHeads()
  if (tips.experimental !== live.merge_commit_sha || !sha(tips.main) || !sha(tips.experimental)) fail('stale_source', 'experimental no longer equals the merged source tip.')
  let candidates = await deps.github.listOpenPullRequests('experimental', 'main')
  if (candidates.length > 1) fail('duplicate_promotion', 'More than one open experimental-to-main pull request exists.')
  const [headCommit, baseCommit] = await Promise.all([deps.github.getCommit(tips.experimental), deps.github.getCommit(tips.main)])
  if (headCommit.tree?.sha === baseCommit.tree?.sha) return { status: 'no_change' }
  let pr = candidates[0]
  if (pr) {
    if (pr.state !== 'open' || pr.draft || pr.head?.ref !== 'experimental' || pr.base?.ref !== 'main' ||
        !sameRepo(pr.head?.repo?.full_name, repo) || !sameRepo(pr.base?.repo?.full_name, repo)) fail('invalid_candidate', 'Promotion pull request must be open, non-draft and same-repository.')
  } else {
    try { pr = await deps.github.createPullRequest({ head: 'experimental', base: 'main', title: 'Promote experimental to main', body: 'CI validates the exact synthetic merge candidate before this protected-main promotion is merged.' }) }
    catch (error) { candidates = await deps.github.listOpenPullRequests('experimental', 'main'); if (candidates.length !== 1) throw error; pr = candidates[0] }
  }
  const prepared = await deps.github.getPullRequest(pr.number)
  if (prepared.state !== 'open' || prepared.draft || prepared.head?.ref !== 'experimental' || prepared.base?.ref !== 'main' || !sameRepo(prepared.head?.repo?.full_name, repo) || !sameRepo(prepared.base?.repo?.full_name, repo) || prepared.head?.sha !== tips.experimental || prepared.base?.sha !== tips.main || !sha(prepared.merge_commit_sha)) fail('stale_candidate', 'Promotion pull request head, base or merge candidate changed.')
  const candidate = await deps.github.getCommit(prepared.merge_commit_sha)
  const tuple = { promotion_pr: String(prepared.number), promotion_head: prepared.head.sha, promotion_base: prepared.base.sha, promotion_tree: candidate.tree?.sha }
  if (!sha(tuple.promotion_tree)) fail('missing_tree', 'Synthetic merge candidate has no valid tree.')
  const dispatchedAt = deps.now()
  await deps.github.dispatchWorkflow({ workflow: 'ci.yml', ref: 'main', inputs: tuple })
  let proofRun
  let expectedRunId
  let highestAttempt = 0
  for (let i = 0; i < deps.polls; i += 1) {
    const runs = await deps.github.listWorkflowRuns({ workflow: 'ci.yml', event: 'workflow_dispatch', branch: 'main', createdAfter: dispatchedAt })
    const exactById = new Map()
    for (const run of runs) {
      if (!isExactRun(run, tips.main)) continue
      if (!Number.isSafeInteger(run.run_attempt) || run.run_attempt < 1) fail('invalid_run_attempt', 'Exact CI run has no valid current attempt number.')
      const jobs = await deps.github.getWorkflowRunJobs(run.id)
      if (!jobs.some((job) => job.name === proofName(tuple))) continue
      const prior = exactById.get(run.id)
      if (prior && prior.run_attempt === run.run_attempt) fail('duplicate_proof', `CI run ${run.id} returned duplicate attempt ${run.run_attempt}.`)
      if (!prior || run.run_attempt > prior.run_attempt) exactById.set(run.id, run)
    }
    if (exactById.size > 1) fail('duplicate_proof', 'Distinct CI workflow runs carry the exact promotion tuple.')
    const current = [...exactById.values()][0]
    if (current) {
      if (expectedRunId !== undefined && current.id !== expectedRunId) fail('duplicate_proof', 'A second CI workflow run replaced the original promotion run.')
      if (current.run_attempt < highestAttempt) fail('stale_proof', 'CI workflow run attempt moved backwards.')
      expectedRunId = current.id
      highestAttempt = Math.max(highestAttempt, current.run_attempt)
      if (await verifyRun(current, tuple, tips.main, deps.github)) { proofRun = current; break }
    }
    await deps.sleep(deps.pollDelay)
  }
  if (!proofRun) fail('proof_timeout', expectedRunId === undefined ? 'No exact full CI proof run arrived before timeout.' : `CI run ${expectedRunId} did not produce a successful latest attempt before timeout.`)
  const latestTips = await deps.github.getBranchHeads()
  const latest = await deps.github.getPullRequest(prepared.number)
  const latestCandidate = latest?.merge_commit_sha ? await deps.github.getCommit(latest.merge_commit_sha) : null
  if (latestTips.experimental !== tips.experimental || latestTips.main !== tips.main || latest?.head?.sha !== tuple.promotion_head || latest?.base?.sha !== tuple.promotion_base || latestCandidate?.tree?.sha !== tuple.promotion_tree) fail('merge_race', 'Branch tips or synthetic merge tree changed after CI.')
  if (!await verifyRun(await deps.github.getWorkflowRun(proofRun.id), tuple, tips.main, deps.github)) fail('stale_proof', 'Exact CI proof is no longer successful.')
  const result = await deps.github.mergePullRequest(prepared.number, { sha: tuple.promotion_head, method: 'merge' })
  return { status: 'merged', pr: prepared.number, runId: proofRun.id, candidateSha: prepared.merge_commit_sha, mergeSha: result.sha }
}

function api(repository, token, apiUrl) {
  const root = `${apiUrl}/repos/${repository}`
  const request = async (path, options = {}) => {
    const response = await fetch(`${root}${path}`, { ...options, headers: { Accept: 'application/vnd.github+json', Authorization: `Bearer ${token}`, 'X-GitHub-Api-Version': '2022-11-28', ...(options.body ? { 'Content-Type': 'application/json' } : {}) } })
    if (!response.ok) throw new Error(`GitHub API ${path} returned ${response.status}: ${(await response.text()).slice(0, 300)}`)
    return response.status === 204 ? null : response.json()
  }
  return {
    getPullRequest: (n) => request(`/pulls/${n}`),
    getPullRequestsForCommit: (s) => request(`/commits/${encodeURIComponent(s)}/pulls?per_page=100`),
    async getBranchHeads() { const [e, m] = await Promise.all([request('/branches/experimental'), request('/branches/main')]); return { experimental: e.commit.sha, main: m.commit.sha } },
    listOpenPullRequests: (head, base) => request(`/pulls?state=open&head=${encodeURIComponent(`${repository.split('/')[0]}:${head}`)}&base=${base}&per_page=100`),
    getCommit: (s) => request(`/commits/${encodeURIComponent(s)}`),
    createPullRequest: (body) => request('/pulls', { method: 'POST', body: JSON.stringify(body) }),
    dispatchWorkflow: ({ workflow, ref, inputs }) => request(`/actions/workflows/${workflow}/dispatches`, { method: 'POST', body: JSON.stringify({ ref, inputs }) }),
    async listWorkflowRuns({ workflow, event, branch, createdAfter }) { const q = new URLSearchParams({ event, branch, created: `>=${secondFloorIso(createdAfter)}`, per_page: '100' }); const r = await request(`/actions/workflows/${workflow}/runs?${q}`); return r.workflow_runs ?? [] },
    async getWorkflowRunJobs(id) { const r = await request(`/actions/runs/${id}/jobs?per_page=100`); return r.jobs ?? [] },
    getWorkflowRun: (id) => request(`/actions/runs/${id}`),
    async getCheckRun(url) { if (typeof url !== 'string' || !url.startsWith(`${root}/`)) fail('invalid_check_url', 'Proof check URL is outside this repository.'); return request(url.slice(root.length)) },
    mergePullRequest: (n, body) => request(`/pulls/${n}/merge`, { method: 'PUT', body: JSON.stringify({ sha: body.sha, merge_method: body.method }) }),
  }
}

async function main() {
  const { GITHUB_REPOSITORY: repository, GITHUB_TOKEN: token, GITHUB_EVENT_PATH: path } = process.env
  if (!repository || !token || !path) throw new Error('Missing GitHub event or token environment.')
  let helperPresent = true
  try { await access(resolve('scripts/ci/promote.mjs')) } catch { helperPresent = false }
  assertTrustedMainHelper(process.env.GITHUB_REF, helperPresent)
  const payload = JSON.parse(await readFile(path, 'utf8'))
  const github = api(repository, token, process.env.GITHUB_API_URL ?? 'https://api.github.com')
  const event = await resolveMergedSource({ eventName: process.env.GITHUB_EVENT_NAME, action: payload.action, workflow_run: payload.workflow_run }, github, repository)
  if (!event) { console.info(JSON.stringify({ status: 'no_merged_source' })); return }
  const output = await runPromotion(event, { repository, github, now: Date.now, sleep: (ms) => new Promise((r) => setTimeout(r, ms)), polls: 180, pollDelay: 60_000 })
  console.info(JSON.stringify(output))
}
if (process.argv[1] && fileURLToPath(import.meta.url) === resolve(process.argv[1])) main().catch((error) => { console.error(`${error.code ?? 'promotion_error'}: ${error.message}`); process.exitCode = 1 })
