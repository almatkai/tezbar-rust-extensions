//! Slugify: text to the last part of a web address.
use crate::shared;
use serde_json::{json, Value};
use std::{collections::HashMap, sync::OnceLock};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};
use unicode_normalization::UnicodeNormalization;

const LIMIT: usize = 100_000;

/// Lower case letters that do not become a Latin letter by dropping an accent.
const LETTERS: &str = "\
ß=ss æ=ae ð=d ø=o þ=th đ=dj ħ=h ı=i ł=l ŋ=ng œ=oe ŧ=t ƒ=f ə=e ǉ=lj ǌ=nj ª=a º=o \
α=a β=b γ=g δ=d ε=e ζ=z η=h θ=8 ι=i κ=k λ=l μ=m ν=n ξ=3 ο=o π=p ρ=r ς=s σ=s τ=t υ=y φ=f χ=x ψ=ps ω=w \
а=a б=b в=v г=g д=d е=e ё=yo ж=zh з=z и=i й=j к=k л=l м=m н=n о=o п=p р=r с=s т=t у=u ф=f х=h ц=c ч=ch ш=sh щ=sh \
ъ=u ы=y ь= э=e ю=yu я=ya ђ=dj є=ye і=i ї=yi ј=j љ=lj њ=nj ћ=c џ=dz ґ=g ғ=gh қ=kh ң=ng ү=ue ұ=u һ=h ә=ae ө=oe ў=u \
ա=a բ=b գ=g դ=d ե=e զ=z է=e ը=y թ=t ժ=jh ի=i լ=l խ=x ծ=c կ=k հ=h ձ=d ղ=gh ճ=tw մ=m յ=y ն=n շ=sh ո=o չ=ch պ=p ջ=j \
ռ=r ս=s վ=v տ=t ր=r ց=c ւ=w փ=p ք=q օ=o ֆ=f և=ev \
ა=a ბ=b გ=g დ=d ე=e ვ=v ზ=z თ=t ი=i კ=k ლ=l მ=m ნ=n ო=o პ=p ჟ=zh რ=r ს=s ტ=t უ=u ფ=f ქ=k ღ=gh ყ=q შ=sh ჩ=ch ც=ts \
ძ=dz წ=ts ჭ=ch ხ=kh ჯ=j ჰ=h \
ء=a آ=aa أ=a ؤ=u إ=i ئ=e ا=a ب=b ة=h ت=t ث=th ج=j ح=h خ=kh د=d ذ=th ر=r ز=z س=s ش=sh ص=s ض=dh ط=t ظ=z ع=a غ=gh \
ف=f ق=q ك=k ل=l م=m ن=n ه=h و=w ى=a ي=y پ=p چ=ch ژ=zh ک=k گ=g ی=y \
٠=0 ١=1 ٢=2 ٣=3 ٤=4 ٥=5 ٦=6 ٧=7 ٨=8 ٩=9 ۰=0 ۱=1 ۲=2 ۳=3 ۴=4 ۵=5 ۶=6 ۷=7 ۸=8 ۹=9";

const SIGNS: &[(char, &str)] = &[
    ('$', "dollar"), ('%', "percent"), ('&', "and"), ('<', "less"), ('>', "greater"), ('|', "or"),
    ('¢', "cent"), ('£', "pound"), ('¤', "currency"), ('¥', "yen"), ('€', "euro"), ('₴', "hryvnia"),
    ('₸', "kazakhstani tenge"), ('₹', "indian rupee"), ('₺', "turkish lira"), ('₽', "russian ruble"), ('₿', "bitcoin"),
    ('₩', "won"), ('₫', "dong"), ('₪', "new shequel"), ('₱', "peso"), ('₦', "naira"), ('₭', "kip"), ('₮', "tugrik"),
    ('₲', "guarani"), ('₵', "cedi"), ('﷼', "rial"), ('฿', "baht"), ('元', "yuan"), ('円', "yen"),
    ('©', "(c)"), ('®', "(r)"), ('™', "tm"), ('℠', "sm"), ('∑', "sum"), ('∞', "infinity"), ('♥', "love"), ('∂', "d"),
    ('∆', "delta"), ('–', "-"), ('‘', "'"), ('’', "'"), ('“', "\""), ('”', "\""), ('„', "\""), ('†', "+"), ('•', "*"), ('…', "..."),
];

