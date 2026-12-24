//! Reference LAPACK and BLAS: the list of routines comes from the file names of the official
//! source repository, and the documentation from the comment block at the top of each file.
use crate::shared::{self, Memory, Place, ACT, DAY, REFRESH, RUN, SEARCH};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const SHOWN: usize = 30;
const TREE: &str = "https://api.github.com/repos/Reference-LAPACK/lapack/git/trees/master:";
const RAW: &str = "https://raw.githubusercontent.com/Reference-LAPACK/lapack/master/";
const SOURCE: &str = "https://github.com/Reference-LAPACK/lapack/blob/master/";
const OFFICIAL: &str = "https://netlib.org/lapack/explore-html/";
const DOCUMENT_LIMIT: usize = 120 * 1024;

/// Routine names without the precision letter, their group, and what they compute.
const ROUTINES: &[(&str, &str, &str)] = &[
    ("axpy", "BLAS Level 1", "Add a multiple of one vector to another"),
    ("axpby", "BLAS Level 1", "Add multiples of two vectors"),
    ("dot", "BLAS Level 1", "Dot product of two vectors"),
    ("dotu", "BLAS Level 1", "Dot product of two vectors, without conjugation"),
    ("dotc", "BLAS Level 1", "Dot product with the first vector conjugated"),
    ("sdot", "BLAS Level 1", "Dot product accumulated in double precision"),
    ("dsdot", "BLAS Level 1", "Dot product plus a scalar, accumulated in double precision"),
    ("scal", "BLAS Level 1", "Multiply a vector by a scalar"),
    ("sscal", "BLAS Level 1", "Multiply a complex vector by a real scalar"),
    ("dscal", "BLAS Level 1", "Multiply a complex vector by a real scalar"),
    ("nrm2", "BLAS Level 1", "Euclidean norm of a vector"),
    ("asum", "BLAS Level 1", "Sum of absolute values of a vector"),
    ("copy", "BLAS Level 1", "Copy a vector"),
    ("swap", "BLAS Level 1", "Exchange two vectors"),
    ("rot", "BLAS Level 1", "Apply a plane rotation"),
    ("srot", "BLAS Level 1", "Apply a real plane rotation to complex vectors"),
    ("drot", "BLAS Level 1", "Apply a real plane rotation to complex vectors"),
    ("rotg", "BLAS Level 1", "Construct a plane rotation"),
    ("rotm", "BLAS Level 1", "Apply a modified plane rotation"),
    ("rotmg", "BLAS Level 1", "Construct a modified plane rotation"),
    ("amax", "BLAS Level 1", "Index of the element with the largest absolute value"),
    ("cabs1", "BLAS Level 1", "Sum of absolute real and imaginary parts"),
    ("gemv", "BLAS Level 2", "Multiply a general matrix by a vector"),
    ("gbmv", "BLAS Level 2", "Multiply a banded matrix by a vector"),
    ("symv", "BLAS Level 2", "Multiply a symmetric matrix by a vector"),
    ("hemv", "BLAS Level 2", "Multiply a Hermitian matrix by a vector"),
    ("trmv", "BLAS Level 2", "Multiply a triangular matrix by a vector"),
    ("trsv", "BLAS Level 2", "Solve a triangular system with one right side"),
    ("ger", "BLAS Level 2", "Rank one update of a general matrix"),
    ("geru", "BLAS Level 2", "Rank one update of a general matrix, without conjugation"),
    ("gerc", "BLAS Level 2", "Rank one update of a general matrix, with conjugation"),
    ("syr", "BLAS Level 2", "Rank one update of a symmetric matrix"),
    ("syr2", "BLAS Level 2", "Rank two update of a symmetric matrix"),
    ("her", "BLAS Level 2", "Rank one update of a Hermitian matrix"),
    ("her2", "BLAS Level 2", "Rank two update of a Hermitian matrix"),
    ("gemm", "BLAS Level 3", "Multiply two general matrices"),
    ("gemmtr", "BLAS Level 3", "Multiply two matrices and update one triangle of the result"),
    ("symm", "BLAS Level 3", "Multiply a symmetric matrix by a general matrix"),
    ("hemm", "BLAS Level 3", "Multiply a Hermitian matrix by a general matrix"),
    ("syrk", "BLAS Level 3", "Rank k update of a symmetric matrix"),
    ("herk", "BLAS Level 3", "Rank k update of a Hermitian matrix"),
    ("syr2k", "BLAS Level 3", "Rank 2k update of a symmetric matrix"),
    ("her2k", "BLAS Level 3", "Rank 2k update of a Hermitian matrix"),
    ("trmm", "BLAS Level 3", "Multiply a triangular matrix by a general matrix"),
    ("trsm", "BLAS Level 3", "Solve a triangular system with many right sides"),
    ("gesv", "Linear systems", "Solve a general system of equations by LU factorization"),
    ("gesvx", "Linear systems", "Solve a general system, with error bounds and condition estimate"),
    ("getrf", "Linear systems", "LU factorization of a general matrix"),
    ("getrs", "Linear systems", "Solve a system from its LU factorization"),
    ("getri", "Linear systems", "Inverse of a matrix from its LU factorization"),
    ("gecon", "Linear systems", "Estimate the condition number of a general matrix"),
    ("gbsv", "Linear systems", "Solve a banded system of equations"),
    ("gtsv", "Linear systems", "Solve a tridiagonal system of equations"),
    ("posv", "Linear systems", "Solve a positive definite system by Cholesky factorization"),
    ("sysv", "Linear systems", "Solve a symmetric indefinite system of equations"),
    ("trtrs", "Linear systems", "Solve a triangular system, with a check for singularity"),
    ("trtri", "Linear systems", "Inverse of a triangular matrix"),
    ("gels", "Least squares and QR", "Least squares solution by QR or LQ factorization"),
    ("gelsd", "Least squares and QR", "Least squares solution by divide and conquer SVD"),
    ("gelsy", "Least squares and QR", "Least squares solution by complete orthogonal factorization"),
    ("geqrf", "Least squares and QR", "QR factorization of a general matrix"),
    ("geqp3", "Least squares and QR", "QR factorization with column pivoting"),
    ("gelqf", "Least squares and QR", "LQ factorization of a general matrix"),
    ("orgqr", "Least squares and QR", "Build the orthogonal matrix Q of a QR factorization"),
    ("ungqr", "Least squares and QR", "Build the unitary matrix Q of a QR factorization"),
    ("ormqr", "Least squares and QR", "Multiply by the orthogonal matrix Q of a QR factorization"),
    ("unmqr", "Least squares and QR", "Multiply by the unitary matrix Q of a QR factorization"),
    ("potrf", "Symmetric matrices", "Cholesky factorization of a positive definite matrix"),
    ("potrs", "Symmetric matrices", "Solve a system from its Cholesky factorization"),
    ("potri", "Symmetric matrices", "Inverse of a matrix from its Cholesky factorization"),
    ("sytrf", "Symmetric matrices", "Factorization of a symmetric indefinite matrix"),
    ("syev", "Symmetric matrices", "Eigenvalues and eigenvectors of a symmetric matrix"),
    ("syevd", "Symmetric matrices", "Eigenvalues of a symmetric matrix by divide and conquer"),
    ("syevr", "Symmetric matrices", "Selected eigenvalues of a symmetric matrix"),
    ("heev", "Symmetric matrices", "Eigenvalues and eigenvectors of a Hermitian matrix"),
    ("heevd", "Symmetric matrices", "Eigenvalues of a Hermitian matrix by divide and conquer"),
    ("geev", "Eigenvalues", "Eigenvalues and eigenvectors of a general matrix"),
    ("gees", "Eigenvalues", "Schur factorization of a general matrix"),
    ("ggev", "Eigenvalues", "Generalized eigenvalues of a pair of matrices"),
    ("gesvd", "Singular values", "Singular value decomposition of a general matrix"),
    ("gesdd", "Singular values", "Singular value decomposition by divide and conquer"),
];

