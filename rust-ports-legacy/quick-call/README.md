# Quick Phone Call for Tezbar beta.24

Run **Phone Call** with an optional number. With an empty argument, the command checks the selection in the previous app and then the clipboard. It accepts common phone number formatting and hands the normalized `tel` link to the default macOS phone app. [Source pin](source-pin.json)

The Apple Silicon fixture checked typed, selected, and copied numbers, invalid input, and a rejected app launch. It used simulated host replies and placed no calls. The default binary passed the released beta.24 importer. Live focus restoration and phone-app behavior remain unverified. Beta.24 can suppress status feedback after the launcher hides to read the selection. [Executable fixture](tests/check_protocol.py) · [Apple Silicon import receipt](beta24-macos-import.json)
