"""Protocol tests for the text-mix lane. Run through tools/verify.py."""
import base64
import ipaddress
from pathlib import Path
import struct
import sys

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, nodes, run, titles, web  # noqa: E402

BINS = sys.argv[1]
PNG = b"\x89PNG\r\n\x1a\n"


class Clipboard:
    """Stands in for the system clipboard, the selection and the app in front."""

    def __init__(self, text=""):
        self.text, self.selected, self.pasted, self.pictures = text, "", [], []
        self.answer, self.asked, self.opened, self.settings = 1, [], [], []

    def write(self, params):
        self.text = params["text"]
        return True

    def paste(self, params):
        self.pasted.append(params["text"])
        return True

    def picture(self, params):
        self.pictures.append((params["path"], Path(params["path"]).read_bytes()))
        return True

    def confirm(self, params):
        self.asked.append(params["message"])
        return {"response": self.answer}

    def effects(self):
        return {
            "host.clipboard.read": lambda _: self.text,
            "host.clipboard.write": self.write,
            "host.clipboard.pasteText": self.paste,
            "host.clipboard.writeImage": self.picture,
            "host.selection.read": lambda _: self.selected,
            "host.dialog.confirm": self.confirm,
            "host.shell.open": lambda params: self.opened.append(params["target"]) or True,
            "host.shell.reveal": lambda params: self.opened.append(params["path"]) or True,
            "host.settings.open": lambda params: self.settings.append(params["section"]) or True,
        }


def port(slug, data, clip, origin=None):
    return Port(BINS, LANE, slug, data, clip.effects(), origin)


def markdown(view):
    return "\n".join(n["props"].get("markdown", "") for n in nodes(view["root"]))


def notice(reply):
    return " ".join(e["title"] for e in reply["effects"])


def picture_size(png):
    assert png.startswith(PNG)
    return struct.unpack(">II", png[16:24])


def row(view, key):
    return next(item for item in items(view) if item["id"] == key)


def empty(view):
    return items(view, "List.EmptyView")[0]


# create-barcode

def test_create_barcode_shows_copies_and_saves(data):
    clip = Clipboard()
    folder = data / "Коды"
    with port("create-barcode", data, clip) as p:
        choices = {"savePath": str(folder), "pngScale": "2"}
        session, view = p.open("create-barcode", preferences=choices)
        assert "Type a value" in empty(view)["title"]
        view = p.search(session, "490123456789")
        code = row(view, "ean13")
        assert "4901234567894" in str(view["root"]) and "data:image/png;base64," in markdown(view)
        p.act(session, action(view, "Copy Code", code))
        assert clip.text == "4901234567894"
        p.act(session, action(view, "Copy SVG Source", code))
        assert clip.text.startswith("<svg ") and "901234" in clip.text
        p.act(session, action(view, "Copy PNG", code))
        path, png = clip.pictures[0]
        assert picture_size(png)[0] > 190 and not Path(path).exists(), "the temporary picture stays"


def test_create_barcode_saves_without_replacing(data):
    clip = Clipboard()
    folder = data / "Коды"
    with port("create-barcode", data, clip) as p:
        session, view = p.open("create-barcode", preferences={"savePath": str(folder)})
        view = p.search(session, "ABC-1")
        for _ in range(2):
            view = p.act(session, action(view, "Save SVG", row(view, "code128")))
        assert sorted(f.name for f in folder.iterdir()) == ["CODE128_ABC-1-2.svg", "CODE128_ABC-1.svg"]
        assert "CODE128_ABC-1-2.svg" in notice(view)
        p.act(session, action(view, "Show Saved File"))
        assert clip.opened == [str(folder / "CODE128_ABC-1-2.svg")]


