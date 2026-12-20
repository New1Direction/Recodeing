import defaultMdxComponents from 'fumadocs-ui/mdx';
import type { MDXComponents } from 'mdx/types';
import type { ComponentPropsWithoutRef, ElementType } from 'react';

const basePath = process.env.NEXT_PUBLIC_DOCS_BASE_PATH || '';

function withBasePath(url: string): string {
  if (!basePath || !url.startsWith('/') || url.startsWith('//') || url.startsWith(`${basePath}/`)) {
    return url;
  }
  return `${basePath}${url}`;
}

export function getMDXComponents(components?: MDXComponents) {
  const DefaultImg = (defaultMdxComponents.img ?? 'img') as ElementType;
  const FallbackLink = (components?.a ?? defaultMdxComponents.a ?? 'a') as ElementType;

  return {
    ...defaultMdxComponents,
    ...components,
    img: (props: ComponentPropsWithoutRef<'img'>) => {
      const nextSrc = typeof props.src === 'string' ? withBasePath(props.src) : props.src;
      return <DefaultImg {...props} src={nextSrc} />;
    },
    a: (props: ComponentPropsWithoutRef<'a'>) => {
      const href = props.href;
      if (
        typeof href === 'string' &&
        (href.startsWith('/field-guide.html') || href.startsWith('/assets/'))
      ) {
        return <a {...props} href={withBasePath(href)} />;
      }
      return <FallbackLink {...props} />;
    },
  } satisfies MDXComponents;
}

export const useMDXComponents = getMDXComponents;

declare global {
  type MDXProvidedComponents = ReturnType<typeof getMDXComponents>;
}
