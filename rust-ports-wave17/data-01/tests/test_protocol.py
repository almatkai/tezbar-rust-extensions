"""Protocol tests for the data-01 lane. Run through tools/verify.py.

Every request goes to a local server and every link, copy and question to this file, so nothing here
can reach an account, a running OBS, a browser or the clipboard.
"""
import base64
from contextlib import contextmanager
import hashlib
import json
from pathlib import Path
import re
import socket
import struct
import sys
from threading import Thread
from urllib.parse import parse_qsl, unquote, urlsplit

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, mac_only, nodes, run, titles, web, windows_only  # noqa: E402

BINS = sys.argv[1]
TRAY = {"host.tray.set": True, "host.tray.remove": True, "host.background.retain": {"retained": True},
        "host.background.release": {"retained": False}}


# --- helpers ----------------------------------------------------------------------------------

class Site:
    """Canned answers by "METHOD host/path". An answer is JSON data, a finished (status, body), or
    a function of (query, body, headers) that returns one of these."""

    def __init__(self, table):
        self.table, self.down, self.calls = table, None, []

    def __call__(self, method, host, path, query, headers, body):
        key = f"{method} {host}{unquote(path)}"
        query = dict(parse_qsl(query, keep_blank_values=True))
        headers = {name.lower(): value for name, value in headers.items()}
        try:
            sent = json.loads(body) if body else None
        except ValueError:
            sent = dict(parse_qsl(body.decode()))
        self.calls.append((key, query, sent, headers))
        if self.down:
            return self.down
        answer = self.table.get(key)
        if callable(answer):
            answer = answer(query, sent, headers)
        if answer is None:
            return 404, {"message": f"no {key}"}
        return answer if isinstance(answer, tuple) else (200, answer)

    def sent(self, part):
        return [call for call in self.calls if part in call[0]]


@contextmanager
def drive(data, slug, site, secrets=(), effects=None, env=None):
    """A running extension. `port.say["response"]` answers its questions. Afterwards no secret may
    be in a view, a host call or a readable file."""
    say = {"response": 1}
    host = {"host.shell.open": True, "host.clipboard.write": True, "host.settings.open": True,
            "host.dialog.confirm": lambda _: dict(say), **(effects or {})}
    with web(site) as (origin, _), Port(BINS, LANE, slug, data, host, origin, env) as port:
        port.say, replies, inner, current = say, [], port.request, {}

        def request(method, **params):
            session, pressed = params.get("sessionId"), (params.get("payload") or {}).get("actionId")
            # The extension ignores buttons of a view that was replaced, so a test must not press them.
            assert not pressed or f'"{pressed}"' in current[session], "this view was already replaced"
            reply = inner(method, **params)
            replies.append(reply)
            if isinstance(reply, dict) and reply.get("root"):
                current[session] = json.dumps(reply)
            return reply
        port.request = request
        yield port
        shown = json.dumps([replies, port.calls], ensure_ascii=False)
        for secret in secrets:
            assert secret not in shown, f"{secret} was shown"
    for file in data.rglob("*"):
        if file.is_file():
            raw = file.read_bytes()
            for secret in secrets:
                assert secret.encode() not in raw, f"{secret} is readable in {file.name}"


def item(view, title, kind="List.Item"):
    found = [i for i in items(view, kind) if i["title"] == title]
    assert found, f"No row {title!r} in {titles(view, kind)}"
    return found[0]


def press(port, session, view, title, row=None, kind="List.Item", **values):
    return port.act(session, action(view, title, row and item(view, row, kind)), **values)


def notice(reply):
    return " ".join(effect.get("title") or "" for effect in reply.get("effects") or [])


def extras(row):
    return [extra["text"] if "text" in extra else extra["tag"]["value"] for extra in row.get("accessories") or []]


def facts(view, row=None):
    """Metadata labels of a Detail, or of the side panel of the row called `row`."""
    root = view["root"]
    if row:
        root = next(n for n in nodes(root) if n["type"] == "List.Item" and n["props"]["title"] == row)
    return {n["props"]["title"]: n["props"]["text"] for n in nodes(root) if n["type"].endswith("Metadata.Label")}


def says(view):
    """The text of an empty list or of a Detail."""
    root = view["root"]
    if root["type"] == "Detail":
        return root["props"]["markdown"].replace("\\", "")
    kind = "Grid.EmptyView" if root["type"] == "Grid" else "List.EmptyView"
    return " ".join(f"{e['title']} {e['description']}" for e in items(view, kind))


def fields(view):
    assert view["root"]["type"] == "Form", view["root"]["type"]
    return {n["props"]["id"]: n["props"] for n in nodes(view["root"]) if n["props"].get("id")}


def back(port, session, view):
    return port.act(session, view["root"]["props"]["backActionId"])


def asked(port):
    return [params for method, params in port.calls if method == "host.dialog.confirm"]


def opened(port):
    return [params["target"] if "target" in params else params["url"] for method, params in port.calls if method == "host.shell.open"]


def copied(port):
    params = [params for method, params in port.calls if method == "host.clipboard.write"][-1]
    return params["text"] if "text" in params else json.dumps(params, ensure_ascii=False)


def fails_then_recovers(port, site, command, **options):
    """Opens a command while the service is broken in several ways, then again when it works."""
    session = view = None
    for down, words in [((503, "<h1>down</h1>"), "HTTP 503"), ((200, "no json"), "not valid JSON"), ((429, {}, {"Retry-After": "60"}), "limits")]:
        site.down = down
        if session is None:
            session, view = port.open(command, **options)
        else:
            view = press(port, session, view, "Refresh")
        assert words in says(view) and not titles(view) and not titles(view, "Grid.Item"), (words, says(view))
        assert "<h1>" not in json.dumps(view)
    site.down = None
    return session, press(port, session, view, "Refresh")


def trays(port):
    return [params for method, params in port.calls if method == "host.tray.set"]


def click(port, title):
    menu = trays(port)[-1]
    entry = next(i for i in menu["items"] if i["title"] == title)
    port.request("background.event", resourceId=menu["resourceId"], actionId=entry["id"])


def pump(port, count):
    """Serves host calls of background work until the menu was drawn `count` times."""
    while len(trays(port)) < count:
        frame = port._frame(20)
        assert frame["type"] == "request", frame
        port._serve(frame)


def bearer(token, answer):
    """An answer for the right token only."""
    def check(query, body, headers):
        if headers.get("authorization") != f"Bearer {token}":
            return 401, {"error": "bad token"}
        return answer(query, body, headers) if callable(answer) else answer
    return check


def tags(view, row=None):
    """Tag lists of a Detail, or of the side panel of `row`: title and texts."""
    root = view["root"]
    if row:
        root = next(n for n in nodes(root) if n["type"] == "List.Item" and n["props"]["title"] == row)
    return {n["props"]["title"]: [c["props"]["text"] for c in n["children"]] for n in nodes(root) if n["type"].endswith("Metadata.TagList")}


def panel(view, row):
    """The text beside the list row called `row`."""
    root = next(n for n in nodes(view["root"]) if n["type"] == "List.Item" and n["props"]["title"] == row)
    return next(n["props"]["markdown"] for n in nodes(root) if n["type"] == "List.Item.Detail").replace("\\", "")


def sections(view, kind="List.Section"):
    return titles(view, kind)


def choose(port, session, view, value):
    """Uses the menu beside the search field."""
    menu = next(n["props"] for n in nodes(view["root"]) if n["type"] == "List.Dropdown")
    options = [n["props"]["value"] for n in nodes(view["root"]) if n["type"] == "List.Dropdown.Item"]
    assert value in options, (value, options)
    return port.act(session, menu["actionId"], value=value)


def change(port, session, view, field, value):
    """Changes a form field that answers at once."""
    return port.act(session, fields(view)[field]["actionId"], value=value)


def more(port, session):
    return port.request("session.call", sessionId=session, operation="extension:load-more", payload={})


# --- Pokédex ----------------------------------------------------------------------------------
# The creatures, moves and places are invented.

def named(kind, name):
    return {f"{kind}names": [{"name": name}] if name else []}


GEN1 = {"name": "generation-i", **named("generation", "Generation I")}
GEN2 = {"name": "generation-ii", **named("generation", "")}
POKE = "POST graphql.pokeapi.co/v1beta2"


def creature(number, slug, name, generation, *types):
    return {"id": number, "name": slug, "generation": generation, **named("pokemonspecies", name),
            "pokemons": [{"pokemontypes": [{"type": {"id": t}} for t in types], "pokemonstats": [{"base_stat": n * 10} for n in range(1, 7)]}]}


def variety(number, form, mega, title):
    return {"id": number, "name": f"inkling{form and '-' + form}", "height": 7, "weight": 69, "base_experience": 64, "is_default": not form,
            "pokemonabilities": [{"is_hidden": False, "ability": {"name": "dry", **named("ability", "Dry Skin")}}, {"is_hidden": True, "ability": {"name": "wet-ink", **named("ability", "")}}],
            "pokemonstats": [{"base_stat": 45, "effort": 0, "stat": {"name": "hp", **named("stat", "HP")}}, {"base_stat": 60, "effort": 2, "stat": {"name": "speed", **named("stat", "Speed")}}],
            "pokemontypes": [{"type": {"id": 1}}],
            "pokemonforms": [{"form_name": form, "pokemon_id": number, "is_mega": mega, "pokemonformnames": [{"name": title, "pokemon_name": title}] if title else [], "pokemonformtypes": [{"type": {"id": 1}}]}]}