/// Shown before anything is typed, and when the full list cannot be downloaded.
const COMMON: &[&str] = &[
    "daxpy", "saxpy", "ddot", "sdot", "dscal", "sscal", "dnrm2", "snrm2", "dcopy", "scopy", "dgemv", "sgemv", "dger",
    "sger", "dgemm", "sgemm", "dtrsm", "strsm", "dgesv", "sgesv", "dgetrf", "sgetrf", "dgeqrf", "sgeqrf", "dpotrf",
    "spotrf", "dsyev", "ssyev", "dgesvd", "sgesvd",
];

/// The two letters after the precision that name the kind of matrix.
const MATRICES: &[(&str, &str)] = &[
    ("bd", "bidiagonal matrix"),
    ("gb", "general band matrix"),
    ("ge", "general matrix"),
    ("gg", "pair of general matrices"),
    ("gt", "general tridiagonal matrix"),
    ("hb", "Hermitian band matrix"),
    ("he", "Hermitian matrix"),
    ("hg", "Hessenberg and triangular matrices"),
    ("hp", "Hermitian matrix, packed"),
    ("hs", "Hessenberg matrix"),
    ("la", "auxiliary routine"),
    ("op", "orthogonal matrix, packed"),
    ("or", "orthogonal matrix"),
    ("pb", "positive definite band matrix"),
    ("po", "positive definite matrix"),
    ("pp", "positive definite matrix, packed"),
    ("pt", "positive definite tridiagonal matrix"),
    ("sb", "symmetric band matrix"),
    ("sp", "symmetric matrix, packed"),
    ("st", "symmetric tridiagonal matrix"),
    ("sy", "symmetric matrix"),
    ("tb", "triangular band matrix"),
    ("tg", "pair of triangular matrices"),
    ("tp", "triangular matrix, packed"),
    ("tr", "triangular matrix"),
    ("un", "unitary matrix"),
    ("up", "unitary matrix, packed"),
];