fn table() -> &'static HashMap<char, &'static str> {
    static TABLE: OnceLock<HashMap<char, &'static str>> = OnceLock::new();
    TABLE.get_or_init(|| {
        let letters = LETTERS.split_whitespace().filter_map(|pair| {
            let (letter, latin) = pair.split_once('=')?;
            Some((letter.chars().next()?, latin))
        });
        letters.chain(SIGNS.iter().copied()).collect()
    })
}

/// The Latin spelling of one character, if it has another one.
fn latin(c: char) -> Option<String> {
    let known = |c: char| table().get(&c).map(|text| (*text).to_owned());
    if c.is_ascii_alphanumeric() {
        return None;
    }
    if let Some(text) = known(c) {
        return Some(text);
    }
    let mut lower = c.to_lowercase();
    if let (Some(small), None, true) = (lower.next(), lower.next(), c.is_uppercase()) {
        if let Some(text) = known(small) {
            // Russian and Ukrainian names are written "Zhanna", ligatures "AE".
            let name = matches!(c, 'А'..='Я' | 'Ё' | 'Є' | 'Ї');
            let mut chars = text.chars();
            return Some(match chars.next().filter(|_| name) {
                Some(first) => first.to_uppercase().chain(chars).collect(),
                None => text.to_uppercase(),
            });
        }
    }
    let base = c.nfd().next().filter(|base| *base != c)?;
    if base.is_ascii() { Some(base.to_string()) } else { latin(base) }
}

fn slug(text: &str, replacement: char, lower: bool, strict: bool) -> String {
    let allowed = |c: &char| {
        c.is_whitespace() || c.is_ascii_alphanumeric() || (!strict && "_$*+~.()'\"!-:@".contains(*c))
    };
    let mut plain = String::new();
    for c in text.nfc() {
        let own = latin(c).unwrap_or_else(|| c.to_string());
        if own.chars().eq([replacement]) {
            plain.push(' ');
        } else {
            plain.extend(own.chars().filter(allowed));
        }
    }
    let joined = plain.split_whitespace().collect::<Vec<_>>().join(&replacement.to_string());
    if lower { joined.to_ascii_lowercase() } else { joined }
}

fn show(state: &mut Value) -> Value {
    let typed = ui::text(state, "typed");
    let source = if typed.is_empty() { ui::text(state, "text") } else { typed }.to_owned();
    let strict = state["strict"] != false;
    let mut view = View::default();
    let kinds = [("default", '-', true, "Lower case"), ("noLower", '-', false, "Case kept"), ("underscore", '_', true, "Lower case, underscores"), ("underscoreNoLower", '_', false, "Case kept, underscores")];
    let mut rows = vec![];
    for (id, replacement, lower, about) in kinds {
        let slug = slug(&source, replacement, lower, strict);
        if !slug.is_empty() {
            let actions = vec![view.action("Copy to Clipboard", "copy", slug.as_str()), view.action("Paste", "paste", slug.as_str())];
            rows.push(ui::list_item(id, &shared::short(&slug, 2000), about, None, actions));
        }
    }
    let children = if !rows.is_empty() {
        vec![ui::section(&format!("Input: {}", shared::short(&ui::clean_line(&source, 400), 80)), rows)]
    } else if source.trim().is_empty() {
        let why = "Type some text, or select or copy it before you open this command.";
        vec![ui::empty("List.EmptyView", "Nothing to Slugify", why, &[])]
    } else {
        vec![ui::empty("List.EmptyView", "Nothing Is Left", "This text has no letters or digits that fit in a slug.", &[])]
    };
    let chosen = if strict { "1" } else { "0" };
    let modes = view.dropdown("Strict removes all punctuation", chosen, "strict", [("1", "Strict"), ("0", "Not Strict")].into_iter());
    let props = json!({"__hasServerSearch": true, "filtering": false, "searchBarPlaceholder": "Text to slugify", "searchBarAccessory": modes});
    shared::finish(view, state, "Slugify", ui::node("List", props, children))
}

