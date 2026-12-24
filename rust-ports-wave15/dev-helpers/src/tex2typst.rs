//! Tex2Typst: turns LaTeX math on the clipboard into Typst math, and the other way round.
mod names;
mod tex;
mod to_tex;
mod to_typst;
mod typst;

use crate::shared;
use serde_json::Value;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const MOST_INPUT: usize = 200_000;

/// The formula, and names that were kept because there is no counterpart.
type Converted = Result<(String, Vec<String>), String>;

/// Takes the dollar signs or brackets around a formula away.
fn bare(text: &str) -> &str {
    let text = text.trim_start_matches('\u{feff}').trim();
    for (open, close) in [("$$", "$$"), ("\\[", "\\]"), ("\\(", "\\)"), ("$", "$")] {
        if let Some(inside) = text.strip_prefix(open).and_then(|rest| rest.strip_suffix(close)) {
            return inside.trim();
        }
    }
    text
}

fn checked(text: &str) -> Result<&str, String> {
    if text.len() > MOST_INPUT {
        return Err("The text on the clipboard is too long for a formula".into());
    }
    let text = bare(text);
    if text.is_empty() { Err("The clipboard holds no formula".into()) } else { Ok(text) }
}

fn done(text: String, mut unknown: Vec<String>) -> Converted {
    if text.trim().is_empty() {
        return Err("The clipboard holds no formula".into());
    }
    unknown.sort();
    unknown.dedup();
    Ok((text, unknown))
}

fn to_typst(text: &str) -> Converted {
    let nodes = tex::read(checked(text)?)?;
    let mut writer = to_typst::Writer { unknown: vec![] };
    let text = writer.text(&nodes);
    done(text, writer.unknown)
}