def pokemon_data():
    species = [creature(1, "inkling", "Inkling", GEN1, 1), creature(2, "blotter", "Blötter", GEN1, 2, 3), creature(3, "eraser-x", "", GEN2, 3)]
    member = lambda one, before: {"id": one["id"], "name": one["name"], "evolves_from_species_id": before, "pokemonspeciesnames": one["pokemonspeciesnames"]}
    profile = {
        "base_happiness": 50, "capture_rate": 45, "gender_rate": 1, "hatch_counter": 20, "growthrate": {"name": "medium-slow"}, "pokemonshape": {"name": "quadruped"},
        "pokemonegggroups": [{"egggroup": {"name": "x", **named("egggroup", "Paperlike")}}],
        "evolutionchain": {"pokemonspecies": [member(species[0], None), member(species[1], 1)]},
        "pokemondexnumbers": [{"pokedex_number": 1, "pokedex": {"id": 1, "pokedexversiongroups": []}}, {"pokedex_number": 7, "pokedex": {"id": 2, "pokedexversiongroups": [{"version_group_id": 1}]}}],
        "pokemonspeciesflavortexts": [{"flavor_text": "It likes\nink.", "version_id": 1}, {"flavor_text": "It likes\nink.", "version_id": 2}, {"flavor_text": "It dries\ffast.", "version_id": 3}],
        "pokemons": [variety(1, "", False, ""), variety(10001, "mega", True, "Mega Inkling")]}
    versions = [{"id": 1, "name": "red-blue", "generation_id": 1, "generation": GEN1, "versions": [{"id": 1, "name": "red", **named("version", "Red")}, {"id": 2, "name": "blue", **named("version", "Blue")}]},
                {"id": 2, "name": "gold", "generation_id": 2, "generation": GEN2, "versions": [{"id": 3, "name": "gold", **named("version", "")}]}]
    moves = [{"id": 1, "name": "fold", "accuracy": 95, "power": None, "pp": 20, "move_effect_chance": 30, "type_id": 1, "generation": GEN1, "movedamageclass": {"name": "status"}, **named("move", "Fold"),
              "moveeffect": {"moveeffecteffecttexts": [{"short_effect": "Has a $effect_chance% chance to crease.", "language_id": 9}]}, "moveflavortexts": []},
             {"id": 2, "name": "cut-out", "accuracy": None, "power": 70, "pp": 5, "move_effect_chance": None, "type_id": 2, "generation": GEN2, "movedamageclass": {"name": "physical"}, **named("move", ""),
              "moveeffect": None, "moveflavortexts": [{"flavor_text": "Cuts\nit."}]}]
    pocket = lambda number, name: {"itempocket": {"id": number, "name": name.lower(), **named("itempocket", name)}}
    things = [{"id": 1, "name": "glue-stick", **named("item", "Glue Stick"), "itemcategory": {"name": "fixes", **named("itemcategory", "Fixes"), **pocket(4, "Medicine")}, "itemeffecttexts": [{"effect": "Used in battle\n:   Mends *one*.", "language_id": 9}]},
              {"id": 2, "name": "old-nib", **named("item", ""), "itemcategory": {"name": "pens", **named("itemcategory", ""), **pocket(1, "Extras")}, "itemeffecttexts": []}]
    methods = [{"id": 1, "name": "level-up", **named("movelearnmethod", "Level up")}, {"id": 2, "name": "egg", **named("movelearnmethod", "Egg")}, {"id": 4, "name": "machine", **named("movelearnmethod", "Machine")}]
    learns = lambda move, group, method, level=0: {"level": level, "move_id": move, "version_group_id": group, "move_learn_method_id": method}
    learner = lambda number, own, method, name, form="", title="": {"pokemon_id": own, "move_learn_method_id": method, "pokemon": {
        "name": name, "pokemon_species_id": number, "is_default": not form, "pokemonforms": [{"form_name": form, "pokemonformnames": [{"pokemon_name": title}] if title else []}],
        "pokemonspecy": {"name": species[number - 1]["name"], "pokemonspeciesnames": species[number - 1]["pokemonspeciesnames"]}}}
    entry = lambda place, one: {"pokedex_number": place, "id": one["id"], "pokemonspecy": {"name": one["name"], "pokemonspeciesnames": one["pokemonspeciesnames"]}}
    efficacy = lambda *pairs: [{"target_type_id": target, "damage_factor": factor} for target, factor in pairs]
    names = lambda one: [{"language_id": 1, "name": "インク", "genus": ""}, {"language_id": 2, "name": "Inku", "genus": ""}, {"language_id": 9, "name": one["pokemonspeciesnames"][0]["name"], "genus": "Blot Pokémon"}]
    return {
        "type": [{"id": 1, "name": "paper", **named("type", "Paper"), "typeefficacies": efficacy((1, 100), (2, 200), (3, 100))},
                 {"id": 2, "name": "stone", **named("type", "Stone"), "typeefficacies": efficacy((1, 0), (2, 200), (3, 100))},
                 {"id": 3, "name": "glue", **named("type", ""), "typeefficacies": efficacy((1, 100), (2, 100), (3, 50))}],
        "pokemonspecies": lambda number: species if number is None else [{**species[number - 1], **profile, "names": names(species[number - 1])}],
        "versiongroup": versions, "move": lambda number: moves if number is None else [{
            "moveflavortexts": [{"flavor_text": "Folds\nit.", "version_group_id": 1}],
            "pokemonmoves": [learner(2, 2, 4, "blotter"), learner(1, 10001, 1, "inkling-mega", "mega", "Mega Inkling"), learner(1, 1, 1, "inkling"), learner(1, 10099, 1, "inkling-totem", "totem")]}],
        "movelearnmethod": methods, "machine": [{"machine_number": 7, "version_group_id": 1, "move_id": 2}],
        "item": lambda number: things if number is None else [{"itemflavortexts": [{"flavor_text": "It\nsticks.", "version_group_id": 2}],
                                                              "itemprices": [{"purchase_price": 1200, "sell_price": 0, "version_group_id": 1}] if number == 1 else []}],
        "nature": [{"id": 1, "name": "brisk", **named("nature", "Brisk"), "increased_stat": {"name": "speed", **named("stat", "Speed")}, "decreased_stat": {"name": "attack", **named("stat", "")}},
                   {"id": 2, "name": "plain", **named("nature", ""), "increased_stat": None, "decreased_stat": None}],
        "ability": [{"id": 1, "name": "dry", "generation": GEN1, **named("ability", "Dry Skin"), "abilityeffecttexts": [{"short_effect": "Short.", "effect": "Never gets\nwet.", "language_id": 9}], "abilityflavortexts": []},
                    {"id": 2, "name": "wet-ink", "generation": GEN2, **named("ability", ""), "abilityeffecttexts": [], "abilityflavortexts": []}],
        "pokedex": [{"id": 2, "name": "desk", **named("pokedex", "Desk"), "pokedexversiongroups": [{"version_group_id": 1}]}, {"id": 5, "name": "far-shelf", **named("pokedex", ""), "pokedexversiongroups": []}],
        "pokemondexnumber": lambda number: [entry(1, species[2]), entry(2, species[0])] if number == 2 else [entry(1, species[1])],
        "encounter": [{"version_id": 1, "locationarea": {"name": "desk-top", **named("locationarea", "")}}, {"version_id": 1, "locationarea": {"name": "drawer", **named("locationarea", "Drawer")}},
                      {"version_id": 3, "locationarea": {"name": "drawer", **named("locationarea", "Drawer")}}],
        "pokemonmove": [learns(1, 1, 1, 5), learns(2, 1, 4), learns(1, 2, 2)]}


def pokedex():
    data = pokemon_data()

    def answer(query, body, headers):
        """Answers the lists that a question names at its top level."""
        text = re.sub(r"^query(\([^)]*\))?", "", body["query"])
        depth, word, found = 0, "", []
        for c in text:
            if depth == 1 and (c.isalnum() or c == "_"):
                word += c
                continue
            if c in "({" and word:
                found.append(word)
            word = ""
            depth += {"{": 1, "(": 1, "}": -1, ")": -1}.get(c, 0)
        assert found and set(found) <= set(data), (found, text)
        number = body["variables"].get("id")
        return {"data": {name: data[name](number) if callable(data[name]) else data[name] for name in found}}
    return Site({POKE: answer})


def tiles(view):
    return titles(view, "Grid.Item")


