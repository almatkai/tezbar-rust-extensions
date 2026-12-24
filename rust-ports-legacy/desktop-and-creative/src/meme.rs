use crate::{
    bytes, copy, host, open, response, routed, text, toast, ui, Call, REFRESH, RUN, SEARCH,
};
use reqwest::{Client, Url};
use serde_json::{json, Value};
use std::io::Write;
use tezbar_extension_sdk::CoreResult;

const IMGFLIP: &str = "https://api.imgflip.com";
const MEMEGEN: &str = "https://api.memegen.link";

fn template_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 80
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn image_url(raw: &str, imgflip: bool) -> Option<Url> {
    let url = crate::web_url(raw)?;
    let allowed = if imgflip {
        "i.imgflip.com"
    } else {
        "api.memegen.link"
    };
    (url.scheme() == "https" && url.host_str() == Some(allowed) && url.port().is_none())
        .then_some(url)
}

async fn templates(client: &Client, imgflip: bool) -> CoreResult {
    let (url, site) = if imgflip {
        (format!("{IMGFLIP}/get_memes"), "imgflip")
    } else {
        (format!("{MEMEGEN}/templates/"), "memegen")
    };
    let body = response(client.get(routed(Url::parse(&url).unwrap(), site)?)).await?;
    let items = if imgflip {
        if body["success"] != true {
            return Err("Imgflip templates are unavailable.".into());
        }
        &body["data"]["memes"]
    } else {
        &body
    };
    let items = items.as_array().ok_or("Unexpected template response.")?;
    Ok(json!(items
        .iter()
        .filter_map(|item| {
            let id = text(item, "id");
            let title = ui::clean(text(item, "name"), 150);
            let url = image_url(
                if imgflip {
                    text(item, "url")
                } else {
                    text(&item["example"], "url")
                },
                imgflip,
            )?;
            let count = item[if imgflip { "box_count" } else { "lines" }].as_u64()?;
            (template_id(id) && !title.is_empty() && count <= 16)
                .then(|| json!({"id":id,"title":title,"image":url.as_str(),"count":count}))
        })
        .take(400)
        .collect::<Vec<_>>()))
}

fn escape_line(line: &str) -> String {
    let mut out = String::new();
    for c in line.chars() {
        match c {
            '_' => out.push_str("__"),
            '-' => out.push_str("--"),
            ' ' => out.push('_'),
            '?' => out.push_str("~q"),
            '&' => out.push_str("~a"),
            '%' => out.push_str("~p"),
            '#' => out.push_str("~h"),
            '/' => out.push_str("~s"),
            '\\' => out.push_str("~b"),
            '<' => out.push_str("~l"),
            '>' => out.push_str("~g"),
            '"' => out.push_str("''"),
            // A path segment that is solely dots is normalized away by URL parsers.
            '.' if line == "." || line == ".." => out.push_str("~."),
            c => out.push(c),
        }
    }
    if out.is_empty() {
        out.push('_');
    }
    out
}

fn memegen_url(id: &str, lines: &[String]) -> Url {
    let mut url = Url::parse(MEMEGEN).unwrap();
    let mut path = url.path_segments_mut().unwrap();
    path.push("images");
    if let Some((last, first)) = lines.split_last() {
        path.push(id);
        for line in first {
            path.push(&escape_line(line));
        }
        path.push(&format!("{}.png", escape_line(last)));
    } else {
        path.push(&format!("{id}.png"));
    }
    drop(path);
    url
}

fn lines(state: &Value) -> Vec<String> {
    state["lines"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|line| {
            let line = line.as_str().unwrap_or_default();
            if state["lower"] == true {
                line.to_string()
            } else {
                line.to_uppercase()
            }
        })
        .collect()
}

