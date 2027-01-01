# Experimental to main promotion

When a same-repository pull request closes as merged into `experimental`, promotion opens or reuses one open pull request from `experimental` to `main`. Documentation-only merges use the same flow. The writer validates the event against the live source pull request and requires the current experimental branch tip to remain at that merge commit.

## Exact candidate proof

The writer permits exactly one open, non-draft, same-repository promotion pull request. It reads the live head and base SHAs, GitHub's synthetic merge commit and its tree, then dispatches `ci.yml` on `experimental` with `promotion_pr`, `promotion_head`, `promotion_base` and `promotion_tree`. The CI workflow revalidates that tuple against the live pull request and branch tips, then checks out the immutable merge commit SHA for all checks. A dynamic `promotion proof pr=<n> head=<sha> base=<sha> tree=<tree>` job depends on every full check and `CI gate`.

The writer accepts only the exact CI workflow dispatch run on `experimental`, with the source SHA, exact proof job, successful proof check run, successful `CI gate`, and every expected CI job present with an allowed result. Missing, stale, failed, skipped outside the explicitly conditional jobs, cancelled, or duplicate evidence blocks the merge. The writer rechecks the branch tips, pull request, merge tree and proof before requesting a normal merge with the expected PR head SHA. GitHub's protected `main` remains the review and required-check enforcement point.

## Failure and recovery

An identical branch tree returns `no_change`. Existing unique promotion pull requests are reused. Any stale identity, duplicate candidate, changed base/head/tree, missing or failed proof, or merge race stops without merging. A later source event can dispatch a fresh serialized CI attempt; only its exact successful proof can qualify. No tags, releases, deployments, bypasses, or background merges are created.
