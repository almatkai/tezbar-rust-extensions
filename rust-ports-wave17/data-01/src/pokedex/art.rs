//! Addresses of artwork, and which forms the artwork of a style exists for.
use crate::kit::{self, text};
use serde_json::Value;

const SPRITES: &str = "https://raw.githubusercontent.com/PokeAPI/sprites/refs/heads/master/sprites/pokemon";
const ASSETS: &str = "https://raw.githubusercontent.com/anhthang/pokedex-assets/refs/heads/main/assets";

pub struct Art<'a> {
    /// `official`, `bw`, `sv` or `go`.
    pub style: &'a str,
    pub shiny: bool,
}

/// One form of a species.
pub struct Form<'a> {
    pub name: &'a str,
    /// Its own number at PokéAPI, which starts at 10001 for all but the first.
    pub id: u64,
    /// Its place among the forms that are shown.
    pub index: usize,
    /// Another look of the same creature, without a number of its own.
    pub look: bool,
}

impl Art<'_> {
    pub fn image(&self, species: u64, form: Option<&Form>) -> String {
        let name = form.map_or("", |form| form.name);
        let own = match form {
            Some(form) if form.look && !form.name.is_empty() => format!("{}-{}", form.id, form.name),
            Some(form) => form.id.to_string(),
            None => species.to_string(),
        };
        let shiny = if self.shiny { "/shiny" } else { "" };
        match self.style {
            "bw" if name == "female" => format!("{SPRITES}{shiny}/female/{species}.png"),
            "bw" => format!("{SPRITES}{shiny}/{own}.png"),
            "sv" | "go" => {
                let file = if name.is_empty() || form.is_some_and(|form| form.index == 0) { species.to_string() } else { format!("{species}-{name}") };
                // There are no shiny pictures in the first set.
                if self.style == "sv" { format!("{ASSETS}/scarlet_violet/{file}.png") } else { format!("{ASSETS}/go{shiny}/{file}.png") }
            }
            _ if self.shiny => format!("{SPRITES}/other/official-artwork/shiny/{own}.png"),
            _ => {
                let part = form.filter(|form| form.index > 0).map(|form| format!("_f{}", form.index + 1)).unwrap_or_default();
                format!("https://www.pokemon.com/static-assets/content-assets/cms2/img/pokedex/full/{species:03}{part}.png")
            }
        }
    }

    /// The picture of one that may be a form, when its place among the forms is not known.
    pub fn single(&self, species: u64, own: u64, name: &str) -> String {
        if species == own {
            self.image(species, None)
        } else if self.style == "official" && !self.shiny {
            format!("{SPRITES}/other/official-artwork/{own}.png")
        } else {
            self.image(species, Some(&Form { name, id: own, index: 1, look: false }))
        }
    }

    /// The varieties that pokemon.com has pictures of, where it lacks some.
    fn varieties(&self, species: u64) -> Option<&'static [&'static str]> {
        if self.style != "official" {
            return None;
        }
        Some(match species {
            25 => &["pikachu", "pikachu-gmax"],
            555 => &["darmanitan-standard", "darmanitan-galar-standard"],
            658 => &["greninja", "greninja-ash", "greninja-mega"],
            678 => &["meowstic-male", "meowstic-female", "meowstic-male-mega"],
            718 => &["zygarde-50", "zygarde-10-power-construct", "zygarde-complete", "zygarde-mega"],
            744 => &["rockruff"],
            774 => &["minior-red-meteor", "minior-red"],
            778 => &["mimikyu-disguised"],
            845 => &["cramorant"],
            849 => &["toxtricity-amped", "toxtricity-low-key", "toxtricity-amped-gmax"],
            875 => &["eiscue-ice"],
            893 => &["zarude-dada"],
            1007 => &["koraidon"],
            1008 => &["miraidon"],
            _ => return None,
        })
    }

    /// The looks of the first variety that have pictures, where some have none.
    fn looks(&self, species: u64) -> Option<&'static [&'static str]> {
        Some(match (species, self.style) {
            (664 | 665, _) | (201 | 493 | 649 | 716 | 869, "official") => &[],
            (666, "official") => &["meadow", "continental", "garden", "elegant", "marine", "high-plains", "river", "fancy"],
            (669..=671, "official") => &["red"],
            (676, "official") => &["natural", "heart", "star", "diamond"],
            _ => return None,
        })
    }

    /// The forms to show: a variety, the look of it, and whether the look has no number of its own.
    pub fn forms<'v>(&self, species: u64, all: &'v [Value]) -> Vec<(&'v Value, &'v Value, bool)> {
        let known = self.varieties(species);
        let mut out = vec![];
        for (index, one) in all.iter().filter(|one| known.is_none_or(|known| known.contains(&text(one, "name")))).enumerate() {
            let looks = kit::array(&one["pokemonforms"]);
            let wanted = self.looks(species);
            if index > 0 || wanted.is_some_and(<[_]>::is_empty) {
                out.extend(looks.first().map(|look| (one, look, false)));
                continue;
            }
            match wanted {
                Some(wanted) => {
                    let found = wanted.iter().filter_map(|name| looks.iter().find(|look| text(look, "form_name") == *name));
                    out.extend(found.enumerate().map(|(place, look)| (one, look, place > 0)));
                }
                None => out.extend(looks.iter().enumerate().map(|(place, look)| (one, look, place > 0))),
            }
        }
        out
    }
}

