ObjC.import("AppKit");

function run([operation, target]) {
  const workspace = $.NSWorkspace.sharedWorkspace;
  const front = ObjC.unwrap(workspace.frontmostApplication.bundleIdentifier);
  const safari = ["com.apple.Safari", "com.apple.SafariTechnologyPreview"];
  const chromium = ["com.google.Chrome", "com.google.Chrome.canary", "com.brave.Browser",
    "com.microsoft.edgemac", "com.vivaldi.Vivaldi", "company.thebrowser.Browser", "com.operasoftware.Opera"];
  const supported = [...safari, ...chromium];
  const running = [];
  const applications = workspace.runningApplications;
  for (let index = 0; index < applications.count; index++) {
    const id = ObjC.unwrap(applications.objectAtIndex(index).bundleIdentifier);
    if (supported.includes(id)) running.push(id);
  }
  // If Tezbar owns focus, a single eligible running browser is unambiguous.
  const id = supported.includes(front) ? front : running.length === 1 ? running[0] : null;
  if (!id) return;
  const browser = Application(id);
  const windows = browser.windows;
  if (!windows.length) return;
  const isSafari = safari.includes(id);
  const tab = isSafari ? windows[0].currentTab : windows[0].activeTab;
  if (operation === "open") {
    const added = browser.Tab({url: target});
    windows[0].tabs.push(added);
    if (isSafari) windows[0].currentTab = added;
    else if (id !== "company.thebrowser.Browser") windows[0].activeTabIndex = windows[0].tabs.length;
    browser.activate();
    return "opened";
  }
  const url = tab.url();
  if (operation === "capture") {
    if (url !== target) return;
    const code = "document.body ? document.body.innerText.slice(0, 12000) : ''";
    const content = isSafari ? browser.doJavaScript(code, { in: tab }) : tab.execute({ javascript: code });
    if (tab.url() !== url || !content) return;
    return JSON.stringify({ url, title: content });
  }
  return JSON.stringify({ url, title: ((isSafari ? tab.name() : tab.title()) || "").slice(0, 300) });
}

