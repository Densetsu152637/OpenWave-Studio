import { access, readFile } from 'node:fs/promises'
import { resolve } from 'node:path'
import { fileURLToPath } from 'node:url'

const sha = (value) => typeof value === 'string' && /^[0-9a-f]{40}$/i.test(value)
const sameRepo = (a, b) => typeof a === 'string' && typeof b === 'string' && a.toLowerCase() === b.toLowerCase()
const fail = (code, message) => { const error = new Error(message); error.code = code; throw error }

export function proofName(tuple) {
  return `promotion proof pr=${tuple.promotion_pr} head=${tuple.promotion_head} base=${tuple.promotion_base} merge=${tuple.promotion_merge_sha} tree=${tuple.promotion_tree}`
}

export function promotionRunTitle(tuple) {
  return `CI promotion pr=${tuple.promotion_pr} head=${tuple.promotion_head} base=${tuple.promotion_base} merge=${tuple.promotion_merge_sha} tree=${tuple.promotion_tree}`
}

const isMergedPullRequest = (pr) => pr?.state === 'closed' && (pr.merged === true || (pr.merged !== false && typeof pr.merged_at === 'string'))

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
  const eventPulls = Array.isArray(run.pull_requests) ? run.pull_requests : []
  const pullHints = eventPulls.length > 0 ? eventPulls : await github.getPullRequestsForCommit(run.head_sha)
  if (!Array.isArray(pullHints) || pullHints.length === 0) fail('missing_source', 'No pull request is associated with the successful experimental commit.')
  const numbers = [...new Set(pullHints.map((pr) => pr?.number))]
  if (numbers.some((number) => !Number.isSafeInteger(number) || number < 1)) fail('invalid_source', 'Associated pull request identity is invalid.')
  const livePulls = await Promise.all(numbers.map((number) => github.getPullRequest(number)))
  const matches = livePulls.filter((pr) => pr?.merge_commit_sha === run.head_sha)
  if (matches.length !== 1) fail(matches.length > 1 ? 'duplicate_source' : 'stale_source', 'Expected exactly one live pull request matching the experimental merge commit.')
  const source = matches[0]
  if (!isMergedPullRequest(source) || source.base?.ref !== 'experimental' ||
      !sameRepo(source.head?.repo?.full_name, repository) || !sameRepo(source.base?.repo?.full_name, repository)) {
    fail('invalid_source', 'Associated source pull request must be merged from this repository into experimental.')
  }
  return { eventName: 'pull_request', action: 'closed', repository: run.repository, pull_request: { ...source, merged: true } }
}

const unconditionalJobs = [
  'promotion candidate', 'detect', 'source inventory', 'docs', 'workflows',
  'promotion fixtures (ubuntu-latest)', 'promotion fixtures (windows-latest)', 'source branch', 'CI gate',
]
const conditionalJobs = {
  rust: ['rust (ubuntu-22.04)', 'rust (windows-latest)', 'rust (macos-latest)', 'deny'],
  web: ['web'],
  vst3: ['VST3 SDK examples (ubuntu-22.04)', 'VST3 SDK examples (windows-latest)', 'VST3 SDK examples (macos-latest)'],
  plugins: ['plugins (ubuntu-22.04)', 'plugins (windows-latest)', 'plugins (macos-latest)'],
  au: ['auval'],
}
const inventoryPattern = /^source inventory full=(true|false) rust=(true|false) web=(true|false) vst3=(true|false) plugins=(true|false) au=(true|false)$/
function expectedJobs(inventoryName) {
  const match = inventoryPattern.exec(inventoryName)
  if (!match || match[1] !== 'true') return null
  const [, full, rust, web, vst3, plugins, au] = match
  if ([full, rust, web, vst3, plugins, au].some((value) => !['true', 'false'].includes(value))) return null
  const enabled = { rust: rust === 'true', web: web === 'true', vst3: vst3 === 'true', plugins: plugins === 'true', au: au === 'true' }
  if ((enabled.vst3 || enabled.plugins || enabled.au) && !enabled.rust) return null
  const names = unconditionalJobs.map((name) => name === 'source inventory' ? inventoryName : name)
  for (const [group, jobs] of Object.entries(conditionalJobs)) {
    if (!enabled[group] && ['rust', 'vst3', 'plugins'].includes(group)) {
      names.push({ rust: 'rust', vst3: 'VST3 SDK examples', plugins: 'plugins' }[group])
      if (group === 'rust') names.push('deny')
    } else names.push(...jobs)
  }
  return { names, enabled }
}
const isTrustedCiRun = (run, workflowSha) => run && ['.github/workflows/ci.yml', '.github/workflows/ci.yml@refs/heads/main'].includes(run.path) && run.event === 'workflow_dispatch' && run.head_branch === 'main' && run.head_sha === workflowSha
const isExactRun = (run, tuple, workflowSha) => isTrustedCiRun(run, workflowSha) && run.display_title === promotionRunTitle(tuple)
const secondFloorIso = (timeMs) => new Date(Math.floor(timeMs / 1_000) * 1_000).toISOString()

