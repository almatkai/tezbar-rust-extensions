on run argv
    set recordingKind to item 1 of argv
    with timeout of 12 seconds
        tell application "/System/Applications/QuickTime Player.app"
            launch
            if recordingKind is "movie" then
                start (new movie recording)
            else if recordingKind is "screen" then
                start (new screen recording)
            else if recordingKind is "audio" then
                activate
                start (new audio recording)
            else
                error "Unknown recording kind"
            end if
        end tell
    end timeout
end run
