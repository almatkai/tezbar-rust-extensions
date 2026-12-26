//! Balatro Compendium: the cards of the game Balatro and what they do. Texts and pictures are not
//! part of this package. They are read from the files of the original extension at one commit and
//! kept in the folder of this extension, so they are there without a network later.
use crate::{
    kit::{self, fact, mark, text, After, App, Fact, Fault, Page, Row, View},
    pinned,
};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

/// One kind of cards.
struct Kind {
    command: &'static str,
    title: &'static str,
    /// The folder of the pictures.
    folder: &'static str,
    placeholder: &'static str,
    /// The field behind the title of a row.
    subtitle: &'static str,
    /// What the action says: its label, the title of the message and the field.
    tells: Option<(&'static str, &'static str, &'static str)>,
}

const fn kind(command: &'static str, title: &'static str, placeholder: &'static str) -> Kind {
    Kind { command, title, folder: command, placeholder, subtitle: "Effect", tells: None }
}

const UNLOCK: &str = "Unlock Requirement";

const KINDS: &[Kind] = &[
    Kind { tells: Some((UNLOCK, UNLOCK, "UnlockRequirement")), ..kind("jokers", "Jokers", "Searching by Joker's name...") },
    kind("tarot", "Tarot Cards", "Searching by Tarot's name..."),
    Kind { tells: Some(("Unlock", UNLOCK, "UnlockRequirement")), ..kind("decks", "Decks", "Searching by Deck's name...") },
    Kind { subtitle: "HandType", ..kind("planets", "Planets", "Searching by Planet's name...") },
    kind("spectral", "Spectral", "Searching by Spectral's name..."),
    Kind { folder: "vouchers", tells: Some(("Upgrade", "Upgrade", "Upgrade")), ..kind("voucher", "Vouchers", "Searching by Voucher's name...") },
    Kind { folder: "vouchers", tells: Some(("Downgrade", "Downgrade", "Downgrade")), ..kind("vouchersplus", "Vouchers+", "Searching by Voucher's name...") },
    kind("enhancements", "Enhancements", "Searching by Enhancement's name..."),
    kind("seals", "Seals", "Searching by Seal's name..."),
    kind("tags", "Tags", "Searching by Tag's name..."),
    Kind { tells: Some(("How much to beat", "How much to beat", "Beat")), ..kind("blinds", "Blinds", "Searching by Blind name...") },
    Kind { subtitle: "", tells: Some(("Cost", "Cost", "Cost")), ..kind("boosters", "Boosters", "Searching by Booster's name...") },
];

fn find(command: &str) -> &'static Kind {
    KINDS.iter().find(|kind| kind.command == command).unwrap_or(&KINDS[0])
}

const RARITIES: &[(&str, &str)] = &[("Common", "#0093FF"), ("Uncommon", "#35BD86"), ("Rare", "#FF4B40"), ("Legendary", "#AB5BB5")];

fn is_png(bytes: &[u8]) -> bool {
    bytes.starts_with(b"\x89PNG\r\n\x1a\n")
}

fn is_list(bytes: &[u8]) -> bool {
    serde_json::from_slice::<Vec<Value>>(bytes).is_ok_and(|rows| !rows.is_empty())
}

fn picture(card: &Value) -> String {
    match text(card, "picture") {
        "" => String::new(),
        data => format!("![](data:image/png;base64,{data})\n\n"),
    }
}

fn panel(card: &Value, titled: bool) -> String {
    let title = if titled { format!("# {}\n\n", ui::escape_markdown(text(card, "Name"))) } else { String::new() };
    let mut out = format!("{title}{}## Effect\n\n{}", picture(card), kit::prose(text(card, "Effect")));
    if !text(card, "Type").is_empty() {
        out.push_str(&format!("\n\n## Type\n\n{}", kit::prose(text(card, "Type"))));
    }
    out
}

fn facts(card: &Value) -> Vec<Fact> {
    let rarity = text(card, "Rarity");
    let known = RARITIES.iter().find(|(name, _)| *name == rarity);
    let first = known.map_or_else(|| fact("Rarity", rarity), |(name, color)| mark("Rarity", *name, color));
    let cost = text(card, "Cost");
    let cost = if cost.is_empty() { fact("Cost", "") } else { mark("Cost", cost, "#eed535") };
    vec![first, Fact::Line, cost]
}

struct Balatro;

impl App for Balatro {
    fn home(&self, payload: &Value) -> Value {
        json!({"local": true, "kind": text(payload, "command")})
    }

