"""Protocol tests for the lookups lane. Run through tools/verify.py."""
import hashlib
import json
from pathlib import Path
import sys
from urllib.parse import parse_qs, unquote

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, nodes, run, titles, web  # noqa: E402

BINS = sys.argv[1]
WRITE, OPEN, CONFIRM = "host.clipboard.write", "host.shell.open", "host.dialog.confirm"
EFFECTS = {WRITE: True, OPEN: True}


def start(slug, data, origin=None, **effects):
    named = {f"host.{name.replace('_', '.')}": value for name, value in effects.items()}
    return Port(BINS, LANE, slug, data, {**EFFECTS, **named}, origin)


def text(view):
    """All visible text of a view."""
    keys = ("markdown", "title", "subtitle", "description", "text", "error")
    found = [str(n["props"][k]) for n in nodes(view["root"]) for k in keys if (n.get("props") or {}).get(k)]
    return "\n".join(found)


def empty(view):
    found = items(view, "List.EmptyView")
    assert found, view
    return found[0]


def rows(view):
    return [n for n in nodes(view["root"]) if n["type"] == "List.Item"]


def facts(node):
    return {row["props"]["title"]: row["props"]["text"]
            for row in node["metadata"]["children"] if row["props"].get("title")}


def side(row):
    """The detail panel of a row."""
    return row["children"][0]


def notes(row):
    return [a["text"] for a in row["props"]["accessories"]]


def back(port, session, view):
    return port.act(session, view["root"]["props"]["backActionId"])


def notice(reply):
    return reply["effects"][0]["title"]


def fails_then_recovers(port, session, view, title, good):
    """The screen says what went wrong, stays usable, and Refresh loads `good`."""
    for _ in range(4):
        assert title in text(view), text(view)
        view = port.act(session, action(view, "Refresh"))
    assert good in text(view), text(view)
    return view


BAD = [(500, "down"), (404, "gone"), (429, "slow"), (200, "not json")]


def flaky(good):
    """Four different failures, then `good` for ever."""
    answers = list(BAD)
    return lambda *_: answers.pop(0) if answers else (200, good)


# ---- bible ----

MENU = ('<select name="version"><option class="lang" value="NIV">---English (EN)---</option>'
        '<option value="NIV" >New International Version (NIV)</option><option value="NLT">New Living Translation (NLT)</option>'
        '<option class="spacer" value="NLT">&nbsp;</option></select>')


def passage(reference, *verses):
    body = "".join(f'<p><span class="text John-3-{n}"><sup class="versenum">{n} </sup>{words}'
                   f'<sup class="crossreference">(<a href="#x">A</a>)</sup></span></p>' for n, words in verses)
    return (f'<div class="passage-table"><div class="passage-col version-NIV"><h1><span class="bcv">{reference}</span></h1>'
            f'{MENU}<h3><span class="text John-3-16">A heading</span></h3>{body}</div>')


BIBLE = (passage("John 3:16-17", (16, "First *verse*"), (17, "Second &amp; last")) + passage("Jude 1:2", (2, "Mercy"))
         + '</div></div><div class="publisher-info-bottom"><p>Copyright Someone</p></div>')
NO_PASSAGE = "<h3>No results found.</h3>"


def bible_site(method, host, path, query, *_):
    assert (method, host) == ("GET", "www.biblegateway.com"), host
    if path == "/versions/":
        return 200, MENU
    return 200, NO_PASSAGE if "search=Nothing" in query else BIBLE


def test_bible_shows_copies_and_pastes_a_passage(data):
    with web(bible_site) as (origin, seen):
        with start("bible", data, origin, clipboard_pasteText=True) as port:
            session, view = port.open("bibleSearch", arguments={"ref": "John 3:16-17; Jude 1:2", "version": "niv"})
            assert parse_qs(seen[-1][3]) == {"search": ["John 3:16-17; Jude 1:2"], "version": ["NIV"], "interface": ["print"]}
            assert titles(view) == ["John 3:16-17; Jude 1:2"] and view["root"]["props"]["isShowingDetail"]
            shown = side(rows(view)[0])["props"]["markdown"]
            assert "First \\*verse\\* Second \\& last  \nJohn 3:16\\-17 \\(NIV\\)" in shown, shown
            assert shown.endswith("*Copyright Someone*") and "heading" not in shown, shown
            plain = "First *verse* Second & last\nJohn 3:16-17 (NIV)\n\nMercy\nJude 1:2 (NIV)"
            port.act(session, action(view, "Copy to Clipboard"))
            port.act(session, action(view, "Paste"))
            port.act(session, action(view, "Open in BibleGateway"))
            assert port.calls == [
                (WRITE, {"text": plain}), ("host.clipboard.pasteText", {"text": plain}),
                (OPEN, {"target": "https://www.biblegateway.com/passage/?search=John+3%3A16-17%3B+Jude+1%3A2&version=NIV"})
            ], port.calls
            big = port.act(session, action(view, "Show in Large Type"))
            assert big["root"]["type"] == "Detail" and "# First" in big["root"]["props"]["markdown"], big
            assert titles(back(port, session, big)) == ["John 3:16-17; Jude 1:2"]


