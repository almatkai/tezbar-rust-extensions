ObjC.import("AppKit");
const browser = $.NSWorkspace.sharedWorkspace.frontmostApplication;
const id = ObjC.unwrap(browser.bundleIdentifier);
const safari = ["com.apple.Safari", "com.apple.SafariTechnologyPreview"];
const chromium = ["com.google.Chrome", "com.google.Chrome.canary", "com.brave.Browser",
  "com.microsoft.edgemac", "com.vivaldi.Vivaldi", "company.thebrowser.Browser", "com.operasoftware.Opera"];
if (safari.includes(id) || chromium.includes(id)) {
  const windows = Application(id).windows;
  if (windows.length) {
    safari.includes(id) ? windows[0].currentTab.url() : windows[0].activeTab.url();
  }
}
