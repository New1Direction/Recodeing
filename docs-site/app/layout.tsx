import { RootProvider } from 'fumadocs-ui/provider/next';
import './global.css';
import type { Metadata } from 'next';

export const metadata: Metadata = {
  title: { default: 'Recodeing — The Field Guide', template: '%s | Recodeing' },
  description: 'A practical guide to Recodeing, its coding swarm, and durable workspaces.',
};

export default function Layout({ children }: LayoutProps<'/'>) {
  const searchApi = `${process.env.NEXT_PUBLIC_DOCS_BASE_PATH || ''}/api/search`;
  return (
    <html lang="en" suppressHydrationWarning>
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
