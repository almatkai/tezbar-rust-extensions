import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import vm from "node:vm";

const base = new URL("../src/things.js", import.meta.url);
const script = readFileSync(base, "utf8");
const project = {
    id: () => "fixture-project",
    name: () => "Project",
    status: () => "open",
    properties: () => ({
        id: "fixture-project",
        name: "Project",
        status: "open",
        notes: "Synthetic project notes",
    }),
    tagNames: () => "",
};
const area = { id: () => "fixture-area", name: () => "Area" };
const todo = {
    id: () => "fixture-todo",
    name: () => "To-Do",
    status: () => "open",
    properties: () => ({
        id: "fixture-todo",
        name: "To-Do",
        status: "open",
        notes: "Synthetic to-do notes",
        project,
        dueDate: new Date(2027, 4, 3),
    }),
    tagNames: () => "Fixture Tag",
};
const mutableTodo = {
    get status() {
        return () => this.current;
    },
    set status(value) {
        this.current = value;
    },
};
const existing = Object.assign(() => [todo], {
    byId(id) {
        assert.equal(id, "fixture-todo");
        return mutableTodo;
    },
});
const app = {
    areas: () => [area],
    projects: () => [project],
    toDos: existing,
    lists: {
        byId(id) {
            assert.equal(id, "TMTodayListSource");
            return { toDos: () => [todo] };
        },
    },
};
const opened = [];
const bundle = "com.culturedcode.ThingsMac.beta";
const bridge = vm.createContext({
    Application(id) {
        assert.equal(id, bundle);
        return app;
    },
    ObjC: { import: name => assert.equal(name, "AppKit") },
    $: {
        NSArray: { arrayWithObject: item => [item] },
        NSURL: { URLWithString: url => new URL(url) },
        NSWorkspace: {
            sharedWorkspace: {
                openURLsWithAppBundleIdentifierOptionsAdditionalEventParamDescriptorLaunchIdentifiers(urls, id) {
                    assert.equal(id, bundle);
                    opened.push(urls[0].href);
                    return true;
                },
            },
        },
    },
});
vm.runInContext(script, bridge);
const dispatch = params => JSON.parse(JSON.stringify(bridge.dispatch({ app: bundle, params })));

const list = dispatch({ operation: "list", id: "TMTodayListSource" });
assert.deepEqual(list, [{
    id: "fixture-todo", name: "To-Do", kind: "todo", status: "open",
    notes: "Synthetic to-do notes", tags: "Fixture Tag", due: "2027-05-03", group: "Project",
}]);
assert.deepEqual(dispatch({ operation: "find" }).map(item => item.kind), ["area", "project", "todo"]);
assert.deepEqual(dispatch({ operation: "destinations", onlyAreas: true }), [
    { id: "fixture-area", name: "Area", kind: "area" },
]);
assert.equal(dispatch({ operation: "status", id: "fixture-todo", kind: "todo", status: "completed" }), true);
assert.equal(mutableTodo.current, "completed");
const url = "things:///add?title=Fixture%20%26%20test";
assert.equal(dispatch({ operation: "url", url }), true);
assert.deepEqual(opened, [url]);
console.log("Things automation adapter passed synthetic Apple events and URL dispatch");
