//! What symbols are called in LaTeX and in Typst.
use std::{collections::HashMap, sync::OnceLock};

/// LaTeX name without the backslash, Typst name. Where several LaTeX names share a Typst name,
/// the first one is used for the way back.
const SYMBOLS: &[(&str, &str)] = &[
    // Greek
    ("alpha", "alpha"), ("beta", "beta"), ("gamma", "gamma"), ("delta", "delta"), ("epsilon", "epsilon.alt"),
    ("varepsilon", "epsilon"), ("zeta", "zeta"), ("eta", "eta"), ("theta", "theta"), ("vartheta", "theta.alt"),
    ("iota", "iota"), ("kappa", "kappa"), ("varkappa", "kappa.alt"), ("lambda", "lambda"), ("mu", "mu"), ("nu", "nu"),
    ("xi", "xi"), ("omicron", "omicron"), ("pi", "pi"), ("varpi", "pi.alt"), ("rho", "rho"), ("varrho", "rho.alt"),
    ("sigma", "sigma"), ("varsigma", "sigma.alt"), ("tau", "tau"), ("upsilon", "upsilon"), ("phi", "phi.alt"),
    ("varphi", "phi"), ("chi", "chi"), ("psi", "psi"), ("omega", "omega"), ("digamma", "digamma"),
    ("Gamma", "Gamma"), ("Delta", "Delta"), ("Theta", "Theta"), ("Lambda", "Lambda"), ("Xi", "Xi"), ("Pi", "Pi"),
    ("Sigma", "Sigma"), ("Upsilon", "Upsilon"), ("Phi", "Phi"), ("Psi", "Psi"), ("Omega", "Omega"),
    // Letters and constants
    ("infty", "infinity"), ("partial", "partial"), ("nabla", "nabla"), ("hbar", "planck"), ("hslash", "planck"), ("ell", "ell"),
    ("Re", "Re"), ("Im", "Im"), ("aleph", "aleph"), ("beth", "beth"), ("gimel", "gimel"), ("daleth", "daleth"),
    ("wp", "wp"), ("imath", "dotless.i"), ("jmath", "dotless.j"), ("emptyset", "emptyset"), ("varnothing", "nothing"),
    ("degree", "degree"), ("angle", "angle"), ("measuredangle", "angle.arc"), ("sphericalangle", "angle.spheric"),
    ("top", "top"), ("bot", "bot"), ("prime", "prime"), ("backprime", "prime.rev"), ("dagger", "dagger"),
    ("ddagger", "dagger.double"), ("S", "section"), ("P", "pilcrow"), ("copyright", "copyright"), ("pounds", "pound"),
    ("checkmark", "checkmark"), ("maltese", "maltese"), ("mho", "Omega.inv"), ("complement", "complement"),
    // Relations
    ("leq", "<="), ("le", "<="), ("geq", ">="), ("ge", ">="), ("neq", "!="), ("ne", "!="), ("ll", "<<"), ("gg", ">>"),
    ("lll", "<<<"), ("ggg", ">>>"), ("equiv", "equiv"), ("approx", "approx"), ("approxeq", "approx.eq"), ("sim", "tilde.op"),
    ("simeq", "tilde.eq"), ("cong", "tilde.equiv"), ("nsim", "tilde.not"), ("propto", "prop"), ("coloneqq", ":="),
    ("eqqcolon", "=:"), ("triangleq", "eq.delta"), ("doteq", "eq.dot"), ("prec", "prec"), ("succ", "succ"),
    ("preceq", "prec.eq"), ("succeq", "succ.eq"), ("precsim", "prec.tilde"), ("succsim", "succ.tilde"),
    ("nprec", "prec.not"), ("nsucc", "succ.not"), ("leqslant", "lt.eq.slant"), ("geqslant", "gt.eq.slant"),
    ("lesssim", "lt.tilde"), ("gtrsim", "gt.tilde"), ("lessgtr", "lt.gt"), ("gtrless", "gt.lt"), ("nless", "lt.not"),
    ("ngtr", "gt.not"), ("nleq", "lt.eq.not"), ("ngeq", "gt.eq.not"), ("asymp", "asymp"), ("bowtie", "bowtie"),
    ("parallel", "parallel"), ("nparallel", "parallel.not"), ("perp", "perp"), ("mid", "divides"), ("nmid", "divides.not"),
    ("vdash", "tack.r"), ("dashv", "tack.l"), ("vDash", "tack.r.double"), ("models", "models"), ("Vdash", "forces"),
    // Sets
    ("in", "in"), ("notin", "in.not"), ("ni", "in.rev"), ("subset", "subset"), ("supset", "supset"),
    ("subseteq", "subset.eq"), ("supseteq", "supset.eq"), ("subsetneq", "subset.neq"), ("supsetneq", "supset.neq"),
    ("nsubseteq", "subset.eq.not"), ("nsupseteq", "supset.eq.not"), ("sqsubset", "subset.sq"), ("sqsupset", "supset.sq"),
    ("sqsubseteq", "subset.eq.sq"), ("sqsupseteq", "supset.eq.sq"), ("cup", "union"), ("cap", "inter"), ("uplus", "union.plus"),
    ("sqcup", "union.sq"), ("sqcap", "inter.sq"), ("setminus", "without"), ("smallsetminus", "without"),
    ("Cup", "union.double"), ("Cap", "inter.double"),
    // Logic
    ("forall", "forall"), ("exists", "exists"), ("nexists", "exists.not"), ("neg", "not"), ("lnot", "not"), ("land", "and"),
    ("wedge", "and"), ("lor", "or"), ("vee", "or"), ("therefore", "therefore"), ("because", "because"),
    ("barwedge", "and.dash"), ("curlywedge", "and.curly"), ("curlyvee", "or.curly"),
    // Operators
    ("pm", "plus.minus"), ("mp", "minus.plus"), ("times", "times"), ("div", "div"), ("cdot", "dot.op"), ("ast", "ast"),
    ("star", "star.op"), ("circ", "compose"), ("bullet", "bullet"), ("oplus", "plus.o"), ("ominus", "minus.o"),
    ("otimes", "times.o"), ("oslash", "slash.o"), ("odot", "dot.o"), ("boxplus", "plus.square"),
    ("boxminus", "minus.square"), ("boxtimes", "times.square"), ("boxdot", "dot.square"), ("ltimes", "times.l"),
    ("rtimes", "times.r"), ("divideontimes", "times.div"), ("dotplus", "plus.dot"), ("wr", "wreath"), ("amalg", "product.co"),
    ("diamond", "diamond.stroked.small"), ("bigcirc", "circle.big"), ("backslash", "backslash"),
    // Large operators
    ("sum", "sum"), ("prod", "product"), ("coprod", "product.co"), ("int", "integral"), ("iint", "integral.double"),
    ("iiint", "integral.triple"), ("iiiint", "integral.quad"), ("oint", "integral.cont"), ("oiint", "integral.surf"),
    ("oiiint", "integral.vol"), ("bigcup", "union.big"), ("bigcap", "inter.big"), ("bigvee", "or.big"),
    ("bigwedge", "and.big"), ("bigoplus", "plus.o.big"), ("bigotimes", "times.o.big"), ("bigodot", "dot.o.big"),
    ("biguplus", "union.plus.big"), ("bigsqcup", "union.sq.big"),
    // Arrows
    ("to", "->"), ("rightarrow", "->"), ("gets", "<-"), ("leftarrow", "<-"), ("uparrow", "arrow.t"),
    ("downarrow", "arrow.b"), ("leftrightarrow", "<->"), ("updownarrow", "arrow.t.b"), ("Rightarrow", "=>"),
    ("Leftarrow", "arrow.l.double"), ("Uparrow", "arrow.t.double"), ("Downarrow", "arrow.b.double"),
    ("Leftrightarrow", "<=>"), ("Updownarrow", "arrow.t.b.double"), ("implies", "==>"), ("Longrightarrow", "==>"),
    ("impliedby", "<=="), ("Longleftarrow", "<=="), ("iff", "<==>"), ("Longleftrightarrow", "<==>"), ("mapsto", "|->"),
    ("longmapsto", "arrow.r.long.bar"), ("longrightarrow", "-->"), ("longleftarrow", "<--"),
    ("longleftrightarrow", "<-->"), ("hookrightarrow", "arrow.r.hook"), ("hookleftarrow", "arrow.l.hook"),
    ("rightharpoonup", "harpoon.rt"), ("rightharpoondown", "harpoon.rb"), ("leftharpoonup", "harpoon.lt"),
    ("leftharpoondown", "harpoon.lb"), ("rightleftharpoons", "harpoons.rtlb"), ("leftrightharpoons", "harpoons.ltrb"),
    ("nearrow", "arrow.tr"), ("searrow", "arrow.br"), ("swarrow", "arrow.bl"), ("nwarrow", "arrow.tl"),
    ("rightsquigarrow", "arrow.r.squiggly"), ("leadsto", "arrow.r.squiggly"), ("twoheadrightarrow", "->>"),
    ("rightarrowtail", ">->"), ("nrightarrow", "arrow.r.not"), ("nleftarrow", "arrow.l.not"),
    ("nRightarrow", "arrow.r.double.not"), ("nLeftrightarrow", "arrow.l.r.double.not"), ("rightrightarrows", "arrows.rr"),
    ("rightleftarrows", "arrows.rl"), ("circlearrowleft", "arrow.ccw"), ("circlearrowright", "arrow.cw"),
    ("curvearrowleft", "arrow.ccw.half"), ("curvearrowright", "arrow.cw.half"), ("multimap", "multimap"),
    // Dots and spaces
    ("ldots", "..."), ("dots", "..."), ("dotsc", "..."), ("dotso", "..."), ("cdots", "dots.c"), ("dotsb", "dots.c"),
    ("dotsm", "dots.c"), ("dotsi", "dots.c"), ("vdots", "dots.v"), ("ddots", "dots.down"), ("quad", "quad"),
    ("qquad", "wide"), (",", "thin"), ("thinspace", "thin"), (":", "med"), (">", "med"), ("medspace", "med"), (";", "thick"),
    ("thickspace", "thick"), (" ", "space"), ("nobreakspace", "space.nobreak"),
    // Delimiters
    ("|", "bar.v.double"), ("Vert", "bar.v.double"), ("lVert", "bar.v.double"), ("rVert", "bar.v.double"), ("vert", "bar.v"),
    ("lvert", "bar.v"), ("rvert", "bar.v"), ("langle", "chevron.l"), ("rangle", "chevron.r"), ("lfloor", "floor.l"),
    ("rfloor", "floor.r"), ("lceil", "ceil.l"), ("rceil", "ceil.r"), ("llbracket", "bracket.l.stroked"),
    ("rrbracket", "bracket.r.stroked"),
    // Shapes
    ("triangle", "triangle.stroked.t"), ("bigtriangleup", "triangle.stroked.t"), ("bigtriangledown", "triangle.stroked.b"),
    ("blacktriangle", "triangle.filled.t"), ("triangleleft", "triangle.stroked.l"), ("triangleright", "triangle.stroked.r"),
    ("trianglelefteq", "lt.tri.eq"), ("trianglerighteq", "gt.tri.eq"), ("square", "square.stroked"), ("Box", "square.stroked"),
    ("blacksquare", "square.filled"), ("lozenge", "lozenge.stroked"), ("Diamond", "diamond.stroked"),
    ("bigstar", "star.filled"), ("clubsuit", "suit.club.filled"), ("diamondsuit", "suit.diamond.stroked"),
    ("heartsuit", "suit.heart.stroked"), ("spadesuit", "suit.spade.filled"), ("flat", "flat"), ("natural", "natural"),
    ("sharp", "sharp"),
];

