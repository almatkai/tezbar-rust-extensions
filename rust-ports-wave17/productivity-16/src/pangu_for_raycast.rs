//! Puts spaces between Chinese, Japanese or Korean characters and Latin letters, digits and symbols
//! in the selected text.
//!
//! The rules and their order are those of pangu.js 4.0.7, the version the original uses:
//! https://github.com/vinta/pangu.js/blob/v4.0.7/src/shared/core.js
//! Copyright (c) 2013 Vinta, MIT License. The licence is in `licenses/PANGU-LICENSE` of the package.
use crate::kit;
use regex::Regex;
use serde_json::Value;
use std::sync::OnceLock;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};

/// One replacement. pangu.js replaces the first find of one of its rules and every find of the others.
struct Rule {
    find: Regex,
    put: &'static str,
    once: bool,
}

struct Rules {
    any: Regex,
    /// A colon or a point between two characters.
    between: Regex,
    /// Other marks after a character.
    after: Regex,
    rest: Vec<Rule>,
}

/// `J` stands for a character of the scripts below, without the Japanese middle dot.
const J: &str = "\u{2e80}-\u{2eff}\u{2f00}-\u{2fdf}\u{3040}-\u{309f}\u{30a0}-\u{30fa}\u{30fc}-\u{30ff}\u{3100}-\u{312f}\u{3200}-\u{32ff}\u{3400}-\u{4dbf}\u{4e00}-\u{9fff}\u{f900}-\u{faff}";
/// `Q` stands for the quotation marks that look the same on both sides.
const Q: &str = "`\"\u{5f4}";
/// `.` of JavaScript: anything within a line.
const DOT: &str = "[^\\n\\r\u{2028}\u{2029}]";

/// The rules after the first two. The dash in the classes `L` is a character of its own there, as
/// in pangu.js, and does not make a range.
const REST: &[(&str, &str)] = &[
    ("(\\.{2,}|\u{2026})([J])", "${1} ${2}"),
    ("([J]):([A-Z0-9()])", "${1}：${2}"),
    ("([J])([Q])", "${1} ${2}"),
    ("([Q])([J])", "${1} ${2}"),
    ("([Q]+) *(DOT+?) *([Q]+)", "${1}${2}${3}"),
    ("([J])('[^s])", "${1} ${2}"),
    ("(')([J])", "${1} ${2}"),
    ("([A-Za-z0-9J])( )('s)", "${1}'s"),
    ("([J])(#)([J]+)(#)([J])", "${1} ${2}${3}${4} ${5}"),
    ("([J])(#([^ ]))", "${1} ${2}"),
    ("(([^ ])#)([J])", "${1} ${3}"),
    ("([J])([+\\-*/=&|<>])([A-Za-z0-9])", "${1} ${2} ${3}"),
    ("([A-Za-z0-9])([+\\-*/=&|<>])([J])", "${1} ${2} ${3}"),
    ("(/) ([a-z\\-_./]+)", "${1}${2}"),
    ("([/.])([A-Za-z\\-_./]+) (/)", "${1}${2}${3}"),
    ("([J])([(\\[{<>\u{201c}])", "${1} ${2}"),
    ("([)\\]}<>\u{201d}])([J])", "${1} ${2}"),
    (ONCE, "${1}${2}${3}"),
    ("([A-Za-z0-9J]) *(\u{201c})([A-Za-z0-9J\\-_ ]+)(\u{201d})", "${1} ${2}${3}${4}"),
    ("(\u{201c})([A-Za-z0-9J\\-_ ]+)(\u{201d}) *([A-Za-z0-9J])", "${1}${2}${3} ${4}"),
    ("([A-Za-z0-9])([(\\[{])", "${1} ${2}"),
    ("([)\\]}])([A-Za-z0-9])", "${1} ${2}"),
    ("([J])([A-Za-z0-9@$%\\^&*\\-+\\\\=|/L])", "${1} ${2}"),
    ("([A-Za-z0-9~$%\\^&*\\-+\\\\=|/!;:,.?L])([J])", "${1} ${2}"),
    ("(%)([A-Za-z])", "${1} ${2}"),
    ("( *)([\u{b7}\u{2022}\u{2027}])( *)", "・"),
];
const ONCE: &str = "([(\\[{<\u{201c}]+) *(DOT+?) *([)\\]}>\u{201d}]+)";
const L: &str = "\u{370}-\u{3ff}\u{a1}-\u{ff}\u{2150}-\u{218f}\u{2700}\u{2014}\u{27bf}";