struct Routine {
    name: String,
    /// Path inside the source repository.
    path: String,
    group: &'static str,
    about: String,
}

impl Routine {
    fn new(name: &str, path: String) -> Self {
        let (group, about) = describe(name, path.starts_with("BLAS/"));
        Self { name: name.into(), path, group, about }
    }
}

fn precision(letter: Option<char>) -> Option<&'static str> {
    Some(match letter? {
        's' => "single precision",
        'd' => "double precision",
        'c' => "complex",
        'z' => "double complex",
        _ => return None,
    })
}

fn describe(name: &str, blas: bool) -> (&'static str, String) {
    // Two routines take one precision and return the other; their first two letters say so.
    let root = match name {
        "scnrm2" | "dznrm2" | "scasum" | "dzasum" | "icamax" | "idamax" | "isamax" | "izamax" | "scabs1" | "dcabs1" => {
            name.get(if name.ends_with("cabs1") { 1 } else { 2 }..).unwrap_or(name)
        }
        _ => name.get(1..).unwrap_or(name),
    };
    let kind = precision(if name.ends_with("amax") { name.chars().nth(1) } else { name.chars().next() });
    if let (Some(kind), Some((_, group, about))) = (kind, ROUTINES.iter().find(|(known, _, _)| *known == root)) {
        return (group, format!("{about} ({kind})"));
    }
    let group = if blas { "BLAS" } else { "LAPACK" };
    let matrix = root.get(..2).and_then(|code| MATRICES.iter().find(|(known, _)| *known == code));
    match (kind, matrix) {
        (Some(kind), Some((_, matrix))) if root.len() > 2 => (group, format!("{}, {kind}", capitalised(matrix))),
        _ => (group, "Helper routine".into()),
    }
}

fn capitalised(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| first.to_uppercase().chain(chars).collect())
}

fn common_routines() -> Vec<Routine> {
    let routine = |name: &&str| {
        let folder = if describe(name, true).0.starts_with("BLAS ") { "BLAS/SRC" } else { "SRC" };
        let ending = if name.ends_with("nrm2") { "f90" } else { "f" };
        Routine::new(name, format!("{folder}/{name}.{ending}"))
    };
    COMMON.iter().map(routine).collect()
}

// ---------------------------------------------------------------- The list of routines

static INDEX: Memory<Vec<Routine>> = Memory::new();

fn is_tree(bytes: &[u8]) -> bool {
    serde_json::from_slice::<Value>(bytes).is_ok_and(|value| value["tree"].is_array())
}

async fn folder(ctx: &ExtensionContext, name: &str, force: bool) -> Result<shared::Stored, String> {
    let request = web::Request::get(format!("{TREE}{name}"))
        .header("Accept", "application/vnd.github+json")
        .timeout(30);
    shared::fetch(ctx, Place { folder: "routines", name, max_age: 30 * DAY }, force, request, is_tree).await
}

fn routines(folder: &str, bytes: &[u8]) -> Vec<Routine> {
    let tree: Value = serde_json::from_slice(bytes).unwrap_or_default();
    shared::list(&tree["tree"])
        .iter()
        .filter(|entry| entry["type"] == "blob")
        .filter_map(|entry| {
            let file = entry["path"].as_str()?;
            let (name, ending) = file.rsplit_once('.')?;
            let plain = name.len() <= 40 && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
            (plain && matches!(ending, "f" | "f90" | "F" | "F90")).then(|| Routine::new(name, format!("{folder}/{file}")))
        })
        .collect()
}

/// Always returns a list: the common routines are built in.
async fn index(ctx: &ExtensionContext, force: bool) -> Result<shared::Loaded<Vec<Routine>>, String> {
    let key = ctx.paths.data_dir.display().to_string();
    INDEX
        .load(&key, force, async {
            let (blas, lapack) = tokio::join!(folder(ctx, "BLAS/SRC", force), folder(ctx, "SRC", force));
            let mut found = vec![];
            let mut notice = None;
            for (name, part) in [("BLAS/SRC", blas), ("SRC", lapack)] {
                match part {
                    Ok(stored) => {
                        found.extend(routines(name, &stored.bytes));
                        notice = notice.or(stored.notice);
                    }
                    Err(reason) => notice = Some(format!("Only the common routines are complete. {reason}")),
                }
            }
            for routine in common_routines() {
                if !found.iter().any(|known: &Routine| known.name == routine.name) {
                    found.push(routine);
                }
            }
            found.sort_by(|a, b| a.name.cmp(&b.name));
            found.dedup_by(|a, b| a.name == b.name);
            Ok((found, notice))
        })
        .await
}

