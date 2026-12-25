//! The two web pages the other device sees.

const STYLE: &str = "
  :root { color-scheme: light dark; font: 17px/1.5 system-ui, sans-serif; }
  body { margin: 0 auto; padding: 2rem 1.2rem; max-width: 30rem; }
  h1 { font-size: 1.5rem; margin: 0 0 .5rem; }
  ul { list-style: none; margin: 1.5rem 0 0; padding: 0; }
  li { margin: 0 0 .6rem; overflow-wrap: anywhere; }
  a, .pick, button { display: block; box-sizing: border-box; width: 100%; padding: .9rem 1rem; border-radius: .7rem; font: inherit; }
  a { border: 1px solid #8886; color: inherit; text-decoration: none; }
  .pick { border: 2px dashed #8889; margin: 1.5rem 0 1rem; text-align: center; cursor: pointer; }
  .pick.over { border-color: #2f6fed; }
  .pick input { max-width: 100%; }
  button { border: 0; background: #2f6fed; color: #fff; font-weight: 600; }
  button:disabled { opacity: .5; }
  .bad { color: #d33; }
";

/// Files go up one after the other; the name travels in a header that no foreign page may send.
const SCRIPT: &str = r#"
  const input = document.querySelector('input'), send = document.querySelector('button');
  const area = document.querySelector('.pick'), state = document.querySelector('#state'), list = document.querySelector('ul');
  const say = (text, bad) => { state.textContent = text; state.className = bad ? 'bad' : ''; };
  const chosen = () => say(input.files.length ? Array.from(input.files, file => file.name).join(', ') : '');
  input.addEventListener('change', chosen);
  for (const kind of ['dragenter', 'dragover', 'dragleave', 'drop']) {
    area.addEventListener(kind, event => {
      event.preventDefault();
      area.classList.toggle('over', kind === 'dragenter' || kind === 'dragover');
      if (kind === 'drop') { input.files = event.dataTransfer.files; chosen(); }
    });
  }
  send.addEventListener('click', async () => {
    const files = Array.from(input.files);
    if (!files.length) return say('Choose at least one file.', true);
    send.disabled = true;
    let done = 0;
    const failed = [];
    for (const file of files) {
      say(`Sending ${file.name} (${done + failed.length + 1} of ${files.length})`);
      let ok = false;
      try {
        ok = (await fetch('/', { method: 'POST', headers: { 'x-filename': encodeURIComponent(file.name) }, body: file })).ok;
      } catch { /* told below */ }
      if (ok) {
        done += 1;
        const row = document.createElement('li');
        row.textContent = '✓ ' + file.name;
        list.append(row);
      } else {
        failed.push(file.name);
      }
    }
    send.disabled = false;
    if (failed.length) return say('Not sent: ' + failed.join(', '), true);
    input.value = '';
    say(done === 1 ? 'The file was sent.' : `All ${done} files were sent.`);
  });
"#;

pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

fn page(title: &str, body: &str) -> String {
    format!(
        "<!doctype html>\n<html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"><title>{title}</title><style>{STYLE}</style></head><body><h1>{title}</h1>{body}</body></html>"
    )
}

pub fn upload() -> String {
    page(
        "Send Files",
        &format!("<p>The files you choose here are saved on the computer that shows the QR code.</p><label class=\"pick\"><input type=\"file\" multiple></label><button>Send</button><p id=\"state\" role=\"status\"></p><ul></ul><script>{SCRIPT}</script>"),
    )
}

pub fn download(names: &[String]) -> String {
    let rows: String = names.iter().enumerate().map(|(index, name)| {
        let name = escape(name);
        format!("<li><a href=\"/file/{index}\" download=\"{name}\">{name}</a></li>")
    }).collect();
    page("Download Files", &format!("<p>Tap a file to save it on this device.</p><ul>{rows}</ul>"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_cannot_become_markup() {
        let html = download(&["<img src=x onerror='a()'>\".txt".into(), "Отчёт.pdf".into()]);
        assert!(!html.contains("<img") && html.contains("&lt;img src=x onerror=&#39;a()&#39;&gt;&quot;.txt") && html.contains("href=\"/file/1\" download=\"Отчёт.pdf\""));
    }
}