/// Fills in the letters that stand for classes. They are whole words nowhere else in a rule.
fn compile(pattern: &str) -> Result<Regex, regex::Error> {
    let pattern = pattern.replace("DOT", DOT).replace("0-9J", &format!("0-9{J}")).replace("[J]", &format!("[{J}]"));
    let pattern = pattern.replace("[Q]", &format!("[{Q}]")).replace("L]", &format!("{L}]"));
    Regex::new(&pattern)
}

fn rules() -> Option<&'static Rules> {
    static RULES: OnceLock<Option<Rules>> = OnceLock::new();
    let build = || -> Result<Rules, regex::Error> {
        Ok(Rules {
            any: compile("[J]")?,
            between: compile("([J]) *(:+|\\.) *([J])")?,
            after: compile("([J]) *([~!;,?]+) *")?,
            rest: REST.iter().map(|(find, put)| Ok(Rule { find: compile(find)?, put, once: *find == ONCE })).collect::<Result<_, regex::Error>>()?,
        })
    };
    RULES.get_or_init(|| build().ok()).as_ref()
}

fn wide(marks: &str) -> String {
    let one = |c| match c {
        '~' => '～',
        '!' => '！',
        ';' => '；',
        ':' => '：',
        ',' => '，',
        '.' => '。',
        '?' => '？',
        other => other,
    };
    marks.chars().map(one).collect()
}