fn score(routine: &Routine, query: &str) -> Option<i64> {
    let extra = routine.name.chars().count() as i64 - query.chars().count() as i64;
    let holds = |text: &str| query.split_whitespace().all(|word| text.to_lowercase().contains(word));
    let base = if routine.name == query {
        120
    } else if routine.name.starts_with(query) {
        100 - extra.min(30)
    } else if routine.name.contains(query) {
        70
    } else if holds(&routine.about) {
        50
    } else if holds(&format!("{} {}", routine.group, routine.about)) {
        40
    } else {
        return None;
    };
    Some(base + if routine.group == "BLAS Level 1" { 5 } else { 0 })
}

fn matches<'a>(routines: &'a [Routine], query: &str) -> Vec<&'a Routine> {
    let query = query.trim().to_lowercase();
    let mut found: Vec<(i64, &Routine)> = routines.iter().filter_map(|r| Some((score(r, &query)?, r))).collect();
    found.sort_by_key(|(score, _)| -score);
    found.into_iter().take(SHOWN).map(|(_, routine)| routine).collect()
}

// ---------------------------------------------------------------- One routine

#[derive(Default, Debug, PartialEq)]
struct Parameter {
    name: String,
    direction: String,
    kind: String,
    about: String,
}

#[derive(Default, Debug)]
struct Document {
    definition: String,
    brief: String,
    purpose: String,
    parameters: Vec<Parameter>,
    details: Vec<(String, String)>,
}

impl Document {
    /// `dgemm(transa, transb, …)`, as the routine is called.
    fn call(&self, name: &str) -> String {
        let names: Vec<String> = self.parameters.iter().map(|p| p.name.to_lowercase()).collect();
        format!("{name}({})", names.join(", "))
    }
}

enum Part {
    None,
    Purpose,
    Parameter(Parameter),
    Details(String),
}

/// Reads the Doxygen comments, which start with `*>` or `!>`, and the definition above them.
fn read_source(source: &str) -> Option<Document> {
    let mut document = Document::default();
    let (mut part, mut text, mut hidden) = (Part::None, String::new(), false);
    let mut definition: Option<String> = None;
    for line in source.lines() {
        let Some(comment) = line.strip_prefix(['*', '!', 'c', 'C']).filter(|_| !line.starts_with("CALL")) else {
            if line.trim().is_empty() || document.parameters.is_empty() && !matches!(part, Part::Parameter(_)) {
                continue;
            }
            break;
        };
        let Some(comment) = comment.strip_prefix('>') else {
            read_definition(comment, &mut definition);
            continue;
        };
        let trimmed = comment.trim();
        if trimmed.starts_with("\\htmlonly") || trimmed.starts_with("\\endhtmlonly") {
            hidden = trimmed.starts_with("\\htmlonly");
        } else if hidden || trimmed == "\\verbatim" || trimmed == "\\endverbatim" {
        } else if let Some(command) = trimmed.strip_prefix('\\').filter(|c| c.starts_with(|c: char| c.is_ascii_alphabetic())) {
            finish_part(&mut document, std::mem::replace(&mut part, Part::None), &std::mem::take(&mut text));
            let (word, rest) = command.split_once(char::is_whitespace).unwrap_or((command, ""));
            match word.split('[').next().unwrap_or_default() {
                "brief" => document.brief = without_tags(rest),
                "par" if rest.trim().starts_with("Purpose") => part = Part::Purpose,
                "par" if !rest.trim().starts_with("Contributor") => {
                    part = Part::Details(rest.trim().trim_end_matches(':').to_owned());
                }
                "param" => {
                    let direction = word.split_once('[').map_or("", |(_, d)| d.trim_end_matches(']'));
                    part = Part::Parameter(Parameter {
                        name: rest.trim().to_owned(),
                        direction: direction.to_owned(),
                        ..Parameter::default()
                    });
                }
                _ => {}
            }
        } else {
            text.push_str(comment);
            text.push('\n');
        }
    }
    finish_part(&mut document, part, &text);
    document.definition = definition.unwrap_or_default();
    let readable = !document.purpose.is_empty() || !document.parameters.is_empty() || !document.brief.is_empty();
    readable.then_some(document)
}