def test_bible_settings_change_the_layout(data):
    choices = {"separatePassages": True, "includeVerseNumbers": True, "includeCopyright": False,
               "includeReferences": False, "oneVersePerLine": True}
    with web(bible_site) as (origin, _):
        with start("bible", data, origin) as port:
            session, view = port.open("bibleSearch", arguments={"ref": "John 3", "version": ""}, preferences=choices)
            assert titles(view) == ["John 3:16-17", "Jude 1:2"], view
            assert "Copyright" not in text(view), text(view)
            port.act(session, action(view, "Copy to Clipboard", items(view)[0]))
            port.act(session, action(view, "Open in BibleGateway", items(view)[1]))
            assert port.calls[0] == (WRITE, {"text": "[16] First *verse*\n[17] Second & last"}), port.calls
            assert "search=Jude+1%3A2&" in port.calls[1][1]["target"], port.calls


def test_bible_remembers_the_translation(data):
    with web(bible_site) as (origin, seen):
        with start("bible", data, origin, selection_read="") as port:
            session, view = port.open("bibleSearch", arguments={"ref": "", "version": ""})
            assert empty(view)["title"] == "Type a Bible reference", view
            menu = view["root"]["props"]["searchBarAccessory"]
            assert menu["props"]["value"] == "NLT", menu
            assert [o["props"]["value"] for o in menu["children"]] == ["NIV", "NLT"], menu
            port.act(session, menu["props"]["actionId"], value="NIV")
            view = port.search(session, "Jude 1")
            assert parse_qs(seen[-1][3])["version"] == ["NIV"], seen[-1]
            assert empty(port.search(session, "Nothing"))["title"] == "No passage found"
        with start("bible", data, origin) as port:
            _, view = port.open("bibleSearch", arguments={"ref": "Jude", "version": "zzz"})
            assert 'no translation "zzz"' in notice(view), view["effects"]
            assert parse_qs(seen[-1][3])["version"] == ["NIV"], seen[-1]
        assert [s[2] for s in seen].count("/versions/") == 1, "the list is kept"


def test_bible_uses_only_a_selected_reference(data):
    with web(bible_site) as (origin, seen):
        with start("bible", data, origin, selection_read="John  3:16\n(NIV)") as port:
            _, view = port.open("bibleSearch")
            assert parse_qs(seen[-1][3])["search"] == ["John 3:16"] and "version=NIV" in seen[-1][3], seen[-1]
        for selected in ["my secret p@ss=word", RuntimeError("nothing selected"), None]:
            with start("bible", data, origin, selection_read=selected) as port:
                before = len(seen)
                _, view = port.open("bibleSearch")
                assert empty(view)["title"] == "Type a Bible reference" and len(seen) == before, seen[before:]


def test_bible_recovers_after_failure(data):
    answers = [(503, ""), (403, ""), (200, "<p>Checking your browser</p>")]

    def site(method, host, path, *_):
        return (500, "") if path == "/versions/" else answers.pop(0) if answers else (200, BIBLE)
    with web(site) as (origin, _):
        with start("bible", data, origin) as port:
            session, view = port.open("bibleSearch", arguments={"ref": "John 3:16", "version": ""})
            for reason in ["having problems", "refused the request", "cannot read"]:
                assert empty(view)["title"] == "Could not load the passage" and reason in text(view), text(view)
                view = port.act(session, action(view, "Refresh"))
            assert titles(view) == ["John 3:16-17; Jude 1:2"], view


# ---- the-noble-quran ----

SURAHS = {"data": [
    {"number": 1, "englishName": "Al-Faatiha", "englishNameTranslation": "The Opening", "numberOfAyahs": 7, "revelationType": "Meccan"},
    {"number": 2, "englishName": "Al-Baqara", "englishNameTranslation": "The Cow", "numberOfAyahs": 286, "revelationType": "Medinan"}]}


def quran_service(method, host, path, *_):
    assert host == "api.alquran.cloud", host
    if path == "/v1/surah":
        return 200, SURAHS
    _, _, _, number, edition = path.split("/")
    ayahs = [{"numberInSurah": n, "text": f"Ayah *{n}* text"} for n in range(1, 287 if number == "2" else 8)]
    return 200, {"data": {"ayahs": ayahs, "edition": {"identifier": "ar.other" if edition == "xx.none" else edition}}}