export async function collectPages(fetchPage, firstPath, { itemsKey, idKey, totalKey = null }) {
  const items = []
  const seenIds = new Set()
  const seenPaths = new Set()
  let expectedTotal = null
  let expectedLastPage = null
  let path = firstPath
  for (let pageNumber = 1; pageNumber <= 1_000; pageNumber += 1) {
    if (typeof path !== 'string' || path.length === 0) fail('pagination_malformed', 'GitHub API page path is invalid.')
    if (seenPaths.has(path)) fail('pagination_cycle', 'GitHub API pagination repeated a page.')
    const actualPage = Number(new URL(path, 'https://pagination.invalid').searchParams.get('page') ?? '1')
    if (actualPage !== pageNumber) fail('pagination_incomplete', 'GitHub API pagination skipped or reordered a page.')
    seenPaths.add(path)
    const page = await fetchPage(path)
    if (!page || !Array.isArray(page[itemsKey]) || page[itemsKey].length > 100) fail('pagination_malformed', 'GitHub API returned a malformed page.')
    if (page.nextPage !== undefined && page.nextPage !== null && (typeof page.nextPage !== 'string' || page.nextPage.length === 0)) fail('pagination_malformed', 'GitHub API returned an invalid next-page link.')
    if (page.lastPage !== undefined) {
      if (!Number.isSafeInteger(page.lastPage) || page.lastPage < pageNumber) fail('pagination_malformed', 'GitHub API returned an invalid last page.')
      if (expectedLastPage !== null && expectedLastPage !== page.lastPage) fail('pagination_changed', 'GitHub API last page changed during pagination.')
      expectedLastPage = page.lastPage
    }
    if (totalKey) {
      if (!Number.isSafeInteger(page[totalKey]) || page[totalKey] < 0) fail('pagination_malformed', 'GitHub API returned an invalid total count.')
      if (expectedTotal !== null && expectedTotal !== page[totalKey]) fail('pagination_changed', 'GitHub API result count changed during pagination.')
      expectedTotal = page[totalKey]
    }
    for (const item of page[itemsKey]) {
      const id = item?.[idKey]
      if ((typeof id !== 'string' && !Number.isSafeInteger(id)) || seenIds.has(id)) fail('pagination_duplicate', 'GitHub API pages contain a missing or duplicate item identity.')
      seenIds.add(id)
      items.push(item)
    }
    if (page.nextPage) {
      path = page.nextPage
      continue
    }
    if (page[itemsKey].length === 100) fail('pagination_incomplete', 'A full GitHub API page omitted its next-page link.')
    if (expectedTotal !== null && items.length !== expectedTotal) fail('pagination_incomplete', 'GitHub API pages did not include the declared total count.')
    if (expectedLastPage !== null && pageNumber !== expectedLastPage) fail('pagination_incomplete', 'GitHub API pagination ended before the declared last page.')
    return items
  }
  fail('pagination_limit', 'GitHub API pagination exceeded the safety limit.')
}

