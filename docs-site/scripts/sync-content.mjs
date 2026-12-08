import { cp, mkdir, readFile, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

// The repository's Markdown is the source of truth. These generated files are
// ignored by Git and recreated before the site is built or started.
const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const guides = path.resolve(root, '../docs');
const content = path.join(root, 'content/docs');
const publicDir = path.join(root, 'public');

const pages = [
  ['README.md', 'index', 'Documentation', 'A map of the guides, visuals, and reference.'],
  ['V1_RELEASE.md', 'v1-release', 'Recodeing v1.0 Release Notes', 'What shipped in Recodeing v1.0.0, how to upgrade, and known limits.'],
  ['TRY_IT.md', 'try-it', 'Try it in five minutes', 'Install Recodeing, look around offline, and connect your first model.'],
  ['EXPLAINED.md', 'explained', 'Recodeing, explained', 'A plain-English guide to the coding team and its workspaces.'],
  ['PRODUCT_DIRECTION.md', 'product-direction', 'Product direction', 'The everyday experience for beginners and developers, and how to measure it.'],
  ['OVERVIEW.md', 'overview', 'Recodeing and its swarm', 'The idea, the workflow, and what is built today.'],
  ['GETTING_STARTED.md', 'getting-started', 'Getting started', 'Build Recodeing and try a scripted dashboard or swarm without an AI account.'],
  ['SWARM_GUIDE.md', 'swarm-guide', 'Swarms & orchestration', 'Interactive Multi-Agent Swarms (/swarm) and CLI proposal pipelines (--swarm).'],
  ['DASHBOARD.md', 'dashboard', 'Live dashboard and editors', 'Run a local live session, Mac app, or start it from VS Code or Neovim.'],
  ['BOTS.md', 'bots', 'Bots', 'Persistent coding agents that watch a project and queue verified PRs.'],
  ['PRESSINGS.md', 'pressings', 'Pressings', 'Pages agents publish locally, with every version kept in an embedded gallery.'],
  ['IMORB.md', 'workspaces', 'Durable workspaces and goals', 'Use Recodeing workspaces for a budgeted swarm goal.'],
  ['MCP_GUIDE.md', 'mcp-guide', 'Connect tools with MCP', 'Review, start, and use a selected MCP server.'],
  ['ACP.md', 'acp', 'ACP agent (Zed & T3 Code)', 'Run Recodeing as an ACP coding agent inside compatible editors.'],
  ['CLAUDE_AGENT.md', 'claude-agent', 'Use a Claude plan', 'Connect Recodeing through an existing Claude Code subscription.'],
  ['GEMINI_AGENT.md', 'gemini-agent', 'Use a Gemini plan', 'Connect Recodeing through your local Gemini CLI Google sign-in.'],
  ['CHATGPT_PLAN.md', 'chatgpt-plan', 'Use a ChatGPT plan', 'Sign in with a ChatGPT account instead of pasting an OpenAI API key.'],
  ['MATERIALS.md', 'materials', 'Looks and materials', 'Customize presets, glass surfaces, button styles, and hover effects.'],
  ['WALLPAPERS.md', 'wallpapers', 'Live wallpapers', 'Configure or author any of the 24 live dashboard wallpapers.'],
  ['THEMES_AND_MODS.md', 'themes-and-mods', 'Themes and mods', 'Create custom color themes and page style modifications.'],
  ['MONITOR.md', 'monitor', 'Monitor, Worktrees & Omarchy', 'Track live spend, cache hit rate, Waybar output, and worktree pruning.'],
  ['AGENT_TUI.md', 'agent-tui', 'QA TUI & mcp serve', 'Split-screen Markdown QA checklist TUI and headless browser/app MCP engine.'],
  ['HARNESS.md', 'harness', 'Harness hygiene & config sync', 'Output truncation caps, log pruning, and Git config synchronization.'],
  ['MEMORY_AND_VAULT.md', 'memory-and-vault', 'Memory, receipts & Trace Vault', 'Local Markdown memory, RL receipts, compaction, and redacted dataset archives.'],
  ['UPHILL.md', 'uphill', 'Uphill and Climb', 'Benchmark footprint, speed, and correctness targets directly inside Recodeing.'],
  ['SAFETY.md', 'safety', 'Safety and boundaries', 'Understand permissions, copies, model providers, and checks.'],
  ['FAQ.md', 'faq', 'Frequently asked questions', 'Plain answers to common questions.'],
  ['REFERENCE.md', 'reference', 'CLI reference', 'Commands, configuration, workflows, and limits.'],
  ['ARCHITECTURE.md', 'architecture', 'Architecture', 'How the Rust, C, and C++ layers fit together.'],
  ['TOOLS.md', 'tools', 'Tool contracts', 'The tools and their current contracts.'],
  ['KERNEL.md', 'kernel', 'The decision kernel', 'Verified rules and proofs behind Recodeing gates and handoffs.'],
  ['NAMES.md', 'names', 'Names and status', 'A map of implemented, partial, and planned features.'],
  ['COMPETITIVE_GAPS.md', 'competitive-gaps', 'Competitive roadmap', 'Evidence-backed gaps and milestones for Recodeing.'],
  ['REMOTE_EXECUTION.md', 'remote-execution', 'Remote execution', 'Research and open questions for future remote workers.'],
  ['MERGE_NOTES.md', 'merge-notes', 'Combined project notes', 'The runtime import, shared workspace, and legacy boundaries.'],
  ['RELEASING.md', 'releasing', 'Releasing Recodeing', 'Tagging releases, building macOS/Linux archives, signing, and Homebrew updates.'],
  ['CONTRIBUTING.md', 'contributing', 'Contributing', 'Work on the code and documentation.'],
  ['LAUNCH_CHECKLIST.md', 'launch-checklist', 'Public launch checklist', 'Review distribution, testing, and communication before a public launch.'],
];
const routes = new Map(pages.map(([file, slug]) => [file, slug === 'index' ? '/docs' : `/docs/${slug}`]));
const repository = 'https://github.com/New1Direction/Recodeing/blob/main';

function targetFor(target) {
  const [filename, fragment] = target.split('#', 2);
  let result;
  if (filename === '../README.md') result = fragment ? '/docs/reference' : '/';
  else if (
    filename === '../AGENTS.md' ||
    filename === '../SECURITY.md' ||
    filename === '../CHANGELOG.md' ||
    filename === '../RESULTS.md' ||
    filename === '../RESULTS_V2.md' ||
    filename === '../install.sh' ||
    filename === '../LICENSE-APACHE' ||
    filename === '../LICENSE-MIT'
  ) {
    result = `${repository}/${filename.slice(3)}`;
  } else if (filename.startsWith('../integrations/') || filename.startsWith('../packaging/')) {
    result = `https://github.com/New1Direction/Recodeing/tree/main/${filename.slice(3)}`;
  } else if (filename.startsWith('../orbd/') || filename.startsWith('../examples/')) result = `${repository}/${filename.slice(3)}`;
  else if (filename === 'explorer.html') result = '/field-guide.html';
  else if (filename === 'assets/README.md') result = `${repository}/docs/assets/README.md`;
  else if (filename.startsWith('assets/')) result = `/${filename}`;
  else if (routes.has(filename)) result = routes.get(filename);
  else return target;
  return result + (fragment ? `#${fragment}` : '');
}

await mkdir(content, { recursive: true });
await mkdir(publicDir, { recursive: true });
const publicDocsDir = path.join(publicDir, 'docs');
await mkdir(publicDocsDir, { recursive: true });

for (const [file, slug, title, description] of pages) {
  let body = await readFile(path.join(guides, file), 'utf8');
  body = body.replace(/^# [^\n]+\n+/, '');
  body = body.replace(/\]\(([^\s)]+)([^)]*)\)/g, (_, target, suffix) => `](${targetFor(target)}${suffix})`);
  // GitHub renders Mermaid fences itself. Use the matching accessible SVG in
  // the Fumadocs site, where fenced Mermaid otherwise appears as source text.
  if (file === 'OVERVIEW.md') {
    body = body
      .replace(
        /```mermaid\nflowchart LR\n[\s\S]*?```/,
        '![1-click Opus 5.5 + Gemini 4 Neon orchestration, sandbox gate execution, and automatic Second Ear diff audit.](/assets/sota-orchestration.svg)',
      )
      .replace(
        /```mermaid\nflowchart TD\n\s+task\["Your coding task"\][\s\S]*?```/,
        '![A task moves from two read-only investigators to a builder, an optional check, a reviewer, and your decision.](/assets/swarm-flow.svg)',
      );
  }
  const frontmatter = `---\ntitle: ${JSON.stringify(title)}\ndescription: ${JSON.stringify(description)}\n---\n\n`;
  const docContent = frontmatter + body;
  await writeFile(path.join(content, `${slug}.md`), docContent);

  const rawText = `# ${title}\n\n${description}\n\n${body}`;
  if (slug === 'index') {
    await writeFile(path.join(publicDir, 'docs.md'), rawText);
    await writeFile(path.join(publicDir, 'docs.txt'), rawText);
  } else {
    await writeFile(path.join(publicDocsDir, `${slug}.md`), rawText);
    await writeFile(path.join(publicDocsDir, `${slug}.txt`), rawText);
  }
}

await cp(path.join(guides, 'assets'), path.join(publicDir, 'assets'), { recursive: true });
let fieldGuide = await readFile(path.join(guides, 'explorer.html'), 'utf8');
fieldGuide = fieldGuide.replace(/href="([^"]+)"/g, (_, target) => `href="${targetFor(target)}"`);
await writeFile(path.join(publicDir, 'field-guide.html'), fieldGuide);
console.log(`Synced ${pages.length} guides, the interactive field guide, and their artwork.`);