/// The text with its spaces, or `None` if the rules could not be prepared.
fn spacing(text: &str) -> Option<String> {
    let rules = rules()?;
    if !rules.any.is_match(text) {
        return Some(text.to_owned());
    }
    let text = rules.between.replace_all(text, |found: &regex::Captures| format!("{}{}{}", &found[1], wide(&found[2]), &found[3]));
    let mut text = rules.after.replace_all(&text, |found: &regex::Captures| format!("{}{}", &found[1], wide(&found[2]))).into_owned();
    for rule in &rules.rest {
        text = rule.find.replacen(&text, usize::from(rule.once), rule.put).into_owned();
    }
    Some(text)
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, _payload: &Value, _state: &mut Value) -> CoreResult {
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    let text = match kit::selection(ctx).await {
        Some(text) => text,
        None => kit::clipboard(ctx).await?,
    };
    if text.trim().is_empty() {
        return Err("Select some text or copy it first.".into());
    }
    if text.len() > kit::MAX_TEXT {
        return Err("The text is too long. Format up to one megabyte at a time.".into());
    }
    let spaced = tokio::task::spawn_blocking(move || spacing(&text)).await.ok().flatten().ok_or("The text could not be formatted")?;
    kit::paste(ctx, &spaced).await?;
    Ok(sdk::no_view("Spaces added"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The test cases of pangu.js 4.0.7: https://github.com/vinta/pangu.js/blob/v4.0.7/test/shared/test_core.js
    /// (MIT License, Copyright (c) 2013 Vinta). An empty second text means that nothing changes.
    const CASES: &[(&str, &str)] = &[
        ("前面_後面", ""),
        ("前面 _ 後面", ""),
        ("Vinta_Mollie", ""),
        ("Vinta _ Mollie", ""),
        ("中文abc", "中文 abc"),
        ("abc中文", "abc 中文"),
        ("中文123", "中文 123"),
        ("123中文", "123 中文"),
        ("中文Ø漢字", "中文 Ø 漢字"),
        ("中文 Ø 漢字", ""),
        ("中文β漢字", "中文 β 漢字"),
        ("中文 β 漢字", ""),
        ("我是α，我是Ω", "我是 α，我是 Ω"),
        ("中文Ⅶ漢字", "中文 Ⅶ 漢字"),
        ("中文 Ⅶ 漢字", ""),
        ("abc⻤123", "abc ⻤ 123"),
        ("abc ⻤ 123", ""),
        ("abc⾗123", "abc ⾗ 123"),
        ("abc ⾗ 123", ""),
        ("abcあ123", "abc あ 123"),
        ("abc あ 123", ""),
        ("abcア123", "abc ア 123"),
        ("abc ア 123", ""),
        ("abcㄅ123", "abc ㄅ 123"),
        ("abc ㄅ 123", ""),
        ("abc㈱123", "abc ㈱ 123"),
        ("abc ㈱ 123", ""),
        ("abc㐂123", "abc 㐂 123"),
        ("abc 㐂 123", ""),
        ("abc丁123", "abc 丁 123"),
        ("abc 丁 123", ""),
        ("abc\u{f902}123", "abc \u{f902} 123"),
        ("abc \u{f902} 123", ""),
        ("前面$後面", "前面 $ 後面"),
        ("前面 $ 後面", ""),
        ("前面$100後面", "前面 $100 後面"),
        ("前面%後面", "前面 % 後面"),
        ("前面 % 後面", ""),
        ("前面100%後面", "前面 100% 後面"),
        ("新八的構造成分有95%是眼鏡、3%是水、2%是垃圾", "新八的構造成分有 95% 是眼鏡、3% 是水、2% 是垃圾"),
        ("前面^後面", "前面 ^ 後面"),
        ("前面 ^ 後面", ""),
        ("前面&後面", "前面 & 後面"),
        ("前面 & 後面", ""),
        ("Vinta&Mollie", ""),
        ("Vinta&陳上進", "Vinta & 陳上進"),
        ("陳上進&Vinta", "陳上進 & Vinta"),
        ("得到一個A&B的結果", "得到一個 A&B 的結果"),
        ("前面*後面", "前面 * 後面"),
        ("前面 * 後面", ""),
        ("前面* 後面", "前面 * 後面"),
        ("前面 *後面", "前面 * 後面"),
        ("Vinta*Mollie", ""),
        ("Vinta*陳上進", "Vinta * 陳上進"),
        ("陳上進*Vinta", "陳上進 * Vinta"),
        ("得到一個A*B的結果", "得到一個 A*B 的結果"),
        ("前面-後面", "前面 - 後面"),
        ("前面 - 後面", ""),
        ("Vinta-Mollie", ""),
        ("Vinta-陳上進", "Vinta - 陳上進"),
        ("陳上進-Vinta", "陳上進 - Vinta"),
        ("得到一個A-B的結果", "得到一個 A-B 的結果"),
        ("长者的智慧和复杂的维斯特洛- 文章", "长者的智慧和复杂的维斯特洛 - 文章"),
        ("前面=後面", "前面 = 後面"),
        ("前面 = 後面", ""),
        ("Vinta=Mollie", ""),
        ("Vinta=陳上進", "Vinta = 陳上進"),
        ("陳上進=Vinta", "陳上進 = Vinta"),
        ("得到一個A=B的結果", "得到一個 A=B 的結果"),
        ("前面+後面", "前面 + 後面"),
        ("前面 + 後面", ""),
        ("Vinta+Mollie", ""),
        ("Vinta+陳上進", "Vinta + 陳上進"),
        ("陳上進+Vinta", "陳上進 + Vinta"),
        ("得到一個A+B的結果", "得到一個 A+B 的結果"),
        ("得到一個C++的結果", "得到一個 C++ 的結果"),
        ("前面|後面", "前面 | 後面"),
        ("前面 | 後面", ""),
        ("Vinta|Mollie", ""),
        ("Vinta|陳上進", "Vinta | 陳上進"),
        ("陳上進|Vinta", "陳上進 | Vinta"),
        ("得到一個A|B的結果", "得到一個 A|B 的結果"),
        ("前面\\後面", "前面 \\ 後面"),
        ("前面 \\ 後面", ""),
        ("前面/後面", "前面 / 後面"),
        ("前面 / 後面", ""),
        ("Vinta/Mollie", ""),
        ("Vinta/陳上進", "Vinta / 陳上進"),
        ("陳上進/Vinta", "陳上進 / Vinta"),
        ("Mollie/陳上進/Vinta", "Mollie / 陳上進 / Vinta"),
        ("得到一個A/B的結果", "得到一個 A/B 的結果"),
        ("2016-12-26(奇幻电影节) / 2017-01-20(美国) / 詹姆斯麦卡沃伊", "2016-12-26 (奇幻电影节) / 2017-01-20 (美国) / 詹姆斯麦卡沃伊"),
        ("/home/和/root是Linux中的頂級目錄", "/home/ 和 /root 是 Linux 中的頂級目錄"),
        ("當你用cat和od指令查看/dev/random和/dev/urandom的內容時", "當你用 cat 和 od 指令查看 /dev/random 和 /dev/urandom 的內容時"),
        ("前面<後面", "前面 < 後面"),
        ("前面 < 後面", ""),
        ("Vinta<Mollie", ""),
        ("Vinta<陳上進", "Vinta < 陳上進"),
        ("陳上進<Vinta", "陳上進 < Vinta"),
        ("得到一個A<B的結果", "得到一個 A<B 的結果"),
        ("前面>後面", "前面 > 後面"),
        ("前面 > 後面", ""),
        ("Vinta>Mollie", ""),
        ("Vinta>陳上進", "Vinta > 陳上進"),
        ("陳上進>Vinta", "陳上進 > Vinta"),
        ("得到一個A>B的結果", "得到一個 A>B 的結果"),
        ("請@vinta吃大便", "請 @vinta 吃大便"),
        ("請@陳上進 吃大便", "請 @陳上進 吃大便"),
        ("前面#後面", "前面 #後面"),
        ("前面C#後面", "前面 C# 後面"),
        ("前面#H2G2後面", "前面 #H2G2 後面"),
        ("前面 #銀河便車指南 後面", ""),
        ("前面#銀河便車指南 後面", "前面 #銀河便車指南 後面"),
        ("前面#銀河公車指南 #銀河拖吊車指南 後面", "前面 #銀河公車指南 #銀河拖吊車指南 後面"),
        ("前面...後面", "前面... 後面"),
        ("前面..後面", "前面.. 後面"),
        ("前面…後面", "前面… 後面"),
        ("前面……後面", "前面…… 後面"),
        ("前面~後面", "前面～後面"),
        ("前面 ~ 後面", "前面～後面"),
        ("前面~ 後面", "前面～後面"),
        ("前面 ~後面", "前面～後面"),
        ("前面!後面", "前面！後面"),
        ("前面 ! 後面", "前面！後面"),
        ("前面! 後面", "前面！後面"),
        ("前面 !後面", "前面！後面"),
        ("前面;後面", "前面；後面"),
        ("前面 ; 後面", "前面；後面"),
        ("前面; 後面", "前面；後面"),
        ("前面 ;後面", "前面；後面"),
        ("前面:後面", "前面：後面"),
        ("前面 : 後面", "前面：後面"),
        ("前面: 後面", "前面：後面"),
        ("前面 :後面", "前面：後面"),
        ("電話:123456789", "電話：123456789"),
        ("前面:)後面", "前面：) 後面"),
        ("前面:I have no idea後面", "前面：I have no idea 後面"),
        ("前面: I have no idea後面", "前面: I have no idea 後面"),
        ("前面,後面", "前面，後面"),
        ("前面 , 後面", "前面，後面"),
        ("前面, 後面", "前面，後面"),
        ("前面 ,後面", "前面，後面"),
        ("前面,", "前面，"),
        ("前面, ", "前面，"),
        ("前面.後面", "前面。後面"),
        ("前面 . 後面", "前面。後面"),
        ("前面. 後面", "前面。後面"),
        ("前面 .後面", "前面。後面"),
        ("黑人問號.jpg 後面", ""),
        ("前面?後面", "前面？後面"),
        ("前面 ? 後面", "前面？後面"),
        ("前面? 後面", "前面？後面"),
        ("前面 ?後面", "前面？後面"),
        ("所以，請問Jackey的鼻子有幾個?3.14個", "所以，請問 Jackey 的鼻子有幾個？3.14 個"),
        ("前面·後面", "前面・後面"),
        ("喬治·R·R·馬丁", "喬治・R・R・馬丁"),
        ("M·奈特·沙马兰", "M・奈特・沙马兰"),
        ("前面•後面", "前面・後面"),
        ("喬治•R•R•馬丁", "喬治・R・R・馬丁"),
        ("M•奈特•沙马兰", "M・奈特・沙马兰"),
        ("前面‧後面", "前面・後面"),
        ("喬治‧R‧R‧馬丁", "喬治・R・R・馬丁"),
        ("M‧奈特‧沙马兰", "M・奈特・沙马兰"),
        ("前面<中文123漢字>後面", "前面 <中文 123 漢字> 後面"),
        ("前面<中文123>後面", "前面 <中文 123> 後面"),
        ("前面<123漢字>後面", "前面 <123 漢字> 後面"),
        ("前面<中文123> tail", "前面 <中文 123> tail"),
        ("head <中文123漢字>後面", "head <中文 123 漢字> 後面"),
        ("head <中文123漢字> tail", "head <中文 123 漢字> tail"),
        ("前面(中文123漢字)後面", "前面 (中文 123 漢字) 後面"),
        ("前面(中文123)後面", "前面 (中文 123) 後面"),
        ("前面(123漢字)後面", "前面 (123 漢字) 後面"),
        ("前面(中文123) tail", "前面 (中文 123) tail"),
        ("head (中文123漢字)後面", "head (中文 123 漢字) 後面"),
        ("head (中文123漢字) tail", "head (中文 123 漢字) tail"),
        ("(or simply \"React\")", ""),
        ("OperationalError: (2006, 'MySQL server has gone away')", ""),
        ("我看过的电影(1404)", "我看过的电影 (1404)"),
        ("Chang Stream(变更记录流)是指collection(数据库集合)的变更事件流", "Chang Stream (变更记录流) 是指 collection (数据库集合) 的变更事件流"),
        ("前面{中文123漢字}後面", "前面 {中文 123 漢字} 後面"),
        ("前面{中文123}後面", "前面 {中文 123} 後面"),
        ("前面{123漢字}後面", "前面 {123 漢字} 後面"),
        ("前面{中文123} tail", "前面 {中文 123} tail"),
        ("head {中文123漢字}後面", "head {中文 123 漢字} 後面"),
        ("head {中文123漢字} tail", "head {中文 123 漢字} tail"),
        ("前面[中文123漢字]後面", "前面 [中文 123 漢字] 後面"),
        ("前面[中文123]後面", "前面 [中文 123] 後面"),
        ("前面[123漢字]後面", "前面 [123 漢字] 後面"),
        ("前面[中文123] tail", "前面 [中文 123] tail"),
        ("head [中文123漢字]後面", "head [中文 123 漢字] 後面"),
        ("head [中文123漢字] tail", "head [中文 123 漢字] tail"),
        ("前面“中文123漢字”後面", "前面 “中文 123 漢字” 後面"),
        ("前面`中間`後面", "前面 `中間` 後面"),
        ("前面#H2G2#後面", "前面 #H2G2# 後面"),
        ("前面#銀河閃電霹靂車指南#後面", "前面 #銀河閃電霹靂車指南# 後面"),
        ("前面\"中文123漢字\"後面", "前面 \"中文 123 漢字\" 後面"),
        ("前面\"中文123\"後面", "前面 \"中文 123\" 後面"),
        ("前面\"123漢字\"後面", "前面 \"123 漢字\" 後面"),
        ("前面\"中文123\" tail", "前面 \"中文 123\" tail"),
        ("head \"中文123漢字\"後面", "head \"中文 123 漢字\" 後面"),
        ("head \"中文123漢字\" tail", "head \"中文 123 漢字\" tail"),
        ("Why are Python's 'private' methods not actually private?", ""),
        ("陳上進 likes 林依諾's status.", ""),
        ("举个栗子，如果一道题只包含'A' ~ 'Z'意味着字符集大小是", "举个栗子，如果一道题只包含 'A' ~ 'Z' 意味着字符集大小是"),
        ("前面״中間״後面", "前面 ״中間״ 後面"),
        ("阿里云开源“计算王牌”Blink，实时计算时代已来", "阿里云开源 “计算王牌” Blink，实时计算时代已来"),
        ("苹果撤销Facebook“企业证书”后者股价一度短线走低", "苹果撤销 Facebook “企业证书” 后者股价一度短线走低"),
        ("【UCG中字】“數毛社”DF的《戰神4》全新演示解析", "【UCG 中字】“數毛社” DF 的《戰神 4》全新演示解析"),
        ("丹寧控注意Levi's全館任2件25%OFF滿額再享85折！", "丹寧控注意 Levi's 全館任 2 件 25% OFF 滿額再享 85 折！"),
        ("請使用uname -m指令來檢查你的Linux作業系統是32位元或是[敏感词已被屏蔽]位元", "請使用 uname -m 指令來檢查你的 Linux 作業系統是 32 位元或是 [敏感词已被屏蔽] 位元"),
        ("心裡想的是Microservice，手裡做的是Distributed Monolith", "心裡想的是 Microservice，手裡做的是 Distributed Monolith"),
        ("你從什麼時候開始產生了我沒使用Monkey Patch的錯覺?", "你從什麼時候開始產生了我沒使用 Monkey Patch 的錯覺？"),
    ];

    #[test]
    fn the_test_cases_of_pangu() {
        let wrong: Vec<String> = CASES
            .iter()
            .filter_map(|(raw, wanted)| {
                let (got, wanted) = (spacing(raw).expect("the rules compile"), if wanted.is_empty() { raw } else { wanted });
                (got != *wanted).then(|| format!("{raw:?} became {got:?} instead of {wanted:?}"))
            })
            .collect();
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    #[test]
    fn other_texts_and_lines_stay_as_they_are() {
        for same in ["", "中", "Привет, мир! 🙂", "日本・語"] {
            assert_eq!(spacing(same).as_deref(), Some(same));
        }
        // Brackets and quotes are matched within one line, and only the first pair loses inner spaces.
        assert_eq!(spacing("中( a\nb ) (  c  )").as_deref(), Some("中 ( a\nb ) (c)"));
        assert_eq!(spacing("中文🙂abc\r\n第2行").as_deref(), Some("中文🙂abc\r\n第 2 行"));
    }

    #[test]
    fn a_long_text_takes_no_time() {
        let start = std::time::Instant::now();
        assert!(spacing(&"中(文\"a#".repeat(5_000)).is_some_and(|text| text.len() > 50_000));
        assert!(start.elapsed().as_secs() < 30, "{:?}", start.elapsed());
    }
}
