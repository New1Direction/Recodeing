import Link from 'next/link';

const paths = [
  { number: '01', title: 'What is in v1.0', description: 'See what shipped in Recodeing v1.0.0 — Swarms, receipts, updater, and Mac app.', href: '/docs/v1-release', label: 'Read v1.0 release notes' },
  { number: '02', title: 'Try it in five minutes', description: 'Install the CLI & Mac app, explore offline demos, and connect your first model.', href: '/docs/try-it', label: 'Start quickstart' },
  { number: '03', title: 'Interactive Swarms', description: 'Coordinate parallel agents on a live @mention board with isolated Git worktrees.', href: '/docs/swarm-guide', label: 'Explore Swarms' },
  { number: '04', title: 'Know the boundaries', description: 'Understand OS sandboxing, permission gates, redaction, and update checks.', href: '/docs/safety', label: 'Read the safety guide' },
];

function Arrow() {
  return <svg aria-hidden="true" className="arrow-icon" viewBox="0 0 16 16" fill="none"><path d="M3 13 13 3M5 3h8v8" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" /></svg>;
}

export default function HomePage() {
  return (
    <main className="landing">
      <div className="landing-dark">
        <header className="landing-nav landing-wrap">
          <Link className="landing-brand" href="/" aria-label="Recodeing home"><span className="brand-icon" aria-hidden="true"><Arrow /></span> RECODEING</Link>
          <nav aria-label="Main navigation" className="landing-navlinks">
            <Link href="/docs">Documentation</Link>
            <a href="/field-guide.html">Interactive guide</a>
            <a href="https://github.com/New1Direction/Recodeing">GitHub <Arrow /></a>
          </nav>
        </header>

        <section className="landing-hero landing-wrap" aria-labelledby="hero-title">
          <div className="hero-content">
            <p className="eyebrow"><span className="accent-dot">●</span> THE RECODEING FIELD GUIDE <span className="eyebrow-sep">/</span> 01</p>
            <h1 id="hero-title">A coding team,<br /><em>room to work.</em></h1>
            <p className="hero-description">Recodeing gives your coding team a place to work. Explore a task, follow the work, and inspect the result.</p>
            <div className="hero-actions">
              <Link className="primary-action" href="/docs/getting-started">Start building <Arrow /></Link>
              <a className="secondary-action" href="/field-guide.html">Explore the workflow <span aria-hidden="true">→</span></a>
            </div>
          </div>
          <figure className="hero-art">
            <img src="/assets/orb-swarm-hero.png" alt="A team of floating robots gathers around a luminous glass workspace." />
            <figcaption><span>ONE TASK / MULTIPLE PERSPECTIVES</span><span>CONCEPT ART / NOT A PRODUCT SCREEN</span></figcaption>
          </figure>
        </section>

        <div className="landing-wrap hero-facts" aria-label="The swarm at a glance">
          <div><strong>02</strong><span>Read-only investigators</span></div>
          <div><strong>01</strong><span>Builder&apos;s work copy</span></div>
          <div><strong>You</strong><span>Review and decide</span></div>
          <div className="fact-note">LOCAL WORKFLOW<br />v1.0.0 RELEASE <Arrow /></div>
        </div>
      </div>

      <section className="landing-paper" aria-labelledby="start-title">
        <div className="landing-wrap section-space">
          <div className="landing-section-heading">
            <p className="section-id">01 / THE DOCUMENTATION</p>
            <div><h2 id="start-title">Get to know<br />the system<span className="blue-dot">.</span></h2><p>Start with the big picture, try a demo, or go straight to the details. Pick the path that works for you.</p></div>
          </div>
          <div className="path-grid">
            {paths.map((item) => <Link className="path-card" href={item.href} key={item.number}>
              <span className="path-number">{item.number} /</span><span className="path-arrow" aria-hidden="true"><Arrow /></span>
              <div><h3>{item.title}</h3><p>{item.description}</p><span className="path-link">{item.label} <span aria-hidden="true">→</span></span></div>
            </Link>)}
          </div>
        </div>
      </section>

      <section className="landing-diagram" aria-labelledby="flow-title">
        <div className="landing-wrap section-space">
          <div className="landing-section-heading">
            <p className="section-id">02 / FOLLOW THE FLOW</p>
            <div><h2 id="flow-title">Many perspectives.<br /><em>One clear handoff.</em></h2><p>Two investigators start together. A builder works in a separate copy. A reviewer looks at the proposal, and you decide what to do next.</p></div>
          </div>
          <figure className="flow-art"><img src="/assets/orb-workflow.svg" alt="A task branches to two read-only investigators, then goes to a builder, an optional check, a reviewer, and your decision." /><figcaption>THE LOCAL SWARM / AN OPTIONAL CHECK RUNS ONLY WHEN REQUESTED</figcaption></figure>
          <div className="diagram-foot"><span>The copies are filtered and are not an operating-system sandbox.</span><a href="/assets/orb-workflow.svg">View full diagram <span aria-hidden="true">→</span></a><Link href="/docs/swarm-guide">Follow a swarm task <span aria-hidden="true">→</span></Link></div>
        </div>
      </section>

      <section className="landing-blue" aria-labelledby="play-title">
        <div className="landing-wrap play-inner"><div><p className="section-id">03 / THE INTERACTIVE GUIDE</p><h2 id="play-title">See the work<br />take shape<span>.</span></h2><p>Step through the workflow, switch optional features on and off, and explore the boundaries. This is a simulation, not a live agent session.</p><a className="play-action" href="/field-guide.html">Open the interactive guide <Arrow /></a></div><div className="play-graphic" aria-hidden="true"><img src="/assets/orb-workspace.png" alt="" /><small>FIELD GUIDE / CONCEPT ART</small></div></div>
      </section>
      <footer className="landing-footer"><div className="landing-wrap"><span>RECODEING / DOCUMENTATION</span><div><Link href="/docs">DOCUMENTATION</Link><a href="https://github.com/New1Direction/Recodeing">GITHUB <Arrow /></a></div><span>BUILT TO BE UNDERSTOOD.</span></div></footer>
    </main>
  );
}