def test_quran_reads_and_saves_an_ayah(data):
    edition = {"edition": "en.sahih"}
    with web(quran_service) as (origin, seen):
        with start("the-noble-quran", data, origin, dialog_confirm={"response": 1}) as port:
            session, view = port.open("quran", preferences=edition)
            assert titles(view) == ["1. Al-Faatiha", "2. Al-Baqara"], view
            assert notes(rows(view)[1]) == ["286 ayahs", "Medinan"], view
            port.act(session, action(view, "Copy Link", items(view)[1]))
            assert port.calls.pop() == (WRITE, {"text": "https://quran.com/2"})
            view = port.search(session, "baq")
            assert titles(view) == ["2. Al-Baqara"], view
            view = port.act(session, action(view, "Read"))
            assert seen[-1][2] == "/v1/surah/2/en.sahih" and len(rows(view)) == 100, seen[-1]
            assert view["root"]["props"]["searchText"] == "" and view["root"]["props"]["pagination"]["hasMore"]
            view = port.request("session.call", sessionId=session, operation="extension:load-more", payload={})
            assert len(rows(view)) == 200
            view = port.search(session, "286")
            assert titles(view) == ["286"] and side(rows(view)[0])["props"]["markdown"] == "### Ayah \\*286\\* text", view
            port.act(session, action(view, "Copy Ayah"))
            port.act(session, action(view, "Read in Browser"))
            assert port.calls == [(WRITE, {"text": "Ayah *286* text\n\nAl-Baqara 2:286"}),
                                  (OPEN, {"target": "https://quran.com/2/286"})], port.calls
            assert "Added" in notice(port.act(session, action(view, "Add to Favorites")))
            assert "already" in notice(port.act(session, action(view, "Add to Favorites")))
            assert titles(back(port, session, view)) == ["2. Al-Baqara"]
        with start("the-noble-quran", data, origin) as port:
            session, view = port.open("quran", preferences=edition)
            port.act(session, action(view, "Read", items(view)[1]))
            assert len(seen) == 2, "the text is kept"


def test_quran_favorites_are_removed_after_a_question(data):
    answers = [{"response": 0}, {"response": 1}]
    with web(quran_service) as (origin, _):
        with start("the-noble-quran", data, origin, dialog_confirm=lambda _: answers.pop(0)) as port:
            _, view = port.open("favorite")
            assert empty(view)["title"] == "No favorite ayahs yet", view
            session, view = port.open("quran", preferences={"edition": "en.sahih"})
            view = port.act(session, action(view, "Read"))
            for row in items(view)[:2]:
                port.act(session, action(view, "Add to Favorites", row))
            shown, view = port.open("favorite")
            assert [r["props"]["subtitle"] for r in rows(view)] == ["1:1", "1:2"], view
            port.act(shown, action(view, "Copy Ayah"))
            assert port.calls.pop() == (WRITE, {"text": "Ayah *1* text\n\nAl-Faatiha 1:1"})
            assert port.act(shown, action(view, "Remove from Favorites"))["mode"] == "unchanged"
            view = port.act(shown, action(view, "Remove from Favorites"))
            assert [r["props"]["subtitle"] for r in rows(view)] == ["1:2"], view
            assert [c[0] for c in port.calls] == [CONFIRM, CONFIRM], port.calls


def test_quran_recovers_and_explains_editions(data):
    with web(flaky(SURAHS)) as (origin, _):
        with start("the-noble-quran", data, origin) as port:
            session, view = port.open("quran")
            fails_then_recovers(port, session, view, "Could not load the surahs", "Al-Faatiha")
    with web(quran_service) as (origin, _):
        with start("the-noble-quran", data, origin, settings_open=True) as port:
            for chosen, reason in [({}, "Choose an edition"), ({"edition": "xx.none"}, "does not have the chosen edition")]:
                session, view = port.open("quran", preferences=chosen)
                view = port.act(session, action(view, "Read"))
                assert reason in text(view), text(view)
                assert empty(view)["actionIds"][0] == action(view, "Open Settings")
                port.act(session, action(view, "Open Settings"))
            assert [c[0] for c in port.calls] == ["host.settings.open"] * 2


# ---- viacep ----

PAULISTA = {"cep": "01310-100", "logradouro": "Avenida Paulista", "complemento": "de 612 a 1510",
            "bairro": "Bela Vista", "localidade": "São Paulo", "uf": "SP"}


def test_viacep_finds_an_address(data):
    def service(method, host, path, *_):
        assert host == "viacep.com.br", host
        return 200, PAULISTA if path == "/ws/01310100/json/" else {"erro": "true"}
    with web(service) as (origin, seen):
        with start("viacep", data, origin) as port:
            session, view = port.open("find-address", arguments={"cep": "01310-100"})
            assert titles(view) == ["Avenida Paulista, Bela Vista, São Paulo/SP"], view
            port.act(session, action(view, "Copy Address"))
            port.act(session, action(view, "Open in Google Maps"))
            assert port.calls == [(WRITE, {"text": "Avenida Paulista, Bela Vista, São Paulo/SP"}),
                                  (OPEN, {"target": "https://www.google.com/maps?q=01310-100"})], port.calls
            assert empty(port.search(session, "0131"))["title"] == "Type the whole CEP" and len(seen) == 1
            assert empty(port.search(session, "99999999"))["title"] == "No address found"


