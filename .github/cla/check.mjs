import { execFileSync } from "node:child_process";
import { appendFileSync, readFileSync } from "node:fs";
import { verify, statements } from "./verify.mjs";

const {
  GITHUB_REPOSITORY: repo,
  GITHUB_RUN_ID: runId,
  PR_NUMBER: number,
  POLICY_SHA: revision,
  GITHUB_STEP_SUMMARY: summary,
} = process.env;
const [owner, name] = repo.split("/");
const root = "https://github.com/" + repo;
const url = root + "/actions/runs/" + runId;
const terms = statements(readFileSync("CLA.md", "utf8"));

function api(...args) {
  return JSON.parse(
    execFileSync("gh", ["api", ...args], {
      encoding: "utf8",
      maxBuffer: 32 * 1024 * 1024,
    }),
  );
}

// GitHub includes recognized Co-authored-by trailers in Commit.authors.
// Page through commits and comments independently, without executing PR input.
function pages(field, selection) {
  const query = `query($owner:String!, $name:String!, $number:Int!, $endCursor:String) {
    repository(owner:$owner, name:$name) {
      pullRequest(number:$number) {
        headRefOid
        ${field}(first:100, after:$endCursor) {
          totalCount
          pageInfo { hasNextPage endCursor }
          nodes { ${selection} }
        }
      }
    }
  }`;
  const result = api(
    "graphql",
    "--paginate",
    "--slurp",
    "-f",
    "query=" + query,
    "-f",
    "owner=" + owner,
    "-f",
    "name=" + name,
    "-F",
    "number=" + number,
  );
  if (!result.length) throw new Error("Missing " + field);
  const nodes = result.flatMap(({ data, errors }) => {
    const current = data?.repository?.pullRequest;
    if (errors || current?.headRefOid !== pr.head.sha)
      throw new Error("Incomplete or outdated PR data");
    return current[field].nodes;
  });
  if (nodes.length !== result[0].data.repository.pullRequest[field].totalCount)
    throw new Error("Incomplete " + field + " list");
  return nodes;
}

function status(state, description) {
  api(
    "repos/" + repo + "/statuses/" + pr.head.sha,
    "-f",
    "state=" + state,
    "-f",
    "context=Heyhand CLA",
    "-f",
    "description=" + description,
    "-f",
    "target_url=" + url,
  );
}

const pr = api("repos/" + repo + "/pulls/" + number);
if (pr.state !== "open" || pr.base.ref !== "dev") process.exit(0);
status("pending", "Checking contributor agreements");
try {
  const commits = pages(
    "commits",
    "commit { authors(first:100) { pageInfo { hasNextPage } nodes { user { databaseId login } } } }",
  );
  const comments = pages(
    "comments",
    "author { ... on User { databaseId } } body url createdAt lastEditedAt isMinimized",
  );
  const organizations = JSON.parse(process.env.CLA_ORGANIZATIONS || "{}");
  const { records, problems } = verify(
    pr,
    commits,
    comments,
    terms,
    organizations,
  );
  const link = root + "/blob/" + revision + "/CLA.md#6-acceptance";
  const lines = [
    "## Heyhand CLA · [PR #" + number + "](" + pr.html_url + ")",
    "Checked " + pr.head.sha + " against [the agreement](" + link + ").",
    ...problems.map((problem) => "- " + problem),
  ];
  if (problems.length) {
    lines.push(
      "",
      "Read the agreement. To sign for yourself, post this exact text in a new PR comment:",
      "",
      "    " + terms.individual,
      "",
      "For organization signatures, see the [contribution guide](" +
        root +
        "/blob/" +
        revision +
        "/CONTRIBUTING.md).",
    );
  }
  lines.push(
    "",
    "### Coverage record",
    "",
    "    " +
      JSON.stringify(
        { revision, pr: pr.html_url, head: pr.head.sha, records },
        null,
        2,
      ).replaceAll("\n", "\n    "),
  );
  appendFileSync(summary, lines.join("\n") + "\n");
  if (problems.length) {
    status(
      "failure",
      "Missing contributor agreement or identity. See Details for signing instructions.",
    );
    process.exitCode = 1;
  } else {
    status("success", "All identified contributors covered");
  }
} catch (error) {
  status("error", "Unable to verify the CLA. Re-run the check.");
  throw error;
}