export async function verifyRun(run, tuple, sourceSha, github) {
  if (!isExactRun(run, tuple, sourceSha) || run.status !== 'completed' ||
      run.conclusion !== 'success' || !Number.isSafeInteger(run.run_attempt) || run.run_attempt < 1) return false
  const jobs = await github.getWorkflowRunJobs(run.id)
  const names = new Map()
  for (const job of jobs) names.set(job.name, [...(names.get(job.name) ?? []), job])
  const inventories = [...names.entries()].filter(([name]) => name.startsWith('source inventory '))
  if (inventories.length !== 1 || inventories[0][1].length !== 1) return false
  const expected = expectedJobs(inventories[0][0])
  if (!expected || jobs.length !== expected.names.length + 1) return false
  const proof = names.get(proofName(tuple)) ?? []
  if (proof.length !== 1 || proof[0].status !== 'completed' || proof[0].conclusion !== 'success' || !proof[0].check_run_url) return false
  const allowed = new Set([...expected.names, proofName(tuple)])
  if (jobs.some((job) => !allowed.has(job.name))) return false
  for (const name of expected.names) {
    const matches = names.get(name) ?? []
    if (matches.length !== 1) return false
    const job = matches[0]
    if (job.status !== 'completed') return false
    if (name === inventories[0][0] || unconditionalJobs.includes(name) || conditionalJobs.rust.includes(name) && expected.enabled.rust ||
        conditionalJobs.web.includes(name) && expected.enabled.web ||
        conditionalJobs.vst3.includes(name) && expected.enabled.vst3 ||
        conditionalJobs.plugins.includes(name) && expected.enabled.plugins ||
        conditionalJobs.au.includes(name) && expected.enabled.au) {
      if (job.conclusion !== 'success') return false
    } else if (job.conclusion !== 'skipped') return false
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
  if (!isMergedPullRequest(live) || live.merge_commit_sha !== source.merge_commit_sha || live.head?.sha !== source.head?.sha || live.base?.ref !== 'experimental' || !sameRepo(live.head?.repo?.full_name, repo) || !sameRepo(live.base?.repo?.full_name, repo)) fail('stale_source', 'Live source pull request does not match its event.')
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
  const tuple = { promotion_pr: String(prepared.number), promotion_head: prepared.head.sha, promotion_base: prepared.base.sha, promotion_merge_sha: prepared.merge_commit_sha, promotion_tree: candidate.tree?.sha }
  if (!sha(tuple.promotion_merge_sha) || candidate.sha !== tuple.promotion_merge_sha || !sha(tuple.promotion_tree)) fail('missing_candidate_identity', 'Synthetic merge candidate has no valid commit SHA and tree.')
  const dispatchedAt = deps.now()
  await deps.github.dispatchWorkflow({ workflow: 'ci.yml', ref: 'main', inputs: tuple })
  let proofRun
  let expectedRunId
  let highestAttempt = 0
  for (let i = 0; i < deps.polls; i += 1) {
    const runs = await deps.github.listWorkflowRuns({ workflow: 'ci.yml', event: 'workflow_dispatch', branch: 'main', createdAfter: dispatchedAt })
    const exactById = new Map()
    for (const run of runs) {
      if (!isTrustedCiRun(run, tips.main)) continue
      if (typeof run.display_title !== 'string' || run.display_title.length === 0) fail('missing_run_title', 'Trusted CI workflow run has no canonical display title.')
      if (run.display_title !== promotionRunTitle(tuple)) {
        const jobs = await deps.github.getWorkflowRunJobs(run.id)
        if (jobs.some((job) => job.name === proofName(tuple))) fail('invalid_run_title', 'Exact proof job has a non-canonical workflow run title.')
        continue
      }
      if (!Number.isSafeInteger(run.run_attempt) || run.run_attempt < 1) fail('invalid_run_attempt', 'Exact CI run has no valid current attempt number.')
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
  if (latestTips.experimental !== tips.experimental || latestTips.main !== tips.main || latest?.head?.sha !== tuple.promotion_head || latest?.base?.sha !== tuple.promotion_base || latest?.merge_commit_sha !== tuple.promotion_merge_sha || latestCandidate?.sha !== tuple.promotion_merge_sha || latestCandidate?.tree?.sha !== tuple.promotion_tree) fail('merge_race', 'Branch tips, synthetic merge commit or tree changed after CI.')
  if (!await verifyRun(await deps.github.getWorkflowRun(proofRun.id), tuple, tips.main, deps.github)) fail('stale_proof', 'Exact CI proof is no longer successful.')
  const result = await deps.github.mergePullRequest(prepared.number, { sha: tuple.promotion_head, method: 'merge' })
  return { status: 'merged', pr: prepared.number, runId: proofRun.id, candidateSha: prepared.merge_commit_sha, mergeSha: result.sha }
}

function api(repository, token, apiUrl) {
  const root = `${apiUrl}/repos/${repository}`
  const rootUrl = new URL(root)
  const apiOrigin = new URL(apiUrl).origin
  const send = (path, options = {}) => fetch(`${root}${path}`, {
    ...options,
    headers: {
      Accept: 'application/vnd.github+json', Authorization: `Bearer ${token}`, 'X-GitHub-Api-Version': '2022-11-28',
      ...(options.body ? { 'Content-Type': 'application/json' } : {}),
    },
  })
  const request = async (path, options = {}) => {
    const response = await send(path, options)
    if (!response.ok) throw new Error(`GitHub API ${path} returned ${response.status}: ${(await response.text()).slice(0, 300)}`)
    return response.status === 204 ? null : response.json()
  }
  const requestPage = async (path, itemsKey, endpointPath) => {
    const response = await send(path)
    if (!response.ok) throw new Error(`GitHub API ${path} returned ${response.status}: ${(await response.text()).slice(0, 300)}`)
    const payload = await response.json()
    const pageItems = Array.isArray(payload) ? payload : payload?.[itemsKey]
    if (!Array.isArray(pageItems)) fail('pagination_malformed', `GitHub API page omitted ${itemsKey}.`)
    let nextPage = null
    const link = response.headers.get('link') ?? ''
    const links = link.split(',')
    const nextHref = links.map((part) => part.match(/<([^>]+)>\s*;\s*rel="next"/i)?.[1]).find(Boolean)
    const lastHref = links.map((part) => part.match(/<([^>]+)>\s*;\s*rel="last"/i)?.[1]).find(Boolean)
    let lastPage
    if (nextHref) {
      const nextUrl = new URL(nextHref, apiUrl)
      if (nextUrl.origin !== apiOrigin || nextUrl.pathname !== endpointPath) fail('pagination_origin', 'GitHub API next-page link escaped the expected endpoint.')
      nextPage = `${nextUrl.pathname.slice(rootUrl.pathname.length)}${nextUrl.search}`
    } else if (pageItems.length === 100) {
      const currentUrl = new URL(`${root}${path}`)
      const currentPage = Number(currentUrl.searchParams.get('page') ?? '1')
      if (!Number.isSafeInteger(currentPage) || currentPage < 1) fail('pagination_malformed', 'GitHub API page number is invalid.')
      currentUrl.searchParams.set('page', String(currentPage + 1))
      nextPage = `${currentUrl.pathname.slice(rootUrl.pathname.length)}${currentUrl.search}`
    }
    if (lastHref) {
      const lastUrl = new URL(lastHref, apiUrl)
      if (lastUrl.origin !== apiOrigin || lastUrl.pathname !== endpointPath) fail('pagination_origin', 'GitHub API last-page link escaped the expected endpoint.')
      lastPage = Number(lastUrl.searchParams.get('page') ?? '1')
    }
    return { ...(Array.isArray(payload) ? { [itemsKey]: payload } : payload), [itemsKey]: pageItems, nextPage, lastPage }
  }
  const allPages = (path, itemsKey, idKey, totalKey = null) => {
    const endpointPath = new URL(`${root}${path}`).pathname
    return collectPages((pagePath) => requestPage(pagePath, itemsKey, endpointPath), path, { itemsKey, idKey, totalKey })
  }
  return {
    getPullRequest: (n) => request(`/pulls/${n}`),
    getPullRequestsForCommit: (s) => allPages(`/commits/${encodeURIComponent(s)}/pulls?per_page=100`, 'pulls', 'number'),
    async getBranchHeads() { const [e, m] = await Promise.all([request('/branches/experimental'), request('/branches/main')]); return { experimental: e.commit.sha, main: m.commit.sha } },
    listOpenPullRequests: (head, base) => allPages(`/pulls?state=open&head=${encodeURIComponent(`${repository.split('/')[0]}:${head}`)}&base=${base}&per_page=100`, 'pulls', 'number'),
    getCommit: (s) => request(`/commits/${encodeURIComponent(s)}`),
    createPullRequest: (body) => request('/pulls', { method: 'POST', body: JSON.stringify(body) }),
    dispatchWorkflow: ({ workflow, ref, inputs }) => request(`/actions/workflows/${workflow}/dispatches`, { method: 'POST', body: JSON.stringify({ ref, inputs }) }),
    async listWorkflowRuns({ workflow, event, branch, createdAfter }) { const q = new URLSearchParams({ event, branch, per_page: '100' }); if (createdAfter !== undefined) q.set('created', `>=${secondFloorIso(createdAfter)}`); return allPages(`/actions/workflows/${workflow}/runs?${q}`, 'workflow_runs', 'id', 'total_count') },
    async getWorkflowRunJobs(id) { return allPages(`/actions/runs/${id}/jobs?per_page=100`, 'jobs', 'id', 'total_count') },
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
