function run() {
    const ghostty = Application("Ghostty");
    if (!ghostty.running()) return "[]";

    const result = [];
    const get = (read, fallback) => {
        try { return read() ?? fallback; } catch (_) { return fallback; }
    };
    ghostty.windows().forEach((win, w) => {
        win.tabs().forEach((tab, t) => {
            const focused = get(() => tab.focusedTerminal().id(), "");
            const tabName = get(() => tab.name(), "") || ("Tab " + (t + 1));
            tab.terminals().forEach((pane, p) => {
                const id = get(() => pane.id(), "");
                if (!id) return;
                result.push({
                    name: get(() => pane.name(), "") || tabName,
                    tabName,
                    id,
                    pid: get(() => pane.pid(), 0),
                    cwd: get(() => pane.workingDirectory(), ""),
                    tty: get(() => pane.tty(), ""),
                    focused: id === focused,
                    window: w + 1,
                    tab: t + 1,
                    pane: p + 1
                });
            });
        });
    });
    return JSON.stringify(result);
}

