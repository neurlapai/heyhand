// Numeric GitHub user IDs survive renames. A commit's claimed author alone
// cannot establish company ownership on a pull request opened by someone else.
const companyOwner = 22178197; // @ralmalki

export function statements(cla) {
  const lines = [...cla.matchAll(/^> (I .+)$/gm)].map((match) => match[1]);
  if (lines.length !== 2 || !lines[1].includes("[@username]")) {
    throw new Error("Check the acceptance statements in CLA.md");
  }
  return { individual: lines[0], organization: lines[1] };
}

export function verify(pr, commits, comments, terms, organizations) {
  const users = new Map();
  const problems = new Set();
  const add = (user) => {
    if (!user?.databaseId || !user.login) {
      problems.add(
        "An author is missing a linked GitHub account. Link the commit email and recheck.",
      );
    } else {
      users.set(user.databaseId, user.login);
    }
  };
  add({ databaseId: pr.user.id, login: pr.user.login });
  if (!commits.length) throw new Error("No PR commits returned");
  for (const { commit } of commits) {
    const authors = commit.authors;
    if (!authors.nodes.length || authors.pageInfo.hasNextPage) {
      problems.add(
        "Incomplete commit author list. Split the commit or check its authors.",
      );
    }
    for (const author of authors.nodes) add(author.user);
  }

  const signatures = comments.filter(
    (c) => c.author?.databaseId && !c.lastEditedAt && !c.isMinimized,
  );
  const records = [];
  for (const [id, login] of users) {
    if (
      id === companyOwner &&
      pr.user.id === id &&
      pr.head.repo?.id === pr.base.repo.id
    ) {
      records.push({ id, login, coverage: "Neurlap AI LLC internal" });
      continue;
    }
    const signed = signatures.find((c) => {
      const signer = c.author.databaseId;
      if (signer === id && c.body.trim() === terms.individual) return true;
      return Object.entries(organizations).some(([name, org]) => {
        if (!org.signers.includes(signer) || !org.contributors.includes(id))
          return false;
        const statement = terms.organization
          .replace("[full legal name of organization]", () => name)
          .replace("[@username]", "@" + login);
        return c.body.trim() === statement;
      });
    });
    if (signed) {
      records.push({
        id,
        login,
        coverage: "Signed",
        signer: signed.author.databaseId,
        text: signed.body.trim(),
        url: signed.url,
        signedAt: signed.createdAt,
      });
    } else {
      problems.add("Missing CLA acceptance for @" + login);
    }
  }
  return { records, problems: [...problems] };
}
