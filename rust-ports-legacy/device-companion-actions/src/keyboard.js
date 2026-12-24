// System Events drives the user-visible Keyboard Brightness status menu.
function run(args) {
    const processes = Application("System Events").applicationProcesses.whose({
        bundleIdentifier: "com.apple.controlcenter"
    })();
    if (processes.length !== 1) throw Error("KEYBOARD_UNAVAILABLE");
    const process = processes[0];
    const label = /keyboard[ -]?brightness/i;
    function attribute(element, name) {
        try { return element.attributes.byName(name).value(); }
        catch (_) { return null; }
    }
    function isKeyboard(element) {
        return ["AXIdentifier", "AXDescription", "AXTitle"].some(function (name) {
            return label.test(String(attribute(element, name)));
        });
    }
    const buttons = [];
    process.menuBars().slice(0, 4).forEach(function (bar) {
        bar.menuBarItems().slice(0, 64).forEach(function (item) {
            if (isKeyboard(item)) buttons.push(item);
        });
    });
    if (buttons.length !== 1) throw Error("KEYBOARD_UNAVAILABLE");

    function keyboardSlider() {
        const queue = process.windows().slice(0, 8).map(node => [node, 0, false]);
        const found = [];
        for (let i = 0; i < queue.length && i < 96; i++) {
            const [node, depth, scoped] = queue[i];
            const identified = scoped || isKeyboard(node);
            if (identified && attribute(node, "AXRole") === "AXSlider") found.push(node);
            if (depth < 5 && queue.length < 96) {
                node.uiElements().slice(0, Math.min(24, 96 - queue.length))
                    .forEach(child => queue.push([child, depth + 1, identified]));
            }
        }
        return found.length === 1 ? found[0] : null;
    }

    let slider = keyboardSlider();
    let opened = false;
    try {
        if (!slider) {
            buttons[0].click();
            opened = true;
            for (let attempt = 0; attempt < 8 && !slider; attempt++) {
                delay(0.075);
                slider = keyboardSlider();
            }
        }
        if (!slider) throw Error("KEYBOARD_UNAVAILABLE");
        const current = attribute(slider, "AXValue");
        if (typeof current !== "number" || current < 0 || current > 1) {
            throw Error("KEYBOARD_UNAVAILABLE");
        }
        if (args[0] === "read") return Math.round(current * 100);
        const target = Number(args[0]);
        if (!Number.isInteger(target) || target < 0 || target > 100) throw Error("KEYBOARD_WRITE_FAILED");
        slider.attributes.byName("AXValue").value = target / 100;
        for (let attempt = 0; attempt < 6; attempt++) {
            const applied = attribute(slider, "AXValue");
            if (typeof applied === "number" && Math.round(applied * 100) === target) return target;
            delay(0.075);
        }
        throw Error("KEYBOARD_WRITE_FAILED");
    } finally {
        if (opened) buttons[0].click();
    }
}
