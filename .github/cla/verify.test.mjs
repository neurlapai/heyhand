import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { statements, verify } from "./verify.mjs";

const terms = statements(readFileSync("CLA.md", "utf8"));
const owner = { databaseId: 22178197, login: "ralmalki" };
const alex = { databaseId: 1, login: "alex" };
const sam = { databaseId: 2, login: "sam" };
const rep = { databaseId: 3, login: "rep" };
const commit = (...users) => ({
  commit: {
    authors: {
      nodes: users.map((user) => ({ user })),
      pageInfo: { hasNextPage: false },
    },
  },
});
const comment = (author, body = terms.individual) => ({
  author,
  body,
  createdAt: "2027-01-01",
  url: "https://example.org/comment",
});
function check(
  author,
  commits,
  comments = [],
  organizations = {},
  fork = false,
) {
  const pr = {
    user: { id: author.databaseId, login: author.login },
    base: { repo: { id: 9 } },
    head: { repo: { id: fork ? 10 : 9 } },
  };
  return verify(pr, commits, comments, terms, organizations);
}

test("only the owner opening an in-repo PR gets the company exemption", () => {
  assert.deepEqual(check(owner, [commit(owner)]).problems, []);
  assert.equal(check(owner, [commit(owner)], [], {}, true).problems.length, 1);
  assert.equal(
    check(alex, [commit(owner)], [comment(alex)]).problems.length,
    1,
  );
  assert.equal(check(owner, [commit(owner, sam)]).problems.length, 1);
});

test("the opener, commit authors and co-authors each need coverage", () => {
  const commits = [commit(alex), commit(alex, sam)];
  const partial = check(rep, commits, [comment(alex)]);
  assert.equal(partial.problems.length, 2);
  const all = check(rep, commits, [comment(rep), comment(alex), comment(sam)]);
  assert.deepEqual(all.problems, []);
  assert.equal(all.records.length, 3);
  assert.equal(all.records[2].signer, sam.databaseId);
  assert.equal(all.records[2].text, terms.individual);
});

test("deleted, edited, hidden, quoted, stale and impersonated signatures fail", () => {
  for (const comments of [
    [],
    [{ ...comment(alex), lastEditedAt: "2027-02-01" }],
    [{ ...comment(alex), isMinimized: true }],
    [comment(alex, "> " + terms.individual)],
    [comment(alex, terms.individual.replace("v1.0", "v0.9"))],
    [comment({ ...sam, login: "alex" })],
    [comment(null)],
  ]) {
    assert.equal(check(alex, [commit(alex)], comments).problems.length, 1);
  }
});

test("company acceptance checks organization, representative and covered account", () => {
  const orgs = { "Example LLC": { signers: [3], contributors: [1] } };
  const body = terms.organization
    .replace("[full legal name of organization]", "Example LLC")
    .replace("[@username]", "@alex");
  const verifyOrg = (signer, statement, policy = orgs) =>
    check(alex, [commit(alex)], [comment(signer, statement)], policy);
  assert.deepEqual(verifyOrg(rep, body).problems, []);
  assert.equal(verifyOrg(rep, body).records[0].signer, 3);
  assert.equal(verifyOrg(alex, body).problems.length, 1);
  assert.equal(verifyOrg(rep, body, {}).problems.length, 1);
  assert.equal(
    verifyOrg(rep, body.replace("@alex", "@sam")).problems.length,
    1,
  );
  assert.equal(
    verifyOrg(rep, body, { "Example LLC": { signers: [3], contributors: [2] } })
      .problems.length,
    1,
  );
});

test("unlinked and incomplete author lists cannot silently pass", () => {
  const truncated = commit(owner);
  truncated.commit.authors.pageInfo.hasNextPage = true;
  for (const change of [truncated, commit(), commit(owner, null)]) {
    assert.ok(check(owner, [change]).problems.length);
  }
  assert.throws(() => check(owner, []));
  assert.throws(() => statements("missing terms"));
});