def test_pokedex_list_and_profile(data):
    site = pokedex()
    with drive(data, "pokedex", site) as port:
        session, view = fails_then_recovers(port, site, "pokemon")
        assert tiles(view) == ["Inkling", "Blötter", "Eraser X"] and sections(view, "Grid.Section") == ["Generation I", "Generation II"]
        first = item(view, "Inkling", "Grid.Item")
        assert first["subtitle"] == "#0001  HP 10 Atk 20 Def 30 SpA 40 SpD 50 Spe 60" and first["content"].endswith("/full/001.png")
        before = len(site.calls)
        for text, expected in [("blot", ["Blötter"]), ("#3", ["Eraser X"]), ("eraserx", ["Eraser X"]), ("INK", ["Inkling"]), ("я😀" * 500, [])]:
            view = port.search(session, text)
            assert tiles(view) == expected and view["root"]["props"]["__hasServerSearch"], text
        assert "No Pokémon Found" in says(view)
        view = choose(port, session, port.search(session, ""), "3")
        assert tiles(view) == ["Blötter", "Eraser X"]
        view = press(port, session, choose(port, session, view, ""), "Sort by Name, Z First")
        assert tiles(view) == ["Inkling", "Eraser X", "Blötter"] and not sections(view, "Grid.Section")
        assert sorted(tiles(press(port, session, view, "Surprise Me"))) == ["Blötter", "Eraser X", "Inkling"]
        assert len(site.calls) == before, "filters use what was fetched before"
        session, view = port.open("pokemon", arguments={"search": "inkling"})
        assert tiles(view) == ["Inkling"] and len(site.calls) == before
        view = press(port, session, view, "Refresh")
        assert len(site.calls) == before + 2

        home = view
        view = press(port, session, view, "Show Profile", "Inkling", "Grid.Item")
        text = says(view)
        for part in ["#0001 Inkling", "インク · Inku", "Blot Pokémon", "It dries fast.", "EV yield: 2 Speed", "Growth rate: Medium Slow", "Egg groups: Paperlike", "| Inkling #0001 | Blötter #0002 |", "/full/002.png"]:
            assert part in text, (part, text)
        about, marks = facts(view), tags(view)
        assert (about["Height"], about["Weight"], about["Total"], about["Shape"]) == ("0.7 m", "6.9 kg", "105", "Quadruped")
        assert marks["Type"] == ["Paper"] and marks["Abilities"] == ["Dry Skin", "Wet Ink (hidden)"] and marks["Gender"] == ["♂ 87.5 %", "♀ 12.5 %"] and marks["Immunities"] == ["Stone"]
        press(port, session, view, "Open in Bulbapedia")
        assert opened(port)[-1] == "https://bulbapedia.bulbagarden.net/wiki/Inkling_(Pok%C3%A9mon)"
        profile = view
        view = press(port, session, profile, "Pokédex Entries")
        assert titles(view) == ["Gold", "Red & Blue"] and sections(view) == ["Generation II", "Generation I"]
        assert "It likes ink." in panel(view, "Red & Blue") and extras(item(view, "Red & Blue")) == ["#0007"]
        profile = back(port, session, view)
        view = press(port, session, profile, "Forms")
        assert titles(view) == ["Inkling", "Mega Inkling"] and "/full/001_f2.png" in panel(view, "Mega Inkling") and extras(item(view, "Mega Inkling")) == ["Mega"]
        profile = back(port, session, view)
        view = press(port, session, profile, "Learnset")
        assert titles(view) == ["Fold"] and sections(view) == ["Egg"] and "30% chance" in panel(view, "Fold")
        view = choose(port, session, view, "1")
        assert titles(view) == ["Fold", "Cut Out"] and sections(view) == ["By Level", "By Machine"]
        assert extras(item(view, "Fold")) == ["Level 5"] and extras(item(view, "Cut Out")) == ["TM007"] and facts(view, "Cut Out")["Power"] == "70"
        profile = back(port, session, view)
        view = press(port, session, profile, "Where to Find")
        assert titles(view) == ["Red", "Gold"] and extras(item(view, "Red")) == ["2 places"] and "Desk Top\n\nDrawer" in panel(view, "Red")
        profile = back(port, session, view)
        assert "#0002 Blötter" in says(press(port, session, profile, "Go to Blötter"))
        assert home["root"]["type"] == "Grid"
    calls = len(site.calls)
    with drive(data, "pokedex", site) as port:
        assert tiles(port.open("pokemon")[1]) and len(site.calls) == calls, "the copy on disk is used"
        _, view = port.open("pokemon", preferences={"language": "6", "duration": "0", "artwork": "bw", "shiny": True})
        assert all(call[2]["variables"]["l"] == 6 for call in site.calls[calls:]) and len(site.calls) == calls + 2
        assert item(view, "Inkling", "Grid.Item")["content"].endswith("/pokemon/shiny/1.png")
        assert not list(data.rglob("*-6.json")), "nothing is kept when the user wants no copies"


def test_pokedex_reference_lists(data):
    site = pokedex()
    with drive(data, "pokedex", site) as port:
        session, view = port.open("regional_pokedex")
        assert tiles(view) == ["Eraser X", "Inkling"] and item(view, "Inkling", "Grid.Item")["subtitle"] == "#002"
        assert titles(view, "List.Dropdown.Section") == ["Red & Blue", "Other"]
        view = choose(port, session, view, "5")
        assert tiles(view) == ["Blötter"]
        assert "#0002 Blötter" in says(press(port, session, view, "Show Profile", "Blötter", "Grid.Item"))
        session, view = port.open("weakness", arguments={"search": "blot"})
        assert titles(view) == ["Blötter"] and tags(view, "Blötter") == {"Types": ["Stone", "Glue"], "Weaknesses": ["2× Paper", "2× Stone"], "Resistances": ["0.5× Glue"]}
        _, view = port.open("type_chart")
        assert titles(view) == ["Paper", "Stone", "Glue"] and tags(view, "Stone")["Super Effective"] == ["2× Stone"] and tags(view, "Stone")["No Effect"] == ["Paper"]
        assert titles(port.open("type_chart", arguments={"search": "GLUE"})[1]) == ["Glue"]
        session, view = port.open("ability")
        assert titles(view) == ["Dry Skin", "Wet Ink"] and "Never gets wet." in panel(view, "Dry Skin") and "No description" in panel(view, "Wet Ink")
        press(port, session, view, "Copy Description", "Dry Skin")
        assert copied(port) == "Never gets wet."
        _, view = port.open("nature")
        assert extras(item(view, "Brisk")) == ["+10 % Speed", "−10 % Attack"] and extras(item(view, "Plain")) == ["No Change"]
        session, view = port.open("move")
        assert "Has a 30% chance to crease." in panel(view, "Fold") and "Cuts it." in panel(view, "Cut Out") and facts(view, "Fold")["Power"] == "–" and facts(view, "Fold")["Category"] == "Status"
        assert titles(choose(port, session, view, "2")) == ["Cut Out"]
        session, view = port.open("move")
        view = press(port, session, view, "Show Who Learns It", "Fold")
        assert tiles(view) == ["Inkling", "Mega Inkling", "Blötter"] and sections(view, "Grid.Section") == ["Level up", "Machine"]
        assert item(view, "Mega Inkling", "Grid.Item")["content"].endswith("/official-artwork/10001.png")
        view = port.search(session, "blöt")
        assert tiles(view) == ["Blötter"]
        view = press(port, session, back(port, session, view), "Show Descriptions", "Fold")
        assert titles(view) == ["Red & Blue"] and "Folds it." in panel(view, "Red & Blue")
        session, view = port.open("item")
        assert titles(view) == ["Old Nib", "Glue Stick"] and sections(view) == ["Extras", "Medicine"] and "Used in battle: Mends *one*." in panel(view, "Glue Stick")
        view = choose(port, session, view, "4")
        assert titles(view) == ["Glue Stick"]
        view = press(port, session, view, "Show Prices", "Glue Stick")
        assert "| Red & Blue | $1,200 | – |" in says(view)
        view = press(port, session, back(port, session, view), "Show Descriptions", "Glue Stick")
        assert "It sticks." in panel(view, "Gold")
        session, view = port.open("item", arguments={"search": "nib"})
        assert "no prices" in says(press(port, session, view, "Show Prices", "Old Nib"))


def test_pokedex_pages(data):
    site = pokedex()
    many = [creature(n, f"dot-{n}", f"Dot {n}", GEN1, 1) for n in range(1, 251)]
    inner = site.table[POKE]
    site.table[POKE] = lambda query, body, headers: {"data": {"pokemonspecies": many}} if "{pokemonspecies(order_by" in body["query"] else inner(query, body, headers)
    with drive(data, "pokedex", site) as port:
        session, view = port.open("pokemon")
        assert len(tiles(view)) == 100 and view["root"]["props"]["pagination"] == {"hasMore": True}
        assert len(tiles(more(port, session))) == 200
        view = more(port, session)
        assert len(tiles(view)) == 250 and view["root"]["props"]["pagination"] == {"hasMore": False} and len(site.calls) == 2
        assert len(tiles(port.search(session, "dot"))) == 100


# --- Google Books -----------------------------------------------------------------------------

BOOKS, BOOK_KEY = "GET www.googleapis.com/books/v1/volumes", "AIza-secret-key"


def shelf():
    first = {"id": "a1", "volumeInfo": {
        "title": "Мосты & roads", "subtitle": "A *study*", "authors": ["Ann Lee", "Bo Li"], "description": "<p>One. Two. Three. Four &amp; five.</p>", "categories": ["Travel"], "publisher": "Quill",
        "publishedDate": "2020-05", "pageCount": 1320, "averageRating": 4.5, "ratingsCount": 12, "printType": "BOOK", "language": "en", "maturityRating": "NOT_MATURE",
        "industryIdentifiers": [{"type": "ISBN_10", "identifier": "111"}, {"type": "ISBN_13", "identifier": "978111"}], "infoLink": "http://books.google.com/books?id=a1",
        "imageLinks": {"thumbnail": "http://books.google.com/books/content?id=a1&zoom=1"}}, "saleInfo": {"isEbook": True, "buyLink": "https://play.google.com/store/a1", "retailPrice": {"amount": 9.5, "currencyCode": "USD"}}}
    return [first, {"id": "b2", "volumeInfo": {"title": "Plain"}}, {"id": "c3"}, 7]


