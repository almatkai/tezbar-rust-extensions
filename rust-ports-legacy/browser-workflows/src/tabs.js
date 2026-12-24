function run(args) {
    const [bundle, engine, action, windowId, tabId, expectedUrl, expectedTitle] = args;
    const app = Application(bundle);
    if (!app.running()) return action === "list" ? "[]" : "false";

    const result = [];
    for (const window of app.windows()) {
        const windowKey = String(window.id());
        if (action !== "list" && windowKey !== windowId) continue;
        const tabs = window.tabs();
        let selected = -1;
        try {
            selected = engine === "webkit" ? window.currentTab.index() : window.activeTabIndex();
        } catch (_) {}
        for (let i = 0; i < tabs.length && result.length < 150; i++) {
            const tab = tabs[i];
            let key = "index:" + (i + 1);
            try {
                const stable = tab.id();
                if (stable !== undefined && stable !== null) key = "id:" + stable;
            } catch (_) {}
            if (action !== "list" && key !== tabId) continue;
            let title = "";
            let url = "";
            try { title = String((engine === "webkit" ? tab.name() : tab.title()) || "").slice(0, 512); } catch (_) {}
            try { url = String(tab.url() || "").slice(0, 8192); } catch (_) {}
            if (action === "list") {
                result.push({browser: "", path: "", window: windowKey, id: key, title, url, active: selected === i + 1});
            } else {
                // A positional index can refer to a different tab after reordering.
                if (url !== expectedUrl || title !== expectedTitle) return "false";
                if (key.startsWith("index:") && (action === "close" || !url)) return "false";
                if (action === "close") {
                    tab.close();
                } else {
                    if (engine === "arc") tab.select();
                    else if (engine === "webkit") window.currentTab = tab;
                    else window.activeTabIndex = i + 1;
                    window.index = 1;
                    app.activate();
                }
                return "true";
            }
        }
    }
    return action === "list" ? JSON.stringify(result) : "false";
}
