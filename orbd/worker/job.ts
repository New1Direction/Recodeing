// One job execution, in its own process group. Effects are confined to the
// staging directory for this exact (task, token); the supervisor promotes
// them only after a fenced commit.
import { appendFileSync, readFileSync, writeFileSync } from "node:fs";

const [claimedPath, staging] = process.argv.slice(2);
const job = JSON.parse(readFileSync(claimedPath, "utf8"));
const SPOOL = process.env.SPOOL ?? "/spool";
const boot = process.env.WORKER_BOOT;

// Execution ledger: one line per started execution. Tests count these to
// prove no duplicate execution.
appendFileSync(`${SPOOL}/ledger/executions.log`, `${job.task_id} ${job.fence_token} ${boot} ${Date.now()}\n`);

if (job.payload?.agent_tool) {
  // Agent tool call: result (and any intent/diff files) go to staging.
  const { runAgentTool } = await import("./agent_tools.ts");
  const result = await runAgentTool(job.payload.agent_tool, staging);
  writeFileSync(`${staging}/result.json`, JSON.stringify(result));
  process.exit(0);
}

for (const step of job.payload?.steps ?? []) {
  switch (step.op) {
    case "write":
      writeFileSync(`${staging}/${step.name}`, step.content);
      appendFileSync(`${SPOOL}/ledger/effects.log`, `${job.task_id} ${job.fence_token} write ${step.name}\n`);
      break;
    case "sleep":
      await Bun.sleep(step.ms);
      break;
    case "ignore_sigterm":
      process.on("SIGTERM", () => {});
      break;
    case "spin":
      // Burns CPU and never yields: only a kill can stop it.
      while (true) {}
    case "exit":
      process.exit(step.code);
    case "crash_worker":
      process.exit(86);
    default:
      console.error(`unknown op ${step.op}`);
      process.exit(2);
  }
}
console.log(`task ${job.task_id} done`);
