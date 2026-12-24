ObjC.import("Cocoa");
ObjC.import("ApplicationServices");
ObjC.bindFunction("AXUIElementCreateApplication", ["id", ["int"]]);
ObjC.bindFunction("AXUIElementCopyAttributeValue", ["int", ["id", "id", "id*"]]);
ObjC.bindFunction("AXUIElementSetMessagingTimeout", ["int", ["id", "float"]]);

function text(value) {
  if (!value) return "";
  try {
    return ObjC.unwrap(value.isKindOfClass($.NSURL) ? value.absoluteString : value) || "";
  } catch (_) {
    return typeof value === "string" ? value : "";
  }
}

function attr(element, name) {
  if (!element) return null;
  const result = Ref();
  return $.AXUIElementCopyAttributeValue(element, $(name), result) === 0 ? result[0] : null;
}


// Selection traversal adapted from the pinned Copy Path Open-panel workflow.
function list(el,name) {
  const a=attr(el,name);
  if (!a) return [];
  if (a.count > 200) throw new Error("Selection too large to inspect");
  const out=[];
  for (let i=0;i<a.count;i++) out.push(a.objectAtIndex(i));
  return out;
}
function filePath(el) {
  const raw=text(attr(el,"AXURL"));
  if (typeof raw !== "string" || !raw.startsWith("file://")) return "";
  const url=$.NSURL.URLWithString(raw);
  if (!url || !url.isFileURL) return "";
  const resolved=url.filePathURL;
  const path=resolved ? text(resolved.path) : "";
  return path.startsWith("/") && !path.startsWith("/.file/") ? path : "";
}
function selectedPath(el,depth) {
  if (depth>3) return "";
  const path=filePath(el);
  if (path) return path;
  for (const child of list(el,"AXChildren")) {
    const path=selectedPath(child,depth+1);
    if (path) return path;
  }
  return "";
}
function pathsFromSelection(el) {
  const selected=list(el,"AXSelectedChildren").concat(list(el,"AXSelectedRows"));
  const paths=selected.map(function(item) { return selectedPath(item,0); });
  // Never copy a partial selection if one selected item's URL is unreadable.
  return paths.every(Boolean) ? paths.filter(function(path,i) { return paths.indexOf(path)===i; }) : [];
}
function selectionWithin(container) {
  const queue=[{el:container,depth:0}];
  let visited=0;
  while (queue.length && visited++<30) {
    const item=queue.shift();
    const role=text(attr(item.el,"AXRole"));
    if (role === "AXList" || role === "AXOutline" || role === "AXTable") return pathsFromSelection(item.el);
    if (item.depth<4) list(item.el,"AXChildren").forEach(function(el) { queue.push({el:el,depth:item.depth+1}); });
  }
  return [];
}
function columnSelection(browser) {
  const explicit=list(browser,"AXColumns");
  if (explicit.length) return selectionWithin(explicit[explicit.length-1]);

  // Some panels expose columns through scroll-area wrappers instead of AXColumns.
  const stack=list(browser,"AXChildren").reverse().map(function(el) { return {el:el,depth:0}; });
  const columns=[];
  const lists=[];
  let visited=0;
  while (stack.length && visited++<40) {
    const item=stack.pop();
    const role=text(attr(item.el,"AXRole"));
    if (role === "AXColumn") { columns.push(item.el); continue; }
    if (role === "AXList" || role === "AXOutline" || role === "AXTable") { lists.push(item.el); continue; }
    if (item.depth<4) list(item.el,"AXChildren").reverse().forEach(function(el) { stack.push({el:el,depth:item.depth+1}); });
  }
  if (stack.length) return [];
  const containers=columns.length ? columns : lists;
  // Earlier columns retain selected ancestor folders even with no file selected.
  // Only the final column can supply the selection; never fall back to an ancestor.
  return containers.length ? selectionWithin(containers[containers.length-1]) : pathsFromSelection(browser);
}

