# framework-docs

Docs lookup for web frameworks. No extension needs an account, a key or a setting.
No docs text, link list or command data is bundled: everything is fetched from the public source.
A list of links or commands is kept in the extension's private folder for a day; Refresh
updates it at once. When an update fails, the older copy is shown with a notice.

| Extension | Commands | Source | Notes |
| --- | --- | --- | --- |
| nextjs-docs | Search Next.js Documentation | `docs` folder of `vercel/next.js` on GitHub | Reads pages in the app, for the App or Pages Router. The router filter is remembered. Page text is fetched on each visit and not stored. |
| react-docs | Open Documentation | Sidebar files of `reactjs/react.dev` on GitHub | Pages are grouped by type and open in the browser. |
| supabase-docs | Search Documentation | `supabase.com/docs/sitemap.xml` | About 3000 pages, shown 100 at a time; search covers all of them. |
| shadcn-ui | Search Documentation, Components, Examples, Registries | `ui.shadcn.com/llms.txt`, `ui.shadcn.com/r/registries.json`, `shadcn-ui/ui` on GitHub, and the chosen registry's own server | Copies install commands for npm, pnpm, Yarn and Bun. Names with characters that are unsafe in a terminal get no command. |
| laravel-artisan | Search Console Commands | `KevinBatdorf/artisan-api` on GitHub | Laravel versions come from the source; the chosen one is remembered. Ask AI uses the AI provider set up in Tezbar. |

Shared code (daily copy, search, paging, screens) is in `src/docs.rs`.

## Gaps

- macOS is listed because no code depends on the platform, but it was not tested.
- shadcn-ui: Tezbar does not tell an extension which row is selected, so component details open
  with the Show Details action instead of a side pane.
- shadcn-ui: registries that offer several styles are listed in the `new-york` style. Registry
  icons are not shown.
- nextjs-docs: pictures, videos and link cards are left out of a page; Open in Browser shows them.
- GitHub allows 60 anonymous list requests an hour per network. Beyond that, the lists of
  nextjs-docs and of shadcn-ui components and examples show an error until the limit resets,
  or the older copy if there is one.
- Ask AI was tested only with a simulated Tezbar AI.
- The Raycast AI tool of laravel-artisan is not ported.