/// The usual color of a type.
pub fn color(name: &str) -> &'static str {
    match name {
        "fire" => "#e56c3e",
        "water" => "#5185c5",
        "electric" => "#f6d851",
        "grass" => "#66a945",
        "ice" => "#6dc8eb",
        "fighting" => "#e09c40",
        "poison" => "#735198",
        "ground" => "#9c7743",
        "flying" => "#a2c3e7",
        "psychic" => "#dd6b7b",
        "bug" => "#9fa244",
        "rock" => "#bfb889",
        "ghost" => "#684870",
        "dragon" => "#535ca8",
        "dark" => "#4c4948",
        "steel" => "#69a9c7",
        "fairy" => "#dab4d4",
        _ => "#949495",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn pictures_follow_the_style() {
        let art = |style, shiny| Art { style, shiny };
        let form = Form { name: "mega", id: 10_050, index: 2, look: false };
        assert!(art("official", false).image(7, None).ends_with("/full/007.png"));
        assert!(art("official", false).image(7, Some(&form)).ends_with("/full/007_f3.png"));
        assert!(art("official", true).image(7, Some(&form)).ends_with("/official-artwork/shiny/10050.png"));
        assert!(art("official", false).single(7, 10_050, "mega").ends_with("/official-artwork/10050.png"));
        assert!(art("sv", true).image(7, Some(&form)).ends_with("/scarlet_violet/7-mega.png"));
        assert!(art("go", true).image(7, None).ends_with("/go/shiny/7.png"));
        assert!(art("bw", false).image(7, Some(&Form { name: "b", id: 7, index: 1, look: true })).ends_with("/pokemon/7-b.png"));
        assert!(art("bw", true).image(7, Some(&Form { name: "female", id: 7, index: 1, look: true })).ends_with("/shiny/female/7.png"));
    }

    #[test]
    fn only_forms_with_pictures_are_shown() {
        let look = |name: &str| json!({"form_name": name});
        let all = [json!({"name": "a", "pokemonforms": [look("red"), look("blue")]}), json!({"name": "a-mega", "pokemonforms": [look("mega"), look("x")]}), json!({"name": "a-none"})];
        let names = |species: u64, style: &str| Art { style, shiny: false }.forms(species, &all).iter().map(|(_, form, look)| format!("{}{look}", text(form, "form_name"))).collect::<Vec<_>>();
        assert_eq!(names(2, "official"), ["redfalse", "bluetrue", "megafalse"]);
        assert_eq!(names(670, "official"), ["redfalse", "megafalse"]);
        assert_eq!(names(664, "go"), ["redfalse", "megafalse"]);
        assert!(names(25, "official").is_empty() && names(25, "bw").len() == 3);
    }
}
