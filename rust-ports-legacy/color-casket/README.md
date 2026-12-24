# Color Casket for Tezbar beta.24

Render a color in HEX, RGB, HSL, or the closest CSS keyword. Type a color or choose **Use Selected Color** to read the selection in the previous app. Copy the formatted value, filter formats, and manage persistent favorites and history. RGB and HSL use modern CSS syntax. A partially transparent color keeps its alpha in the numeric formats. [Source pin](source-pin.json)

Pick Color opens the macOS color panel. The standalone command uses the configured default format. Picking from the list copies in the chosen format and returns to the list. The color panel, previous-app selection, and actual clipboard delivery still need interactive desktop acceptance. [Protocol fixture](tests/test_protocol.py)

Apple Silicon passed the fixture picker and default worker tests, and the default worker passed import into the released beta.24 host. [Apple Silicon import](beta24-macos-import.json)
