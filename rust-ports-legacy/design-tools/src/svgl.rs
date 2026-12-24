use crate::*;
use regex::Regex;
use std::{collections::BTreeSet, io::Write, sync::LazyLock};
use unicode_normalization::{char::is_combining_mark, UnicodeNormalization};
use url::Url;

const STORE: &str = "svgl";
const APP: &str = "https://svgl.app";
const PAGE_SIZE: usize = 60;
const REGISTRY: &str =
    "{\n  \"registries\": {\n    \"@svgl\": \"https://svgl.app/r/{name}.json\"\n  }\n}";

pub async fn handle(call: Call<'_>) -> CoreResult {
    match call.command {
        "request" => request(call).await,
        "setup-shadcn-registry" => registry(call).await,
        "index" => index(call).await,
        _ => Err("Unknown Svgl command".into()),
    }
}

async fn request(call: Call<'_>) -> CoreResult {
    if call.op() == "request" {
        let fields = call.values();
        let title = text(fields, "iconName").trim();
        let svg = text(fields, "svgUrl").trim();
        let dark = text(fields, "svgDarkUrl").trim();
        let product = text(fields, "productUrl").trim();
        if title.is_empty()
            || !is_web_url(svg)
            || !is_web_url(product)
            || (!dark.is_empty() && !is_web_url(dark))
        {
            return Err("Enter an icon name and valid HTTP(S) URLs".into());
        }
        let mut url = Url::parse("https://github.com/pheralb/svgl/issues/new").unwrap();
        url.query_pairs_mut().extend_pairs([
            ("assignees", ""),
            ("labels", "request"),
            ("projects", ""),
            ("template", "request-svg.yml"),
            ("title", &format!("🔔 [Request]: Add {title} icon")),
            ("svg-name", title),
            ("svg-url", svg),
            ("svg-url-dark", dark),
            ("svg-product-url", product),
        ]);
        effect(call.ctx, "open", url.as_str()).await?;
        check(call.ctx.pop_to_root(false).await?)?;
        return Ok(sdk::unchanged());
    }
    if call.operation != RUN {
        return Ok(sdk::unchanged());
    }
    let mut view = View::default();
    view.action_kind("Request SVG Logo", "request", Value::Null, "submit-form");
    let fields = vec![
        field(
            "Form.TextField",
            "iconName",
            "Icon Name",
            "Enter icon name",
            true,
        ),
        field(
            "Form.TextField",
            "svgUrl",
            "SVG URL",
            "Enter icon SVG URL",
            true,
        ),
        field(
            "Form.TextField",
            "svgDarkUrl",
            "Dark Mode SVG URL",
            "Optional",
            false,
        ),
        field(
            "Form.TextField",
            "productUrl",
            "Product URL",
            "Enter icon product URL",
            true,
        ),
    ];
    Ok(view.finish(
        call.state,
        "Request SVG Logo",
        node("Form", json!({}), fields),
    ))
}

async fn registry(call: Call<'_>) -> CoreResult {
    if call.op() == "copy" {
        effect(call.ctx, "copy", REGISTRY).await?;
        return Ok(hud(
            sdk::unchanged(),
            "Add the svgl registry to your components.json file",
        ));
    }
    if call.op() == "open" {
        return effect(call.ctx, "open", call.value().as_str().unwrap_or_default()).await;
    }
    if call.operation != RUN {
        return Ok(sdk::unchanged());
    }
    let mut view = View::default();
    let ids = vec![
        view.action("Copy Registry JSON", "copy", Value::Null),
        view.action(
            "Open Svgl Shadcn/ui Registry Docs",
            "open",
            "https://svgl.app/docs/shadcn-ui",
        ),
        view.action(
            "Open Shadcn/ui Registry Docs",
            "open",
            "https://ui.shadcn.com/docs/registry",
        ),
    ];
    Ok(view.finish(
        call.state,
        "Setup shadcn/ui Registry",
        node(
            "List",
            json!({}),
            vec![item(
                "List.Item",
                "registry",
                "Copy Svgl Registry JSON",
                "Add to components.json",
                ids,
            )],
        ),
    ))
}

