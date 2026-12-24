function localDate(date) {
    if (!date) return "";
    const month = String(date.getMonth() + 1).padStart(2, "0");
    const day = String(date.getDate()).padStart(2, "0");
    return [date.getFullYear(), month, day].join("-");
}

function summary(item, kind) {
    return { id: item.id(), name: item.name(), kind: kind };
}

function describe(item, kind) {
    const props = item.properties();
    const project = kind === "todo" ? props.project : null;
    const group = project || props.area;
    return {
        id: props.id,
        name: props.name,
        kind: props.pcls === "project" ? "project" : kind,
        status: props.status || "",
        notes: props.notes || "",
        tags: props.tagNames || item.tagNames() || "",
        due: localDate(props.dueDate),
        group: group ? group.name() : ""
    };
}

function dispatch(input) {
    const params = input.params;
    if (params.operation === "url") {
        ObjC.import("AppKit");
        const workspace = $.NSWorkspace.sharedWorkspace;
        const urls = $.NSArray.arrayWithObject($.NSURL.URLWithString(params.url));
        const sent = workspace.openURLsWithAppBundleIdentifierOptionsAdditionalEventParamDescriptorLaunchIdentifiers(
            urls, input.app, 0, null, null
        );
        if (!sent) throw new Error("TEZBAR_URL_REJECTED");
        return true;
    }

    const app = Application(input.app);
    switch (params.operation) {
        case "list":
            return app.lists.byId(params.id).toDos().map(item => describe(item, "todo"));
        case "find":
            return app.areas().map(item => summary(item, "area"))
                .concat(app.projects().map(item => describe(item, "project")))
                .concat(app.toDos().filter(item => item.status() === "open").map(item => describe(item, "todo")));
        case "destinations": {
            const areas = app.areas().map(item => summary(item, "area"));
            return params.onlyAreas ? areas :
                app.projects().filter(item => item.status() === "open").map(item => summary(item, "project")).concat(areas);
        }
        case "status": {
            const collection = params.kind === "project" ? app.projects : app.toDos;
            const item = collection.byId(params.id);
            item.status = params.status;
            if (item.status() !== params.status) throw new Error("TEZBAR_STATUS_REJECTED");
            return true;
        }
        default:
            throw new Error("TEZBAR_UNKNOWN_OPERATION");
    }
}
