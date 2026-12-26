//! The functions the layout knows, with a line of help for most of them.
use std::{collections::HashMap, sync::LazyLock};

/// `NAME | what it does | parameters | example parameters`, below the name of the category.
const HELP: &str = include_str!("functions.txt");

/// Names of the French Excel that have no help.
const FRENCH: &str = "SI SIS ET OU NON SIERREUR SINA ESTERREUR ESTNA ESTVIDE ESTNUM ESTTEXTE
SOMME SOMME.SI SOMME.SI.ENS SOMMEPROD MOYENNE MOYENNE.SI MOYENNE.SI.ENS NB NBVAL NB.VIDE NB.SI NB.SI.ENS MEDIANE ECARTYPE
ARRONDI ARRONDI.SUP ARRONDI.INF PLAFOND PLANCHER TRONQUE ENT RACINE PUISSANCE ALEA ALEA.ENTRE.BORNES
RECHERCHEV RECHERCHEH RECHERCHEX RECHERCHE EQUIV CHOISIR DECALER LIGNE COLONNE LIGNES COLONNES
CONCATENER JOINDRE.TEXTE GAUCHE DROITE STXT NBCAR CHERCHE TROUVE SUBSTITUE REMPLACER MAJUSCULE MINUSCULE NOMPROPRE SUPPRESPACE EPURAGE CNUM TEXTE CAR
AUJOURDHUI MAINTENANT TEMPS ANNEE MOIS JOUR HEURE SECONDE JOURSEM NO.SEMAINE SERIE.JOUR.OUVRE NB.JOURS.OUVRES MOIS.DECALER FIN.MOIS DATEVAL TEMPSVAL
VPM VA VC TAUX NPM VAN TRI TRID VAND BDSOMME BDMOYENNE BDNB BDNBVAL BDMAX BDMIN FILTRE TRIER TRIER.PAR
CREER.MATRICE APPLIQUER REDUIRE ANALYSER CREER.ALEA.MATRICE BASCULER SOUS.TOTAL PREVISION TENDANCE DROITEREG LOGREG CROISSANCE RANG PERCENTRANG
CORRELATION COEFFICIENT.R2 ORDONNEE.ORIGINE PENTE CENTRER.REDUIRE PROBABILITE BINOM.DIST PERMUTATION TEST.KHIDEUX TEST.Z TEST.T TEST.F
MOYENNE.GEOMETRIQUE MOYENNE.HARMONIQUE MOYENNE.TRIMMEE PETIT GRAND NBVAL.UNIQUE PAR.LIGNE PAR.COLONNE INTERVALLE.CONFIANCE
SOMME.CARRES.ECARTS MOYENNE.ECARTS ECARTYPE.POP ECARTYPE.ECHE VAR.POP VAR.ECHE MOYENNEA PRODUIT SOMME.CARRES SOMME.DIFF.CARRES
SOMME.SOMME.CARRES SOMME.DIFF.CARRES.Y INVERSE.MATRICE PRODUIT.MATRICE DETERMINANT.MATRICE";

/// Those of the list above that may stand with empty brackets.
const FRENCH_ALONE: [&str; 6] = ["AUJOURDHUI", "MAINTENANT", "ALEA", "LIGNE", "COLONNE", "CREER.ALEA.MATRICE"];

pub struct Help {
    pub category: &'static str,
    pub about: &'static str,
    parameters: &'static str,
    example: &'static str,
}

impl Help {
    pub fn syntax(&self, name: &str) -> String {
        format!("{name}({})", self.parameters)
    }

    pub fn example(&self, name: &str) -> String {
        format!("={name}({})", self.example)
    }
}

static KNOWN: LazyLock<HashMap<&str, Option<Help>>> = LazyLock::new(|| {
    let mut known: HashMap<&str, Option<Help>> = FRENCH.split_whitespace().map(|name| (name, None)).collect();
    let mut category = "";
    for line in HELP.lines() {
        if let Some(name) = line.strip_prefix("# ") {
            category = name.trim();
            continue;
        }
        let mut parts = line.splitn(4, '|').map(str::trim);
        if let (Some(name), Some(about), Some(parameters), Some(example)) = (parts.next(), parts.next(), parts.next(), parts.next()) {
            known.insert(name, Some(Help { category, about, parameters, example }));
        }
    }
    known
});

/// The name of a function in capitals, if it is a known one.
pub fn canonical(name: &str) -> Option<&'static str> {
    KNOWN.get_key_value(name.to_uppercase().as_str()).map(|(name, _)| *name)
}

pub fn help(name: &str) -> Option<&'static Help> {
    KNOWN.get(name)?.as_ref()
}

/// Whether a function can be called without any value, such as TODAY().
pub fn takes_nothing(name: &str) -> bool {
    match help(name) {
        Some(help) if name != "LAMBDA" => help.parameters.is_empty() || help.parameters.split(", ").all(|parameter| parameter.starts_with('[')),
        Some(_) => false,
        None => FRENCH_ALONE.contains(&name),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_line_of_help_can_be_read() {
        let lines = HELP.lines().filter(|line| !line.starts_with('#')).count();
        assert_eq!(KNOWN.values().flatten().count(), lines);
        assert_eq!(lines, 209);
        for (name, help) in KNOWN.iter() {
            assert_eq!(canonical(&name.to_lowercase()), Some(*name));
            if let Some(help) = help {
                assert!(!help.about.is_empty() && !help.category.is_empty(), "{name}");
                assert_eq!(help.parameters.is_empty(), help.example.is_empty(), "{name}");
            }
        }
    }

    #[test]
    fn some_functions_need_no_value() {
        for name in ["TODAY", "NOW", "RAND", "ROW", "COLUMN", "RANDARRAY", "AUJOURDHUI"] {
            assert!(takes_nothing(name), "{name}");
        }
        for name in ["SUM", "LAMBDA", "REDUCE", "SOMME", "MAP"] {
            assert!(!takes_nothing(name), "{name}");
        }
        assert_eq!(help("ROUND").map(|help| help.syntax("ROUND")).as_deref(), Some("ROUND(number, num_digits)"));
        assert_eq!(help("TODAY").map(|help| help.example("TODAY")).as_deref(), Some("=TODAY()"));
    }
}