async fn index(call: Call<'_>) -> CoreResult {
    if call.operation == RUN {
        let catalog = web::json(web::endpoint("https://api.svgl.app", "/")?).await?;
        if !catalog.is_array() {
            return Err("Svgl returned an invalid catalog".into());
        }
        call.state["catalog"] = catalog;
        call.state["saved"] = sdk::read_store(call.ctx, STORE).await?;
        call.state["category"] = json!(pref(&call.state["saved"], "category", "All"));
        call.state["page"] = json!(0);
    }
    if call.operation == SEARCH {
        call.state["page"] = json!(0);
    }

    let op = call.op();
    match op {
        "category" => {
            let category = text(call.values(), "value").to_owned();
            if !categories(&call.state["catalog"]).contains(category.as_str())
                && !["All", "Pinned", "Recently Used"].contains(&category.as_str())
            {
                return Err("Unknown Svgl category".into());
            }
            call.state["category"] = json!(category);
            call.state["page"] = json!(0);
            call.state["saved"] = sdk::update_store(call.ctx, STORE, move |data| {
                data["category"] = json!(category);
                Ok(())
            })
            .await?;
        }
        "page" => call.state["page"] = call.value().clone(),
        "open" => return effect(call.ctx, "open", call.value().as_str().unwrap_or_default()).await,
        "title" => {
            return effect(call.ctx, "copy", call.value().as_str().unwrap_or_default()).await
        }
        "pin" | "unpin" | "up" | "down" => {
            call.state["saved"] = record(call.ctx, &call.value()["id"], op).await?;
        }
        "url" | "svg" | "file" | "shadcn" | "tsx" | "jsx" | "vue" | "vue-ts" | "svelte"
        | "svelte-ts" | "angular" | "astro" => {
            copy_logo(&call).await?;
            call.state["saved"] = record(call.ctx, &call.value()["id"], "recent").await?;
            let view = logo_grid(call.state);
            return Ok(hud(view, "Copied to clipboard"));
        }
        _ => {}
    }
    Ok(logo_grid(call.state))
}

fn record_ids(store: &Value, key: &str) -> Vec<u64> {
    store[key]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_u64)
        .collect()
}

async fn record(ctx: &ExtensionContext, id: &Value, op: &str) -> CoreResult {
    let id = id.as_u64().ok_or("Invalid Svgl logo ID")?;
    let op = op.to_owned();
    sdk::update_store(ctx, STORE, move |store| {
        let key = if op == "recent" { "recent" } else { "pins" };
        let mut ids = record_ids(store, key);
        let position = ids.iter().position(|n| *n == id);
        match (op.as_str(), position) {
            ("recent", _) => {
                ids.retain(|n| *n != id);
                ids.insert(0, id);
                ids.truncate(30);
            }
            ("pin", None) => ids.push(id),
            ("unpin", Some(i)) => {
                ids.remove(i);
            }
            ("up", Some(i)) if i > 0 => ids.swap(i, i - 1),
            ("down", Some(i)) if i + 1 < ids.len() => ids.swap(i, i + 1),
            _ => {}
        }
        store[key] = json!(ids);
        Ok(())
    })
    .await
}

