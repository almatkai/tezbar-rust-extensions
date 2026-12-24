on run argv
    set operationName to item 1 of argv
    set surfaceId to item 2 of argv
    if application "Ghostty" is not running then error "Ghostty is not running"
    tell application "Ghostty"
        repeat with targetWindow in windows
            repeat with targetTab in tabs of targetWindow
                repeat with targetTerminal in terminals of targetTab
                    if (id of targetTerminal) is surfaceId then
                        if operationName is "rename" then
                            set name override of targetTerminal to item 3 of argv
                        else
                            activate
                            activate window targetWindow
                            select tab targetTab
                            focus targetTerminal
                        end if
                        return "ok"
                    end if
                end repeat
            end repeat
        end repeat
        error "The Ghostty surface is no longer open"
    end tell
end run

