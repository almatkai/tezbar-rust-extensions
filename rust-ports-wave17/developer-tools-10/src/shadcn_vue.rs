//! Shadcn/Vue: documentation pages and components of shadcn-vue.com.
use crate::shadcn::{self, Site};
use serde_json::Value;
use tezbar_extension_sdk::{CoreResult, ExtensionContext};

/// The original's pages "Typography", "About", "Contribution", "Auto Form" and "Charts" no longer
/// exist on the website.
const SITE: Site = Site {
    name: "Shadcn/Vue",
    docs: "https://www.shadcn-vue.com/docs",
    registry: "https://www.shadcn-vue.com/r/index.json",
    tool: "shadcn-vue",
    pages: &[
        (
            "Getting Started",
            &[
                ("Introduction", "introduction"),
                ("Installation", "installation"),
                ("components.json", "components-json"),
                ("Theming", "theming"),
                ("Dark Mode", "dark-mode"),
                ("CLI", "cli"),
                ("Figma", "figma"),
                ("Changelog", "changelog"),
            ],
        ),
        (
            "Installation",
            &[("Vite", "installation/vite"), ("Nuxt", "installation/nuxt"), ("Astro", "installation/astro"), ("Laravel", "installation/laravel")],
        ),
        ("Dark Mode", &[("Vite", "dark-mode/vite"), ("Nuxt", "dark-mode/nuxt"), ("Astro", "dark-mode/astro"), ("VitePress", "dark-mode/vitepress")]),
    ],
};

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    shadcn::handle(&SITE, ctx, command, op, payload, state).await
}