/// Upright names that are the same on both sides.
const OPERATORS: &[&str] = &[
    "arccos", "arcsin", "arctan", "arg", "cos", "cosh", "cot", "coth", "csc", "deg", "det", "dim", "exp", "gcd", "hom", "inf",
    "ker", "lg", "lim", "liminf", "limsup", "ln", "log", "max", "min", "Pr", "sec", "sin", "sinh", "sup", "tan", "tanh",
];

/// Functions of one argument: LaTeX name, Typst name. The first of equals is used for the way back.
const FUNCTIONS: &[(&str, &str)] = &[
    ("sqrt", "sqrt"), ("hat", "hat"), ("widehat", "hat"), ("tilde", "tilde"), ("widetilde", "tilde"), ("bar", "macron"),
    ("vec", "arrow"), ("overrightarrow", "arrow"), ("overleftarrow", "arrow.l"), ("overleftrightarrow", "arrow.l.r"),
    ("dot", "dot"), ("ddot", "dot.double"), ("dddot", "dot.triple"), ("ddddot", "dot.quad"), ("acute", "acute"),
    ("grave", "grave"), ("check", "caron"), ("breve", "breve"), ("mathring", "circle"), ("overline", "overline"),
    ("underline", "underline"), ("overbrace", "overbrace"), ("underbrace", "underbrace"), ("overbracket", "overbracket"),
    ("underbracket", "underbracket"), ("cancel", "cancel"), ("boldsymbol", "bold"), ("bm", "bold"), ("symbf", "bold"),
    ("mathrm", "upright"), ("mathit", "italic"), ("mathsf", "sans"), ("mathtt", "mono"), ("mathcal", "cal"),
    ("mathscr", "scr"), ("mathfrak", "frak"), ("mathbb", "bb"),
];