def test_google_books_search(data):
    site = Site({BOOKS: lambda query, _, headers: {"items": shelf()} if query["q"] == "мост" else {}})
    with drive(data, "google-books", site, [BOOK_KEY]) as port:
        session, view = port.open("index")
        assert "Type a title" in says(view) and not site.calls
        site.down = (503, "<h1>x</h1>")
        view = port.search(session, "мост")
        assert "HTTP 503" in says(view) and view["root"]["props"]["searchText"] == "мост" and view["root"]["props"]["__hasServerSearch"]
        site.down = None
        view = press(port, session, view, "Refresh")
        assert titles(view) == ["Plain", "Мосты & roads"] and site.calls[-1][1]["maxResults"] == "40" and "key" not in site.calls[-1][1]
        row = item(view, "Мосты & roads")
        assert row["subtitle"] == "Ann Lee, Bo Li" and extras(row) == ["2020-05", "★ 4.5/5", "1,320 p"] and "zoom=3" in row["icon"]
        press(port, session, view, "Copy ISBN", "Мосты & roads")
        assert copied(port) == "978111"
        press(port, session, view, "Open in Google Books", "Мосты & roads")
        assert opened(port)[-1] == "https://books.google.com/books?id=a1"
        view = press(port, session, view, "Show Description", "Мосты & roads")
        assert "One. Two. Three. \n\nFour & five." in says(view) and facts(view)["Price"] == "$9.50" and facts(view)["eBook"] == "Yes"
        view = press(port, session, back(port, session, view), "Show Details", "Plain")
        assert facts(view, "Мосты & roads")["ISBN"] == "978111" and facts(view, "Plain") == {"Type": "Book"}
        view = choose(port, session, view, "Travel")
        assert titles(view) == ["Мосты & roads"]
        view = press(port, session, view, "View as Covers by Category")
        assert tiles(view) == ["Мосты & roads"] and sections(view, "Grid.Section") == ["Travel"]
        assert "No Books Found" in says(port.search(session, "nothing"))
        for broken in [{"items": "x"}, [], {"items": [None, {"volumeInfo": []}]}]:
            site.down = (200, broken)
            assert "No Books Found" in says(port.search(session, "b"))
    site.down = (429, {"error": "quota"})
    with drive(data, "google-books", site, [BOOK_KEY]) as port:
        session, view = port.open("index", preferences={"apiKey": BOOK_KEY})
        assert view["root"]["type"] == "Grid", "the chosen look is kept"
        assert "limits how often" in says(port.request("session.call", sessionId=session, operation="extension:search-text-changed", payload={"searchText": "мост"}))


def test_google_books_key_and_cover(data):
    site = Site({BOOKS: {"items": shelf()}, "GET books.google.com/books/content": lambda *_: (200, b"\xff\xd8\xff" + b"picture" * 50)})
    downloads = data / "downloads"
    downloads.mkdir()
    effects = {"host.shell.reveal": True, "host.clipboard.writeImage": True}
    with drive(data / "store", "google-books", site, [BOOK_KEY], effects, {"TEZBAR_W17_DOWNLOADS": str(downloads)}) as port:
        session, _ = port.open("index")
        site.down = (429, {})
        view = port.search(session, "a")
        assert "Needs an API Key" in says(view)
        press(port, session, view, "Get an API Key")
        assert opened(port)[-1].startswith("https://console.cloud.google.com/")
        press(port, session, view, "Open Settings")
        assert port.calls[-1][0] == "host.settings.open"
        site.down = None
        view = press(port, session, port.search(session, "a"), "Show Cover", "Мосты & roads")
        assert "zoom=3" in says(view)
        for _ in range(2):
            view = press(port, session, view, "Download Cover")
            assert "Saved" in notice(view)
        assert sorted(f.name for f in downloads.iterdir()) == ["Мосты & roads 2_cover.jpg", "Мосты & roads_cover.jpg"] or len(list(downloads.iterdir())) == 2
        view = press(port, session, view, "Copy Image")
        method, params = port.calls[-1]
        assert method == "host.clipboard.writeImage" and Path(params["path"]).read_bytes().startswith(b"\xff\xd8\xff")
        site.down = (200, "<html>")
        view = press(port, session, view, "Download Cover")
        assert "Cover Not Loaded" in notice(view) and len(list(downloads.iterdir())) == 2
    site.down = (400, {"error": {"message": f"key {BOOK_KEY} invalid"}})
    with drive(data / "key", "google-books", site, [BOOK_KEY]) as port:
        session, _ = port.open("index", preferences={"apiKey": f" {BOOK_KEY} "})
        assert "API Key Not Accepted" in says(port.search(session, "a")) and site.calls[-1][1]["key"] == BOOK_KEY


# --- Strava -----------------------------------------------------------------------------------

APP_SECRET, CODE, STRAVA_API = "app-secret-77", "NA_code_55", "www.strava.com/api/v3"
STRAVA = {"strava_client_id": "4242", "strava_client_secret": APP_SECRET}
STRAVA_SECRETS = [APP_SECRET, CODE, "strava-access", "strava-refresh"]


class Tokens:
    """A token service that replaces the refresh token on each use."""

    def __init__(self):
        self.round = 0

    def __call__(self, query, body, headers):
        assert body["client_id"] == "4242" and body["client_secret"] == APP_SECRET
        if body["grant_type"] == "refresh_token":
            if body["refresh_token"] != f"strava-refresh-{self.round}":
                return 400, {"error": "invalid_grant"}
        elif body["code"] != CODE or body["redirect_uri"] != "http://localhost/strava":
            return 400, {"error": "invalid_grant"}
        self.round += 1
        return {"access_token": f"strava-access-{self.round}", "refresh_token": f"strava-refresh-{self.round}", "expires_in": 3600}

    def guard(self, answer):
        def check(query, body, headers):
            if headers.get("authorization") != f"Bearer strava-access-{self.round}":
                return 401, {"message": "Authorization Error"}
            return answer(query, body, headers) if callable(answer) else answer
        return check


def strava():
    tokens = Tokens()
    run_ = {"id": 11, "name": "Утренний бег", "sport_type": "Run", "type": "Run", "workout_type": 2, "start_date_local": "2026-03-05T07:00:00Z", "distance": 10000, "moving_time": 3000, "elapsed_time": 3100,
            "average_speed": 3.3333, "max_speed": 5, "average_heartrate": 150.4, "kudos_count": 3, "commute": True, "map": {"summary_polyline": "x" * 5000}}
    walk = {"id": 12, "name": "Walk", "sport_type": "Walk", "start_date_local": "2026-02-01T07:00:00Z", "distance": 0}

    def activities(query, body, headers):
        if "after" in query:
            return [{"type": "Run", "distance": 5000}]
        return [run_, *[{**walk, "id": 100 + n} for n in range(29)]] if query["page"] == "1" else [{**walk, "id": 999, "name": "Last"}]
    table = {
        "/athlete": {"id": 7}, "/athletes/7/activities": activities, "/athletes/7/stats": {"recent_run_totals": {"distance": 42000}, "all_ride_totals": {"distance": 90000}},
        "/activities/11": {"sport_type": "Run", "splits_metric": [{"distance": 1000, "average_speed": 3.3333, "elevation_difference": -4}, {"distance": 1000, "average_speed": 2.5, "elevation_difference": 2}]},
        "/athletes/7/routes": [{"id": 5, "id_str": "5005", "name": "Река", "type": 1, "distance": 20500, "elevation_gain": 100, "estimated_moving_time": 3600, "created_at": "2026-01-02T10:00:00Z", "athlete": {"firstname": "A", "lastname": "B"}}],
        "/routes/5005/export_gpx": lambda *_: (200, "<?xml version='1.0'?><gpx/>"), "/routes/5005/export_tcx": lambda *_: (200, "oops"),
        "/athlete/clubs": [{"id": 3, "name": "Клуб", "member_count": 1500, "city": "Almaty"}]}
    site = Site({f"GET {STRAVA_API}{path}": tokens.guard(answer) for path, answer in table.items()})
    site.table["POST www.strava.com/oauth/token"] = tokens
    site.table[f"POST {STRAVA_API}/activities"] = tokens.guard(lambda query, body, headers: (201, {"id": 77, **body}))
    return site, tokens


def connect_strava(port, command="workouts"):
    session, view = port.open(command, preferences=STRAVA)
    assert fields(view)["redirect"]["defaultValue"] == "http://localhost/strava"
    view = press(port, session, view, "Open Strava Sign-In", redirect="http://localhost/strava")
    page = urlsplit(opened(port)[-1])
    query = dict(parse_qsl(page.query))
    assert (page.netloc, page.path) == ("www.strava.com", "/oauth/authorize") and query["client_id"] == "4242" and "activity:write" in query["scope"]
    return session, view, query["state"]