def test_viacep_finds_a_code(data):
    many = [PAULISTA, dict(PAULISTA, cep="01311-000", complemento="")]
    answers = [(400, "<html>"), (503, ""), (200, []), (200, many)]
    with web(lambda *_: answers.pop(0)) as (origin, seen):
        with start("viacep", data, origin) as port:
            session, view = port.open("find-cep")
            assert view["root"]["type"] == "Form", view
            view = port.act(session, action(view, "Find CEP"), streetName="Av", city="", uf="–")
            errors = {n["props"]["id"]: n["props"].get("error") for n in view["root"]["children"]}
            assert all(errors.values()) and set(errors) == {"streetName", "city", "uf"} and not seen, errors
            view = port.act(session, action(view, "Find CEP"), streetName="Paulista/1", city="São Paulo", uf="SP")
            assert unquote(seen[0][2]) == "/ws/SP/São Paulo/Paulista 1/json/", seen
            assert "did not accept" in text(view), view
            view = port.act(session, action(view, "Refresh"))
            assert "having problems" in text(view), view
            view = port.act(session, action(view, "Refresh"))
            assert empty(view)["title"] == "No CEP found", view
            view = port.act(session, action(view, "Change the Address"))
            assert [n["props"]["defaultValue"] for n in view["root"]["children"]] == ["Paulista/1", "São Paulo", "SP"], view
            view = port.act(session, action(view, "Find CEP"), streetName="Paulista", city="São Paulo", uf="SP")
            assert titles(view) == ["01310-100", "01311-000"], view
            assert items(view)[0]["subtitle"] == "Avenida Paulista, de 612 a 1510, Bela Vista, São Paulo/SP", view
            port.act(session, action(view, "Copy CEP", items(view)[1]))
            assert port.calls == [(WRITE, {"text": "01311-000"})], port.calls
            assert back(port, session, view)["root"]["type"] == "Form"


def test_viacep_recovers_after_failure(data):
    with web(flaky(PAULISTA)) as (origin, _):
        with start("viacep", data, origin) as port:
            session, view = port.open("find-address", arguments={"cep": "01310100"})
            fails_then_recovers(port, session, view, "Could not load the address", "Avenida Paulista")


# ---- cnpj-lookup ----

BANK = {"status": "OK", "nome": "BANCO *DO* BRASIL SA", "fantasia": "DIRECAO GERAL", "cnpj": "00.000.000/0001-91", "tipo": "MATRIZ",
        "situacao": "ATIVA", "abertura": "01/08/1966", "capital_social": "120000000000.00", "logradouro": "Q SAUN",
        "numero": "S/N", "complemento": "", "uf": "DF", "ultima_atualizacao": "2026-03-01T01:02:03.000Z",
        "atividade_principal": [{"code": "64.22-1-00", "text": "Bancos múltiplos"}],
        "atividades_secundarias": [{"code": "64.99-9-99", "text": "Outras atividades"}],
        "qsa": [{"nome": "ANA SILVA", "qual": "16-Presidente"}],
        "simples": {"optante": True, "data_opcao": "2007-07-01"}, "simei": {"optante": False}}


def test_cnpj_shows_a_company(data):
    with web(lambda *_: (200, BANK)) as (origin, seen):
        with start("cnpj-lookup", data, origin) as port:
            session, view = port.open("find-cnpj-information", arguments={"cnpj": "00.000.000/0001-91"})
            assert seen[0][1:3] == ("receitaws.com.br", "/v1/cnpj/00000000000191"), seen
            shown, known = view["root"]["props"]["markdown"], facts(view["root"])
            assert shown.startswith("# BANCO \\*DO\\* BRASIL SA") and "28/02/2026 às 22:02:03" in shown, shown
            for part in ["Bancos múltiplos", "Outras atividades", "ANA SILVA"]:
                assert part in shown, shown
            assert known["Capital social"] == "R$ 120.000.000.000,00" and known["Endereço"] == "Q SAUN, S/N", known
            assert known["Simples Nacional"] == "Optante, desde 01/07/2007" and known["MEI"] == "Não enquadrado", known
            port.act(session, action(view, "Copy CNPJ"))
            assert port.calls == [(WRITE, {"text": "00.000.000/0001-91"})], port.calls


def test_cnpj_explains_bad_numbers_and_recovers(data):
    refused = (400, {"status": "ERROR", "message": "CNPJ inválido"})
    with web(lambda *_: refused) as (origin, seen):
        with start("cnpj-lookup", data, origin) as port:
            for number in ["123", "😀", ""]:
                _, view = port.open("find-cnpj-information", arguments={"cnpj": number})
                assert "Invalid CNPJ" in text(view) and not seen, text(view)
            _, view = port.open("find-cnpj-information", arguments={"cnpj": "00000000000100"})
            assert "Invalid CNPJ" in text(view) and len(seen) == 1, text(view)
    with web(flaky(BANK)) as (origin, _):
        with start("cnpj-lookup", data, origin) as port:
            session, view = port.open("find-cnpj-information", arguments={"cnpj": "00000000000191"})
            fails_then_recovers(port, session, view, "Could not load the company", "BRASIL")


# ---- rdw-kentekencheck ----

CAR = {"kenteken": "JFJ50T", "merk": "TESLA", "handelsbenaming": "MODEL Y", "eerste_kleur": "ZWART", "lengte": "479",
       "massa_ledig_voertuig": "1876", "cilinderinhoud": "1995", "catalogusprijs": "54940", "bruto_bpm": 667,
       "vervaldatum_apk_dt": "2029-09-17T00:00:00.000"}