/// Older and longer Typst names that mean the same as one in `SYMBOLS`.
const OTHER_TYPST: &[(&str, &str)] = &[
    ("~>", "rightsquigarrow"), ("~", "sim"), ("||", "Vert"), ("[|", "llbracket"), ("|]", "rrbracket"), ("oo", "infty"), ("dot", "cdot"), ("diff", "partial"), ("gradient", "nabla"), ("planck.reduce", "hbar"), ("sect", "cap"), ("dots.h", "ldots"),
    ("dots", "ldots"), ("dots.h.c", "cdots"), ("angle.l", "langle"), ("angle.r", "rangle"), ("lt.eq", "leq"), ("gt.eq", "geq"),
    ("eq.not", "neq"), ("lt.double", "ll"), ("gt.double", "gg"), ("lt.triple", "lll"), ("gt.triple", "ggg"), ("colon.eq", "coloneqq"),
    ("eq.colon", "eqqcolon"), ("arrow.r", "rightarrow"), ("arrow", "rightarrow"), ("arrow.l", "leftarrow"),
    ("arrow.l.r", "leftrightarrow"), ("arrow.r.double", "Rightarrow"), ("arrow.l.r.double", "Leftrightarrow"),
    ("arrow.r.long", "longrightarrow"), ("arrow.l.long", "longleftarrow"), ("arrow.l.r.long", "longleftrightarrow"),
    ("arrow.r.double.long", "Longrightarrow"), ("arrow.r.long.double", "Longrightarrow"), ("arrow.l.double.long", "Longleftarrow"),
    ("arrow.l.long.double", "Longleftarrow"), ("arrow.l.r.double.long", "Longleftrightarrow"),
    ("arrow.l.r.long.double", "Longleftrightarrow"), ("arrow.r.bar", "mapsto"), ("arrow.r.twohead", "twoheadrightarrow"),
    ("arrow.r.tail", "rightarrowtail"), ("plus.circle", "oplus"), ("minus.circle", "ominus"), ("times.circle", "otimes"),
    ("dot.circle", "odot"), ("plus.circle.big", "bigoplus"), ("times.circle.big", "bigotimes"), ("dot.c", "cdot"),
    ("ast.op", "ast"), ("dash.v", "mid"), ("bar", "vert"), ("tilde", "sim"), ("tilde.eq.not", "nsimeq"), ("top", "top"),
    ("not.in", "notin"), ("integral.dbl", "iint"), ("laplace", "Delta"), ("circle.small", "circ"), ("circle.stroked.tiny", "circ"),
    ("circle", "bigcirc"), ("square", "square"), ("star", "star"), ("eq.triple", "equiv"), ("eq.def", "triangleq"),
    ("beta.alt", "beta"), ("ell", "ell"), ("prop", "propto"), ("floor", "lfloor"),
];