def test_workouts_sign_in_and_lists(data):
    site, tokens = strava()
    downloads = data / "downloads"
    downloads.mkdir()
    with drive(data / "store", "workouts", site, STRAVA_SECRETS, {"host.shell.reveal": True}, {"TEZBAR_W17_DOWNLOADS": str(downloads)}) as port:
        session, view = port.open("workouts")
        assert "Add Your Strava Application" in says(view)
        press(port, session, view, "Open Strava API Settings")
        assert opened(port)[-1] == "https://www.strava.com/settings/api" and not site.calls
        session, view = port.open("routes", preferences=STRAVA)
        view = press(port, session, view, "Open Strava Sign-In", redirect="somewhere")
        assert fields(view)["redirect"]["error"] and not site.calls
        session, view, state = connect_strava(port)
        view = press(port, session, view, "Connect", codeSecret="http://localhost/strava?code=x&state=other")
        assert "another sign-in" in notice(view) and not site.calls
        view = press(port, session, view, "Connect", codeSecret="wrong")
        assert "Strava Refused" in notice(view)
        view = press(port, session, view, "Connect", codeSecret=f"http://localhost/strava?state={state}&code={CODE}&scope=read")
        assert "Strava Connected" in notice(view) and len(titles(view)) == 30 and sections(view) == ["March 2026", "February 2026"]
        about = facts(view, "Утренний бег")
        assert (about["Distance"], about["Average Pace"], about["Moving Time"], about["Average Heart Rate"]) == ("10.0 km", "5:00 min/km", "00:50:00", "150 bpm")
        assert tags(view, "Утренний бег") == {"Tags": ["Long Run", "Commute"], "Stats": ["3 kudos"]} and "xxxxx" not in json.dumps(view)
        view = more(port, session)
        assert titles(view)[-1] == "Last" and len(titles(view)) == 31 and view["root"]["props"]["pagination"] == {"hasMore": False}
        view = press(port, session, view, "View Splits", "Утренний бег")
        assert "| 1 (1.0 km) | 5:00 min/km | ██████████ | ↓ 4 m |" in says(view) and "| 2 (1.0 km) | 6:40 min/km | ████████ | ↑ 2 m |" in says(view)
        session, view = fails_then_recovers(port, site, "routes", preferences={**STRAVA, "distance_unit": "mi"})
        assert facts(view, "Река")["Distance"] == "12.74 mi" and facts(view, "Река")["Author"] == "A B"
        press(port, session, view, "Edit Route", "Река")
        assert opened(port)[-1] == "https://www.strava.com/routes/5005/edit"
        view = press(port, session, view, "Download GPX", "Река")
        assert "GPX Saved" in notice(view) and [f.name for f in downloads.iterdir()] == ["Река.gpx"]
        view = press(port, session, view, "Download TCX", "Река")
        assert "No File" in notice(view) and len(list(downloads.iterdir())) == 1
        session, view = port.open("leaderboard", preferences=STRAVA)
        assert extras(item(view, "Клуб")) == ["Almaty", "1,500 members"]
        press(port, session, view, "Open Leaderboard", "Клуб")
        assert opened(port)[-1] == "https://www.strava.com/clubs/3/leaderboard"
        site.down = (403, {"message": "Forbidden"})
        assert "Strava Denied Access" in says(port.open("workouts", preferences=STRAVA)[1])


def test_workouts_create_activity_and_sign_out(data):
    site, tokens = strava()
    with drive(data, "workouts", site, STRAVA_SECRETS) as port:
        session, view, _ = connect_strava(port, "createActivity")
        view = press(port, session, view, "Connect", codeSecret=CODE)
        assert {"name", "sportType", "date", "duration", "distance", "description", "isTrainer", "isCommute"} <= set(fields(view))
        view = press(port, session, view, "Create Activity", name="", sportType="", date="soon", duration="1:2")
        assert all(fields(view)[name].get("error") for name in ["name", "sportType", "date", "duration"]) and not asked(port)
        good = {"name": "Пробежка", "sportType": "Run", "date": "2026-03-05 14:30", "duration": "00:45:10", "distance": "8.5", "description": "ok", "isTrainer": False, "isCommute": True}
        port.say["response"] = 0
        view = press(port, session, view, "Create Activity", **good)
        assert not site.sent("POST www.strava.com/api") and fields(view)["name"]["defaultValue"] == "Пробежка" and len(asked(port)) == 1
        port.say["response"] = 1
        tokens.round += 1  # Strava ended the token meanwhile: nothing may be sent twice
        view = press(port, session, view, "Create Activity", **good)
        assert "Not Signed In" in notice(view) and len(site.sent("POST www.strava.com/api")) == 1
        tokens.round -= 1
        view = press(port, session, view, "Create Activity", **good)
        sent = site.sent("POST www.strava.com/api")
        assert len(sent) == 2 and sent[-1][2] == {"name": "Пробежка", "sport_type": "Run", "start_date_local": "2026-03-05T14:30:00Z", "elapsed_time": 2710, "description": "ok", "trainer": 0, "commute": 1, "distance": 8500.0}
        assert "Activity Created" in notice(view)
        press(port, session, view, "View on Strava")
        assert opened(port)[-1] == "https://www.strava.com/activities/77"
        assert fields(press(port, session, view, "Create Another"))["name"]["defaultValue"] == ""
    refused, clubs = [], site.table[f"GET {STRAVA_API}/athlete/clubs"]
    site.table[f"GET {STRAVA_API}/athlete/clubs"] = lambda *args: clubs(*args) if refused else (refused.append(1), (401, {}))[1]
    with drive(data, "workouts", site, STRAVA_SECRETS) as port:
        session, view = port.open("leaderboard", preferences=STRAVA)
        assert titles(view) == ["Клуб"] and tokens.round == 2, "a refused token is renewed"
        port.say["response"] = 0
        press(port, session, view, "Sign Out")
        port.say["response"] = 1
        assert "redirect" in fields(press(port, session, view, "Sign Out")) and len(asked(port)) == 2


def test_workouts_menu_bar(data):
    site, tokens = strava()
    with drive(data, "workouts", site, STRAVA_SECRETS, TRAY) as port:
        port.open("menubar-totals", preferences=STRAVA)
        assert any(i.get("commandName") == "workouts" for i in trays(port)[-1]["items"]) and not site.calls
        session, view, _ = connect_strava(port)
        press(port, session, view, "Connect", codeSecret=CODE)
        pump(port, 2)
        menu = trays(port)[-1]
        assert menu["title"] == "42.0 km" and menu["tooltip"] == "Strava: Run, last 4 weeks" and {"🏃 Run: 5.0 km", "🚴 Ride: 90.0 km"} <= {i["title"] for i in menu["items"]}
        click(port, "🚴 Ride: 90.0 km")
        assert opened(port)[-1] == "https://www.strava.com/athletes/7"
        port.open("menubar-totals", preferences={**STRAVA, "primary_stat": "week", "distance_unit": "mi"})
        assert trays(port)[-1]["title"] == "3.11 mi"
    site.down = (503, "down")
    with drive(data, "workouts", site, STRAVA_SECRETS, TRAY) as port:
        port.request("background.activate", key="menubar-totals", data={})
        pump(port, 1)
        assert "HTTP 503" in trays(port)[-1]["tooltip"]
        site.down = None
        click(port, "Refresh Now")
        assert trays(port)[-1]["title"] == "3.11 mi", "the settings are kept"
        click(port, "Remove This Item")
        assert ("host.background.release", {"key": "menubar-totals"}) in port.calls


def test_workouts_calculator(data):
    with drive(data, "workouts", Site({})) as port:
        session, view = port.open("calculator")
        assert "Fill in" in json.dumps(view)
        view = change(port, session, view, "distance", "10")
        view = change(port, session, view, "time", "50min")
        assert "00:05:00 /km" in json.dumps(view)
        press(port, session, view, "Copy Result")
        assert copied(port) == "00:05:00 /km"
        view = change(port, session, change(port, session, view, "mode", "time"), "preset", "Marathon")
        assert "distance" not in fields(view)
        view = change(port, session, view, "pace", "5:00")
        assert "03:30:58" in json.dumps(view) and "Fill in" in json.dumps(change(port, session, view, "pace", "ой"))
        assert "pace" in fields(port.open("calculator")[1]), "the last choice is kept"


# --- Ethereum ---------------------------------------------------------------------------------

WHO = "0x5aAeb6053F3E94C9b9A09f33669435E7Ef1BeAed"
ABI = json.dumps([{"type": "function", "name": "transfer", "inputs": [{"name": "to", "type": "address"}, {"name": "amount", "type": "uint256"}]},
                  {"type": "event", "name": "Noted", "inputs": [{"name": "text", "type": "string"}]}, {"type": "constructor", "inputs": []}])


def test_ethereum_units_and_explorers(data):
    selected = {"text": ""}
    with drive(data, "ethereum-utils", Site({}), effects={"host.selection.read": lambda _: dict(selected), "host.clipboard.pasteText": True}) as port:
        session, view = port.open("convert-decimals")
        assert "Type an Amount" in says(view)
        view = port.search(session, "1.5")
        assert {row["subtitle"]: row["title"] for row in items(view)} == {"wei": "1,500,000,000,000,000,000", "gwei": "1,500,000,000", "mwei": "1,500,000,000,000", "kwei": "1,500,000,000,000,000"}
        press(port, session, view, "Copy Amount", "1,500,000,000")
        assert copied(port) == "1500000000"
        press(port, session, view, "Paste Amount", "1,500,000,000")
        assert port.calls[-1] == ("host.clipboard.pasteText", {"text": "1500000000"})
        for bad in ["мост", "😀" * 1000, "1e999"]:
            assert "Not an Amount" in says(port.search(session, bad))
        selected["text"] = " 20 gwei "
        assert port.open("convert-decimals")[1]["root"]["props"]["searchText"] == "20gwei"
        selected["text"] = WHO
        session, view = port.open("etherscan")
        assert len(titles(view)) == 6
        press(port, session, view, "Open in Browser", "Basescan")
        assert opened(port)[-1] == f"https://basescan.org/search?f=0&q={WHO}"
        press(port, session, port.search(session, "a&b"), "Open in Browser", "Etherscan")
        assert opened(port)[-1] == "https://etherscan.io/search?f=0&q=a%26b"
        press(port, session, port.search(session, ""), "Open in Browser", "Etherscan")
        assert opened(port)[-1] == "https://etherscan.io/"