async fn generate(client: &Client, call: &Call<'_>, imgflip: bool) -> Result<Url, String> {
    let id = text(&call.state["template"], "id");
    let lines = lines(call.state);
    if lines.iter().all(|line| line.trim().is_empty()) && (imgflip || !lines.is_empty()) {
        return Err("Enter a caption in at least one box.".into());
    }
    if !imgflip {
        return Ok(memegen_url(id, &lines));
    }
    let user = text(call.prefs(), "username").trim();
    let password = text(call.prefs(), "password");
    if user.is_empty() || password.is_empty() {
        return Err("Set your own Imgflip username and password in extension preferences.".into());
    }
    let mut form = vec![
        ("template_id".to_owned(), id),
        ("username".to_owned(), user),
        ("password".to_owned(), password),
    ];
    for (i, line) in lines.iter().enumerate() {
        form.push((format!("boxes[{i}][text]"), line));
    }
    let endpoint = routed(
        Url::parse(&format!("{IMGFLIP}/caption_image")).unwrap(),
        "imgflip",
    )?;
    let result = response(client.post(endpoint).form(&form)).await?;
    if result["success"] != true {
        return Err(
            "Imgflip rejected the generation request. Check your account and captions.".into(),
        );
    }
    image_url(text(&result["data"], "url"), true)
        .ok_or_else(|| "Imgflip returned an invalid image URL.".into())
}

async fn copy_image(client: &Client, call: &Call<'_>, url: Url, imgflip: bool) -> CoreResult {
    let data = bytes(
        client.get(routed(
            url,
            if imgflip { "imgflip-image" } else { "memegen" },
        )?),
        8 * 1024 * 1024,
    )
    .await?;
    let suffix = if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        ".png"
    } else if data.starts_with(&[0xff, 0xd8, 0xff]) {
        ".jpg"
    } else {
        return Err("The provider did not return a supported image.".into());
    };
    let mut file = tempfile::Builder::new()
        .prefix("meme-")
        .suffix(suffix)
        .tempfile_in(&call.ctx.paths.temp_dir)
        .map_err(|_| "Could not create the preview file.")?;
    file.write_all(&data)
        .and_then(|_| file.flush())
        .map_err(|_| "Could not save the preview image.")?;
    host(
        call.ctx,
        "host.clipboard.writeImage",
        json!({"file":file.path()}),
    )
    .await?;
    Ok(toast("Meme Copied", "", true))
}

fn render_picker(call: &mut Call<'_>) -> Value {
    let query = call.query().to_lowercase();
    let mut view = ui::View::default();
    view.global("Refresh Templates", "reload", Value::Null);
    let mut rows = Vec::new();
    for template in call.state["templates"].as_array().into_iter().flatten() {
        let name = text(template, "title");
        if !name.to_lowercase().contains(&query) {
            continue;
        }
        let id = view.action("Edit Captions", "select", template.clone());
        rows.push(ui::node(
            "Grid.Item",
            json!({"id":template["id"],"title":name,
            "content":{"source":template["image"]},"actionIds":[id]}),
            vec![],
        ));
    }
    if rows.is_empty() {
        let issue = text(call.state, "issue");
        rows.push(ui::node(
            "Grid.EmptyView",
            json!({"title":if issue.is_empty() { "No templates found" } else { issue }}),
            vec![],
        ));
    }
    let current = call.state["query"].clone();
    view.render(
        call.state,
        "Generate Meme",
        "Grid",
        json!({"columns":4,"searchText":current,
        "searchBarPlaceholder":"Search templates","filtering":false,"__hasServerSearch":true}),
        rows,
    )
}