/// Characters that may stand in Typst math as they are.
const LETTERS: &[(&str, &str)] = &[
    ("αβγδζηθικλμνξπρστυφχψω", "alpha beta gamma delta zeta eta theta iota kappa lambda mu nu xi pi rho sigma tau upsilon varphi chi psi omega"),
    ("ΓΔΘΛΞΠΣΦΨΩ", "Gamma Delta Theta Lambda Xi Pi Sigma Phi Psi Omega"),
    ("εϵϕϑ∞∂∇ℏℓ∅", "varepsilon epsilon phi vartheta infty partial nabla hbar ell varnothing"),
    ("≤≥≠≪≫≡≈∼≃≅∝≔", "leq geq neq ll gg equiv approx sim simeq cong propto coloneqq"),
    ("∈∉∋⊂⊃⊆⊇∪∩∖", "in notin ni subset supset subseteq supseteq cup cap setminus"),
    ("∀∃∄¬∧∨⊢⊨⊥⊤∴∵", "forall exists nexists neg land lor vdash models perp top therefore because"),
    ("±∓×÷·⋅∘∙⊕⊖⊗⊙†∣∥", "pm mp times div cdot cdot circ bullet oplus ominus otimes odot dagger mid parallel"),
    ("∑∏∐∫∬∭∮⋃⋂", "sum prod coprod int iint iiint oint bigcup bigcap"),
    ("→←↑↓↔⇒⇐⇔↦⟶⟵⟹⟸⟺⇌", "rightarrow leftarrow uparrow downarrow leftrightarrow Rightarrow Leftarrow Leftrightarrow mapsto longrightarrow longleftarrow Longrightarrow Longleftarrow Longleftrightarrow rightleftharpoons"),
    ("…⋯⋮⋱⟨⟩⌊⌋⌈⌉‖", "ldots cdots vdots ddots langle rangle lfloor rfloor lceil rceil Vert"),
];

