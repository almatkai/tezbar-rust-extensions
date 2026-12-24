def verify(wire, work):
    vault = work / "Disposable Vault"
    bookmarks = vault / "Bookmarks"
    bookmarks.mkdir(parents=True)
    outside = work / "outside"
    outside.mkdir()
    (bookmarks / "escape").symlink_to(outside, target_is_directory=True)
    copied = []
    opened = []

    def effect(value, results):
        def run(params):
            results.append(params[value])
            return {"ok": True}
        return run

    effects = {
        "host.clipboard.write": effect("text", copied),
        "host.shell.open": effect("target", opened),
    }
    prefs = {"vaultPath": str(vault), "requiredTags": "bookmark"}
    url = "https://example.org/fixture"
    inputs = dict(url=url, title="Fixture bookmark", tags="reading", notes="Fixture notes")
    with wire.Process("obsidian-bookmarks", work, "", effects=effects, TEZBAR_READING_FIXTURE_TAB=url) as worker:
        form = worker.open("save", "save-bookmark", preferences=prefs)
        assert wire.fields(form)["url"]["value"] == url
        action = wire.action(form, "Save and Copy Link")
        assert next(a for a in form["actions"] if a["id"] == action)["kind"] == "submit-form"
        saved = worker.act("save", action, **inputs)
        assert saved["effects"][0]["kind"] == "toast" and saved["effects"][0]["style"] == "success"
        assert copied == [url]
        note, = bookmarks.glob("*.md")
        original = note.read_text()
        assert "Fixture notes" in original and "bookmark" in original and "reading" in original
        worker.act("save", action, error="expired", **dict(inputs, title="Replay"))
        assert list(bookmarks.glob("*.md")) == [note]
        duplicate = worker.act("save", wire.action(saved, "Save Bookmark"), **dict(inputs, title="Different title"))
        assert "already bookmarked" in duplicate["effects"][0]["title"]
        unsafe = worker.open("unsafe", "save-bookmark", preferences=dict(prefs, saveSubfolder="Bookmarks/escape"))
        result = worker.act("unsafe", wire.action(unsafe, "Save Bookmark"),
                            **dict(inputs, url="https://example.org/escape"))
        assert result["effects"][0]["style"] == "failure" and not list(outside.iterdir())

        view = worker.open("search", "search-bookmarks", preferences=prefs)
        assert wire.titles(view) == ["Fixture bookmark"]
        assert wire.titles(worker.search("search", "#missing")) == []
        view = worker.search("search", "#reading fixture")
        worker.act("search", wire.action(view, "Open Obsidian", "Fixture bookmark"))
        assert opened[-1].startswith("obsidian://open?path=") and "Fixture%20bookmark.md" in opened[-1]
        form = worker.act("search", wire.action(view, "Edit Bookmark", "Fixture bookmark"))
        update = wire.action(form, "Update Bookmark")
        assert wire.fields(form)["notes"]["value"].strip() == "Fixture notes"
        note.write_text(original.replace("read: false", "read: true").replace("---\n#", "custom: keep\n---\n#"))
        stale = worker.act("search", update, **dict(inputs, title="Should not replace"))
        assert "changed since" in stale["effects"][0]["title"]
        view = worker.act("search", wire.action(stale, "Back to Search"))
        form = worker.act("search", wire.action(view, "Edit Bookmark", "Fixture bookmark"))
        view = worker.act("search", wire.action(form, "Update Bookmark"), **dict(inputs, title="Renamed fixture"))
        assert wire.titles(view) == ["Renamed fixture"]
        updated = note.read_text()
        assert "read: true" in updated and "custom: keep" in updated and "Renamed fixture" in updated

        new_file = bookmarks / "External.md"
        new_file.write_text(updated.replace("Renamed fixture", "External fixture"))
        cleared = worker.open("cache", "clear-cache")
        assert cleared["mode"] == "no-view" and cleared["effects"][0]["kind"] == "toast"
        assert "External fixture" in wire.titles(worker.search("search", "fixture"))
    return ["three ordinary commands", "fixture tab prefill, save, copy and Obsidian URI",
            "single-use submit, duplicate and symlink refusal", "tag search and cache invalidation",
            "stale edit rejection and preservation of filename, read state and custom frontmatter"]
