on profilesMenu()
    tell application "System Events" to tell process "__BROWSER__"
        set barItems to menu bar items of menu bar 1
        repeat with barItem in barItems
            if exists menu 1 of barItem then
                set possibleMenu to menu 1 of barItem
                repeat with entry in menu items of possibleMenu
                    if exists attribute "AXIdentifier" of entry then
                        if value of attribute "AXIdentifier" of entry is "switchToProfileFromMenu:" then return possibleMenu
                    end if
                end repeat
            end if
        end repeat
    end tell
    error "The browser Profiles menu is unavailable"
end profilesMenu

on checkedLabel(profileMenu)
    tell application "System Events"
        repeat with entry in menu items of profileMenu
            if exists attribute "AXMenuItemMarkChar" of entry then
                set mark to value of attribute "AXMenuItemMarkChar" of entry
                if mark is not missing value and mark is not "" then return name of entry
            end if
        end repeat
    end tell
    error "Cannot identify the active profile"
end checkedLabel

on selectWindow(profileMenu, candidates)
    tell application "System Events"
        set didClick to false
        repeat with candidate in candidates
            if contents of candidate is not "" then
                if exists menu item (contents of candidate) of profileMenu then
                    click menu item (contents of candidate) of profileMenu
                    set didClick to true
                    exit repeat
                end if
            end if
        end repeat
    end tell
    if not didClick then error "Could not select the requested profile"
    delay 0.3
    repeat 20 times
        try
            if (my checkedLabel(profileMenu)) is in candidates then
                tell application "__BROWSER__"
                    if (count windows) > 0 then
                        if mode of front window is "normal" then return id of front window
                    end if
                end tell
            end if
        end try
        delay 0.1
    end repeat
    error "Could not verify the selected profile"
end selectWindow

on loadUrl(windowId, targetUrl)
    tell application "__BROWSER__"
        tell window id windowId
            repeat with tabIndex from 1 to count of tabs
                if URL of tab tabIndex is targetUrl then
                    set active tab index to tabIndex
                    return URL of active tab
                end if
            end repeat
            make new tab at end of tabs with properties {URL:targetUrl}
            set active tab index to count of tabs
            return URL of active tab
        end tell
    end tell
end loadUrl

on run argv
    set operation to item 1 of argv
    with timeout of 8 seconds
        if not (application "__BROWSER__" is running) then
            if operation is "focus" then return "browser-not-running"
            error "Open the browser first"
        end if
        set profileMenu to my profilesMenu()
        if operation is "read" then
            set label to my checkedLabel(profileMenu)
            tell application "__BROWSER__"
                if (count windows) is 0 then error "Open a browser tab first"
                if mode of front window is not "normal" then error "Incognito tabs cannot be moved"
                set windowId to id of front window
                set tabId to id of active tab of front window
                set pageUrl to URL of active tab of front window
            end tell
            set separator to ASCII character 31
            if label contains separator or pageUrl contains separator then error "Invalid tab context"
            return (windowId as text) & separator & (tabId as text) & separator & pageUrl & separator & label
        end if

        set targetUrl to item 2 of argv
        set candidates to {item 6 of argv, item 7 of argv}
        set selectedWindow to my selectWindow(profileMenu, candidates)
        if operation is "move" then
            set sourceWindowId to (item 3 of argv) as integer
            set sourceTabId to (item 4 of argv) as integer
            set originalUrl to item 5 of argv
            if selectedWindow is sourceWindowId then error "The destination profile did not open"
            tell application "__BROWSER__"
                if URL of tab id sourceTabId of window id sourceWindowId is not originalUrl then error "The source tab changed"
            end tell
            if (my loadUrl(selectedWindow, targetUrl)) is not targetUrl then error "The destination tab could not be verified"
            tell application "__BROWSER__"
                if URL of tab id sourceTabId of window id sourceWindowId is not originalUrl then error "The source tab changed"
                close tab id sourceTabId of window id sourceWindowId
            end tell
        else if operation is "openUrl" or operation is "newTab" then
            my loadUrl(selectedWindow, targetUrl)
        end if
        tell application "__BROWSER__" to activate
    end timeout
end run