def test_rdw_finds_a_vehicle(data):
    with web(lambda *call: (200, [] if "NIETS" in call[3] else [CAR])) as (origin, seen):
        with start("rdw-kentekencheck", data, origin) as port:
            session, view = port.open("index")
            assert "Type a license plate" in empty(view)["title"] and not seen, view
            view = port.search(session, "jfj-50-t")
            asked = parse_qs(seen[-1][3])
            assert seen[-1][1:3] == ("opendata.rdw.nl", "/resource/m9d7-ebf2.json") and asked["$limit"] == ["25"], seen
            assert asked["$where"][0].startswith("kenteken LIKE 'JFJ50T%' or merk LIKE '%JFJ-50-T%'"), asked
            assert titles(view) == ["JFJ50T"] and items(view)[0]["subtitle"] == "MODEL Y" and notes(rows(view)[0]) == ["TESLA"]
            known = facts(side(rows(view)[0]))
            assert known["Empty vehicle mass"] == "1,876 kg" and known["Cylinder capacity"] == "1,995 cm³", known
            assert known["Catalog price"] == "€ 54.940,00" and known["Gross BPM"] == "€ 667,00", known
            assert known["APK expiration date"] == "September 17, 2029" and known["Width"] == "Unknown", known
            port.act(session, action(view, "Copy License Plate"))
            assert port.calls == [(WRITE, {"text": "JFJ50T"})], port.calls
            port.search(session, "x' or 1=1")
            assert "'%X'' OR 1=1%'" in parse_qs(seen[-1][3])["$where"][0], seen[-1]
            assert empty(port.search(session, "niets"))["title"] == "No vehicles found"


def test_rdw_recovers_after_failure(data):
    with web(flaky([CAR])) as (origin, _):
        with start("rdw-kentekencheck", data, origin) as port:
            session, _ = port.open("index")
            fails_then_recovers(port, session, port.search(session, "tesla"), "Could not search", "JFJ50T")


# ---- have-i-been-pwned ----

def breach(name, **extra):
    return {"Name": name, "Title": name, "Domain": f"{name.lower()}.com", "BreachDate": "2013-10-04",
            "AddedDate": "2013-12-04T00:00:00Z", "PwnCount": 152445165, "IsVerified": True, "IsSensitive": True,
            "Description": 'Many <em>accounts</em>, <a href="https://example.com/x">more</a>. <script>x()</script>',
            "DataClasses": ["Passwords", "Usernames"], **extra}


KEY = {"apiKey": "secret-key"}


def test_hibp_lists_breaches_and_remembers_them(data):
    known = [breach("Adobe"), breach("Canva")]
    with web(lambda *_: (200, known)) as (origin, seen):
        with start("have-i-been-pwned", data, origin, dialog_confirm={"response": 1}) as port:
            session, view = port.open("breached-account", arguments={"email": "a+b@example.com"}, preferences=KEY)
            assert unquote(seen[0][2]) == "/api/v3/breachedaccount/a+b@example.com", seen
            assert parse_qs(seen[0][3]) == {"truncateResponse": ["false"], "includeUnverified": ["true"]}, seen
            assert {k.lower(): v for k, v in seen[0][4].items()}["hibp-api-key"] == "secret-key"
            assert titles(view) == ["Adobe", "Canva"] and notes(rows(view)[0]) == ["October 4, 2013", "152,445,165 accounts"]
            panel = side(rows(view)[0])
            assert "Many *accounts*, [more](https://example.com/x)" in panel["props"]["markdown"], panel
            assert "x()" not in panel["props"]["markdown"] and facts(panel)["Status"] == "Verified, Sensitive", panel
            port.act(session, action(view, "Copy JSON"))
            assert json.loads(port.calls.pop()[1]["text"]) == known[0]
            assert titles(port.search(session, "canva")) == ["Canva"]
            shown, view = port.open("history")
            assert titles(view) == ["a+b@example.com"] and items(view)[0]["subtitle"] == "2 breaches", view
            view = port.act(shown, action(view, "Show Breaches"))
            assert titles(view) == ["Adobe", "Canva"], view
            view = back(port, shown, view)
            view = port.act(shown, action(view, "Clear History"))
            assert empty(view)["title"] == "No history yet" and port.calls[-1][0] == CONFIRM, view
        assert "secret-key" not in "".join(p.read_text(encoding="utf-8") for p in data.rglob("*.json"))


def test_hibp_checks_a_password_without_sending_it(data):
    password = "correct пароль 😀"
    digest = hashlib.sha1(password.encode()).hexdigest().upper()
    answer = [f"{'0' * 35}:7\r\n{digest[5:]}:1234\r\n{'F' * 35}:0"]
    with web(lambda *_: (200, answer[0])) as (origin, seen):
        with start("have-i-been-pwned", data, origin, dialog_confirm={"response": 0}) as port:
            session, view = port.open("pwned-password", arguments={"password": password})
            assert seen[0][1:4] == ("api.pwnedpasswords.com", f"/range/{digest[:5]}", ""), seen
            assert {k.lower(): v for k, v in seen[0][4].items()}["add-padding"] == "true", seen
            assert "1,234 times" in text(view), text(view)
            answer[0] = f"{digest[5:]}:0\r\n"
            assert "Good news" in text(port.act(session, action(view, "Refresh")))
            port.open("pwned-password", arguments={"password": password}, preferences={"paddingEnabled": False})
            assert "add-padding" not in {k.lower() for k in seen[-1][4]}, seen[-1]
            shown, history = port.open("history")
            assert [r["props"]["subtitle"] for r in rows(history)] == ["Not leaked", "Not leaked", "Seen 1,234 times"], history
            assert port.act(shown, action(history, "Clear History"))["mode"] == "unchanged"
            for leak in [json.dumps([view, history], ensure_ascii=False), *(p.read_text(encoding="utf-8") for p in data.rglob("*.json"))]:
                assert password not in leak and digest[5:] not in leak, "the password leaked"