fn read_definition(comment: &str, definition: &mut Option<String>) {
    let line = comment.trim().trim_start_matches('$').trim_start();
    match definition {
        None if (line.contains("SUBROUTINE ") || line.contains("FUNCTION ")) && line.contains('(') => {
            *definition = Some(line.to_owned());
        }
        Some(text) if text.matches('(').count() > text.matches(')').count() && !line.is_empty() && text.len() < 4000 => {
            text.push(' ');
            text.push_str(line);
        }
        _ => {}
    }
}

fn without_tags(text: &str) -> String {
    let text = ["<b>", "</b>", "\\b "].iter().fold(text.to_owned(), |text, tag| text.replace(tag, " "));
    ui::clean_line(&text, 500)
}

fn finish_part(document: &mut Document, part: Part, text: &str) {
    match part {
        Part::None => {}
        Part::Purpose => document.purpose = readable(text),
        Part::Details(title) => {
            let body = readable(text);
            if !body.is_empty() && !title.is_empty() {
                document.details.push((title, body));
            }
        }
        Part::Parameter(mut parameter) => {
            let mut lines = text.lines().skip_while(|line| line.trim().is_empty());
            let first = lines.next().unwrap_or_default().trim();
            let mut rest: Vec<&str> = lines.collect();
            match first.split_once(" is ") {
                Some((name, kind)) if name.eq_ignore_ascii_case(&parameter.name) => parameter.kind = kind.trim().to_owned(),
                _ => rest.insert(0, first),
            }
            parameter.about = readable(&rest.join("\n"));
            if !parameter.name.is_empty() {
                document.parameters.push(parameter);
            }
        }
    }
}

/// Paragraphs of plain text are joined; anything laid out with spaces stays as it was written.
fn readable(text: &str) -> String {
    let width = |line: &str| line.len() - line.trim_start().len();
    let lines: Vec<&str> = text.lines().map(str::trim_end).collect();
    let margin = lines.iter().filter(|l| !l.is_empty()).map(|l| width(l)).min().unwrap_or(0);
    let mut blocks: Vec<(bool, Vec<&str>)> = vec![];
    for paragraph in lines.split(|line| line.is_empty()).filter(|p| !p.is_empty()) {
        // Columns inside a line are a sign of a table or a drawn matrix.
        let plain = paragraph.iter().all(|line| width(line) == margin && !line.trim_start().contains("   "));
        match blocks.last_mut() {
            Some((false, last)) if !plain => {
                last.push("");
                last.extend(paragraph);
            }
            _ => blocks.push((plain, paragraph.to_vec())),
        }
    }
    let block = |(plain, lines): &(bool, Vec<&str>)| {
        if *plain {
            let words: Vec<&str> = lines.iter().map(|line| line.trim()).collect();
            ui::escape_markdown(&words.join(" "))
        } else {
            let cut: Vec<&str> = lines.iter().map(|line| line.get(margin..).unwrap_or(line.trim_start())).collect();
            shared::code_block("text", &cut.join("\n"))
        }
    };
    blocks.iter().map(block).collect::<Vec<_>>().join("\n\n")
}

fn is_source(bytes: &[u8]) -> bool {
    read_source(&String::from_utf8_lossy(bytes)).is_some()
}

async fn document(ctx: &ExtensionContext, routine: &Routine, force: bool) -> Result<(Document, Option<String>), String> {
    let request = web::Request::get(format!("{RAW}{}", routine.path)).timeout(20);
    let place = Place { folder: "sources", name: &routine.path, max_age: 30 * DAY };
    let stored = shared::fetch(ctx, place, force, request, is_source).await?;
    let document = read_source(&String::from_utf8_lossy(&stored.bytes)).ok_or("This file has no documentation")?;
    Ok((document, stored.notice))
}

/// The routine's page on netlib. Its address contains a hash, which only the site's own search
/// index knows. Without it the source file is the next best page.
async fn browser_url(ctx: &ExtensionContext, routine: &Routine) -> String {
    let found = official_page(ctx, &routine.name).await;
    found.unwrap_or_else(|| format!("{SOURCE}{}", routine.path))
}

async fn official_page(ctx: &ExtensionContext, name: &str) -> Option<String> {
    let load = |file: String, usable: fn(&[u8]) -> bool| async move {
        let request = web::Request::get(format!("{OFFICIAL}search/{file}")).timeout(6);
        let place = Place { folder: "netlib", name: &file, max_age: 30 * DAY };
        let stored = shared::fetch(ctx, place, false, request, usable).await.ok()?;
        Some(String::from_utf8_lossy(&stored.bytes).into_owned())
    };
    let sections = load("searchdata.js".into(), |b| String::from_utf8_lossy(b).contains("indexSectionNames")).await?;
    let file = index_file(&sections, name.chars().next()?)?;
    let entries = load(file, |b| b.starts_with(b"var searchData")).await?;
    page_in(&entries, name)
}

