mod go_package_search;
mod maven_central_repository;
mod libraries_io;
mod bundlephobia_search;
mod search_composer_packagist;
mod search_rubygems;
mod cratecast;
mod wordpress_plugins;
mod swift_package_index;
mod react_native_directory;
mod quicktype;
mod awesome_mac;
mod php_toolbox;
mod kit;

use serde_json::Value;
use tezbar_port_kit::reply;
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};

#[derive(Clone, Copy)]
struct Port {
    id: &'static str,
    commands: &'static [&'static str],
}

fn port(slug: &str) -> Option<Port> {
    Some(match slug {
        "go-package-search" => Port {
            id: "com.tezbar.native.go-package-search",
            commands: &["index"],
        },
        "maven-central-repository" => Port {
            id: "com.tezbar.native.maven-central-repository",
            commands: &["search-maven-central-repository"],
        },
        "libraries-io" => Port {
            id: "com.tezbar.native.libraries-io",
            commands: &["search-packages", "show-platforms", "show-subscriptions"],
        },
        "bundlephobia-search" => Port {
            id: "com.tezbar.native.bundlephobia-search",
            commands: &["index"],
        },
        "search-composer-packagist" => Port {
            id: "com.tezbar.native.search-composer-packagist",
            commands: &["composer"],
        },
        "search-rubygems" => Port {
            id: "com.tezbar.native.search-rubygems",
            commands: &["index"],
        },
        "cratecast" => Port {
            id: "com.tezbar.native.cratecast",
            commands: &["index"],
        },
        "wordpress-plugins" => Port {
            id: "com.tezbar.native.wordpress-plugins",
            commands: &["index"],
        },
        "swift-package-index" => Port {
            id: "com.tezbar.native.swift-package-index",
            commands: &["index"],
        },
        "react-native-directory" => Port {
            id: "com.tezbar.native.react-native-directory",
            commands: &["search-libraries"],
        },
        "quicktype" => Port {
            id: "com.tezbar.native.quicktype",
            commands: &["index"],
        },
        "awesome-mac" => Port {
            id: "com.tezbar.native.awesome-mac",
            commands: &["searchAwesomeMac"],
        },
        "php-toolbox" => Port {
            id: "com.tezbar.native.php-toolbox",
            commands: &["timestamps", "php-date-formats"],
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
                "go-package-search" => go_package_search::handle(ctx, command, op, payload, state).await,
                "maven-central-repository" => maven_central_repository::handle(ctx, command, op, payload, state).await,
                "libraries-io" => libraries_io::handle(ctx, command, op, payload, state).await,
                "bundlephobia-search" => bundlephobia_search::handle(ctx, command, op, payload, state).await,
                "search-composer-packagist" => search_composer_packagist::handle(ctx, command, op, payload, state).await,
                "search-rubygems" => search_rubygems::handle(ctx, command, op, payload, state).await,
                "cratecast" => cratecast::handle(ctx, command, op, payload, state).await,
                "wordpress-plugins" => wordpress_plugins::handle(ctx, command, op, payload, state).await,
                "swift-package-index" => swift_package_index::handle(ctx, command, op, payload, state).await,
                "react-native-directory" => react_native_directory::handle(ctx, command, op, payload, state).await,
                "quicktype" => quicktype::handle(ctx, command, op, payload, state).await,
                "awesome-mac" => awesome_mac::handle(ctx, command, op, payload, state).await,
                "php-toolbox" => php_toolbox::handle(ctx, command, op, payload, state).await,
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