def test_hibp_asks_for_a_key_and_recovers(data):
    answers = [(401, ""), (403, ""), (429, "", {"Retry-After": "6"}), (503, ""), (200, "{"), (404, "")]
    with web(lambda *_: answers.pop(0)) as (origin, seen):
        with start("have-i-been-pwned", data, origin, settings_open=True) as port:
            session, view = port.open("breached-account", arguments={"email": "a@example.com"})
            assert empty(view)["title"] == "API key needed" and not seen, view
            assert empty(view)["actionIds"][0] == action(view, "Open Settings")
            port.act(session, action(view, "Open Settings"))
            assert port.calls.pop()[0] == "host.settings.open"
            _, view = port.open("breached-account", arguments={"email": "nobody"}, preferences=KEY)
            assert "not an email" in text(view) and not seen, view
            session, view = port.open("breached-account", arguments={"email": "a@example.com"}, preferences=KEY)
            for reason in ["rejected your API key", "key is active", "in 6 seconds", "having problems", "cannot read"]:
                assert reason in text(view), text(view)
                view = port.act(session, action(view, "Refresh"))
            assert empty(view)["title"] == "Good news", view
    with web(lambda *_: (200, "blocked")) as (origin, _):
        with start("have-i-been-pwned", data, origin) as port:
            _, view = port.open("pwned-password", arguments={"password": "x"})
            assert "Could not check" in text(view) and "Good news" not in text(view), text(view)


# ---- ipinfo ----

TOKEN = {"apiToken": "secret-token"}


def ip_service(method, host, path, query, headers, _):
    assert headers.get("authorization", headers.get("Authorization")) == "Bearer secret-token" and not query, headers
    if host == "api.ipinfo.io":
        return 200, {"ip": "8.8.8.8", "asn": "AS15169", "as_name": "Google LLC", "country_code": "US",
                     "country": "United States", "continent": "North America"}
    assert host == "ipinfo.io", host
    ip = path.split("/")[1]
    if ip.startswith("192.168."):
        return 200, {"ip": ip, "bogon": True}
    return 200, {"ip": ip, "hostname": "dns.google", "city": "Mountain View", "country": "US", "org": "AS15169 Google LLC"}


def test_ipinfo_shows_my_address_and_the_full_lookup(data):
    with web(ip_service) as (origin, seen):
        with start("ipinfo", data, origin) as port:
            session, view = port.open("my-ip", preferences=TOKEN)
            assert seen[0][1:3] == ("api.ipinfo.io", "/lite/me"), seen
            assert "United States 🇺🇸" in view["root"]["props"]["markdown"], view
            assert facts(view["root"])["Provider"] == "AS15169 Google LLC", view
            port.act(session, action(view, "Copy IP"))
            assert port.calls == [(WRITE, {"text": "8.8.8.8"})], port.calls
            view = port.act(session, action(view, "Full IP Lookup"))
            assert facts(view["root"])["Host name"] == "dns.google" and "United States" in text(view), view
            view = back(port, session, view)
            assert action(view, "Full IP Lookup") and "dns.google" not in text(view), view
            shown, view = port.open("history", preferences=TOKEN)
            assert titles(view) == ["8.8.8.8"], view


def test_ipinfo_looks_up_addresses_and_keeps_a_history(data):
    answers = [{"response": 0}, {"response": 1}]
    with web(ip_service) as (origin, seen):
        with start("ipinfo", data, origin, dialog_confirm=lambda _: answers.pop(0)) as port:
            for bad in ["", "8.8.8", "example.com", "8.8.8.8/json", "😀"]:
                _, view = port.open("ip-info", arguments={"ipAddress": bad}, preferences=TOKEN)
                assert "not an IP address" in text(view) and not seen, text(view)
            _, view = port.open("ip-info", arguments={"ipAddress": " 2001:4860:4860::8888 "}, preferences=TOKEN)
            assert facts(view["root"])["IP address"] == "2001:4860:4860::8888", view
            assert facts(view["root"])["City"] == "Mountain View", view
            _, view = port.open("ip-info", arguments={"ipAddress": "192.168.0.1"}, preferences=TOKEN)
            assert empty(view)["title"] == "192.168.0.1" and "bogon" in text(view), view
            session, view = port.open("history")
            assert titles(view) == ["192.168.0.1", "2001:4860:4860::8888"], view
            port.act(session, action(view, "Copy JSON", items(view)[1]))
            assert json.loads(port.calls.pop()[1]["text"])["country_name"] == "United States"
            assert port.act(session, action(view, "Clear History"))["mode"] == "unchanged"
            view = port.act(session, action(view, "Clear History"))
            assert empty(view)["title"] == "No history yet", view
        assert "secret-token" not in "".join(p.read_text(encoding="utf-8") for p in data.rglob("*.json"))