def test_create_barcode_refuses_and_remembers(data):
    clip = Clipboard()
    with port("create-barcode", data, clip) as p:
        session, view = p.open("create-barcode")
        for text in ["Привет 👋", "y" * 5000]:
            view = p.search(session, text)
            assert not items(view) and empty(view)["title"], text
        view = p.act(session, view["root"]["props"]["searchBarAccessory"]["props"]["actionId"], value="itf")
        view = p.search(session, "ABC")
        assert not items(view)
        view = p.search(session, "123456")
        assert [i["id"] for i in items(view)] == ["itf"]
        view = p.act(session, action(view, "Zoom In"))
        assert "250 px" in str(view["root"])
        _, view = p.open("create-barcode")
        assert view["root"]["props"]["searchBarAccessory"]["props"]["value"] == "itf"


# qr-code-sharing

def test_qr_code_sharing_shows_the_clipboard(data):
    clip = Clipboard("https://example.com/?q=1")
    with port("qr-code-sharing", data, clip) as p:
        session, view = p.open("show-data")
        assert [i["id"] for i in items(view)] == ["text", "qr", "code128"]
        assert markdown(view).count("data:image/png;base64,") == 3
        p.act(session, action(view, "Copy Image", row(view, "qr")))
        path, png = clip.pictures[0]
        assert picture_size(png)[0] >= 500 and not Path(path).exists()
        view = p.search(session, "пароль Wi-Fi 🔑")
        assert "letter" in markdown(view) and "Cannot be shown" in markdown(view)
        p.act(session, action(view, "Copy Text"))
        assert clip.text == "пароль Wi-Fi 🔑"
        view = p.search(session, "z" * 5000)
        assert markdown(view).count("Cannot be shown") == 2
        assert "too long" in empty(p.search(session, "z" * 9000))["title"]
        assert not items(p.search(session, "  "))


def test_qr_code_sharing_opens_without_a_clipboard(data):
    clip = Clipboard()
    p = Port(BINS, LANE, "qr-code-sharing", data, {"host.clipboard.read": RuntimeError("busy")})
    with p:
        session, view = p.open("show-data")
        assert empty(view)["title"] == "Nothing to show"
        assert len(items(p.search(session, "a"))) == 3


# vn-textify

def test_vn_textify_replaces_the_selection(data):
    clip = Clipboard()
    with port("vn-textify", data, clip) as p:
        clip.selected = "Tooi yeeu tieengs Vieetj, cafe mix 👋"
        p.open("vntelex-transform", preferences={"customSkipWords": "mix, cafe"})
        assert clip.pasted == ["Tôi yêu tiếng Việt, cafe mix 👋"]
        clip.selected = "hello"
        _, reply = p.open("vntelex-transform")
        assert "Nothing to convert" in reply["message"] and len(clip.pasted) == 1
        clip.selected = ""
        p.open("vntelex-transform", error="Select some Telex text first")


# redactcast

def test_redactcast_masks_and_restores(data):
    private = "Пиши ann@example.com или +1 415-555-0100 👋"
    clip = Clipboard(private)
    with port("redactcast", data, clip) as p:
        p.open("rehydrate-clipboard", error="Nothing was masked yet")
        _, reply = p.open("mask-clipboard")
        assert clip.text == "Пиши [EMAIL_1] или [PHONE_1] 👋" and "2 places" in reply["message"]
        for saved in data.rglob("*"):
            assert saved.is_dir() or b"ann@example" not in saved.read_bytes(), saved
        clip.text = "Ответ: [PHONE_1], [EMAIL_1], [EMAIL_1], [EMAIL_9]"
    # The placeholders outlive the process.
    with port("redactcast", data, clip) as p:
        p.open("rehydrate-clipboard")
        assert clip.text == "Ответ: +1 415-555-0100, ann@example.com, ann@example.com, [EMAIL_9]"
        clip.text = "nothing private"
        _, reply = p.open("mask-clipboard")
        assert "Nothing to mask" in reply["message"] and clip.text == "nothing private"
        clip.text = ""
        p.open("mask-clipboard", error="clipboard is empty")