function pickerPaths(panel) {
  if (text(attr(panel, "AXIdentifier")) !== "open-panel") return [];
  let result = [];
  const queue=[{el:panel,depth:0}];
  let visited=0;
  while (queue.length && visited++<80) {
    const item=queue.shift();
    const id=text(attr(item.el,"AXIdentifier"));
    const role=text(attr(item.el,"AXRole"));
    if (/sidebar|favorite/i.test(id) || role === "AXWebArea") continue;
    const isFileList=["IconView","ListView","ColumnView"].indexOf(id)>=0 || role === "AXBrowser";
    if (isFileList) {
      result=role === "AXBrowser" || id === "ColumnView" ? columnSelection(item.el) : selectionWithin(item.el);
      break;
    }
    // Never enumerate the entire contents of a file list or sidebar outline.
    if ((role === "AXList" || role === "AXOutline" || role === "AXTable") && !isFileList) continue;
    if (item.depth<8) list(item.el,"AXChildren").forEach(function(el) { queue.push({el:el,depth:item.depth+1}); });
  }
  return result;
}

const safari = ["com.apple.Safari", "com.apple.SafariTechnologyPreview", "com.kagi.kagimacOS"];
const chromium = [
  "com.google.Chrome", "com.google.Chrome.beta", "com.google.Chrome.dev", "com.google.Chrome.canary",
  "org.chromium.Chromium", "com.microsoft.edgemac", "com.microsoft.edgemac.Beta",
  "com.brave.Browser", "com.brave.Browser.beta", "com.vivaldi.Vivaldi",
  "com.operasoftware.Opera", "company.thebrowser.Browser"
];

function readFrontmost() {
  const workspace = $.NSWorkspace.sharedWorkspace;
  function active() {
    return workspace.frontmostApplication;
  }
  let app = active();
  for (let retry = 0; retry < 8 && /tezbar/i.test(text(app.localizedName)); retry++) {
    delay(0.075);
    app = active();
  }
  const bundleId = text(app.bundleIdentifier);
  const name = text(app.localizedName);
  if (!bundleId || /tezbar/i.test(name)) throw Error("The previous app did not regain focus");
  const info = { bundleId, name, appPath: text(app.bundleURL.path) };
  if (bundleId === "com.apple.finder" || bundleId === "com.jinghaoshe.qspace.pro") return info;

  const webkit = safari.indexOf(bundleId) >= 0;
  const chrome = chromium.indexOf(bundleId) >= 0;
  info.browser = webkit || chrome || /firefox|zen-browser|safari\.webapp/i.test(bundleId);
  let target;
  try {
    target = $.AXUIElementCreateApplication(app.processIdentifier);
    $.AXUIElementSetMessagingTimeout(target, 0.1);
    const win = attr(target, "AXFocusedWindow") || attr(target, "AXMainWindow");
    info.windowTitle = text(attr(win, "AXTitle"));
    info.pickerPaths = pickerPaths(win);
    if (info.pickerPaths.length > 0) return info;
    if (!info.browser) info.document = text(attr(win, "AXDocument"));
  } catch (_) {
    // App metadata and supported browser Apple Events remain available.
  }

  if (webkit || chrome) {
    try {
      const window = Application(bundleId).windows[0];
      const tab = webkit ? window.currentTab() : window.activeTab();
      info.url = tab.url() || "";
      info.tabTitle = tab[webkit ? "name" : "title"]() || "";
    } catch (_) {
      // A missing window or denied Apple Events permission leaves the URL empty.
    }
  }
  if (target && info.browser && (!info.url || bundleId === "company.thebrowser.Browser")) {
    // Restrict the fallback to the focused element and its enclosing web area.
    let el = attr(target, "AXFocusedUIElement");
    for (let depth = 0; el && depth < 15; depth++) {
      if (text(attr(el, "AXRole")) === "AXWebArea") {
        const url = text(attr(el, "AXURL"));
        if (/^https?:\/\//i.test(url) && url !== info.url) {
          info.url = url;
          info.tabTitle = text(attr(el, "AXTitle"));
        }
        break;
      }
      el = attr(el, "AXParent");
    }
  }
  return info;
}

JSON.stringify(readFrontmost());