def test_ethereum_checksum_and_lookups(data):
    lists = "GET raw.githubusercontent.com"
    topic = "ab" * 32
    site = Site({f"{lists}/ethereum-lists/4bytes/master/signatures/a9059cbb": lambda *_: (200, "transfer(address,uint256);many_msg_babbage(bytes1)"),
                 f"{lists}/wmitsuda/topic0/main/signatures/{topic}": lambda *_: (200, "Noted(string)")})
    with drive(data, "ethereum-utils", site) as port:
        session, view = port.open("checksum-address")
        view = press(port, session, view, "Copy Checksummed Address", address="0x12")
        assert fields(view)["address"]["error"] and not [c for c in port.calls if c[0] == "host.clipboard.write"]
        view = press(port, session, view, "Copy Checksummed Address", address=f" {WHO.lower()} ")
        assert copied(port) == WHO and "Copied" in notice(view)
        session, view = port.open("decode-function-signature")
        view = press(port, session, view, "Look Up", hash="привет")
        assert fields(view)["hash"]["error"] and not site.calls
        view = press(port, session, view, "Look Up", hash="0xA9059CBB" + "00" * 64)
        assert titles(view) == ["transfer(address,uint256)", "many_msg_babbage(bytes1)"]
        view = press(port, session, back(port, session, view), "Look Up", hash="0x00000001")
        assert "Nothing Found" in notice(view) and view["root"]["type"] == "Form"
        for down, words in [((503, "x"), "Service Trouble"), ((429, "x", {"Retry-After": "60"}), "Too Many")]:
            site.down = down
            view = press(port, session, view, "Look Up", hash="0xa9059cbb")
            assert words in notice(view)
        site.down = None
        assert titles(press(port, session, view, "Look Up", hash="0xa9059cbb"))
        session, view = port.open("decode-event-topic")
        assert titles(press(port, session, view, "Look Up", hash="0x" + topic)) == ["Noted(string)"]


def test_ethereum_abi(data):
    with drive(data, "ethereum-utils", Site({})) as port:
        session, view = port.open("encode-abi")
        assert "Not Readable" in json.dumps(change(port, session, view, "abi", "{нет"))
        view = change(port, session, view, "abi", ABI)
        inputs = [name for name in fields(view) if name.startswith("arg")]
        assert len(inputs) == 2
        view = press(port, session, view, "Encode", abi=ABI, item="0", **{inputs[0]: "0x1", inputs[1]: "5"})
        assert fields(view)[inputs[0]]["error"]
        view = press(port, session, view, "Encode", abi=ABI, item="0", **{inputs[0]: WHO, inputs[1]: "1000"})
        assert titles(view) == ["Call Data", "Function Hash"]
        press(port, session, view, "Copy Value", "Call Data")
        call = copied(port)
        assert call.startswith("0xa9059cbb") and call.endswith("3e8") and len(call) == 2 + 2 * 68
        view = change(port, session, back(port, session, view), "item", "1")
        inputs = [name for name in fields(view) if name.startswith("arg")]
        view = press(port, session, view, "Encode", abi=ABI, item="1", **{inputs[0]: "Мост 😀"})
        press(port, session, view, "Copy Value", "Event Data")
        noted = copied(port)
        press(port, session, view, "Copy Value", "First Topic")
        topic = copied(port)

        session, view = port.open("decode-abi")
        view = press(port, session, view, "Decode", abi=ABI, type="function", data="0x123")
        assert fields(view)["data"]["error"]
        view = press(port, session, view, "Decode", abi=ABI, type="function", data=call)
        assert titles(view) == ["to", "amount"] and WHO in panel(view, "to") and facts(view, "amount")["Type"] == "uint256"
        view = change(port, session, back(port, session, view), "type", "event")
        assert {"topic0", "topic3"} <= set(fields(view))
        view = press(port, session, view, "Decode", abi=ABI, type="event", topic0=topic, topic1="", topic2="", topic3="", data=noted)
        assert "Мост 😀" in panel(view, "text")
        view = change(port, session, back(port, session, view), "type", "constructor")
        assert "No Parameters" in says(press(port, session, view, "Decode", abi=ABI, type="constructor", data="0x"))


def test_ethereum_chains(data):
    chain = {"name": "Ethereum Mainnet", "chain": "ETH", "chainId": 1, "shortName": "eth", "infoURL": "https://ethereum.org", "rpc": ["https://a.example/${KEY}", "https://b.example"],
             "nativeCurrency": {"name": "Ether", "symbol": "ETH", "decimals": 18}, "explorers": [{"url": "https://etherscan.io"}]}
    many = [chain, *[{"name": f"Chain {n}", "chainId": n, "status": "deprecated"} for n in range(2, 252)], None, {"name": "x"}]
    site = Site({"GET chainid.network/chains.json": many})
    with drive(data, "ethereum-utils", site) as port:
        session, view = fails_then_recovers(port, site, "search-chains")
        assert len(titles(view)) == 100 and view["root"]["props"]["pagination"] == {"hasMore": True}
        assert len(titles(more(port, session))) == 200
        calls = len(site.calls)
        view = port.search(session, "17")
        assert titles(view)[0] == "Chain 17" and "Deprecated" in extras(item(view, "Chain 17"))
        view = port.search(session, "mainnet")
        press(port, session, view, "Copy Chain ID", "Ethereum Mainnet")
        assert copied(port) == "1"
        view = press(port, session, view, "Show Details", "Ethereum Mainnet")
        assert "https://b.example" in says(view) and "KEY" not in says(view) and facts(view)["Decimals"] == "18"
        press(port, session, view, "Open Explorer")
        assert opened(port)[-1] == "https://etherscan.io/" and len(site.calls) == calls
        assert "No Such Chain" in says(port.search(port.open("search-chains")[0], "ы"))
    with drive(data, "ethereum-utils", site) as port:
        port.open("search-chains")
        assert len(site.calls) == calls


def word(value):
    return value.to_bytes(32, "big")


def packed(*parts):
    """ABI encoding of whole numbers and byte strings."""
    head, tail = b"", b""
    for part in parts:
        if isinstance(part, int):
            head += word(part)
        else:
            head += word(len(parts) * 32 + len(tail))
            tail += word(len(part)) + part + bytes(-len(part) % 32)
    return head + tail


def test_ethereum_names(data):
    resolver, signs = int("eeeeeeee14d718c2b47d9923deab1335e144eeee", 16), []
    answer = lambda raw: {"jsonrpc": "2.0", "id": 1, "result": "0x" + packed(raw, resolver).hex()}

    def server(query, body, headers):
        call = bytes.fromhex(body["params"][0]["data"][2:])
        assert body["method"] == "eth_call" and int(body["params"][0]["to"], 16) == resolver
        if call[:4] == b"\x01\x02\x03\x04":  # the answer of the gateway comes back with what the contract gave
            signs.append(call)
            assert call[4:] == packed(b"signed", b"extra")
            return answer(packed("Мост".encode()))
        if b"\x03foo\x03eth\x00" not in call:
            return {"error": {"code": 3, "data": "0x77209fe8" + packed(b"x").hex()}}
        if b"com.github" in call:
            urls = b"https://gateway.example/{sender}/{data}.json"
            listed = word(1) + word(32) + word(len(urls)) + urls + bytes(-len(urls) % 32)
            question, extra = word(3) + b"ask" + bytes(29), word(5) + b"extra" + bytes(27)
            at = 5 * 32
            raw = word(resolver) + word(at) + word(at + len(listed)) + b"\x01\x02\x03\x04" + bytes(28) + word(at + len(listed) + len(question)) + listed + question + extra
            return {"error": {"code": 3, "message": "reverted", "data": "0x556f1830" + raw.hex()}}
        if b"\x3b\x3b\x57\xde" in call:
            return answer(word(int(WHO, 16)))
        if b"\xbc\x1c\x58\xd1" in call or b"avatar" in call:
            return answer(packed(b""))
        if b"url" in call:
            return answer(packed(b"https://foo.example"))
        return {"error": {"code": 3, "data": "0x7b1c461b" + word(0).hex()}}
    gateway = f"GET gateway.example/0x{resolver:040x}/0x{b'ask'.hex()}.json"
    site = Site({"POST ethereum-rpc.publicnode.com/": lambda *_: (500, "x"), "POST eth.drpc.org/": server, gateway: {"data": "0x" + b"signed".hex()}})
    with drive(data, "ethereum-utils", site) as port:
        session, view = port.open("resolve-name")
        assert "Type a Whole Name" in says(view)
        assert "Type a Whole Name" in says(port.search(session, "foo")) and not site.calls
        view = port.search(session, "Foo.eth")
        assert {row["title"]: row["subtitle"] for row in items(view)} == {"Address": WHO, "Website": "https://foo.example", "GitHub": "Мост"} and len(signs) == 1
        press(port, session, view, "Copy Address", "Address")
        assert copied(port) == WHO
        press(port, session, view, "Open in Browser", "Website")
        assert opened(port)[-1] == "https://foo.example/"
        assert "No Records" in says(port.search(session, "nobody.eth"))
        site.down = (503, "<h1>")
        view = port.search(session, "foo.eth")
        assert "HTTP 503" in says(view) and view["root"]["props"]["__hasServerSearch"]
        site.down = None
        assert "Address" in titles(press(port, session, view, "Refresh"))


