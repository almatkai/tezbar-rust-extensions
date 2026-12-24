on run argv
    set launchMode to item 1 of argv
    set projectDir to item 2 of argv
    set windowTitle to item 3 of argv
    set workspaceName to item 4 of argv
    set shouldActivate to ((item 5 of argv) is "yes")
    set tabCount to item 6 of argv as integer
    set argIndex to 7
    tell application "Ghostty"
        launch
        if launchMode is "reuse" then
            repeat with existingWindow in windows
                repeat with existingTab in tabs of existingWindow
                    if (name of existingTab) is workspaceName or (name of existingTab) is windowTitle or (name of existingWindow) is windowTitle then
                        repeat with existingPane in terminals of existingTab
                            if (working directory of existingPane) is projectDir then
                                select tab existingTab
                                if shouldActivate then
                                    activate
                                    activate window existingWindow
                                end if
                                focus existingPane
                                return "focused-existing"
                            end if
                        end repeat
                    end if
                end repeat
            end repeat
        end if
        if launchMode is "window" or (count of windows) is 0 then
            set targetWindow to missing value
        else
            set targetWindow to front window
        end if
        repeat with tabNumber from 1 to tabCount
            set tabTitle to item argIndex of argv
            set paneCount to item (argIndex + 1) of argv as integer
            set argIndex to argIndex + 2
            set panes to {}
            repeat with paneNumber from 1 to paneCount
                set splitParent to item argIndex of argv as integer
                set splitSide to item (argIndex + 1) of argv
                set paneDir to item (argIndex + 2) of argv
                set paneInput to item (argIndex + 3) of argv
                set argIndex to argIndex + 4
                set cfg to new surface configuration
                set initial working directory of cfg to paneDir
                if paneNumber is 1 then
                    if targetWindow is missing value then
                        set targetWindow to new window with configuration cfg
                        set targetTab to selected tab of targetWindow
                    else
                        set targetTab to new tab in targetWindow with configuration cfg
                    end if
                    set targetPane to terminal 1 of targetTab
                    try
                        perform action ("set_tab_title:" & tabTitle) on targetPane
                        if tabNumber is 1 then perform action ("set_window_title:" & windowTitle) on targetPane
                    end try
                else
                    set parentPane to item splitParent of panes
                    if splitSide is "down" then
                        set targetPane to split parentPane direction down with configuration cfg
                    else
                        set targetPane to split parentPane direction right with configuration cfg
                    end if
                end if
                set end of panes to targetPane
                if paneInput is not "" then
                    input text paneInput to targetPane
                    send key "enter" to targetPane
                end if
            end repeat
            set mainPane to item 1 of panes
        end repeat
        select tab targetTab
        if shouldActivate then
            activate
            activate window targetWindow
        end if
        focus mainPane
        return "opened-new"
    end tell
end run