async fn replace_clipboard(ctx: &ExtensionContext, payload: &Value) -> CoreResult {
    let text = shared::clipboard(ctx).await?;
    if text.trim().is_empty() {
        return Err("There is no text on the clipboard. Copy some text first.".into());
    }
    let strict = payload["argumentValues"]["strict"] != "0";
    let slug = slug(shared::head(&text, LIMIT), '-', true, strict);
    if slug.is_empty() {
        return Err("No letters or digits are left of this text, so the clipboard was not changed".into());
    }
    shared::copy(ctx, &slug).await?;
    Ok(sdk::no_view(&format!("Copied slug: {}", shared::short(&slug, 100))))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" if command == "slugify" => return replace_clipboard(ctx, payload).await,
        "extension:run-command" => {
            let mut text = shared::selection(ctx).await;
            shared::show_window(ctx).await;
            if text.trim().is_empty() {
                text = shared::clipboard(ctx).await.unwrap_or_default();
            }
            *state = json!({"typed": "", "text": shared::head(&text, LIMIT), "strict": true});
        }
        "extension:search-text-changed" => state["typed"] = json!(shared::head(ui::text(payload, "searchText"), LIMIT)),
        "extension:invoke-action" => {
            let (verb, data) = ui::route(state, payload).unwrap_or_default();
            let slug = data.as_str().unwrap_or_default();
            match verb.as_str() {
                "copy" => return ui::copy_text(ctx, slug, "Copied to the clipboard").await,
                "paste" => return shared::paste(ctx, slug).await,
                "strict" => state["strict"] = json!(payload["formValues"]["value"] != "0"),
                _ => {}
            }
        }
        _ => return Ok(sdk::unchanged()),
    }
    Ok(show(state))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letters_become_latin() {
        for (text, expected) in [
            ("Привет, Мир!", "privet-mir"),
            ("Щука ёж объявление Їжак", "shuka-yozh-obuyavlenie-yizhak"),
            ("Қазақстан Әлем", "khazakhstan-aelem"),
            ("Crème Brûlée Straße Øre", "creme-brulee-strasse-ore"),
            ("Ελλάδα ψωμί", "ellada-pswmi"),
            ("Tiếng Việt", "tieng-viet"),
            ("a & b | c 100%", "a-and-b-or-c-100percent"),
            ("50 € ₸", "50-euro-kazakhstani-tenge"),
            ("cafe\u{301} 👋 日本", "cafe"),
            ("  a \n\t b--c  ", "a-b-c"),
            ("მთავარი", "mtavari"),
        ] {
            assert_eq!(slug(text, '-', true, true), expected, "{text}");
        }
        assert_eq!(slug("Жанна Æsir ЖЖ", '_', false, true), "Zhanna_AEsir_ZhZh");
    }

    #[test]
    fn strict_drops_punctuation() {
        assert_eq!(slug("Foo_bar: (v1.2)!", '-', true, false), "foo_bar:-(v1.2)!");
        assert_eq!(slug("Foo_bar: (v1.2)!", '-', true, true), "foobar-v12");
        assert_eq!(slug("Foo_bar-baz", '_', false, false), "Foo_bar-baz");
        assert_eq!(slug("Foo_bar-baz", '_', false, true), "Foo_barbaz");
        assert_eq!(slug("“Hi” – there…", '-', true, false), "\"hi\"-there...");
        assert_eq!(slug("👋", '-', true, false), "");
    }
}
