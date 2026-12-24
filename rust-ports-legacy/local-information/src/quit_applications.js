ObjC.import("AppKit");

function describe(app) {
    if (!app || app.isNil() || app.isTerminated || Number(app.activationPolicy) !== 0 ||
        !app.isFinishedLaunching) {
        return null;
    }

    const bundleId = ObjC.unwrap(app.bundleIdentifier);
    const name = ObjC.unwrap(app.localizedName);
    const path = app.bundleURL.isNil() ? null : ObjC.unwrap(app.bundleURL.path);
    const date = app.launchDate;
    if (!bundleId || bundleId.length > 255 || bundleId === "com.tezbar.app" ||
        bundleId === "com.apple.finder" || !name || name.length > 256 ||
        !path || path.length > 4096 || !path.startsWith("/") || !path.endsWith(".app") ||
        path.startsWith("/System/Library/") || date.isNil() || Number(app.processIdentifier) <= 0) {
        return null;
    }

    return {name, pid: Number(app.processIdentifier), bundleId, path,
        launchTime: Number(date.timeIntervalSinceReferenceDate)};
}

function runningApp(pid) {
    return $.NSRunningApplication.runningApplicationWithProcessIdentifier(pid);
}

function run() {
    const input = $.NSFileHandle.fileHandleWithStandardInput.readDataToEndOfFile;
    const request = JSON.parse(ObjC.unwrap($.NSString.alloc.initWithDataEncoding(input, $.NSUTF8StringEncoding)));
    const workspace = $.NSWorkspace.sharedWorkspace;
    if (request.operation === "list") {
        const apps = workspace.runningApplications;
        const entries = [];
        for (let i = 0; i < apps.count && entries.length < 250; ++i) {
            const entry = describe(apps.objectAtIndex(i));
            if (entry) entries.push(entry);
        }
        return JSON.stringify(entries);
    }

    const restart = request.operation === "restart";
    if (!(request.operation === "quit" || restart) ||
        !Array.isArray(request.targets) || request.targets.length === 0 ||
        request.targets.length > 250 || (restart && request.targets.length !== 1)) {
        throw new Error("Invalid application operation");
    }

    let completed = 0;
    let failure = null;
    const fail = reason => { if (!failure) failure = reason; };
    const pending = [];
    for (const target of request.targets) {
        const app = runningApp(target.pid);
        const current = describe(app);
        if (!current || current.launchTime !== target.launchTime ||
            current.bundleId !== target.bundleId || current.path !== target.path) {
            fail("The selected application instance has changed. Refresh and try again.");
        } else if (!app.terminate) {
            fail("macOS refused the quit request or the application already exited.");
        } else {
            pending.push({app, target});
        }
    }

    // AppKit changes termination state when the main run loop is serviced.
    // Give applications time to save or prompt before reporting a pending quit.
    const deadline = Date.now() + 8000;
    while (pending.length && Date.now() < deadline) {
        $.NSRunLoop.currentRunLoop.runUntilDate($.NSDate.dateWithTimeIntervalSinceNow(0.12));
        for (let i = pending.length - 1; i >= 0; --i) {
            const {app, target} = pending[i];
            if (!app.isTerminated) continue;
            pending.splice(i, 1);
            if (restart) {
                const url = $.NSURL.fileURLWithPath(target.path);
                const bundle = $.NSBundle.bundleWithURL(url);
                if (bundle.isNil() || ObjC.unwrap(bundle.bundleIdentifier) !== target.bundleId ||
                    workspace.launchApplicationAtURLOptionsConfigurationError(url, 0, $.NSDictionary.dictionary, null).isNil()) {
                    fail("The application quit, but macOS could not reopen its bundle.");
                    continue;
                }
            }
            completed++;
        }
    }
    if (pending.length) fail("Still waiting for an application to quit. Check for a save dialog.");
    return JSON.stringify({completed, failure});
}