def test_redactcast_team_rules_survive_a_failed_sync(data):
    answers = [(200, [{"id": 1, "value": "Titan", "tokenType": "PROJECT"}, {"value": ""}]),
               (503, "down"), (401, "no"), (200, "not json"), (200, {"rules": []}),
               (200, [{"pattern": "Atlas", "tokenType": "PROJECT"}])]
    clip = Clipboard()
    key = {"teamApiKey": "team-secret-1"}

    def routes(method, host, path, *_):
        assert (method, host, path) == ("GET", "redactcast-api.themax98000.workers.dev", "/v1/rules")
        return answers.pop(0)

    with web(routes) as (origin, seen), port("redactcast", data, clip, origin) as p:
        def masked(text):
            clip.text = text
            p.open("mask-clipboard", preferences=key)
            return clip.text

        _, reply = p.open("force-sync-rules", preferences=key)
        assert "1 team rule loaded, 1 skipped" in reply["message"]
        assert seen[0][4]["authorization"] == "Bearer team-secret-1"
        assert masked("the TITAN plan") == "the [PROJECT_1] plan"
        for error in ["HTTP 503", "rejected your credentials", "invalid JSON", "earlier rules are kept"]:
            p.open("force-sync-rules", preferences=key, error=error)
        assert masked("titan") == "[PROJECT_1]"
        p.open("force-sync-rules", preferences=key)
        assert masked("titan and atlas") == "titan and [PROJECT_1]"
        for saved in data.rglob("*"):
            assert saved.is_dir() or b"Atlas" not in saved.read_bytes(), saved
        # Without a key only the built-in rules are left, and nothing is asked.
        _, reply = p.open("force-sync-rules")
        assert "built-in rules" in reply["message"] and len(seen) == 6
        assert masked("atlas") == "atlas"


# fillerama

def test_fillerama_recovers_from_failures(data):
    good = {"db": [{"quote": f"Line {n} &mdash; да."} for n in range(8)], "headers": [{"header": "A &amp; B"}]}
    answers = [(500, "x"), (200, "<html>"), (200, {"db": []}), (200, good), (200, good), (200, good)]
    clip = Clipboard()

    def routes(method, host, path, query, *_):
        assert (method, host, path) == ("GET", "api.chrisvalleskey.com", "/fillerama/get.php")
        assert "show=doctorwho" in query
        return answers.pop(0)

    with web(routes) as (origin, seen), port("fillerama", data, clip, origin) as p:
        session, view = p.open("generate-filler")
        paste, copy = action(view, "Generate and Paste"), action(view, "Generate and Copy")
        for count in ["", "0", "31", "много"]:
            p.act(session, paste, show="doctorwho", count=count, error="from 1 to 30")
        assert not seen
        for error in ["HTTP 500", "invalid JSON", "nothing for this show"]:
            p.act(session, paste, show="doctorwho", count="3", error=error)
        assert not clip.pasted
        p.act(session, paste, show="doctorwho", count="3")
        assert clip.pasted[0].count(" — да.") == 3
        p.act(session, copy, show="doctorwho", count="30")
        assert clip.text.count("Line") == 8
        session, view = p.open("generate-headline")
        assert not items(view, "Form.TextField")
        p.act(session, action(view, "Generate and Paste"), show="doctorwho")
        assert clip.pasted[1] == "A & B"


# number-formatter

def test_number_formatter_shows_four_forms(data):
    clip = Clipboard()
    german = {"locale": "de-DE", "decimalDetail": "1"}
    with port("number-formatter", data, clip) as p:
        session, view = p.open("format-number", preferences=german)
        assert empty(view)["title"] == "Type a number" and "German" in empty(view)["description"]

        def search(text):
            return p.search(session, text)

        view = search(" 1.234.567,89 ")
        assert titles(view) == ["1.234.567,9", "1,2\u00a0Mio.", "1,2 Millionen", "1,2E6"]
        p.act(session, action(view, "Copy Compact Long"))
        assert clip.text == "1,2 Millionen"
        for bad in ["сто", "1..2", "👋", "9" * 10_000, "1e999"]:
            view = search(bad)
            assert not items(view) and empty(view)["title"], bad
        p.act(session, action(view, "Open Settings"))
        assert clip.settings == ["extensions"]
        assert titles(search("0"))[0] == "0"
        _, view = p.open("format-number")
        assert empty(view)["description"].startswith("Written as in ")