/// The search index is split by first letter: `functions_3.js` holds the fourth letter in use.
fn index_file(sections: &str, letter: char) -> Option<String> {
    let (contents, names) = sections.split_once("indexSectionNames")?;
    let number = names.lines().find_map(|line| line.trim().strip_suffix(": \"functions\",")?.trim().parse::<u32>().ok())?;
    let start = format!("{number}: \"");
    let letters = contents.lines().find_map(|line| line.trim().strip_prefix(&start))?;
    let position = letters.split('"').next()?.chars().position(|c| c == letter)?;
    Some(format!("functions_{position:x}.js"))
}

fn page_in(entries: &str, name: &str) -> Option<String> {
    let (_, entry) = entries.split_once(&format!("['{name}',['"))?;
    let path = entry.split('\'').next()?.strip_prefix("../")?;
    path.contains(".html").then(|| format!("{OFFICIAL}{path}"))
}

// ---------------------------------------------------------------- Screens

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let mut force = false;
    match op {
        RUN => *state = json!({"query": shared::typed(payload), "open": null}),
        SEARCH => {
            state["query"] = json!(shared::typed(payload));
            state["open"] = Value::Null;
        }
        REFRESH => force = true,
        ACT => {
            if let Some((verb, data)) = ui::route(state, payload) {
                match verb.as_str() {
                    "show" => state["open"] = data,
                    "back" => state["open"] = Value::Null,
                    "refresh" => force = true,
                    "browse" | "copy-url" | "signature" => return row_action(ctx, &verb, data.as_str().unwrap_or_default()).await,
                    _ => {
                        if let Some(done) = shared::common(ctx, &verb, &data).await {
                            return done;
                        }
                    }
                }
            }
        }
        _ => {}
    }
    match state["open"].as_str().map(str::to_owned) {
        Some(name) => show(ctx, &name, force, state).await,
        None => search(ctx, force, state).await,
    }
}

async fn row_action(ctx: &ExtensionContext, verb: &str, name: &str) -> CoreResult {
    let index = index(ctx, false).await?;
    let routine = index.data.iter().find(|r| r.name == name).ok_or("This routine is no longer listed")?;
    match verb {
        "browse" => ui::open_url(ctx, &browser_url(ctx, routine).await).await,
        "copy-url" => ui::copy_text(ctx, &browser_url(ctx, routine).await, "URL copied").await,
        _ => {
            let (document, _) = document(ctx, routine, false).await?;
            ui::copy_text(ctx, &document.call(name), "Signature copied").await
        }
    }
}

async fn search(ctx: &ExtensionContext, force: bool, state: &mut Value) -> CoreResult {
    let index = index(ctx, force).await?;
    let query = ui::text(state, "query").to_owned();
    let mut view = ui::View::default();
    let mut rows = vec![];
    if let Some(reason) = &index.notice {
        rows.push(shared::stale_row(&mut view, reason));
    }
    if query.is_empty() {
        let mut groups: Vec<(&str, Vec<Value>)> = vec![];
        for routine in COMMON.iter().filter_map(|name| index.data.iter().find(|r| r.name == *name)) {
            let row = row(&mut view, routine, false);
            match groups.iter_mut().find(|(group, _)| *group == routine.group) {
                Some((_, rows)) => rows.push(row),
                None => groups.push((routine.group, vec![row])),
            }
        }
        rows.extend(groups.into_iter().map(|(group, rows)| ui::section(group, rows)));
    } else {
        let found = matches(&index.data, &query);
        if found.is_empty() {
            let refresh = view.action("Refresh", "refresh", Value::Null);
            rows.push(ui::empty("List.EmptyView", "No matching routines", "Try a routine name such as dgemm, or a word such as eigenvalues.", &[refresh]));
        } else {
            let found = found.into_iter().map(|routine| row(&mut view, routine, true)).collect();
            rows.push(ui::section("Results", found));
        }
    }
    let placeholder = format!("Search {} LAPACK and BLAS routines", index.data.len());
    let root = shared::search_list("List", &query, &placeholder, rows);
    Ok(view.finish(state, "LAPACK/BLAS Docs", root))
}

fn row(view: &mut ui::View, routine: &Routine, with_group: bool) -> Value {
    let name = routine.name.as_str();
    let ids = vec![
        view.action("View Full Documentation", "show", name),
        view.action("Open in Browser", "browse", name),
        view.action("Copy Function Signature", "signature", name),
        view.action("Copy URL", "copy-url", name),
        view.action("Copy Routine Name", "copy", name),
        view.action("Refresh", "refresh", Value::Null),
    ];
    let mut row = ui::list_item(name, name, &routine.about, with_group.then_some(routine.group), ids);
    row["props"]["icon"] = json!("Code");
    row
}

