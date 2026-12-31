// @ts-check
import { defineConfig } from 'astro/config';
import starlight from '@astrojs/starlight';
import mermaid from 'astro-mermaid';
import starlightLinksValidator from 'starlight-links-validator';
import starlightLlmsTxt from 'starlight-llms-txt';

const repo = 'https://github.com/felipecrs/mmate';

export default defineConfig({
  site: 'https://mmate.felipecrs.com',
  integrations: [
    // Before Starlight, so it sees the mermaid code blocks before Expressive Code does.
    mermaid({ autoTheme: true }),
    starlight({
      title: 'mmate',
      description:
        'One local router that lets Claude Code, Codex, GitHub Copilot and VS Code use the models you choose.',
      favicon: '/favicon.svg',
      logo: { src: './public/favicon.svg' },
      social: [{ icon: 'github', label: 'GitHub', href: repo }],
      editLink: { baseUrl: `${repo}/edit/master/site/` },
      lastUpdated: true,
      sidebar: [
        { label: 'Why mmate', items: [{ autogenerate: { directory: 'why' } }] },
        { label: 'Start here', items: [{ autogenerate: { directory: 'getting-started' } }] },
        { label: 'Models', items: [{ autogenerate: { directory: 'models' } }] },
        { label: 'Harnesses', items: [{ autogenerate: { directory: 'harnesses' } }] },
        { label: 'Guides', items: [{ autogenerate: { directory: 'guides' } }] },
        { label: 'Reference', items: [{ autogenerate: { directory: 'reference' } }] },
        {
          label: 'Concepts',
          items: [
            { autogenerate: { directory: 'concepts' } },
            { label: 'Design decisions', link: `${repo}/tree/master/docs/adr` },
          ],
        },
      ],
      plugins: [
        starlightLinksValidator(),
        starlightLlmsTxt({
          projectName: 'mmate',
          description:
            'mmate is a local router (one Rust binary) that lets Claude Code, Codex, GitHub Copilot CLI, Antigravity CLI and VS Code use models from opencode, a ChatGPT or Claude login, API keys or any Anthropic- or OpenAI-compatible endpoint. It translates between the wire formats, falls back to another model when one is rate limited, and serves inline completions and next edit suggestions to VS Code.',
        }),
      ],
    }),
  ],
});