# private-subnet-generator

def test_private_ipv4_prefixes_and_history(data):
    clip = Clipboard()
    with port("private-subnet-generator", data, clip) as p:
        def call(view, title, item=None):
            return p.act(session, action(view, title, item))

        session, view = p.open("generate-private-ipv4-prefix", arguments={"length": "/20"},
                               preferences={"historySize": "3"})
        first = titles(view)[0]
        assert ipaddress.ip_network(first).is_private and first.endswith("/20") and len(items(view)) == 1
        call(view, "Copy to Clipboard")
        assert clip.text == first
        for _ in range(5):
            view = call(view, "Generate New Prefix")
        shown = titles(view)
        assert len(shown) == 4 and len(set(shown)) == 4 and first not in shown
        clip.answer = 0
        call(view, "Remove Entry", items(view)[1])
        assert clip.asked == [f"Remove {shown[1]} from the history?"]
        clip.answer = 1
        view = call(view, "Remove Entry", items(view)[1])
        assert titles(view) == [shown[0], *shown[2:]]
        view = call(view, "Clear History", items(view)[1])
        assert titles(view) == shown[:1] and len(clip.asked) == 3
        # The one on show is kept for the next time.
        session, view = p.open("generate-private-ipv4-prefix")
        assert titles(view)[0].endswith("/24") and titles(view)[1:] == shown[:1]
        menu = view["root"]["props"]["searchBarAccessory"]["props"]["actionId"]
        view = p.act(session, menu, value="172.16.0.0/12")
        assert ipaddress.ip_network(titles(view)[0]).subnet_of(ipaddress.ip_network("172.16.0.0/12"))


def test_private_ipv6_prefixes_and_wrong_lengths(data):
    clip = Clipboard()
    with port("private-subnet-generator", data, clip) as p:
        _, view = p.open("generate-private-ipv6-prefix", preferences={"history": False})
        made = ipaddress.ip_network(titles(view)[0])
        assert made.prefixlen == 48 and made.subnet_of(ipaddress.ip_network("fd00::/8"))
        assert "searchBarAccessory" not in view["root"]["props"]
        for length, reason in [("abc", "must be a number"), ("129", "longest is /128"), ("7", "does not fit")]:
            _, view = p.open("generate-private-ipv6-prefix", arguments={"length": length})
            assert reason in titles(view)[0], titles(view)
        _, view = p.open("generate-private-ipv6-prefix")
        assert len(items(view)) == 1, "a switched-off history keeps nothing"


# rut-generator

def test_rut_generator_lists_valid_test_numbers(data):
    clip = Clipboard()

    def valid(rut):
        body, check = rut.replace(".", "").split("-")
        total = sum(int(d) * (2 + n % 6) for n, d in enumerate(reversed(body)))
        return check == {10: "K", 11: "0"}.get(11 - total % 11, str(11 - total % 11))

    with port("rut-generator", data, clip) as p:
        session, view = p.open("generate-rut")
        ruts = titles(view)
        assert len(set(ruts)) == 10 and all("." in r and valid(r) for r in ruts), ruts
        assert "test data" in str(view["root"])
        p.act(session, action(view, "Copy RUT", items(view)[3]))
        assert clip.text == ruts[3]
        menu = view["root"]["props"]["searchBarAccessory"]["props"]["actionId"]
        view = p.act(session, menu, value="dash")
        assert titles(view) == [r.replace(".", "") for r in ruts]
        p.act(session, action(view, "Copy All RUTs"))
        assert clip.text.split("\n") == titles(view)
        view = p.act(session, action(view, "Generate New List"))
        assert titles(view) != [r.replace(".", "") for r in ruts] and all(map(valid, titles(view)))
        _, view = p.open("generate-rut", preferences={"defaultFormat": "plain"})
        assert "-" not in titles(view)[0]


