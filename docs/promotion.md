# Experimental to main promotion

After a successful `CI` push run on `experimental`, the trusted default-branch workflow looks up the run's exact commit and proceeds only when GitHub associates it with one same-repository pull request merged into `experimental`. Documentation-only merges use the same flow. The writer validates the live source pull request and requires the current experimental branch tip to remain at that merge commit. Its privileged helper is checked out from `refs/heads/main`, never from the experimental commit.

## CI routing

The shared CI workflow runs its lightweight candidate, detection, documentation, workflow, promotion-fixture, source-branch and gate checks for experimental pushes and pull requests. Heavy Rust, VST3 SDK, plugin-validation, Audio Unit and web jobs run only for main pushes, pull requests targeting main, main merge groups and trusted main promotion dispatches. The gate checks the exact lightweight job set on experimental and the full detector-aware job set on main. Experimental and stable release workflows remain separate and keep their publication builds.

## Exact candidate proof

The writer permits exactly one open, non-draft, same-repository promotion pull request. It reads the live head and base SHAs, records GitHub's synthetic merge commit SHA and tree, then dispatches the trusted `ci.yml` from `main` with `promotion_pr`, `promotion_head`, `promotion_base`, `promotion_merge_sha` and `promotion_tree`. The trusted workflow revalidates that tuple against the live pull request and branch tips, then checks out the exact immutable merge commit SHA for all full checks. A dynamic `promotion proof pr=<n> head=<sha> base=<sha> merge=<sha> tree=<tree>` job depends on every full check and `CI gate`.

The writer accepts only the exact CI workflow dispatch run on trusted `main`, with the main workflow SHA, canonical run title containing the full promotion tuple, exact proof job, successful proof check run, successful `CI gate`, and every expected CI job present with an allowed result. Promotion contract fixtures run on both Ubuntu and Windows, and both results are required by the gate and proof. The Actions run query rounds its lower bound down to whole seconds, then exact workflow, main SHA, title, live check run and job results determine eligibility. Distinct run IDs with the same exact tuple block promotion even if one was cancelled before its proof job started. Only a higher attempt on the same run ID is eligible for retry. Missing, stale, failed, skipped outside the explicitly conditional jobs, cancelled without a successful latest attempt, or duplicate evidence blocks the merge. Before merge the writer rechecks both branch tips, PR head/base, synthetic merge commit SHA and its tree, then verifies the proof before requesting a normal merge with the expected PR head SHA. It records the exact synthetic candidate SHA in its successful result. The REST merge request guards the expected PR head, but the base can move after its final read; where already configured, existing protected-branch checks remain the final enforcement. This workflow does not change protection settings.

## Failure and recovery

An identical branch tree returns `no_change`. Existing unique promotion pull requests are reused. Any stale identity, duplicate candidate, changed base/head/merge-SHA/tree, missing or failed proof, or merge race stops without merging. A CI retry must rerun the original workflow run ID, which creates a higher `run_attempt`; only that run's latest successful attempt can qualify. A second distinct dispatch run carrying the same exact tuple is ambiguous and blocks promotion. If the tuple is stale, recover with a new experimental source tip and candidate tuple. No tags, releases, deployments, bypasses, or background merges are created.

## Bootstrap

The `workflow_run` writer must first be present on the repository's trusted default `main` branch. Root enables it through the ordinary pull request and full equivalent main CI review path. Until that PR lands, experimental merges do not run the privileged writer. If the trusted main checkout lacks `scripts/ci/promote.mjs`, the writer fails closed.