async fn show(ctx: &ExtensionContext, name: &str, force: bool, state: &mut Value) -> CoreResult {
    let index = index(ctx, false).await?;
    let title = name.to_uppercase();
    let Some(routine) = index.data.iter().find(|r| r.name == name) else {
        return Ok(shared::trouble_page(ui::View::default(), state, &title, "This routine is no longer listed", OFFICIAL));
    };
    let (document, url) = tokio::join!(document(ctx, routine, force), browser_url(ctx, routine));
    let (document, notice) = match document {
        Ok(found) => found,
        Err(reason) => return Ok(shared::trouble_page(ui::View::default(), state, &title, &reason, &url)),
    };
    let call = document.call(name);
    let mut view = ui::View::default();
    let ids = vec![
        view.action("Open in Browser", "open", url.as_str()),
        view.action("Copy Function Signature", "copy", call),
        view.action("Copy URL", "copy", url.as_str()),
        view.action("Copy Routine Name", "copy", name),
        view.action("Open Source File", "open", format!("{SOURCE}{}", routine.path)),
        view.action("Refresh", "refresh", Value::Null),
    ];
    let metadata = vec![
        shared::label("Detail", "Group", routine.group),
        shared::label("Detail", "Computes", &routine.about),
        shared::link("Detail", "Documentation", "LAPACK reference", &url),
        shared::link("Detail", "Source", &routine.path, &format!("{SOURCE}{}", routine.path)),
    ];
    let markdown = shared::cut(markdown(&title, &document, notice.as_deref()), DOCUMENT_LIMIT);
    let root = shared::page(&mut view, markdown, ids, metadata);
    Ok(view.finish(state, &title, root))
}