def test_ipinfo_asks_for_a_token_and_recovers(data):
    answers = [(403, {"error": {"title": "Unknown token"}}), *BAD]

    def service(*call):
        return answers.pop(0) if answers else ip_service(*call)
    with web(service) as (origin, seen):
        with start("ipinfo", data, origin, settings_open=True) as port:
            for command in ["my-ip", "ip-info"]:
                session, view = port.open(command, arguments={"ipAddress": "8.8.8.8"})
                assert empty(view)["title"] == "API token needed" and not seen, view
            port.act(session, action(view, "Open Settings"))
            assert port.calls == [("host.settings.open", {"section": "extensions"})], port.calls
            session, view = port.open("my-ip", preferences=TOKEN)
            assert "rejected your API token" in text(view), text(view)
            view = port.act(session, action(view, "Refresh"))
            fails_then_recovers(port, session, view, "Could not look up the address", "United States")


# ---- isdown ----

def test_isdown_shows_popular_services_and_searches(data):
    def service(method, host, path, query, *_):
        assert host == "isdown.app", host
        if path.endswith("/popular.json"):
            return 200, {"data": [{"name": "AWS", "url": "/status/aws", "status": "minor"},
                                  {"name": "Zoom", "url": "/status/zoom", "status": "ok"}]}
        return 200, {"data": [] if "nichts" in query else [{"name": "GitHub", "url": "/status/github", "status": "major"}]}
    with web(service) as (origin, seen):
        with start("isdown", data, origin) as port:
            session, view = port.open("search")
            assert titles(view) == ["AWS", "Zoom"] and titles(view, "List.Section") == ["Popular services"], view
            assert [notes(r) for r in rows(view)] == [["Minor outage"], ["Operational"]], view
            view = port.search(session, "git & hub")
            assert seen[-1][2] == "/api/public/v1/search.json" and parse_qs(seen[-1][3]) == {"q": ["git & hub"]}, seen[-1]
            assert titles(view) == ["GitHub"] and notes(rows(view)[0]) == ["Major outage"], view
            port.act(session, action(view, "Open Status Page"))
            assert port.calls == [(OPEN, {"target": "https://isdown.app/status/github"})], port.calls
            assert empty(port.search(session, "nichts"))["title"] == "No service found"


def test_isdown_recovers_after_failure(data):
    with web(flaky({"data": [{"name": "AWS", "url": "/status/aws", "status": "ok"}]})) as (origin, _):
        with start("isdown", data, origin) as port:
            session, view = port.open("search")
            fails_then_recovers(port, session, view, "Could not load the services", "AWS")


# ---- duden ----

def card(name, page, kind):
    return (f'<section class="vignette"><h2 class="vignette__title"><a href="{page}"><strong>{name}</strong></a></h2>'
            f'<p class="vignette__snippet">{kind}</p></section>')


SPOON = ('<article><h1><span class="lemma__main">Löf\u00adfel</span>, <span class="lemma__determiner">der</span></h1>'
         '<dl class="tuple"><dt>Wortart: <a>i</a></dt><dd>Substantiv, maskulin</dd></dl><span class="ipa">[ˈlœfl̩]</span>'
         '<div class="division" id="bedeutungen"><header><h2>Bedeutungen (2)</h2></header><ol>'
         '<li><div class="enumeration__text">[Ess]gerät</div><dl class="note"><dt>Beispiele</dt><dd><ul><li>silberne Löffel</li></ul></dd></dl></li>'
         '<li><div class="enumeration__text">Ohr eines Hasen</div></li></ol></div>'
         '<div class="division" id="herkunft"><header>Herkunft</header><p>mittelhochdeutsch leffel</p></div></article>')


def duden_site(method, host, path, *_):
    assert host == "www.duden.de", host
    if path.startswith("/rechtschreibung/"):
        return 200, SPOON
    word = unquote(path).rsplit("/", 1)[1]
    if word == "qqqzzz":
        return 404, "<h1>Suchtreffer</h1>"
    found = card("Löf\u00adfel", "/rechtschreibung/Loeffel", "Substantiv, maskulin") + card("Artikel", "/sprachwissen/x", "")
    if word == "Löffel":
        found += card("löffeln", "/rechtschreibung/loeffeln", "schwaches Verb")
    return 200, "<h1>Suchtreffer</h1>" + found


def test_duden_finds_and_explains_a_word(data):
    with web(duden_site) as (origin, seen):
        with start("duden", data, origin) as port:
            session, view = port.open("search-duden-de")
            assert empty(port.search(session, "Lö"))["title"] == "Type a German word" and not seen, seen
            view = port.search(session, "Löffel")
            assert titles(view) == ["Löffel", "löffeln"] and items(view)[1]["subtitle"] == "schwaches Verb", view
            view = port.act(session, action(view, "View Details"))
            shown, known = view["root"]["props"]["markdown"], facts(view["root"])
            for part in ["# Löffel, der", "1. \\[Ess\\]gerät", "- silberne Löffel", "mittelhochdeutsch"]:
                assert part in shown, shown
            assert known["Artikel"] == "der" and known["Wortart"] == "Substantiv, maskulin", known
            for title in ["Copy Word", "Copy Meaning", "Copy Pronunciation", "Open in Duden.de"]:
                port.act(session, action(view, title))
            assert [list(c[1].values())[0] for c in port.calls] == [
                "Löffel", "1. [Ess]gerät\n2. Ohr eines Hasen", "[ˈlœfl̩]", "https://www.duden.de/rechtschreibung/Loeffel"], port.calls
            assert titles(back(port, session, view)) == ["Löffel", "löffeln"]
            assert empty(port.search(session, "qqqzzz"))["title"] == "No words found"