fn render_editor(call: &mut Call<'_>, imgflip: bool) -> Value {
    let mut view = ui::View::default();
    let template = &call.state["template"];
    let title = text(template, "title").to_owned();
    let count = template["count"].as_u64().unwrap_or(0) as usize;
    let box_index = call.state["active"].as_u64().unwrap_or(0) as usize;
    let active_text = call.state["lines"][box_index].as_str().unwrap_or_default();
    let lines = lines(call.state);
    let image = if !imgflip && lines.iter().any(|line| !line.is_empty()) {
        memegen_url(text(template, "id"), &lines).to_string()
    } else {
        let preview = text(call.state, "preview");
        if preview.is_empty() {
            text(template, "image").to_owned()
        } else {
            preview.to_owned()
        }
    };
    let mut markdown = format!("![Meme preview](<{image}>)");
    for (index, line) in lines.iter().enumerate() {
        markdown.push_str(&format!(
            "\n\n**Caption {}**  \n{}",
            index + 1,
            ui::markdown(line)
        ));
    }
    let mut ids = vec![view.action("Generate and Copy Image", "generate", Value::Null)];
    if count > 1 {
        ids.push(view.action("Next Caption", "next", Value::Null));
        ids.push(view.action("Previous Caption", "prev", Value::Null));
    }
    if imgflip {
        ids.push(view.action("Update Preview", "preview", Value::Null));
    }
    ids.push(view.action("Open Preview", "open", json!(image)));
    ids.push(view.action("Copy Meme URL", "copy", json!(image)));
    ids.push(view.action(
        if call.state["lower"] == true {
            "Use Uppercase"
        } else {
            "Use Text As Typed"
        },
        "case",
        Value::Null,
    ));
    view.global("Back to Templates", "back", Value::Null);
    let row = ui::node(
        "List.Item",
        json!({"id":"preview","title":title,"actionIds":ids,
        "detail":{"type":"List.Item.Detail","props":{"markdown":markdown}}}),
        vec![],
    );
    let props = json!({"searchText":active_text,"filtering":false,"isShowingDetail":true,
        "__hasServerSearch":count > 0,"searchBarPlaceholder":format!("Caption {} of {count}",box_index+1)});
    view.render(call.state, &title, "List", props, vec![row])
}

pub async fn handle(client: &Client, call: &mut Call<'_>) -> CoreResult {
    let imgflip = call.command == "generateMeme";
    if matches!(call.op, RUN | REFRESH) || call.verb() == "reload" {
        match templates(client, imgflip).await {
            Ok(items) => {
                call.state["templates"] = items;
                call.state["issue"] = Value::Null;
            }
            Err(e) => call.state["issue"] = json!(e),
        }
    }
    match call.verb() {
        "select" => {
            let template = call.data().clone();
            let count = template["count"].as_u64().unwrap_or(0) as usize;
            call.state["template"] = template;
            call.state["lines"] = json!(vec![""; count]);
            call.state["active"] = json!(0);
            call.state["preview"] = Value::Null;
        }
        "back" => call.state["template"] = Value::Null,
        "copy" => return copy(call.ctx, call.data().as_str().unwrap_or_default()).await,
        "open" => return open(call.ctx, call.data().as_str().unwrap_or_default()).await,
        "case" => {
            call.state["lower"] = json!(call.state["lower"] != true);
            call.state["preview"] = Value::Null;
        }
        "next" | "prev" => {
            let count = call.state["template"]["count"].as_u64().unwrap_or(1);
            let offset = if call.verb() == "next" { 1 } else { count - 1 };
            call.state["active"] =
                json!((call.state["active"].as_u64().unwrap_or(0) + offset) % count);
        }
        "preview" | "generate" => {
            let url = generate(client, call, imgflip).await?;
            if call.verb() == "generate" {
                return copy_image(client, call, url, imgflip).await;
            }
            call.state["preview"] = json!(url.as_str());
        }
        _ => {}
    }
    if call.state["template"].is_null() {
        return Ok(render_picker(call));
    }
    if call.op == SEARCH {
        let index = call.state["active"].as_u64().unwrap_or(0) as usize;
        if let Some(line) = call.state["lines"].get_mut(index) {
            *line = json!(ui::clean(text(call.input, "searchText"), 250));
        }
        call.state["preview"] = Value::Null;
    }
    Ok(render_editor(call, imgflip))
}