# --- Proton -----------------------------------------------------------------------------------

def test_proton_versions(data):
    def product(version):
        def answer(query, body, headers):
            beta = headers.get("cookie") == "Tag=beta"
            return {"version": f"{version}+{'b' if beta else 'a'}", "commit": "0123456789abcdef", "branch": "x", "date": "Thu, 24 Dec 2026 10:00:00 GMT"}
        return answer
    site = Site({f"GET {host}.proton.me/assets/version.json": product(version) for host, version in [("mail", "5.1"), ("calendar", "5.2"), ("drive", "5.3"), ("account", "5.4")]})
    release = lambda channel, version: {"CategoryName": channel, "Version": version, "ReleaseDate": "2026-12-05", "ReleaseNotesPage": "https://proton.me/notes"}
    for path in ["windows/x86", "darwin/universal", "linux/x86"]:
        site.table[f"GET proton.me/download/bridge/{path}/v1/version.json"] = {"Releases": [release("Stable", "3.9.1"), release("Stable", "3.21.2"), release("EarlyAccess", "3.22.0")]}
    with drive(data, "proton-version", site, effects={"host.clipboard.pasteText": True}) as port:
        session, view = fails_then_recovers(port, site, "proton-version")
        assert [(row["title"], row["subtitle"]) for row in items(view)] == [("Proton Mail", "5.1+a"), ("Proton Calendar", "5.2+a"), ("Proton Drive", "5.3+a"), ("Proton Account", "5.4+a")]
        assert extras(item(view, "Proton Mail"))[0] == "01234567"
        press(port, session, view, "Open Release on GitHub", "Proton Mail")
        assert opened(port)[-1] == "https://github.com/ProtonMail/WebClients/releases/tag/proton-mail%405.1%2Ba"
        press(port, session, view, "Paste Version", "Proton Drive")
        assert port.calls[-1] == ("host.clipboard.pasteText", {"text": "5.3+a"})
        site.table["GET drive.proton.me/assets/version.json"] = lambda *_: (500, "x")
        view = press(port, session, view, "Refresh")
        assert "Proton Drive" not in titles(view) and titles(view)[-1].startswith("1 not loaded")
        _, view = port.open("proton-version-beta")
        assert item(view, "Proton Mail")["subtitle"] == "5.1+b"
        session, view = port.open("proton-version-bridge")
        assert titles(view) == [f"{system} {channel}" for system in ["Windows", "macOS", "Linux"] for channel in ["Stable", "Early Access"]]
        assert item(view, "macOS Stable")["subtitle"] == "3.21.2" and extras(item(view, "macOS Stable")) == ["5 Dec 2026"]
        press(port, session, view, "Open Release Notes", "macOS Stable")
        assert opened(port)[-1] == "https://proton.me/notes"


# --- OBS --------------------------------------------------------------------------------------

