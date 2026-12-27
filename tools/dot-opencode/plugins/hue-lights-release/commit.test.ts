import assert from "node:assert/strict";
import {
  mkdirSync,
  mkdtempSync,
  readFileSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { test } from "bun:test";

import { planCommit } from "./commit.ts";
import { commitOutcome } from "./outcome.ts";
import {
  pollJob,
  readJobResult,
  startJob,
} from "./runner.ts";

const base = mkdtempSync(path.join(tmpdir(), "hue-lights-commit-"));
process.env.XDG_STATE_HOME = path.join(base, "state");

const fakeGitDir = path.join(base, "bin");
mkdirSync(fakeGitDir, { recursive: true });
const fakeGit = path.join(fakeGitDir, "git");
writeFileSync(
  fakeGit,
  `#!/bin/sh
state="$FAKE_GIT_STATE"
printf '%s\\n' "$*" >> "$state/calls"
case "$1" in
  status)
    if [ -f "$state/clean" ]; then exit 0; fi
    printf ' M file.txt\\n'
    ;;
  symbolic-ref)
    if [ -f "$state/detached" ]; then echo "not on a branch" >&2; exit 128; fi
    if [ -f "$state/branch" ]; then cat "$state/branch"; fi
    ;;
  remote)
    if [ -f "$state/remotes" ]; then cat "$state/remotes"; fi
    ;;
  rev-parse)
    if [ -f "$state/hash" ]; then cat "$state/hash"; fi
    ;;
  push)
    if [ -f "$state/fail-remote" ] && [ "$2" = "$(cat "$state/fail-remote")" ]; then
      echo "rejected by hook" >&2
      exit 1
    fi
    printf 'pushed %s %s\\n' "$2" "$3"
    ;;
esac
exit 0
`,
  { mode: 0o755 },
);
process.env.PATH = `${fakeGitDir}${path.delimiter}${process.env.PATH ?? ""}`;

function stateDir(
  label: string,
  files: Record<string, string> = {},
): string {
  const dir = path.join(base, label);
  mkdirSync(dir, { recursive: true });
  for (const [name, content] of Object.entries(files)) {
    writeFileSync(path.join(dir, name), content);
  }
  return dir;
}

function setupGitState(label: string, files: Record<string, string> = {}): {
  root: string;
  state: string;
} {
  const root = path.join(base, `${label}-root`);
  mkdirSync(root, { recursive: true });
  const state = stateDir(label, {
    branch: "main\n",
    remotes: "github\norigin\n",
    hash: `${"a".repeat(40)}\n`,
    ...files,
  });
  process.env.FAKE_GIT_STATE = state;
  return { root, state };
}

async function waitForDone(jobDir: string, timeoutMs = 10000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    const snapshot = pollJob(jobDir);
    if (snapshot.done && snapshot.result) return snapshot.result;
    await new Promise((resolve) => setTimeout(resolve, 25));
  }
  throw new Error(`timed out waiting for ${jobDir}`);
}

test("planCommit and durable execution commit and push to every remote", async () => {
  const { root, state } = setupGitState("commit-ok");
  assert.throws(() => planCommit(root, "   "), /message must not be empty/);

  const plan = planCommit(root, "second commit");
  assert.equal(plan.branch, "main");
  assert.deepEqual(plan.remotes, ["github", "origin"]);
  assert.deepEqual(
    plan.steps.map((step) => step.key),
    ["add", "commit", "commit-hash", "push:github", "push:origin"],
  );
  const pushSteps = plan.steps.filter((step) => step.key.startsWith("push:"));
  for (const step of pushSteps) {
    assert.deepEqual(step.args, ["push", step.args[1], "HEAD:main"]);
    assert.ok(!step.args.includes("--force"));
    assert.equal(step.allowFailure, true);
  }

  const data = startJob({
    tool: "test_commit",
    root,
    callId: "commit-1",
    steps: plan.steps,
  });
  const result = await waitForDone(data.jobDir);
  const outcome = commitOutcome(result);
  assert.equal(outcome.ok, true, outcome.errorMessage);
  assert.equal(outcome.hash, "a".repeat(40));
  assert.equal(outcome.branch, "main");
  assert.deepEqual(
    outcome.remotes.map((remote) => remote.remote),
    ["github", "origin"],
  );
  assert.ok(outcome.remotes.every((remote) => remote.ok));
  assert.match(outcome.content, /pushed to github, origin/);
  assert.equal(readJobResult(data.jobDir)?.status, "succeeded");

  const calls = readFileSync(path.join(state, "calls"), "utf8");
  for (const expected of [
    "status --porcelain",
    "symbolic-ref --quiet --short HEAD",
    "remote",
    "add -A",
    "commit -m second commit",
    "rev-parse HEAD",
    "push github HEAD:main",
    "push origin HEAD:main",
  ]) {
    assert.ok(calls.includes(`${expected}\n`), `missing call: ${expected}`);
  }
});

test("planCommit rejects a clean tree", () => {
  const { root } = setupGitState("clean", { clean: "" });
  assert.throws(() => planCommit(root, "clean"), /working tree is clean/);
});

test("planCommit rejects a repository without remotes", () => {
  const { root } = setupGitState("no-remotes", { remotes: "" });
  assert.throws(() => planCommit(root, "second"), /no configured git remotes/);
});

test("planCommit rejects detached HEAD", () => {
  const { root } = setupGitState("detached", { detached: "" });
  assert.throws(() => planCommit(root, "second"), /detached HEAD/);
});

test("planCommit pushes the checked-out branch instead of hardcoding main", () => {
  const { root } = setupGitState("feature", { branch: "feature/release\n" });
  const plan = planCommit(root, "feature commit");
  assert.equal(plan.branch, "feature/release");
  const push = plan.steps.find((step) => step.key === "push:origin");
  assert.deepEqual(push?.args, ["push", "origin", "HEAD:feature/release"]);
});

test("commitOutcome reports a failed remote push with the commit hash", async () => {
  const { root } = setupGitState("push-fail", { "fail-remote": "github\n" });
  const plan = planCommit(root, "second commit");
  const data = startJob({
    tool: "test_commit",
    root,
    callId: "commit-fail-1",
    steps: plan.steps,
  });
  const result = await waitForDone(data.jobDir);
  const outcome = commitOutcome(result);
  assert.equal(outcome.ok, false);
  assert.equal(outcome.hash, "a".repeat(40));
  assert.match(
    outcome.errorMessage,
    /push to github failed \(exit 1\): rejected by hook/,
  );
  assert.match(outcome.errorMessage, /pushed to: origin/);
  assert.deepEqual(outcome.remotes, [
    { remote: "github", ok: false, exitCode: 1 },
    { remote: "origin", ok: true, exitCode: 0 },
  ]);
});
