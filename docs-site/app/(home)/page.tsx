import Link from 'next/link';

const basePath = process.env.NEXT_PUBLIC_DOCS_BASE_PATH || '';

const sections = [
  {
    kicker: '01 · Start Here',
    title: 'Install & Connect in 2 Minutes',
    description:
      'Install the Rust CLI and native macOS app in one line, then connect your existing Claude, ChatGPT, or Gemini plan—or any API key or local model.',
    links: [
      { label: 'Quickstart →', href: '/docs/try-it' },
      { label: 'Claude Plan', href: '/docs/claude-agent' },
      { label: 'ChatGPT Plan', href: '/docs/chatgpt-plan' },
      { label: 'Gemini Plan', href: '/docs/gemini-agent' },
    ],
  },
  {
    kicker: '02 · Visual App Builder',
    title: 'App Studio & Built-In Full-Stack DB',
    description:
      'Scaffold zero-repo web apps with live split preview, Tap-to-Edit DOM targeting, /recode-app-sdk.js JSON/KV/SSE storage, and closed-loop runtime auto-fix.',
    links: [
      { label: 'App Studio Guide →', href: '/docs/studio-and-cloud' },
      { label: 'Mac App & Dashboard', href: '/docs/dashboard' },
      { label: 'Looks & Themes', href: '/docs/materials' },
    ],
  },
  {
    kicker: '03 · Remote & Multiplayer',
    title: 'Remote agents, Multiplayer & QR Phone',
    description:
      'Teleport dirty working trees to remote agents on Fly.io, an SSH Docker host, or a local worktree, collaborate in live rooms, and pair iPhone or Android in 2 seconds via QR.',
    links: [
      { label: 'Remote agents & Phone →', href: '/docs/studio-and-cloud#3-remote-agents-dirty-tree-teleport--webhooks' },
      { label: 'Self-Hosted Cloud VM', href: '/docs/cloud' },
      { label: 'Background Bots', href: '/docs/bots' },
    ],
  },
  {
    kicker: '04 · Engineering & Proofs',
    title: 'CLI, Swarms, Sandbox & Benchmarks',
    description:
      'Run multi-agent /swarm worktrees inside macOS Seatbelt or Linux confinement with Kani-proven USD spend caps, PR proof receipts, and -67.5% spend benchmarks.',
    links: [
      { label: 'CLI Reference →', href: '/docs/reference' },
      { label: 'Swarms', href: '/docs/swarm-guide' },
      { label: 'Safety & Sandbox', href: '/docs/safety' },
      { label: 'Benchmarks', href: '/docs/benchmarks' },
    ],
  },
];

const quickTopics = [
  { title: 'All Guides Index', detail: 'Complete map of every guide & limit', href: '/docs' },
  { title: 'Zed & Editor ACP', detail: 'Use Recodeing inside Zed, VS Code & Neovim', href: '/docs/acp' },
  { title: 'MCP Tool Servers', detail: 'Inspect, trust, and connect MCP tools', href: '/docs/mcp-guide' },
  { title: 'Team Governance', detail: 'Git-native spend caps & recode proof PRs', href: '/docs/team-and-proof' },
  { title: 'Instant Sandbox', detail: 'Wasm Alpine & Debian VMs without Docker', href: '/docs/sandbox' },
  { title: 'Unplugged Mode', detail: 'Minimal shell + meter mode (--unplugged)', href: '/docs/unplugged' },
  { title: 'Architecture & Kernel', detail: 'Rust crates & Kani-proven decision rules', href: '/docs/architecture' },
  { title: 'FAQ', detail: 'Plain answers on plans, models & privacy', href: '/docs/faq' },
];

