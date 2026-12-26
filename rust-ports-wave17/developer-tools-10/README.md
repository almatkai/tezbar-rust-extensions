# Lane developer-tools-10

Fourteen Raycast extensions as native Rust programs for Windows and macOS. None was dropped and none is limited to one
system. `src/kit.rs` holds what they share (screens, rows, forms, faults), `src/process.rs` and `src/places.rs` find
and start programs, `src/shadcn.rs` serves both shadcn extensions.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| pulsemcp | `search-servers` | API key and tenant ID of PulseMCP (new settings) | See "Services". |
| jsr | `search-jsr` | none | Search, package page, readme, versions, install commands. See "Services". |
| nuget | `index` | none | The "packet-cli" setting copies `paket add`, which is the real name of the program. |
| agent-ecosystem-map | `search-ecosystem`, `agents`, `rules` | project folder, optional | Only reads files. Arguments and variables of MCP servers are never shown, because they often hold keys. |
| raycast-nrm | `main` | npm; optional gist with an own list | Asks npm again after a change and says so if another setting overrules it. |
| helm-chart | `index` | none | Asks only for Helm charts, so that every link leads to the right page. |
| daisyui | `daisyui-colors`, `daisyui-components` | none | Colours, components and examples are read from daisyUI when a command opens. |
| geoping | `ping` | none | One ping per region with the `ping` of the system, 16 at a time. The addresses are Tailscale's public list, as in the original. |
| shadcn-svelte | `search-documentation`, `search-components` | none | |
| shadcn-vue | `search-documentation`, `search-components` | none | |
| hephaestus | `json2Swift`, `json2ObjectiveC`, `json2Typescript`, `jsonFormat` | none | Input is read, never run. |
| design-skills | `search-design-skills` | none | Favourites, category and install counts are kept. |
| storybook-search | `index` | address of a Storybook | `http://` is allowed, because a Storybook usually runs on the same computer. |
| asyncapi | `validate`, `validate-clipboard`, `open-in-studio`, `open-in-studio-clipboard` | none | The document is checked here. Only "Open in AsyncAPI Studio" hands it on, inside the address. |

No extension writes into a project: install commands and generated code are only copied.

## Services

- pulsemcp: the open API of the original (`v0beta`) answers HTTP 410. The current one (`v0.1`) answers 401 without a
  key, so the user needs an own key and tenant ID.
- jsr: the search is done by Algolia. Its address and public key are read from the home page of jsr.io each time, so
  none is built in.

## Gaps

- The tests use a local server and stand-ins for `npm` and `ping`. No command was tried inside the Tezbar app.
- pulsemcp was never tried with a real key.
- jsr: the addresses for packages and statistics were tried for real, the search itself was not. Its format comes from
  the source code of JSR. Details open as a page instead of a side panel.
- raycast-nrm never changed a real npm setting, and a real gist was not read. The description no longer names Tencent,
  which the original did not offer either.
- geoping never sent a real ping from this port.
- asyncapi has its own checker, so the wording differs from the original. Files named by an external `$ref` are not
  followed. The additional rules for names and references cover versions 2.x only; 3.x is checked against its schema.
  The schemas come from asyncapi.com, so checking needs a connection. Documents that make the address longer than
  30,000 characters cannot be opened in Studio.
- hephaestus does not guess dates, UUIDs, enums or maps. Objects with the same fields share one type. An empty name is
  filled in when the code is generated, not while typing.
- daisyui has no preview pictures for the colours; hex values are shown instead, for the light and dark theme together.
- shadcn-svelte and shadcn-vue leave out documentation pages that no longer exist, and the parts of the registry that
  are not components. The Yarn command uses `yarn dlx`.
- design-skills falls back to the site map when the collection cannot be read; then descriptions and categories are
  missing.
