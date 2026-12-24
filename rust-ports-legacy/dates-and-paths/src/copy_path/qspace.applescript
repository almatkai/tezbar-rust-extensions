tell application id "com.jinghaoshe.qspace.pro"
    set urls to {}
    set usesUnifiedSelection to false
    try
        set itemsToCopy to selection
        set usesUnifiedSelection to true
    end try
    if usesUnifiedSelection then
        repeat with itemRef in itemsToCopy
            set end of urls to urlstr of itemRef
        end repeat
    else
        try
            repeat with itemRef in selected items
                set end of urls to urlstr of itemRef
            end repeat
        end try
        if (count of urls) = 0 then
            try
                repeat with desktopRef in qs desktops
                    repeat with itemRef in selected items of desktopRef
                        set end of urls to urlstr of itemRef
                    end repeat
                end repeat
            end try
        end if
    end if
    if (count of urls) = 0 then set end of urls to urlstr of root item
    set AppleScript's text item delimiters to linefeed
    return urls as text
end tell