class Studio:
    """The WebSocket server of OBS, protocol version 5. It keeps the orders it was given."""

    def __init__(self, password="", listening=True):
        self.password, self.orders = password, []
        self.on = {"Stream": False, "Record": False, "VirtualCam": False, "ReplayBuffer": False}
        self.paused = self.studio = False
        self.scene, self.scenes = "Main", ["End", "Игра", "Main"]
        self.items = [{"sceneItemId": 4, "sourceName": "Camera", "sceneItemEnabled": True, "sceneItemLocked": False}, {"sceneItemId": 9, "sourceName": "Chat", "sceneItemEnabled": False, "sceneItemLocked": True}]
        self.server = socket.socket()
        self.server.bind(("127.0.0.1", 0))
        port = str(self.server.getsockname()[1])
        self.env, self.settings = {"TEZBAR_W17_OBS_PORT": port}, {"obs-url": f"ws://127.0.0.1:{port}", "obs-password": password}
        if listening:
            self.start()

    def start(self, *_):
        self.server.listen()
        Thread(target=self._accept, daemon=True).start()
        return True

    def _accept(self):
        while True:
            try:
                link, _ = self.server.accept()
            except OSError:
                return
            Thread(target=self._serve, args=(link,), daemon=True).start()

    def _serve(self, link):
        try:
            head = b""
            while not head.endswith(b"\r\n\r\n"):
                head += link.recv(1)
            key = next(line.split(": ", 1)[1] for line in head.decode().split("\r\n") if line.lower().startswith("sec-websocket-key"))
            accept = base64.b64encode(hashlib.sha1((key + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11").encode()).digest()).decode()
            link.sendall(f"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n".encode())
            digest = lambda text: base64.b64encode(hashlib.sha256(text.encode()).digest()).decode()
            asked = {"authentication": {"salt": "salt+", "challenge": "challenge/"}} if self.password else {}
            self._send(link, {"op": 0, "d": {"rpcVersion": 1, **asked}})
            hello = json.loads(self._read(link))
            assert hello["op"] == 1 and hello["d"]["rpcVersion"] == 1
            if self.password and hello["d"].get("authentication") != digest(digest(self.password + "salt+") + "challenge/"):
                link.sendall(b"\x88\x06" + struct.pack(">H", 4009) + b"nope")
                return
            self._send(link, {"op": 2, "d": {"negotiatedRpcVersion": 1}})
            while (text := self._read(link)) is not None:
                order = json.loads(text)["d"]
                self._send(link, {"op": 5, "d": {"eventType": "Other"}})
                self._send(link, {"op": 7, "d": {"requestType": order["requestType"], "requestId": order["requestId"], **self._do(order["requestType"], order.get("requestData") or {})}})
        except (OSError, IndexError):
            pass

    def _do(self, kind, data):
        reply, good = {}, {"result": True, "code": 100}
        if not kind.startswith("Get"):
            self.orders.append((kind, data))
        verb, thing = next(((v, kind[len(v):]) for v in ("Start", "Stop") if kind.startswith(v)), ("", ""))
        if thing:
            self.on[thing] = verb == "Start"
            reply = {"outputPath": "C:/Videos/clip 1.mkv"} if kind == "StopRecord" else {}
        elif kind.endswith("Status"):
            reply = {"outputActive": self.on[kind[3:-6]], "outputPaused": self.paused}
        elif kind in ("PauseRecord", "ResumeRecord"):
            self.paused = kind == "PauseRecord"
        elif kind == "GetStudioModeEnabled":
            reply = {"studioModeEnabled": self.studio}
        elif kind == "SetStudioModeEnabled":
            self.studio = data["studioModeEnabled"]
        elif kind == "GetSceneList":
            reply = {"currentProgramSceneName": self.scene, "scenes": [{"sceneName": name, "sceneIndex": n} for n, name in enumerate(self.scenes)]}
        elif kind == "GetSceneItemList":
            assert data == {"sceneName": self.scene}
            reply = {"sceneItems": self.items}
        elif kind == "SetCurrentProgramScene":
            if data["sceneName"] not in self.scenes:
                return {"requestStatus": {"result": False, "code": 600, "comment": "No source was found"}}
            self.scene = data["sceneName"]
        else:
            row = next(i for i in self.items if i["sceneItemId"] == data["sceneItemId"])
            row.update({name: value for name, value in data.items() if name in row})
        return {"requestStatus": good, "responseData": reply}

    @staticmethod
    def _send(link, value):
        raw = json.dumps(value).encode()
        link.sendall(b"\x81" + (bytes([len(raw)]) if len(raw) < 126 else b"\x7e" + struct.pack(">H", len(raw))) + raw)

    @staticmethod
    def _read(link):
        def exact(count):
            raw = b""
            while len(raw) < count:
                part = link.recv(count - len(raw))
                if not part:
                    raise OSError("closed")
                raw += part
            return raw
        first, size = exact(2)
        size &= 0x7F
        size = struct.unpack(">H", exact(2))[0] if size == 126 else size
        mask, raw = exact(4), exact(size)
        return None if first & 0x0F == 8 else bytes(b ^ mask[i % 4] for i, b in enumerate(raw)).decode()


OBS_PASSWORD = "obs-пароль-77"


def test_obs_outputs(data):
    obs = Studio(OBS_PASSWORD)
    table = [("Stream", "start-stream", "stop-stream", "toggle-stream"), ("Record", "start-recording", "stop-recording", "toggle-recording"),
             ("VirtualCam", "start-virtual-cam", "stop-virtual-cam", "toggle-virtual-cam"), ("ReplayBuffer", "start-replay-buffer", "stop-replay-buffer", "toggle-replay-buffer")]
    with drive(data, "obs-control", Site({}), [OBS_PASSWORD], env=obs.env) as port:
        def go(command, response=1):
            """What the command says, the orders OBS got, and how often the user was asked."""
            port.say["response"] = response
            orders, questions = len(obs.orders), len(asked(port))
            _, reply = port.open(command, preferences=obs.settings)
            assert reply["mode"] == "no-view"
            return reply["message"], [kind for kind, _ in obs.orders[orders:]], len(asked(port)) - questions
        for thing, start, stop, toggle in table:
            live = int(thing == "Stream")
            if live:
                assert go(start, 0) == ("Nothing was changed", [], 1)
            said, orders, questions = go(start)
            assert "started" in said and (orders, questions) == ([f"Start{thing}"], live), said
            assert "already on" in go(start)[0] and go(start)[1:] == ([], 0)
            assert go(stop, 0) == ("Nothing was changed", [], 1) and go(toggle, 0) == ("Nothing was changed", [], 1)
            said, orders, questions = go(stop)
            assert (orders, questions) == ([f"Stop{thing}"], 1) and ("clip 1.mkv" in said if thing == "Record" else "stopped" in said), said
            assert "already off" in go(stop)[0]
            assert go(toggle)[1:] == ([f"Start{thing}"], live) and go(toggle)[1:] == ([f"Stop{thing}"], 1)
        port.open("pause-recording", preferences=obs.settings, error="not recording")
        obs.on["Record"] = True
        assert go("pause-recording") == ("Recording paused", ["PauseRecord"], 0) and "already paused" in go("pause-recording")[0]
        assert go("resume-recording") == ("Recording resumed", ["ResumeRecord"], 0) and "not paused" in go("resume-recording")[0]
        assert go("toggle-pause-recording")[1] == ["PauseRecord"] and go("toggle-pause-recording")[1] == ["ResumeRecord"]
        assert go("toggle-studio-mode")[0] == "Studio mode on" and go("toggle-studio-mode")[0] == "Studio mode off" and obs.studio is False

        # OBS changed while the question was open.
        port.effects["host.dialog.confirm"] = lambda _: obs.on.update(Record=False) or {"response": 1}
        assert "already off" in go("stop-recording")[0] and not go("stop-recording")[1]


def test_obs_scenes(data):
    obs = Studio()
    with drive(data, "obs-control", Site({}), env=obs.env) as port:
        session, view = port.open("set-scene", preferences=obs.settings)
        assert titles(view) == ["Main", "Игра", "End"] and extras(item(view, "Main")) == ["Current"] and not obs.orders
        view = press(port, session, view, "Switch to Scene", "Игра")
        assert obs.orders == [("SetCurrentProgramScene", {"sceneName": "Игра"})] and extras(item(view, "Игра")) == ["Current"]
        obs.scenes.remove("End")
        view = press(port, session, view, "Switch to Scene", "End")
        assert "OBS Refused" in notice(view)
        view = press(port, session, view, "Refresh")
        assert titles(view) == ["Main", "Игра"]
        orders = len(obs.orders)
        session, view = port.open("set-scene", preferences=obs.settings, arguments={"sceneName": "main"})
        assert obs.orders[orders:] == [("SetCurrentProgramScene", {"sceneName": "Main"})] and "Switched to Main" in notice(view)
        view = press(port, session, view, "Refresh")
        assert len(obs.orders) == orders + 1 and not notice(view), "the scene is switched once"
        assert "Scene Not Found" in notice(port.open("set-scene", preferences=obs.settings, arguments={"sceneName": "нет"})[1])
        session, view = port.open("toggle-scene-items", preferences=obs.settings)
        assert titles(view) == ["Chat", "Camera"] and extras(item(view, "Chat")) == ["Hidden", "Locked"]
        view = press(port, session, view, "Show", "Chat")
        assert obs.orders[-1] == ("SetSceneItemEnabled", {"sceneName": "Main", "sceneItemId": 9, "sceneItemEnabled": True}) and extras(item(view, "Chat")) == ["Visible", "Locked"]
        view = press(port, session, view, "Unlock", "Chat")
        assert obs.orders[-1][0] == "SetSceneItemLocked" and extras(item(view, "Chat")) == ["Visible"]


def test_obs_that_is_not_running(data):
    obs = Studio(OBS_PASSWORD, listening=False)
    apps = [{"name": "Other", "path": "/x"}, {"name": "OBS Studio (64bit)", "path": "C:/obs.lnk"}]
    effects = {"host.apps.list": lambda _: apps, "host.shell.open": lambda params: obs.start() if params["target"] == "C:/obs.lnk" else True}
    with drive(data, "obs-control", Site({}), [OBS_PASSWORD], effects, obs.env) as port:
        port.open("stop-stream", preferences=obs.settings, error="nothing to do")
        port.open("pause-recording", preferences=obs.settings, error="OBS Did Not Answer")
        assert not port.calls, "a command that stops something never starts OBS"
        port.open("start-stream", preferences={"obs-url": "https://a.example"}, error="Check the OBS Address")
        found, apps[:] = list(apps), []
        port.say["response"] = 0
        port.open("start-recording", preferences=obs.settings, error="OBS Studio Not Found")
        assert not opened(port) and len(asked(port)) == 1
        port.say["response"] = 1
        session, view = port.open("set-scene", preferences=obs.settings)
        assert opened(port) == ["https://obsproject.com/download"] and "OBS Studio Not Found" in says(view)
        apps[:] = found
        view = press(port, session, view, "Refresh")
        assert titles(view) == ["Main", "Игра", "End"] and opened(port)[-1] == "C:/obs.lnk"
        session, view = port.open("set-scene", preferences={**obs.settings, "obs-password": "wrong"})
        assert "Password Not Accepted" in says(view)
        press(port, session, view, "Open Settings")
        assert port.calls[-1][0] == "host.settings.open"
        assert "OBS Needs a Password" in says(port.open("set-scene", preferences={**obs.settings, "obs-password": ""})[1])


# --- small ones -------------------------------------------------------------------------------

def test_monkeytype(data):
    with drive(data, "monkeytype", Site({})) as port:
        session, view = port.open("index")
        assert titles(view) == ["Start Typing", "Account", "Leaderboards", "Settings", "About"]
        press(port, session, view, "Open in Browser", "Start Typing")
        press(port, session, view, "Open in Browser", "Leaderboards")
        press(port, session, view, "Copy Link", "Account")
        assert opened(port) == ["https://monkeytype.com/", "https://monkeytype.com/leaderboards"] and copied(port) == "https://monkeytype.com/account"


def test_branch_names(data):
    with drive(data, "git-branch-name-generator", Site({})) as port:
        session, view = port.open("index")
        view = press(port, session, view, "Copy Branch Name", type_of_branch="feature", branch_name="Привет 😀")
        assert fields(view)["branch_name"]["error"] and fields(view)["type_of_branch"]["defaultValue"] == "feature" and not port.calls
        view = press(port, session, view, "Copy Branch Name", type_of_branch="bug", branch_name="Fix the Login page!")
        assert copied(port) == "bug/fix-the-login-page" and "Copied" in notice(view)
        press(port, session, view, "Copy Branch Name", type_of_branch="", branch_name="a" * 100_000)
        assert len(copied(port)) == 100


def test_stoic_quotes(data):
    answers = [{"data": {"quote": "Modern *words*", "author": "Someone Else"}}, {"data": {"quote": "Жить _сейчас_", "author": "Seneca"}}]
    asked_for = []
    site = Site({"GET stoic.tekloon.net/stoic-quote": lambda *_: (asked_for.append(1), answers[len(asked_for) % 2 - 1])[1]})
    with drive(data, "stoicquotes", site) as port:
        session = view = None
        site.down = (503, "x")
        session, view = port.open("index")
        assert "HTTP 503" in says(view)
        site.down = None
        view = press(port, session, view, "Refresh")
        assert "Жить _сейчас_" in says(view) and "Seneca" in says(view) and len(asked_for) == 2
        press(port, session, view, "Copy as Plain Text")
        assert copied(port) == "Жить _сейчас_ - Seneca"
        answers[:] = [{"data": {}}, {"data": None}]
        view = press(port, session, view, "New Quote")
        assert "No Quote" in says(view)


def test_duckduckgo_address(data):
    token, api = "ddg-secret-1", "POST quack.duckduckgo.com/api/email/addresses"
    site = Site({api: bearer(token, lambda *_: (201, {"address": "abc-12"}))})
    with drive(data, "duckduckgo-email", site, [token, "wrong-secret"]) as port:
        port.open("index", error="Enter your DuckDuckGo token")
        assert not site.calls
        _, reply = port.open("index", preferences={"token": f" Bearer {token} "})
        assert reply["mode"] == "no-view" and copied(port) == "abc-12@duck.com" and len(site.calls) == 1
        port.open("index", preferences={"token": "wrong-secret"}, error="did not accept the token")
        for down, words in [((503, "<h1>"), "HTTP 503"), ((429, {}), "limits"), ((200, "no"), "not valid JSON"), ((200, {}), "no address")]:
            site.down, before = down, len(site.calls)
            port.open("index", preferences={"token": token}, error=words)
            assert len(site.calls) == before + 1, "every request makes an address, so none is repeated"
        assert len([c for c in port.calls if c[0] == "host.clipboard.write"]) == 1


@mac_only
def test_notch(data):
    apps = [{"name": "Say No to Notch", "path": "/Applications/x.app", "bundleId": "com.iBlueBox.Say-No-to-Notch"}]
    with drive(data, "say-no-to-notch", Site({}), effects={"host.apps.list": lambda _: apps}) as port:
        for command, address in [("toggle", "nonotch://toggle"), ("disable", "nonotch://yes"), ("enable", "nonotch://no")]:
            port.open(command)
            assert opened(port)[-1] == address and not asked(port)
        apps.clear()
        port.say["response"] = 0
        port.open("toggle")
        assert len(opened(port)) == 3 and len(asked(port)) == 1
        port.say["response"] = 1
        port.open("toggle")
        assert opened(port)[-1].startswith("https://apps.apple.com/")


@windows_only
def test_notch_is_for_macos(data):
    with drive(data, "say-no-to-notch", Site({})) as port:
        port.open("toggle", error="only for macOS")
        assert not port.calls


if __name__ == "__main__":
    run(globals())
