mod threads;
mod threads_api;
mod threads_giveaway;
mod threads_media;
mod threads_menu;
mod freesound;
mod radarr;
mod prowlarr;
mod meta_music;
mod music_tags;
mod zoxide_git_projects;
mod canva;
mod gh_pic;
mod re_mind;
mod files;
mod kit;
mod secrets;
mod tray;

use serde_json::{json, Value};
use tezbar_port_kit::reply;
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};
use threads_menu::Numbers;

#[derive(Clone, Copy)]
struct Port {
    id: &'static str,
    commands: &'static [&'static str],
}

fn port(slug: &str) -> Option<Port> {
    Some(match slug {
        "threads" => Port {
            id: "com.tezbar.native.threads",
            commands: &["feed", "activity", "quick-thread", "search", "new-thread", "quick-follow", "view-profile", "view-insights", "download-thread-media", "analytics", "analytics-menu-bar", "giveaway"],
        },
        "freesound" => Port {
            id: "com.tezbar.native.freesound",
            commands: &["search-sound"],
        },
        "radarr" => Port {
            id: "com.tezbar.native.radarr",
            commands: &["search-movies", "upcoming-releases", "download-queue", "movie-library", "missing-movies", "unmonitored-movies", "instance-status"],
        },
        "prowlarr" => Port {
            id: "com.tezbar.native.prowlarr",
            commands: &["search"],
        },
        "meta-music" => Port {
            id: "com.tezbar.native.meta-music",
            commands: &["manage-id3-tags"],
        },
        "zoxide-git-projects" => Port {
            id: "com.tezbar.native.zoxide-git-projects",
            commands: &["find"],
        },
        "canva" => Port {
            id: "com.tezbar.native.canva",
            commands: &["designs"],
        },
        "gh-pic" => Port {
            id: "com.tezbar.native.gh-pic",
            commands: &["index"],
        },
        "re-mind" => Port {
            id: "com.tezbar.native.re-mind",
            commands: &["view-re-mind"],
        },
        _ => return None,
    })
}

struct Adapter(&'static str, Port);

impl Extension for Adapter {
    fn id(&self) -> &'static str {
        self.1.id
    }

    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }

    fn commands(&self) -> &'static [&'static str] {
        self.1.commands
    }

    fn initialize<'a>(&'a self, ctx: &'a ExtensionContext) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            if self.0 == "threads" {
                tray::start::<Numbers>(ctx)?;
            }
            Ok(json!({"ready": true}))
        })
    }

    fn background_activate<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "threads" => tray::activate::<Numbers>(ctx, params).await,
                _ => Err("This extension has no background work".into()),
            }
        })
    }

    fn background_event<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "threads" => tray::event::<Numbers>(ctx, params).await,
                _ => Err("This extension has no background work".into()),
            }
        })
    }

    fn handle<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        command: &'a str,
        op: &'a str,
        payload: &'a Value,
        state: &'a mut Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            let before = reply::before(op, state);
            let result = match self.0 {
                "threads" => threads::handle(ctx, command, op, payload, state).await,
                "freesound" => freesound::handle(ctx, command, op, payload, state).await,
                "radarr" => radarr::handle(ctx, command, op, payload, state).await,
                "prowlarr" => prowlarr::handle(ctx, command, op, payload, state).await,
                "meta-music" => meta_music::handle(ctx, command, op, payload, state).await,
                "zoxide-git-projects" => zoxide_git_projects::handle(ctx, command, op, payload, state).await,
                "canva" => canva::handle(ctx, command, op, payload, state).await,
                "gh-pic" => gh_pic::handle(ctx, command, op, payload, state).await,
                "re-mind" => re_mind::handle(ctx, command, op, payload, state).await,
                _ => Err("Unknown extension".into()),
            };
            reply::settle(before, state, result)
        })
    }
}

pub async fn run(slug: &'static str) -> Result<(), String> {
    let port = port(slug).ok_or("Unknown extension")?;
    sdk::serve(Adapter(slug, port)).await
}
