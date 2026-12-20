import { RootProvider } from 'fumadocs-ui/provider/next';
import './global.css';
import type { Metadata } from 'next';

const basePath = process.env.NEXT_PUBLIC_DOCS_BASE_PATH || '';

export const metadata: Metadata = {
  title: { default: 'Recodeing Docs — The frontier coding agent you actually own', template: '%s | Recodeing Docs' },
  description:
    'Documentation for Recodeing: 2-minute quickstart, Claude/ChatGPT/Gemini plans, App Studio, Cloud Orbs, multiplayer rooms, QR phone pairing, and CLI reference.',
  icons: {
    icon: `${basePath}/orb.png`,
  },
};

export default function Layout({ children }: LayoutProps<'/'>) {
  const searchApi = `${basePath}/api/search`;
  const fontCss = `@font-face{font-family:"Space Grotesk";src:url("${basePath}/space-grotesk.woff2") format("woff2");font-weight:300 700;font-style:normal;font-display:swap;}`;
  return (
    <html lang="en" suppressHydrationWarning>
      <head>
        <style dangerouslySetInnerHTML={{ __html: fontCss }} />
      </head>
      <body className="flex flex-col min-h-screen">
        <RootProvider
          theme={{ defaultTheme: 'dark', enableSystem: false }}
          search={{ options: { type: 'static', api: searchApi } }}
        >
          {children}
        </RootProvider>
      </body>
    </html>
  );
}