# swiss-dummy-data

def test_swiss_dummy_data_makes_valid_test_numbers(data):
    clip = Clipboard()
    with port("swiss-dummy-data", data, clip) as p:
        session, view = p.open("generate-ssn")
        first = titles(view)[0]
        digits = [int(d) for d in first if d.isdigit()]
        assert first.startswith("756.") and sum(d * (3 if n % 2 else 1) for n, d in enumerate(digits)) % 10 == 0
        assert len(digits) == 13 and "test data" in str(view["root"])
        p.act(session, action(view, "Copy to Clipboard"))
        assert clip.text == first
        p.act(session, action(view, "Paste Without Dots"))
        assert clip.pasted == [first.replace(".", "")]
        view = p.act(session, action(view, "Generate New SSN"))
        assert titles(view)[1:] == [first]
        clip.answer = 0
        p.act(session, action(view, "Clear History"))
        clip.answer = 1
        view = p.act(session, action(view, "Remove Entry", items(view)[1]))
        assert len(items(view)) == 1 and len(clip.asked) == 2
        p.open("generate-ssn", preferences={"history": False})
        _, view = p.open("generate-ssn")
        assert len(items(view)) == 1


# obscurify-ai

MODELS = {"data": [
    {"id": "deep/v4", "name": "Deep: V4 *new*", "context_length": 128000, "tools": True,
     "pricing": {"prompt": 1.5e-7, "completion": 3e-6}},
    {"id": "yes/no", "name": "Decider", "decisions": True},
    {"id": "модель/я", "name": "Модель 👋", "context_length": None, "pricing": {}},
]}


def test_obscurify_ai_lists_models_and_recovers(data):
    answers = [(500, "x"), (401, "x"), (200, "{"), (200, MODELS), (429, "x"), (200, MODELS), (200, MODELS), (404, "x")]
    clip = Clipboard()
    key = {"apiKey": "sk-obs1_test"}

    def routes(method, host, path, *_):
        assert (method, host, path) == ("GET", "obscurify.ai", "/v1/models")
        return answers.pop(0)

    with web(routes) as (origin, seen), port("obscurify-ai", data, clip, origin) as p:
        def call(view, title):
            return p.act(session, action(view, title))

        session, view = p.open("show-models")
        assert "API key" in markdown(view) and not seen
        p.act(session, action(view, "Open Settings"))
        assert clip.settings == ["extensions"]
        p.open("refresh-models", error="API Key")

        session, view = p.open("show-models", preferences=key)
        assert "HTTP 500" in empty(view)["description"]
        for reason in ["credentials", "invalid JSON"]:
            view = call(view, "Refresh Models")
            assert reason in empty(view)["description"]
        view = call(view, "Refresh Models")
        assert titles(view) == ["V4 *new*", "Модель 👋"] and seen[-1][4]["authorization"] == "Bearer sk-obs1_test"
        assert [a["text"] for a in items(view)[0]["accessories"]] == ["Tools", "128K tokens", "$0.150 in, $3.00 out"]
        p.act(session, action(view, "Copy Model ID"))
        assert clip.text == "deep/v4"
        p.act(session, action(view, "Open Model Prices"))
        assert clip.opened == ["https://obscurify.ai/model_cards"]
        # Without an answer the saved list stays usable and says so.
        view = call(view, "Refresh Models")
        assert len(items(view)) == 2 and "Showing the saved list" in notice(view)
        view = call(view, "Refresh Models")
        assert len(items(view)) == 2 and not view.get("effects")
        _, reply = p.open("refresh-models", preferences=key)
        assert "2 models available" in reply["message"]
        p.open("refresh-models", preferences=key, error="could not find")
        for saved in data.rglob("*"):
            assert saved.is_dir() or b"sk-obs1" not in saved.read_bytes(), saved


if __name__ == "__main__":
    run(globals())