    async fn load(&self, ctx: &ExtensionContext, _payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        if screen["card"].is_object() {
            return Ok(());
        }
        let kind = find(text(screen, "kind"));
        let folder = ctx.paths.data_dir.clone();
        let list = pinned::file(&folder, &format!("balatro-compendium/src/{}.json", kind.command), 512 * 1024, is_list).await?;
        let mut cards: Vec<Value> = serde_json::from_slice(&list).unwrap_or_default();
        cards.retain(|card| !text(card, "Name").is_empty());
        cards.truncate(kit::MOST);
        let jobs = cards.iter().map(|card| {
            let (folder, name) = (folder.clone(), text(card, "Appearance").to_owned());
            async move {
                if !pinned::plain_name(&name) {
                    return None;
                }
                pinned::file(&folder, &format!("balatro-compendium/assets/{}/{name}", kind.folder), 40 * 1024, is_png).await.ok()
            }
        });
        let pictures = kit::together(jobs.collect(), 12).await;
        let missing = pictures.iter().filter(|picture| picture.is_none()).count();
        for (card, bytes) in cards.iter_mut().zip(pictures) {
            if let (Some(fields), Some(bytes)) = (card.as_object_mut(), bytes) {
                fields.insert("picture".into(), STANDARD.encode(bytes).into());
            }
        }
        screen["missing"] = json!(missing);
        screen["rows"] = cards.into();
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let kind = find(text(screen, "kind"));
        let card = &screen["card"];
        if card.is_object() {
            let action = view.action("Unlock", "tell", json!({"title": UNLOCK, "text": card["UnlockRequirement"]}));
            return Page::new(kit::line(text(card, "Name")), kit::detail(&panel(card, false), &facts(card), vec![action]));
        }
        let (found, more) = kit::matching(screen, |card| text(card, "Name").to_owned());
        let mut rows = vec![];
        for card in found {
            let mut actions = vec![];
            if kind.command == "jokers" {
                actions.push(view.action("Show Joker", "push", json!({"kind": kind.command, "card": card})));
            }
            if let Some((label, title, field)) = kind.tells {
                actions.push(view.action(label, "tell", json!({"title": title, "text": card[field]})));
            }
            let id = format!("{}-{}", kind.command, text(card, "Name"));
            let mut item = Row { id: &id, title: text(card, "Name"), subtitle: text(card, kind.subtitle), actions, ..Row::default() }.build();
            kit::aside(&mut item, &panel(card, true), &[]);
            rows.push(item);
        }
        let again = kit::refresh(view);
        let rows = kit::rows_or(rows, "Nothing Found", "Try a part of the name in English.", &[again]);
        let missing = screen["missing"].as_u64().and_then(|n| usize::try_from(n).ok()).unwrap_or(0);
        let rows = if missing > 0 { vec![ui::section(&format!("{} ({} could not be loaded)", kind.title, kit::count(missing, "picture")), rows)] } else { rows };
        let mut props = kit::searched(kind.placeholder, screen, more);
        props["isShowingDetail"] = json!(true);
        Page::new(kind.title, kit::list(rows, props))
    }

    async fn act(&self, _ctx: &ExtensionContext, verb: &str, data: Value, _payload: &Value, _screen: &mut Value) -> Result<After, Fault> {
        if verb != "tell" {
            return Err(Fault::unknown());
        }
        let said = kit::line(text(&data, "text"));
        Ok(After::Said(text(&data, "title").into(), if said.is_empty() { "The compendium says nothing about this.".into() } else { said }))
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Balatro, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_command_has_its_cards() {
        for command in ["jokers", "tarot", "decks", "planets", "spectral", "voucher", "vouchersplus", "enhancements", "seals", "tags", "blinds", "boosters"] {
            assert_eq!(find(command).command, command);
        }
    }

    #[test]
    fn panels_show_untrusted_text_as_text() {
        let card = json!({"Name": "A # b", "Effect": "+4 *Mult* ♦️", "Type": "Boss", "picture": "iVBORw0K"});
        assert_eq!(panel(&card, true), "# A \\# b\n\n![](data:image/png;base64,iVBORw0K)\n\n## Effect\n\n\\+4 \\*Mult\\* ♦️\n\n## Type\n\nBoss");
        assert_eq!(panel(&json!({"Name": "A"}), false), "## Effect\n\n");
    }

    #[test]
    fn only_pictures_and_lists_are_kept() {
        assert!(is_png(b"\x89PNG\r\n\x1a\nrest") && !is_png(b"<html>") && !is_png(b""));
        assert!(is_list(b"[{}]") && !is_list(b"[]") && !is_list(b"{}") && !is_list(b"404"));
    }

    #[test]
    fn strange_rarities_have_no_color() {
        assert!(matches!(&facts(&json!({"Rarity": "Rare", "Cost": "$2"}))[0], Fact::Tags(_, tags) if tags[0].1 == "#FF4B40"));
        assert!(matches!(&facts(&json!({"Rarity": "Новая"}))[0], Fact::Text(..)));
    }
}
