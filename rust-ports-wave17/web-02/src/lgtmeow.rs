//! Cat pictures of LGTMeow, copied as Markdown for a code review.
use crate::kit::{self, text, After, App, Fault, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};

const PICTURES: &str = "https://lgtmeow.com/api/lgtm-images";
const HOME: &str = "https://lgtmeow.com";
/// The service sends about ten.
const MOST: usize = 100;

struct Lgtmeow;

/// The id and the address of every usable picture.
fn pictures(answer: &Value) -> Result<Vec<Value>, Fault> {
    let rows = answer.as_array().ok_or_else(|| kit::unreadable("LGTMeow"))?;
    let usable = rows.iter().filter_map(|row| Some(json!({"id": kit::show(&row["id"]), "url": kit::picture(&row["imageUrl"])?})));
    Ok(usable.take(MOST).collect())
}

fn markdown(picture: &str) -> String {
    format!("[![LGTMeow]({})]({HOME})", kit::bracket(picture))
}

impl App for Lgtmeow {
    fn home(&self, _command: &str, _payload: &Value) -> Value {
        json!({"grid": true})
    }

    async fn load(&self, _ctx: &ExtensionContext, _payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        let reply = kit::read(|| Request::get(PICTURES).limit(512 * 1024)).await?;
        screen["pictures"] = json!(pictures(&kit::judge(&reply, "LGTMeow")?)?);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let again = kit::refresh(view);
        let mut tiles = vec![];
        for (index, picture) in kit::array(&screen["pictures"]).iter().enumerate() {
            let url = text(picture, "url");
            let copied = markdown(url);
            let actions = vec![
                kit::copy(view, "Copy URL", &copied, "Copied as Markdown"),
                view.action("Copy URL & Paste to Frontmost App", "paste", copied),
                again.clone(),
            ];
            tiles.push(kit::tile(&format!("{index}"), &format!("#{}", text(picture, "id")), "", json!(url), actions));
        }
        if tiles.is_empty() {
            tiles.push(kit::nothing(screen, "No Pictures", "LGTMeow sent no pictures this time.", &[again]));
        }
        // The pictures have no words to search for, so typing does not hide any.
        ("Choose Image".into(), kit::collection(screen, tiles, json!({"filtering": false, "__hasServerSearch": true, "searchBarPlaceholder": ""})))
    }

    async fn act(&self, ctx: &ExtensionContext, _verb: &str, data: Value, _payload: &Value, _screen: &mut Value) -> Result<After, Fault> {
        let copied = data.as_str().unwrap_or_default();
        kit::copy_text(ctx, copied).await?;
        let reply = ctx.host("host.clipboard.pasteText", json!({"text": copied})).await?;
        ui::checked(reply, "It is copied, but Tezbar could not paste it into the other app")?;
        Ok(After::Said("Pasted".into()))
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Lgtmeow, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_secure_pictures_are_used() {
        let answer = json!([
            {"id": 7, "imageUrl": "https://a.example/7.webp"}, {"id": 8, "imageUrl": "http://a.example/8.webp"},
            {"id": 9, "imageUrl": "javascript:x"}, {"id": 10}, null, "x",
        ]);
        assert_eq!(pictures(&answer).unwrap(), [json!({"id": "7", "url": "https://a.example/7.webp"})]);
        assert!(pictures(&json!({"error": 1})).is_err());
        assert_eq!(pictures(&json!([])).unwrap(), [] as [Value; 0]);
    }

    #[test]
    fn the_copied_text_is_a_linked_picture() {
        assert_eq!(markdown("https://a.example/7.webp"), "[![LGTMeow](https://a.example/7.webp)](https://lgtmeow.com)");
        assert_eq!(markdown("https://a.example/7).webp"), "[![LGTMeow](https://a.example/7%29.webp)](https://lgtmeow.com)");
    }
}
