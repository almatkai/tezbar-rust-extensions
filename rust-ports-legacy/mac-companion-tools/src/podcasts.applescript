on run argv
    set operationName to item 1 of argv
    with timeout of 12 seconds
        tell application "System Events"
            set previousApp to first application process whose frontmost is true
            set previousId to bundle identifier of previousApp
        end tell
        set wasRunning to application id "com.apple.podcasts" is running
        set wasVisible to false
        if wasRunning then
            tell application "System Events" to set wasVisible to visible of (first application process whose bundle identifier is "com.apple.podcasts")
        end if
        try
            tell application id "com.apple.podcasts"
                reopen
                activate
            end tell
            tell application "System Events"
                set podcastApp to first application process whose bundle identifier is "com.apple.podcasts"
                repeat 25 times
                    if frontmost of podcastApp then exit repeat
                    delay 0.08
                end repeat
                if not frontmost of podcastApp then error "Podcasts did not become active"
                tell podcastApp
                    if operationName is "rewind" then
                        key code 123 using {shift down, command down}
                    else if operationName is "skipThirtySeconds" then
                        key code 124 using {shift down, command down}
                    else if operationName is "togglePlayPause" then
                        key code 49
                    else
                        if not (exists menu bar item "Controls" of menu bar 1) then error "Cannot locate the Podcasts playback controls"
                        set controlsMenu to menu 1 of menu bar item "Controls" of menu bar 1
                        set playbackItem to menu item 1 of controlsMenu
                        set playbackTitle to name of playbackItem
                        if playbackTitle is not in {"Play", "Pause"} then error "Cannot locate the Podcasts playback controls"
                        if (operationName is "play" and playbackTitle is "Play") or (operationName is "pause" and playbackTitle is "Pause") then
                            if not enabled of playbackItem then error "Podcasts playback is unavailable"
                            click playbackItem
                        end if
                    end if
                end tell
            end tell
            delay 0.12
        on error failureMessage number failureNumber
            my restoreFocus(previousId, wasVisible)
            error failureMessage number failureNumber
        end try
        my restoreFocus(previousId, wasVisible)
    end timeout
end run

on restoreFocus(previousId, wasVisible)
    if previousId is missing value or previousId is "com.apple.podcasts" then return
    try
        tell application "System Events"
            set podcastApp to first application process whose bundle identifier is "com.apple.podcasts"
            if not frontmost of podcastApp then return
            set formerApp to first application process whose bundle identifier is previousId
            set frontmost of formerApp to true
            if not wasVisible then set visible of podcastApp to false
        end tell
    end try
end restoreFocus