fn logo_categories(logo: &Value) -> Vec<&str> {
    if let Some(category) = logo["category"].as_str() {
        return vec![category];
    }
    logo["category"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect()
}

fn categories(catalog: &Value) -> BTreeSet<&str> {
    catalog
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(logo_categories)
        .collect()
}

fn logo_grid(state: &mut Value) -> Value {
    let mut view = View::default();
    let catalog = state["catalog"].as_array().expect("validated catalog");
    let available = categories(&state["catalog"]);
    let saved = &state["saved"];
    let pins = record_ids(saved, "pins");
    let recent = record_ids(saved, "recent");
    let category = pref(state, "category", "All");
    let query = text(state, "query");
    let page = state["page"].as_u64().unwrap_or_default() as usize;

    let stored = |ids: &[u64]| {
        ids.iter()
            .filter_map(|id| catalog.iter().find(|v| v["id"].as_u64() == Some(*id)))
            .collect::<Vec<_>>()
    };
    let groups = match category {
        "Pinned" => vec![("Pinned", stored(&pins))],
        "Recently Used" => vec![("Recently Used", stored(&recent))],
        "All" => {
            let mut all = vec![
                ("Pinned", stored(&pins)),
                ("Recently Used", stored(&recent)),
            ];
            all.extend(available.iter().map(|category| {
                (
                    *category,
                    catalog
                        .iter()
                        .filter(|logo| logo_categories(logo).contains(category))
                        .collect(),
                )
            }));
            all
        }
        category => vec![(
            category,
            catalog
                .iter()
                .filter(|logo| logo_categories(logo).contains(&category))
                .collect(),
        )],
    };

    let mut count = 0;
    let mut children = vec![];
    for (section, logos) in groups {
        let mut rows = vec![];
        for logo in logos {
            if logo["id"].as_u64().is_none()
                || variants(&logo["route"]).is_empty()
                || !matches(
                    query,
                    &format!(
                        "{} {}",
                        text(logo, "title"),
                        logo_categories(logo).join(" ")
                    ),
                )
            {
                continue;
            }
            if (page * PAGE_SIZE..(page + 1) * PAGE_SIZE).contains(&count) {
                rows.push(logo_row(
                    &mut view,
                    logo,
                    section,
                    category,
                    &state["prefs"],
                    &pins,
                ));
            }
            count += 1;
        }
        if !rows.is_empty() {
            children.push(node("Grid.Section", json!({"title":section}), rows));
        }
    }
    let mut pages = vec![];
    if page > 0 {
        let id = view.action("Previous Page", "page", json!(page - 1));
        pages.push(item(
            "Grid.Item",
            "previous-page",
            "Previous Page",
            "",
            vec![id],
        ));
    }
    if count > (page + 1) * PAGE_SIZE {
        let id = view.action("Next Page", "page", json!(page + 1));
        pages.push(item("Grid.Item", "next-page", "Next Page", "", vec![id]));
    }
    children.extend(pages);
    if children.is_empty() {
        children.push(node(
            "Grid.EmptyView",
            json!({"title":"No matching logos"}),
            vec![],
        ));
    }
    let selection = view.callback("category", Value::Null);
    let mut props = search_props(query, "Search SVG Logos");
    let categories = ["All", "Pinned", "Recently Used"]
        .into_iter()
        .chain(available)
        .map(|name| option("List.Dropdown.Item", name, name))
        .collect();
    props["searchBarAccessory"] = node(
        "List.Dropdown",
        json!({"actionId":selection,"value":category}),
        categories,
    );
    props["columns"] = json!(6);
    view.finish(state, "Search SVG Logos", node("Grid", props, children))
}

fn variants(route: &Value) -> Vec<(&str, &str)> {
    if let Some(url) = route.as_str().filter(|url| asset_url(url).is_ok()) {
        return vec![("", url)];
    }
    [
        ("Light ", text(route, "light")),
        ("Dark ", text(route, "dark")),
    ]
    .into_iter()
    .filter(|(_, url)| asset_url(url).is_ok())
    .collect()
}

fn is_web_url(input: &str) -> bool {
    Url::parse(input).is_ok_and(|url| {
        matches!(url.scheme(), "https" | "http")
            && url.host().is_some()
            && url.username().is_empty()
            && url.password().is_none()
    })
}

fn asset_url(input: &str) -> Result<Url, String> {
    let url = Url::parse(input).map_err(|_| "Invalid Svgl asset URL")?;
    if url.scheme() != "https"
        || url.host_str() != Some("svgl.app")
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || !url.path().starts_with("/library/")
        || !url.path().to_ascii_lowercase().ends_with(".svg")
    {
        return Err("Unsupported Svgl asset URL".into());
    }
    Ok(url)
}

fn logo_row(
    view: &mut View,
    logo: &Value,
    section: &str,
    category: &str,
    prefs: &Value,
    pins: &[u64],
) -> Value {
    let id = logo["id"].as_u64().expect("validated ID");
    let title = text(logo, "title");
    let routes = variants(&logo["route"]);
    let wordmarks = variants(&logo["wordmark"]);
    let mut sections = Vec::new();
    for (key, actions, sources) in [
        ("copySvg", &[("Copy {}SVG", "svg")][..], routes.as_slice()),
        (
            "copySvgFile",
            &[("Copy {}SVG File", "file")][..],
            routes.as_slice(),
        ),
        (
            "copySvgWordmark",
            &[("Copy {}SVG Wordmark", "svg")][..],
            wordmarks.as_slice(),
        ),
        (
            "copyReactComponent",
            &[
                ("Copy {}TSX Component", "tsx"),
                ("Copy {}JSX Component", "jsx"),
            ][..],
            routes.as_slice(),
        ),
        (
            "copyVueComponent",
            &[
                ("Copy {}Vue TS Component", "vue-ts"),
                ("Copy {}Vue JS Component", "vue"),
            ][..],
            routes.as_slice(),
        ),
        (
            "copySvelteComponent",
            &[
                ("Copy {}Svelte TS Component", "svelte-ts"),
                ("Copy {}Svelte JS Component", "svelte"),
            ][..],
            routes.as_slice(),
        ),
        (
            "copyAngularComponent",
            &[("Copy {}Angular Component", "angular")][..],
            routes.as_slice(),
        ),
        (
            "copySvgUrl",
            &[("Copy {}SVG URL", "url")][..],
            routes.as_slice(),
        ),
        (
            "copySvgWordmarkUrl",
            &[("Copy {}SVG Wordmark URL", "url")][..],
            wordmarks.as_slice(),
        ),
        (
            "copyAstroComponent",
            &[("Copy {}Astro Component", "astro")][..],
            routes.as_slice(),
        ),
    ] {
        if sources.is_empty() || (key.contains("Wordmark") && prefs["showWordmark"] == false) {
            continue;
        }
        let mut ids = vec![];
        for (label, op) in actions {
            for (theme, url) in sources {
                ids.push(view.action(
                    &label.replace("{}", theme),
                    op,
                    json!({"id":id,"url":url,"title":title}),
                ));
            }
        }
        sections.push((key, ids));
    }
    sections.push((
        "copyShadcnRegistry",
        vec![view.action(
            "Copy Shadcn/ui Registry Install Command",
            "shadcn",
            json!({"id":id,"title":title}),
        )],
    ));
    let id_value = json!({"id":id});
    let mut pin_actions = vec![];
    if let Some(position) = pins.iter().position(|n| *n == id) {
        pin_actions.push(view.action("Unpin SVG", "unpin", id_value.clone()));
        if position > 0 {
            pin_actions.push(view.action("Move Up in Pinned", "up", id_value.clone()));
        }
        if position + 1 < pins.len() {
            pin_actions.push(view.action("Move Down in Pinned", "down", id_value));
        }
    } else {
        pin_actions.push(view.action("Pin SVG", "pin", id_value));
    }
    sections.push(("operation", pin_actions));
    let mut info = vec![
        view.action("Copy SVG Title", "title", title),
        view.action("Open SVG in Browser", "open", routes[0].1),
    ];
    for (key, label) in [("url", "Website"), ("brandUrl", "Brand Website")] {
        let url = text(logo, key);
        if is_web_url(url) {
            info.push(view.action(&format!("Visit {title} {label}"), "open", url));
        }
    }
    let page = if category == "All" || ["Pinned", "Recently Used"].contains(&category) {
        APP.to_owned()
    } else {
        format!(
            "{APP}/directory/{}",
            sdk::encode_component(&category.to_lowercase())
        )
    };
    info.push(view.action("Visit This Category in Svgl", "open", page));
    sections.push(("svgInfo", info));

    let default = pref(prefs, "svgDefaultAction", "copySvg");
    if let Some(index) = sections.iter().position(|(key, _)| *key == default) {
        let primary = sections.remove(index);
        sections.insert(0, primary);
    }
    let actions = sections.into_iter().flat_map(|(_, ids)| ids).collect();
    let mut row = item(
        "Grid.Item",
        &format!("{section}:{id}"),
        title,
        &logo_categories(logo).join(", "),
        actions,
    );
    let light = routes[0].1;
    let dark = routes.get(1).map_or(light, |(_, url)| *url);
    row["props"]["content"] = json!({"source":{"light":light,"dark":dark}});
    row
}

async fn copy_logo(call: &Call<'_>) -> CoreResult {
    let op = call.op();
    let logo = call.value();
    let title = text(logo, "title");
    let source = text(logo, "url");
    if op == "url" {
        return effect(call.ctx, "copy", asset_url(source)?.as_str()).await;
    }
    if op == "shadcn" {
        let manager = match text(&call.state["prefs"], "defaultPackageManager") {
            "npm" => "npx",
            "yarn" => "yarn",
            "bun" => "bunx --bun",
            _ => "pnpm dlx",
        };
        return effect(
            call.ctx,
            "copy",
            &format!("{manager} shadcn@latest add @svgl/{}", slug(title)),
        )
        .await;
    }

    let url = asset_url(source)?;
    let name = url
        .path_segments()
        .and_then(Iterator::last)
        .unwrap_or("logo.svg");
    let prefix = name.trim_end_matches(".svg").replace('-', "_");
    let data = web::get(web::endpoint(APP, url.path())?).await?;
    if data.len() > 1024 * 1024 || !SVG_ROOT.is_match(&data) {
        return Err("Svgl returned an invalid or oversized SVG".into());
    }
    let data = prefix_ids(&data, &prefix);
    if op == "file" {
        let mut file = tempfile::Builder::new()
            .prefix(&format!("{}-", slug(title)))
            .suffix(".svg")
            .tempfile_in(&call.ctx.paths.temp_dir)
            .map_err(|e| e.to_string())?;
        file.write_all(data.as_bytes()).map_err(|e| e.to_string())?;
        let path = file.into_temp_path();
        check(
            call.ctx
                .host("host.clipboard.writeFiles", json!({"paths":[&*path]}))
                .await?,
        )?;
        path.keep().map_err(|e| e.to_string())?;
        return Ok(sdk::unchanged());
    }
    let content = match op {
        "svg" => data,
        "tsx" | "jsx" => {
            web::react(json!({"code":data,"name":title,"typescript":op=="tsx"})).await?
        }
        _ => component(op, &data, title)?,
    };
    effect(call.ctx, "copy", &content).await
}

static NON_SLUG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^a-z0-9]+").unwrap());
static SVG_ROOT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?is)<svg\b([^>]*?)(/?)>").unwrap());

