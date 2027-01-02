# Contributing to Heyhand

[Report a bug](https://github.com/neurlapai/heyhand/issues) with the operating
systems, app versions and steps to reproduce it. Remove pairing links, codes,
MCP URLs and other credentials from logs and screenshots. Reports and
discussion do not require a contributor agreement.

## Send a change

1. [Open an issue](https://github.com/neurlapai/heyhand/issues) or comment on
   an existing one. Describe what you want to change and ask to be added to
   the approved contributor list. Wait for a maintainer to confirm. PRs from
   unapproved accounts close automatically.
2. Fork the repository and branch from `dev`. Keep the change focused and include tests where
   appropriate. Follow the [development guide](docs/development.md#checks).
3. Open a pull request against `dev`. Explain what changed and how you tested
   it. Identify co-authors and any third-party files, sources and licenses.
4. For each external contribution, read the [Heyhand CLA](CLA.md) on the
   target branch. Post the [individual or organization statement](CLA.md#6-acceptance)
   in a separate comment on that pull request. Each contributor signs for
   their own work unless an authorized representative covers it. If you
   cannot confirm ownership or authority, ask the maintainers before submitting.

The CLA lets you keep your copyright and lets Neurlap AI LLC relicense your
work, including in proprietary products. It applies per pull request.
Using, building or forking Heyhand does not require signing the CLA.

## The Heyhand CLA check

GitHub checks the PR opener and each commit author and co-author it can
identify. Use an email linked to your GitHub account for all commits.
After reading the agreement, copy its statement exactly into a new comment
on the PR, without a quote marker or other text. Each person must use
their own account. The PR description and review comments do not count.

The check runs on PRs into `dev`, including new pushes, and rechecks when
conversation comments are added, edited or deleted. Edited, hidden or
deleted statements do not count when checked. Post a fresh comment to
correct a mistake. Select **Details** beside **Heyhand CLA** for the
missing accounts. Any new conversation comment triggers a recheck.

For organization-owned work, have an authorized representative arrange
verification with the maintainers before signing. The representative posts
the organization statement once per covered account, using the approved
legal name and replacing `[@username]` with the contributor's GitHub handle,
including the @. Do not post private authorization documents.

## Maintainers

### Approve a contributor

Approval lets an account submit PRs from a fork. It grants no repository write
access and does not waive the CLA. Check the account that opened the issue
with `gh api users/USERNAME --jq '{id,login}'`.

In **Settings → Secrets and variables → Actions → Variables**, edit the
repository variable `HEYHAND_APPROVED_CONTRIBUTORS`. Add the numeric account
ID as a JSON key and the public login as its label. Keep the owner entry.
For example, a list with one additional contributor looks like this.

```json
{"22178197":"ralmalki","123456":"example"}
```

Remove an ID to revoke approval. Only the IDs determine eligibility. An empty
or invalid list stops the check without closing PRs. After editing, run
**Actions → Approved contributors → Run workflow** on `dev` to recheck open
PRs immediately. Previously closed PRs can be reopened after approval.

The [gate](.github/workflows/contributors.yml) checks open PRs from the
default branch when GitHub requests the Test workflow and twice an hour as
a fallback. It reads PR metadata without checking out PR code. The Test
workflow also checks the opener before starting platform builds. Run
`bash scripts/test_contributors.sh` to test both checks locally.

Both protected branches require contributor approval and the three platform
checks. Merge contributions into `dev` after reviewing the change and the
CLA result. Release through a PR from `dev` to `prod` with a new version.

### Verify the CLA

The [verifier](.github/workflows/cla.yml) posts **Heyhand CLA** on the PR
head commit. For branches in this repository it checks out the PR’s base
revision. For forks and Dependabot, GitHub signals a default-branch check
when it requests the [read-only CLA tests](.github/workflows/cla-tests.yml).
The verifier matches the source repository, branch and commit against open
PRs into `dev`. It ignores test output and artifacts. Comment events also
run the verifier from the default branch.

Keep **Heyhand CLA** required on `dev`. After changing the agreement, bump
the version in the document and both statements and recheck open PRs.

- The company exemption covers only `@ralmalki` (by account ID) when
  opening a PR from this repository for Neurlap AI LLC’s own work.
  Other contributors on that PR still require coverage.
- Verify a company's authority and covered accounts before adding it to
  the optional GitHub Actions repository variable `CLA_ORGANIZATIONS`.
  Use numeric GitHub user IDs, for example
  `{"Example LLC":{"signers":[123],"contributors":[456]}}`.
  Without this variable, no organization statements are accepted.
  Keep private paperwork out of GitHub Actions variables.
- Retain the coverage record from the run summary with the project’s
  contribution records before the run expires. Verify any additional
  authors, ownership disputes and third-party terms separately. The workflow
  verifies what a GitHub account posted. It cannot verify legal authority.
- Run `node --test .github/cla/verify.test.mjs` to test the matching rules.