fn markdown(title: &str, document: &Document, notice: Option<&str>) -> String {
    let mut parts = vec![format!("# {}", ui::escape_markdown(title))];
    parts.extend(notice.map(|notice| format!("> {}", ui::escape_markdown(notice))));
    // Many files only repeat the name there.
    if !document.brief.is_empty() && !document.brief.eq_ignore_ascii_case(title) {
        parts.push(ui::escape_markdown(&document.brief));
    }
    if !document.definition.is_empty() {
        parts.push(shared::code_block("fortran", &document.definition));
    }
    if !document.purpose.is_empty() {
        parts.push(format!("## Purpose\n\n{}", document.purpose));
    }
    if !document.parameters.is_empty() {
        parts.push("## Arguments".into());
        for parameter in &document.parameters {
            let direction = match parameter.direction.as_str() {
                "in" => "input",
                "out" => "output",
                "" => "argument",
                _ => "input and output",
            };
            let mut line = format!("**{}**, {direction}", ui::escape_markdown(&parameter.name));
            if !parameter.kind.is_empty() {
                line.push_str(&format!(", {}", shared::code_span(&parameter.kind)));
            }
            parts.push(line);
            if !parameter.about.is_empty() {
                parts.push(parameter.about.clone());
            }
        }
    }
    for (heading, body) in &document.details {
        parts.push(format!("## {}\n\n{body}", ui::escape_markdown(heading)));
    }
    parts.join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    const SOURCE_FILE: &str = "*> \\brief \\b DTEST\n*\n*  =========== DOCUMENTATION ===========\n*\n*  Definition:\n*  ===========\n*\n\
*       SUBROUTINE DTEST( N, ALPHA,\n*                         X )\n*\n*       .. Scalar Arguments ..\n*       INTEGER N\n*\n\
*> \\htmlonly\n*> <a href=\"x\">no</a>\n*> \\endhtmlonly\n\
*> \\par Purpose:\n*  =============\n*>\n*> \\verbatim\n*>\n*> DTEST scales\n*> a vector *x*.\n*>\n*>    x := alpha*x\n*> \\endverbatim\n*\n\
*> \\param[in] N\n*> \\verbatim\n*>          N is INTEGER\n*>          The order.  N >= 0.\n*> \\endverbatim\n*>\n\
*> \\param[in] ALPHA\n*> \\verbatim\n*>          ALPHA is DOUBLE PRECISION.\n*> \\endverbatim\n*>\n\
*> \\param[in,out] X\n*> \\verbatim\n*>          X is DOUBLE PRECISION array\n*>          On entry\n*>            the vector.\n*> \\endverbatim\n\
*> \\author Someone\n*> \\par Further Details:\n*> Written once.\n      SUBROUTINE DTEST( N, ALPHA, X )\n*> not part of it\n      END\n";

    #[test]
    fn a_source_file_becomes_a_page() {
        let page = read_source(SOURCE_FILE).unwrap();
        assert_eq!(page.definition, "SUBROUTINE DTEST( N, ALPHA, X )");
        assert_eq!(page.brief, "DTEST");
        assert_eq!(page.purpose, "DTEST scales a vector \\*x\\*\\.\n\n```text\n   x := alpha*x\n```");
        assert_eq!(page.call("dtest"), "dtest(n, alpha, x)");
        assert_eq!(page.parameters[0].kind, "INTEGER");
        assert_eq!(page.parameters[0].about, "The order\\.  N \\>= 0\\.");
        assert_eq!(page.parameters[2].direction, "in,out");
        assert_eq!(page.parameters[2].about, "```text\nOn entry\n  the vector.\n```");
        assert_eq!(page.details, [("Further Details".to_owned(), "Written once\\.".to_owned())]);
        let text = markdown("DTEST", &page, None);
        assert!(text.contains("**X**, input and output, `DOUBLE PRECISION array`") && !text.contains("not part of it"));
        assert!(read_source("").is_none() && read_source("<html>404: Not Found").is_none());
    }

    #[test]
    fn modern_files_use_another_comment_sign() {
        let page = read_source("!> \\brief \\b DNRM2\n!\n!       DOUBLE PRECISION FUNCTION DNRM2(N,X,INCX)\n!> \\param[in] N\n!> \\verbatim\n!>  N is INTEGER\n!> \\endverbatim\nfunction DNRM2()\n").unwrap();
        assert_eq!(page.definition, "DOUBLE PRECISION FUNCTION DNRM2(N,X,INCX)");
        assert_eq!(page.call("dnrm2"), "dnrm2(n)");
    }

    #[test]
    fn names_say_what_a_routine_does() {
        assert_eq!(describe("dgemm", true), ("BLAS Level 3", "Multiply two general matrices (double precision)".into()));
        assert_eq!(describe("sdot", true).1, "Dot product of two vectors (single precision)");
        assert_eq!(describe("dznrm2", true).0, "BLAS Level 1");
        assert_eq!(describe("icamax", true).1, "Index of the element with the largest absolute value (complex)");
        assert_eq!(describe("zhetrf", false), ("LAPACK", "Hermitian matrix, double complex".into()));
        for name in ["xerbla", "x", "", "la_constants"] {
            assert_eq!(describe(name, false).1, "Helper routine", "{name}");
        }
        assert_eq!(common_routines().len(), 30);
        assert!(common_routines().iter().all(|r| r.group != "BLAS" && r.group != "LAPACK"));
        assert!(common_routines().iter().any(|r| r.path == "BLAS/SRC/dnrm2.f90"));
        assert!(common_routines().iter().any(|r| r.path == "SRC/dgesv.f"));
    }

    #[test]
    fn search_ranks_names_before_descriptions() {
        let all = common_routines();
        let find = |query: &str| matches(&all, query).iter().map(|r| r.name.as_str()).collect::<Vec<_>>();
        assert_eq!(find("DGEMM")[0], "dgemm");
        assert_eq!(find("gemm"), ["dgemm", "sgemm"]);
        assert!(find("singular value").contains(&"dgesvd"));
        assert!(find("level 1").len() == 10);
        assert!(find("матрица 🙂").is_empty() && find(&"x".repeat(9000)).is_empty());
    }

    #[test]
    fn the_file_list_keeps_fortran_sources() {
        let tree = json!({"tree": [
            {"path": "dgesv.f", "type": "blob"}, {"path": "Makefile", "type": "blob"}, {"path": "VARIANTS", "type": "tree"},
            {"path": "../x.f", "type": "blob"}, {"path": "la_xisnan.F90", "type": "blob"}, {}, 5]});
        let found = routines("SRC", tree.to_string().as_bytes());
        assert_eq!(found.iter().map(|r| r.path.as_str()).collect::<Vec<_>>(), ["SRC/dgesv.f", "SRC/la_xisnan.F90"]);
        assert!(routines("SRC", b"nonsense").is_empty());
    }

    #[test]
    fn the_official_page_is_found_in_the_search_index() {
        let sections = "var indexSectionsWithContent =\n{\n  0: \"_abc\",\n  4: \"_acdf\",\n  11: \"l\"\n};\nvar indexSectionNames =\n{\n  0: \"all\",\n  4: \"functions\",\n};";
        assert_eq!(index_file(sections, 'd').as_deref(), Some("functions_3.js"));
        assert_eq!(index_file(sections, 'q'), None);
        assert_eq!(index_file("", 'd'), None);
        let entries = "var searchData=\n[\n  ['dgemmtr_1',['dgemmtr',['../a.html#b',1,'']]],\n  ['dgemm_2',['dgemm',['../dd/d09/group__gemm.html#ga1',1,'dgemm.f']]],\n];";
        assert_eq!(page_in(entries, "dgemm").as_deref(), Some("https://netlib.org/lapack/explore-html/dd/d09/group__gemm.html#ga1"));
        assert_eq!(page_in(entries, "dgem"), None);
    }
}