fn to_tex(text: &str) -> Converted {
    let nodes = typst::read(checked(text)?)?;
    let mut writer = to_tex::Writer { unknown: vec![] };
    let text = writer.text(&nodes);
    done(text, writer.unknown)
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, _payload: &Value, _state: &mut Value) -> CoreResult {
    if op != shared::RUN {
        return Ok(sdk::unchanged());
    }
    let (convert, language): (fn(&str) -> Converted, _) = match command {
        "convert-tex-to-typst" => (to_typst, "Typst"),
        _ => (to_tex, "TeX"),
    };
    let text = shared::clipboard_text(ctx).await.ok_or("The clipboard is empty. Copy a formula first.")?;
    let (converted, unknown) = shared::compute(move || convert(&text)).await??;
    ui::copy_text(ctx, &converted, "").await?;
    if unknown.is_empty() {
        return Ok(sdk::no_view(&format!("Copied as {language}")));
    }
    let names = ui::clean_line(&unknown.join(", "), 120);
    Ok(sdk::no_view(&format!("Copied as {language}. Not translated: {names}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn typst(tex: &str) -> String {
        to_typst(tex).unwrap_or_else(|e| panic!("{tex}: {e}")).0
    }

    fn tex(typst: &str) -> String {
        to_tex(typst).unwrap_or_else(|e| panic!("{typst}: {e}")).0
    }

    #[test]
    fn latex_becomes_typst() {
        for (from, wanted) in [
            (r"\frac{a+b}{c}", "(a + b)/c"),
            (r"\frac12", "1/2"),
            (r"x_{ij}^{n+1}", "x_(i j)^(n + 1)"),
            (r"x^12", "x^1 2"),
            (r"\sqrt[3]{x+1}", "root(3, x + 1)"),
            (r"e^{i\pi}+1=0", "e^(i pi) + 1 = 0"),
            (r"x \in \mathbb{R}^n", "x in RR^n"),
            (r"\int_0^\infty e^{-x^2}\,\mathrm{d}x", "integral_0^infinity e^(-x^2) thin dif x"),
            (r"\left( \frac{1}{2} \right)", "(1/2)"),
            (r"\left. x \right|_{0}", "lr(x |)_0"),
            (r"\left[0, 1\right)", "[0, 1)"),
            (r"\left\| x \right\|", "norm(x)"),
            (r"\begin{pmatrix} a & b \\ c & d \end{pmatrix}", "mat(a, b; c, d)"),
            (r"\left[\begin{array}{cc|c} 1 & 2 & 3 \end{array}\right]", "mat(delim: \"[\", augment: #2, 1, 2, 3)"),
            (r"\begin{cases} x & y>0 \\ z & \text{otherwise} \end{cases}", "cases(x & y > 0, z & \"otherwise\")"),
            (r"\begin{aligned} a &= b \\ &= c \end{aligned}", r"a &= b \ &= c"),
            (r"\overbrace{a+b}^{n}", "overbrace(a + b, n)"),
            (r"\begin{array}{c|c} \hline a & b \\ \hline c & d \\ \hline \end{array}", "mat(delim: #none, augment: #(hline: 1, vline: 1), a, b; c, d)"),
            (r"f''(x)", "f''(x)"),
            (r"\not\in \not=", "in.not !="),
            (r"\operatorname*{argmax}_x", "op(\"argmax\", limits: #true)_x"),
            (r"\mathbf{F}(x, y)", "upright(bold(F)) (x, y)"),
            (r"\sqrt{a, b}", r"sqrt(a\, b)"),
            (r"a/b", r"a \/ b"),
            (r"\text{если } x", "\"если \" x"),
            (r"12.5 \cdot 3", "12.5 dot.op 3"),
            (r"{a \over b}", "a/b"),
            (r"$$ x $$", "x"),
            ("a % note\nb", "a b"),
            (r"{\frac{a}{b}}^2", "attach(a/b, t: 2)"),
            (r"\displaystyle\sum_{i=1}^n i", "display(sum_(i = 1)^n i)"),
            ("я 🙂", "я 🙂"),
        ] {
            assert_eq!(typst(from), wanted, "{from}");
        }
    }

    #[test]
    fn typst_becomes_latex() {
        for (from, wanted) in [
            ("a/b", r"\frac{a}{b}"),
            ("(a + b)/c^2", r"\frac{a + b}{c^2}"),
            ("(1/2)", r"\left( \frac{1}{2} \right)"),
            ("x_(i j)^(n+1)", "x_{i j}^{n + 1}"),
            ("sum_(i=1)^n i", r"\sum_{i = 1}^n i"),
            ("root(3, x)", r"\sqrt[3]{x}"),
            ("mat(1, 2; 3, 4)", r"\begin{pmatrix} 1 & 2 \\ 3 & 4 \end{pmatrix}"),
            ("mat(delim: \"[\", 1, 2)", r"\begin{bmatrix} 1 & 2 \end{bmatrix}"),
            ("vec(x, y)", r"\begin{pmatrix} x \\ y \end{pmatrix}"),
            ("cases(1 \"if\" x, 0)", r"\begin{cases} 1 \text{if} x \\ 0 \end{cases}"),
            ("a &= b \\ &= c", r"\begin{aligned} a & = b \\ & = c \end{aligned}"),
            ("RR -> QQ", r"\mathbb{R} \to \mathbb{Q}"),
            ("alpha.alt", r"\operatorname{alpha.alt}"),
            ("sin(x) f(x, y)", r"\sin(x) f(x, y)"),
            ("hat(x) arrow(v)", r"\hat{x} \vec{v}"),
            ("abs(x) norm(x)", r"\left| x \right| \left\| x \right\|"),
            ("lr(chevron.l x|)", r"\left\langle x \right|"),
            ("lr(|chevron.l u, v chevron.r|) x", r"\left| \langle u, v \rangle \right| x"),
            ("mat(delim: bar.v.double, 1)", r"\begin{Vmatrix} 1 \end{Vmatrix}"),
            ("mat(delim: #none, augment: #(hline: 1, vline: (1, 2)), a, b, c; d, e, f)", r"\begin{array}{c|c|c} a & b & c \\ \hline d & e & f \end{array}"),
            ("mat(augment: #9, a, b)", r"\begin{pmatrix} a & b \end{pmatrix}"),
            ("accent(A B, <-) accent(x, arrow)", r"\overleftarrow{A B} \vec{x}"),
            ("limits(=)^a", r"\overset{a}{=}"),
            ("overbrace(a, n)", r"\overbrace{a}^{n}"),
            ("op(\"argmax\", limits: #true)_x", r"\operatorname*{argmax}_x"),
            ("x' = α ≤ 3", r"x' = \alpha \leq 3"),
            ("[0, 1)", "[0, 1)"),
            ("x^2^3", "x^{2^3}"),
            ("upright(bold(F)) dif x #h(1em)", r"\mathbf{F} \mathrm{d} x \hspace{1em}"),
        ] {
            assert_eq!(tex(from), wanted, "{from}");
        }
    }

    #[test]
    fn what_was_not_translated_is_reported() {
        assert_eq!(to_typst(r"\foo + \foo").unwrap(), ("foo + foo".to_owned(), vec!["\\foo".to_owned()]));
        assert_eq!(to_tex("foo").unwrap().1, ["foo"]);
    }

    #[test]
    fn broken_formulas_are_errors() {
        for bad in ["", "$$", r"\frac{a", r"\frac{a}", "}", r"\left( x", r"\right)", r"\begin{matrix} a", r"\end{x}", "x^", "a^b^c",
            r"\begin{cases} a \end{matrix}", &"{".repeat(5000), &format!("{}x", r"\sqrt".repeat(5000))] {
            assert!(to_typst(bad).is_err(), "{}", shared::cut(bad, 30));
        }
        for bad in ["", "a/", "x^", "sqrt(x", "\"open", &"sqrt(".repeat(5000), &format!("{}{}", "(".repeat(5000), ")".repeat(5000))] {
            assert!(to_tex(bad).is_err(), "{}", shared::cut(bad, 30));
        }
        // Brackets without a partner are fine on their own.
        assert_eq!(tex(&"(".repeat(300)).len(), 300);
    }

    #[test]
    fn formulas_survive_the_way_there_and_back() {
        for formula in [
            r"\frac{a + b}{c}", r"\sum_{i = 1}^n x_i", r"\begin{pmatrix} a & b \\ c & d \end{pmatrix}", r"\sqrt[3]{x}",
            r"\left\lfloor \frac{x}{2} \right\rfloor", r"\hat{x} + \overline{y}", r"\alpha \leq \beta \to \infty", r"\binom{n}{k}",
        ] {
            assert_eq!(tex(&typst(formula)), formula);
        }
    }
}
