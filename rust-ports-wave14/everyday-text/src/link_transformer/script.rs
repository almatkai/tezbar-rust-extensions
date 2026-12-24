//! Runs the JavaScript of one custom action. The engine is embedded and has no files, network
//! or programs: the code only sees the link and answers with a new one.
use rquickjs::{Context, Function, Runtime};
use serde_json::{json, Value};
use std::time::{Duration, Instant};
use url::{form_urlencoded, quirks, Url};

const LIMIT: Duration = Duration::from_secs(2);

/// QuickJS has the language itself, but not the two URL classes every browser and Node.js has.
const PRELUDE: &str = r#"
(() => {
  const { __native: native, __code: code, __link: link } = globalThis;
  for (const name of ["__native", "__code", "__link"]) delete globalThis[name];
  const ask = (...args) => JSON.parse(native(...args.map(String)));

  class URLSearchParams {
    #pairs = [];
    #changed = null;
    constructor(init = "", changed = null) {
      if (init !== null && typeof init === "object") {
        const entries = init[Symbol.iterator] ? [...init] : Object.entries(init);
        this.#pairs = entries.map(([key, value]) => [String(key), String(value)]);
      } else {
        this.#pairs = ask("pairs", String(init).replace(/^\?/, ""), "");
      }
      this.#changed = changed;
    }
    #save(pairs) { this.#pairs = pairs; this.#changed?.(this.toString()); }
    get size() { return this.#pairs.length; }
    has(key) { return this.#pairs.some((pair) => pair[0] === String(key)); }
    get(key) { return this.#pairs.find((pair) => pair[0] === String(key))?.[1] ?? null; }
    getAll(key) { return this.#pairs.filter((pair) => pair[0] === String(key)).map((pair) => pair[1]); }
    append(key, value) { this.#save([...this.#pairs, [String(key), String(value)]]); }
    delete(key) { this.#save(this.#pairs.filter((pair) => pair[0] !== String(key))); }
    set(key, value) {
      const at = this.#pairs.findIndex((pair) => pair[0] === String(key));
      if (at < 0) return this.append(key, value);
      const others = (pair, index) => index <= at || pair[0] !== String(key);
      this.#save(this.#pairs.map((pair, index) => index === at ? [pair[0], String(value)] : pair).filter(others));
    }
    sort() { this.#save([...this.#pairs].sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0))); }
    forEach(visit, self) { for (const [key, value] of this) visit.call(self, value, key, this); }
    keys() { return this.#pairs.map((pair) => pair[0]).values(); }
    values() { return this.#pairs.map((pair) => pair[1]).values(); }
    entries() { return this.#pairs.map((pair) => [...pair]).values(); }
    [Symbol.iterator]() { return this.entries(); }
    toString() { return ask("query", JSON.stringify(this.#pairs), ""); }
  }

  let read, write;
  class URL {
    static {
      read = (url, name) => url.#parts[name];
      write = (url, name, value, fromParams = false) => {
        const parts = ask("set " + name, url.#parts.href, value);
        if (!parts) throw new TypeError("Invalid URL");
        url.#parts = parts;
        if (!fromParams) url.#params = null;
      };
    }
    #parts;
    #params = null;
    constructor(address, base) {
      this.#parts = ask("parse", address, base === undefined ? "" : base);
      if (!this.#parts) throw new TypeError("Invalid URL");
    }
    static canParse(address, base) { return ask("parse", address, base === undefined ? "" : base) !== null; }
    static parse(address, base) { return URL.canParse(address, base) ? new URL(address, base) : null; }
    get searchParams() {
      return (this.#params ??= new URLSearchParams(this.search, (query) => write(this, "search", query, true)));
    }
    toString() { return this.href; }
    toJSON() { return this.href; }
  }
  for (const name of ["href", "protocol", "username", "password", "host", "hostname", "port", "pathname", "search", "hash"])
    Object.defineProperty(URL.prototype, name, {
      get() { return read(this, name); },
      set(value) { write(this, name, value); },
    });
  Object.defineProperty(URL.prototype, "origin", { get() { return read(this, "origin"); } });

  const quiet = () => {};
  Object.assign(globalThis, { URL, URLSearchParams, console: { log: quiet, info: quiet, warn: quiet, error: quiet, debug: quiet } });
  try {
    const result = new Function("url", `return (${code}\n)`)(link);
    if (result === undefined || result === null) return JSON.stringify({ error: "The code gave no link back" });
    return JSON.stringify({ ok: String(result) });
  } catch (error) {
    return JSON.stringify({ error: String(error?.message || error) });
  }
})()
"#;

fn parts(url: &Url) -> Value {
    json!({
        "href": url.as_str(), "origin": quirks::origin(url), "protocol": quirks::protocol(url),
        "username": quirks::username(url), "password": quirks::password(url), "host": quirks::host(url),
        "hostname": quirks::hostname(url), "port": quirks::port(url), "pathname": quirks::pathname(url),
        "search": quirks::search(url), "hash": quirks::hash(url),
    })
}

fn parse(address: &str, base: &str) -> Option<Url> {
    if base.is_empty() {
        return Url::parse(address).ok();
    }
    Url::parse(base).ok()?.join(address).ok()
}

/// The part of the URL classes that has to agree with browsers. Answers with JSON.
fn native(request: String, first: String, second: String) -> String {
    let answer = match request.as_str() {
        "parse" => parse(&first, &second).map_or(Value::Null, |url| parts(&url)),
        "pairs" => json!(form_urlencoded::parse(first.as_bytes()).collect::<Vec<_>>()),
        "query" => {
            let pairs: Vec<(String, String)> = serde_json::from_str(&first).unwrap_or_default();
            json!(form_urlencoded::Serializer::new(String::new()).extend_pairs(pairs).finish())
        }
        "set href" => parse(&second, "").map_or(Value::Null, |url| parts(&url)),
        _ => match Url::parse(&first) {
            Ok(mut url) => {
                // Browsers ignore a value that does not fit, too.
                let _ = match request.trim_start_matches("set ") {
                    "protocol" => quirks::set_protocol(&mut url, &second),
                    "username" => quirks::set_username(&mut url, &second),
                    "password" => quirks::set_password(&mut url, &second),
                    "host" => quirks::set_host(&mut url, &second),
                    "hostname" => quirks::set_hostname(&mut url, &second),
                    "port" => quirks::set_port(&mut url, &second),
                    "pathname" => {
                        quirks::set_pathname(&mut url, &second);
                        Ok(())
                    }
                    "search" => {
                        quirks::set_search(&mut url, &second);
                        Ok(())
                    }
                    "hash" => {
                        quirks::set_hash(&mut url, &second);
                        Ok(())
                    }
                    _ => Err(()),
                };
                parts(&url)
            }
            Err(_) => Value::Null,
        },
    };
    answer.to_string()
}

fn run(code: &str, link: &str) -> rquickjs::Result<String> {
    let runtime = Runtime::new()?;
    runtime.set_memory_limit(64 * 1024 * 1024);
    runtime.set_max_stack_size(512 * 1024);
    let end = Instant::now() + LIMIT;
    runtime.set_interrupt_handler(Some(Box::new(move || Instant::now() > end)));
    Context::full(&runtime)?.with(|js| {
        let globals = js.globals();
        globals.set("__native", Function::new(js.clone(), native)?)?;
        globals.set("__code", code)?;
        globals.set("__link", link)?;
        js.eval(PRELUDE)
    })
}

/// The link `code` makes from `link`. Blocks for up to two seconds.
pub fn transform(code: &str, link: &str) -> Result<String, String> {
    let answer = run(code, link).map_err(|_| "The code was stopped: it ran too long or used too much memory")?;
    let answer: Value = serde_json::from_str(&answer).map_err(|_| "The code gave back broken text")?;
    match (answer["ok"].as_str(), answer["error"].as_str()) {
        (Some(link), _) => Ok(link.to_owned()),
        (_, reason) => Err(reason.unwrap_or("The code failed").to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINK: &str = "https://user@example.com:8080/a/b?q=1&q=2&x=%D1%8F#top";

    #[test]
    fn code_changes_the_link() {
        for (code, expected) in [
            ("url + '&n=1'", format!("{LINK}&n=1")),
            ("url // a comment", LINK.to_owned()),
            ("url.replace(/^https:\\/\\/[^/]+/, 'https://test.dev').split('#')[0]", "https://test.dev/a/b?q=1&q=2&x=%D1%8F".into()),
            ("`https://web.archive.org/web/${encodeURIComponent('a b')}`", "https://web.archive.org/web/a%20b".into()),
            ("(() => { const u = new URL(url); u.search = ''; u.hash = 'я'; u.port = ''; return u })()", "https://user@example.com/a/b#%D1%8F".into()),
            ("(() => { const u = new URL(url); u.searchParams.set('q', 'a b'); u.searchParams.append('n', '👋'); return u.href })()",
             "https://user@example.com:8080/a/b?q=a+b&x=%D1%8F&n=%F0%9F%91%8B#top".into()),
            ("(() => { const u = new URL(url); u.hostname = 'я.рф'; u.pathname = '/c'; return [u.origin, u.pathname, u.searchParams.getAll('q')].join(' ') })()",
             "https://xn--41a.xn--p1ai:8080 /c 1,2".into()),
            ("new URL('../c', url).pathname", "/c".into()),
            ("new URLSearchParams({a: 1, b: 'x&y'}).toString()", "a=1&b=x%26y".into()),
            ("[...new URLSearchParams('?b=2&a=1')].flat().join()", "b,2,a,1".into()),
            ("btoa('hi') + atob('aGk=')", "aGk=hi".into()),
            ("URL.canParse('nope') + ' ' + URL.canParse('/x', url)", "false true".into()),
        ] {
            assert_eq!(transform(code, LINK).as_deref(), Ok(expected.as_str()), "{code}");
        }
    }

    #[test]
    fn mistakes_and_hostile_code_are_contained() {
        for code in ["", "url +", "missing()", "undefined", "new URL('nope')", "require('fs')", "(() => { throw 'я' })()", "fetch(url)"] {
            assert!(transform(code, LINK).is_err(), "{code}");
        }
        assert_eq!(transform("(() => { throw new Error('👋') })()", LINK), Err("👋".into()));
        for code in ["(() => { for (;;) {} })()", "'x'.repeat(3e8) + 'y'.repeat(3e8)", "(function f() { return f() + 1 })()"] {
            assert!(transform(code, LINK).is_err(), "{code}");
        }
    }
}