fn slug(title: &str) -> String {
    let name = title
        .to_lowercase()
        .nfd()
        .filter(|c| !is_combining_mark(*c))
        .collect::<String>();
    NON_SLUG
        .replace_all(&name, "-")
        .trim_matches('-')
        .to_owned()
}

fn prefix_ids(svg: &str, prefix: &str) -> String {
    static IDS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"([ \t\n]id=")([^"]+)"#).unwrap());
    static REFS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"url\(#([^)]*)\)").unwrap());
    let ids = IDS.replace_all(svg, |c: &regex::Captures<'_>| {
        format!("{}{prefix}-{}", &c[1], &c[2])
    });
    REFS.replace_all(&ids, |c: &regex::Captures<'_>| {
        format!("url(#{prefix}-{})", &c[1])
    })
    .into_owned()
}

fn component(op: &str, svg: &str, title: &str) -> Result<String, String> {
    static XML: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)<\?xml[^>]*\?>").unwrap());
    static STYLE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?is)<style\b[^>]*>(.*?)</style>").unwrap());
    static SIZE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?i)\s+(?:width|height)\s*=\s*(?:"[^"]*"|'[^']*')"#).unwrap()
    });
    let svg = XML.replace(svg, "");
    match op {
        "vue" | "vue-ts" | "svelte" | "svelte-ts" => {
            let lang = if op.ends_with("-ts") {
                " lang=\"ts\""
            } else {
                ""
            };
            let vue = op.starts_with("vue");
            let styles = STYLE
                .captures_iter(&svg)
                .map(|c| c[1].to_owned())
                .collect::<Vec<_>>();
            let markup = STYLE.replace_all(&svg, "");
            let style = if styles.is_empty() {
                String::new()
            } else {
                let scoped = if vue { " scoped" } else { "" };
                format!("\n<style{scoped}>\n{}\n</style>\n", styles.join("\n"))
            };
            if vue {
                Ok(format!(
                    "<script setup{lang}></script>\n<template>\n{}\n</template>\n{style}",
                    markup.trim()
                ))
            } else {
                Ok(format!(
                    "<script{lang}></script>\n{}\n{style}",
                    markup.trim()
                ))
            }
        }
        "angular" | "astro" => {
            let attrs = if op == "angular" {
                r#" [attr.width]="size.width" [attr.height]="size.height""#
            } else {
                " {...Astro.props}"
            };
            let svg = SVG_ROOT.replace(&svg, |c: &regex::Captures<'_>| {
                format!(
                    "<svg{}{attrs}{}>",
                    SIZE.replace_all(c[1].trim_end(), ""),
                    &c[2]
                )
            });
            if op == "astro" {
                return Ok(svg.trim().to_owned());
            }
            let name = slug(title);
            let class = name
                .split('-')
                .filter(|part| !part.is_empty())
                .map(|part| {
                    let mut part = part.to_owned();
                    part[..1].make_ascii_uppercase();
                    part
                })
                .collect::<String>();
            let class = if class
                .as_bytes()
                .first()
                .is_some_and(u8::is_ascii_alphabetic)
            {
                class
            } else {
                format!("Logo{class}")
            };
            let svg = svg
                .trim()
                .replace('\\', "\\\\")
                .replace('`', "\\`")
                .replace("${", "\\${");
            Ok(format!("import {{ Component, Input }} from '@angular/core';\n@Component({{\n  selector: 'svg-{name}',\n  standalone: true,\n  template: `{svg}`,\n}})\nexport class {class}Component {{\n  @Input({{ required: true }}) size!: {{ width: number; height: number }};\n}}"))
        }
        _ => Err("Unknown Svgl component format".into()),
    }
}