def test_duden_shows_a_single_match_at_once(data):
    with web(duden_site) as (origin, _):
        with start("duden", data, origin) as port:
            session, _ = port.open("search-duden-de")
            view = port.search(session, "Loeffel")
            assert titles(view) == ["Löffel"] and view["root"]["props"]["isShowingDetail"], view
            assert "Ohr eines Hasen" in side(rows(view)[0])["props"]["markdown"], view


def test_duden_recovers_after_failure(data):
    answers = [(503, ""), (403, ""), (200, "captcha")]

    def site(*call):
        return answers.pop(0) if answers else duden_site(*call)
    with web(site) as (origin, _):
        with start("duden", data, origin) as port:
            session, _ = port.open("search-duden-de")
            view = port.search(session, "Löffel")
            for reason in ["having problems", "refused the request", "cannot read"]:
                assert empty(view)["title"] == "Could not search" and reason in text(view), text(view)
                view = port.act(session, action(view, "Refresh"))
            answers.append((500, ""))
            view = port.act(session, action(view, "View Details"))
            assert empty(view)["title"] == "Could not load the word", view
            assert "# Löffel" in text(port.act(session, action(view, "Refresh")))


# ---- number-research ----

def test_number_research_checks_once_per_request(data):
    def service(method, host, path, query, headers, body):
        assert (method, host, path) == ("POST", "numberresearch.xyz", "/api/check"), path
        number = json.loads(body)["number"]
        return 200, {"is_new": number == "777", "number": number, "search_count": 1234, "discovered_at": "2026-03-03T20:57:04.763452+00:00"}
    with web(service) as (origin, seen):
        with start("number-research", data, origin) as port:
            session, view = port.open("discover-number", arguments={"number": " 42 "})
            assert "before" in text(view) and facts(view["root"])["Searches"] == "1,234", view
            assert "2026" in facts(view["root"])["Discovered"], view
            port.act(session, action(view, "Copy Number"))
            assert port.calls == [(WRITE, {"text": "42"})], port.calls
            form = port.act(session, action(view, "Discover Another Number"))
            assert form["root"]["children"][0]["props"]["defaultValue"] == "42", form
            form = port.act(session, action(form, "Discover Number"), input="4x")
            assert "digits only" in form["root"]["children"][0]["props"]["error"], form
            view = back(port, session, form)
            assert "before" in text(view), view
            view = port.act(session, "a-stale")
            assert len(seen) == 1, "only a request of the user is counted"
            form = port.act(session, action(view, "Discover Another Number"))
            view = port.act(session, action(form, "Discover Number"), input="777")
            assert "first to search" in text(view) and len(seen) == 2, view
            _, view = port.open("discover-number", arguments={"number": "жы"})
            assert "digits only" in text(view) and len(seen) == 2, view


def test_number_research_shows_statistics(data):
    stats = {"total_count": 12090695, "number_of_the_day": "4468140",
             "top_numbers": [{"number": "69", "search_count": 127583, "discovered_at": "2026-03-03T20:57:04+00:00"}]}
    with web(flaky(stats)) as (origin, _):
        with start("number-research", data, origin) as port:
            session, view = port.open("view-stats")
            view = fails_then_recovers(port, session, view, "Could not load the statistics", "127,583 searches")
            assert notes(rows(view)[0]) == ["4468140"] and notes(rows(view)[1]) == ["12,090,695"], view
            port.act(session, action(view, "Copy Number", items(view)[2]))
            assert port.calls == [(WRITE, {"text": "69"})], port.calls


def test_number_research_recovers_after_failure(data):
    with web(flaky({"is_new": False, "search_count": 2, "discovered_at": ""})) as (origin, _):
        with start("number-research", data, origin) as port:
            session, view = port.open("discover-number", arguments={"number": "5"})
            for _ in BAD:
                assert "Could not check" in text(view), text(view)
                view = port.act(session, action(view, "Try Again"))
            assert "before" in text(view), view


def test_every_view_survives_long_and_odd_input(data):
    odd = "ж😀'\"%/\\<b>" * 300
    with web(lambda *_: (404, "")) as (origin, _):
        for slug, command in [("bible", "bibleSearch"), ("the-noble-quran", "quran"), ("viacep", "find-address"),
                              ("rdw-kentekencheck", "index"), ("isdown", "search"), ("duden", "search-duden-de")]:
            with start(slug, data / slug, origin, selection_read="") as port:
                session, _ = port.open(command)
                for query in [odd, "", " \n\t "]:
                    assert port.search(session, query)["mode"] == "view", slug


if __name__ == "__main__":
    run(globals())