export default function HomePage() {
  return (
    <main className="portal">
      <header className="portal-header">
        <div className="portal-wrap portal-nav">
          <Link className="portal-brand" href="/">
            <img src={`${basePath}/orb.png`} alt="" width={28} height={28} />
            <span>Recodeing</span>
            <span className="portal-badge">Docs</span>
          </Link>
          <nav className="portal-navlinks" aria-label="Documentation">
            <Link href="/docs">Guides</Link>
            <Link href="/docs/try-it">Quickstart</Link>
            <Link href="/docs/studio-and-cloud">Studio &amp; Cloud</Link>
            <Link href="/docs/reference">CLI Reference</Link>
            <a href="https://new1direction.github.io/Recodeing/app/">Browser App</a>
            <a href="https://github.com/New1Direction/Recodeing">GitHub</a>
          </nav>
        </div>
      </header>

      <section className="portal-hero" aria-labelledby="hero-title">
        <div className="portal-wrap">
          <p className="portal-eyebrow">
            <span className="portal-dot" aria-hidden="true" />
            Recodeing Documentation
          </p>
          <h1 id="hero-title">A coding agent you can leave running.</h1>
          <p className="portal-lead">
            Give it a task and walk away. Its commands run in your operating system&apos;s sandbox
            with the network off, it can&apos;t push to your remote, and a spend ceiling you set
            holds. Use the Claude, ChatGPT or Gemini plan you already pay for, an API key, or a
            local model.
          </p>

          <div className="portal-actions">
            <Link className="portal-btn-primary" href="/docs/try-it">
              Quickstart →
            </Link>
            <Link className="portal-btn-secondary" href="/docs">
              Browse All Guides
            </Link>
            <Link className="portal-btn-secondary" href="/docs/studio-and-cloud">
              App Studio, Cloud &amp; Phone
            </Link>
          </div>

          <div className="portal-install" aria-label="Install command">
            <div className="portal-install-label">
              <span>macOS &amp; Linux · CLI + Native Mac App</span>
              <span>MIT / Apache-2.0</span>
            </div>
            <code>curl -fsSL https://raw.githubusercontent.com/New1Direction/Recodeing/main/install.sh | sh</code>
          </div>
        </div>
      </section>

      <section className="portal-section" aria-labelledby="paths-title">
        <div className="portal-wrap">
          <div className="portal-section-head">
            <h2 id="paths-title">Choose where to start</h2>
            <p>Four focused tracks covering setup, visual app building, remote execution, and CLI depth.</p>
          </div>

          <div className="portal-grid-4">
            {sections.map((section) => (
              <article className="portal-card" key={section.kicker}>
                <div>
                  <span className="portal-card-kicker">{section.kicker}</span>
                  <h3>{section.title}</h3>
                  <p>{section.description}</p>
                </div>
                <div className="portal-card-links">
                  {section.links.map((item) => (
                    <Link className="portal-pill" href={item.href} key={item.href}>
                      {item.label}
                    </Link>
                  ))}
                </div>
              </article>
            ))}
          </div>
        </div>
      </section>

      <section className="portal-section" aria-labelledby="topics-title">
        <div className="portal-wrap">
          <div className="portal-section-head">
            <h2 id="topics-title">Direct reference</h2>
            <p>Jump straight to a specific integration, runtime contract, or command manual.</p>
          </div>

          <div className="portal-topics">
            {quickTopics.map((topic) => (
              <Link className="portal-topic" href={topic.href} key={topic.href}>
                <strong>{topic.title}</strong>
                <span>{topic.detail}</span>
              </Link>
            ))}
          </div>
        </div>
      </section>

      <section className="portal-section" aria-labelledby="flow-title">
        <div className="portal-wrap">
          <div className="portal-section-head">
            <h2 id="flow-title">Studio, remote agents, and OS-sandboxed execution</h2>
            <p>One local Rust core powering App Studio, teleportation to remote agents, QR Phone Pairing, and auditable receipts.</p>
          </div>

          <figure className="portal-visual">
            <img
              src={`${basePath}/assets/studio-and-cloud.svg`}
              alt="Recodeing v1.9 architecture connecting App Studio and RecodeDB to the OS-sandboxed Rust core, remote agents, Multiplayer Rooms, and 2-Second QR Phone Pairing."
            />
            <figcaption>
              <span>0 LAN ports open by default — every tool step runs through the permission gate, spend fuse, and receipt log.</span>
              <span>
                <Link href="/docs/studio-and-cloud">Studio &amp; Cloud guide →</Link>
                {' · '}
                <Link href="/docs/safety">Safety &amp; boundaries →</Link>
                {' · '}
                <a href={`${basePath}/field-guide.html`}>Interactive simulator →</a>
              </span>
            </figcaption>
          </figure>
        </div>
      </section>

      <footer className="portal-footer">
        <div className="portal-wrap portal-footer-inner">
          <span>Recodeing Documentation · MIT or Apache-2.0</span>
          <div className="portal-footer-links">
            <a href="https://new1direction.github.io/Recodeing/">Main Website</a>
            <a href="https://new1direction.github.io/Recodeing/app/">Browser Studio</a>
            <Link href="/docs">All Guides</Link>
            <a href="https://github.com/New1Direction/Recodeing/releases">Releases</a>
            <a href="https://github.com/New1Direction/Recodeing">GitHub</a>
          </div>
        </div>
      </footer>
    </main>
  );
}