type Names = HashMap<&'static str, &'static str>;

fn first_wins(pairs: impl Iterator<Item = (&'static str, &'static str)>) -> Names {
    let mut names = Names::new();
    for (from, to) in pairs {
        names.entry(from).or_insert(to);
    }
    names
}

fn swap((a, b): &(&'static str, &'static str)) -> (&'static str, &'static str) {
    (*b, *a)
}

pub fn typst_symbol(tex: &str) -> Option<&'static str> {
    static NAMES: OnceLock<Names> = OnceLock::new();
    NAMES.get_or_init(|| first_wins(SYMBOLS.iter().copied())).get(tex).copied()
}

pub fn tex_symbol(typst: &str) -> Option<&'static str> {
    static NAMES: OnceLock<Names> = OnceLock::new();
    NAMES.get_or_init(|| first_wins(SYMBOLS.iter().map(swap).chain(OTHER_TYPST.iter().copied()))).get(typst).copied()
}

pub fn typst_function(tex: &str) -> Option<&'static str> {
    FUNCTIONS.iter().find(|(name, _)| *name == tex).map(|(_, typst)| *typst)
}

pub fn tex_function(typst: &str) -> Option<&'static str> {
    FUNCTIONS.iter().find(|(_, name)| *name == typst).map(|(tex, _)| *tex)
}

pub fn is_operator(name: &str) -> bool {
    OPERATORS.contains(&name)
}

/// The LaTeX name of a character such as `α` or `≤`.
pub fn tex_letter(letter: char) -> Option<&'static str> {
    LETTERS.iter().find_map(|(letters, names)| names.split(' ').nth(letters.chars().position(|c| c == letter)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_letter_has_a_name() {
        for (letters, names) in LETTERS {
            assert_eq!(letters.chars().count(), names.split(' ').count(), "{letters}");
            for name in names.split(' ') {
                assert!(typst_symbol(name).is_some(), "{name}");
            }
        }
    }

    #[test]
    fn names_are_listed_once() {
        for (index, (tex, _)) in SYMBOLS.iter().enumerate() {
            assert!(SYMBOLS[..index].iter().all(|(known, _)| known != tex), "{tex}");
        }
        assert_eq!((typst_symbol("leq"), tex_symbol("<="), tex_symbol("lt.eq")), (Some("<="), Some("leq"), Some("leq")));
    }
}
