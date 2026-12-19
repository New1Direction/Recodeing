import type { BaseLayoutProps } from 'fumadocs-ui/layouts/shared';
import { appName, gitConfig } from './shared';

const basePath = process.env.NEXT_PUBLIC_DOCS_BASE_PATH || '';

export function baseOptions(): BaseLayoutProps {
  return {
    nav: {
      title: (
        <span className="inline-flex items-center gap-2.5 font-semibold tracking-tight">
          <img
            src={`${basePath}/orb.png`}
            alt=""
            width={24}
            height={24}
            className="rounded-full"
          />
          <span>{appName}</span>
          <span className="rounded-full border border-white/15 bg-white/5 px-2 py-0.5 text-[11px] font-medium text-[#a5b4fc]">
            Docs
          </span>
        </span>
      ),
    },
    links: [
      { text: 'Quickstart', url: '/docs/try-it' },
      { text: 'Studio & Cloud', url: '/docs/studio-and-cloud' },
      { text: 'CLI Reference', url: '/docs/reference' },
      { text: 'Benchmarks', url: '/docs/benchmarks' },
      {
        text: 'Browser App',
        url: 'https://new1direction.github.io/Recodeing/app/',
        external: true,
      },
    ],
    githubUrl: `https://github.com/${gitConfig.user}/${gitConfig.repo}`,
  };
}
