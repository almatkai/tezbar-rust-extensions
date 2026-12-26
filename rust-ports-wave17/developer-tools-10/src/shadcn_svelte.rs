//! Shadcn/Svelte: documentation pages and components of shadcn-svelte.com.
use crate::shadcn::{self, Site};
use serde_json::Value;
use tezbar_extension_sdk::{CoreResult, ExtensionContext};

/// The original's pages "Introduction" and "Typography" no longer exist on the website.
const SITE: Site = Site {
    name: "Shadcn/Svelte",
    docs: "https://www.shadcn-svelte.com/docs",
    registry: "https://www.shadcn-svelte.com/registry/index.json",
    tool: "shadcn-svelte",
    pages: &[
        (
            "Getting Started",
            &[
                ("Installation", "installation"),
                ("components.json", "components-json"),
                ("Theming", "theming"),
                ("Dark Mode", "dark-mode"),
                ("CLI", "cli"),
                ("Figma", "figma"),
                ("Changelog", "changelog"),
                ("About", "about"),
            ],
        ),
        (
            "Installation",
            &[("Vite", "installation/vite"), ("SvelteKit", "installation/sveltekit"), ("Astro", "installation/astro"), ("Manual", "installation/manual")],
        ),
        ("Dark Mode", &[("Svelte", "dark-mode/svelte"), ("Astro", "dark-mode/astro")]),
    ],
};

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    shadcn::handle(&SITE, ctx, command, op, payload, state).await
}
