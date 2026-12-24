# text-b

Thirteen small tools for text and the clipboard. None of them uses the network itself.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| Advanced Replace | `advanced-replace`, `quick-slot-1` to `quick-slot-6` | None | Patterns are JavaScript's and run in an embedded QuickJS without files or network, for at most about 2 seconds each. An empty replacement deletes the matches; upstream refused to save it. Deleting a rule asks first and empties its slots. |
| Append Clipboard | `append-to-clipboard`, `prepend-to-clipboard`, `merge-clipboard` | None | `merge-clipboard` only explains why it cannot work, see Gaps. "Trim After Appending" works; upstream read it under another name and ignored it. |
| Chinese Character Converter | `simplified-to-traditional`, `traditional-to-simplified`, `chinese-to-pinyin` | None | Uses the OpenCC tables of the `ferrous-opencc` crate (Taiwan standard) and the word lists of the `pinyin_pro` crate. |
| Chinese Numbers | `index` | None | Works on the digits as typed, up to 100. The row "Scientific notation" is one; upstream showed the everyday numerals twice. |
| Clean Text | `clean-text`, `combo1`, `combo2` | Combinations: switch on modifications in the settings of the command | Differences from upstream: the custom white space character is used, invisible characters go without line breaks, accents and emoji, joined lines keep a space between words, `3.14`, `-5` and `example.com` stay as they are, and a combination removes numbering before it joins lines. |
| Clipboard Utilities | `perform-action-on-last-n-clipboard-items` | None | Collects what is copied while the command is open, see Gaps. Items stay in memory. Custom functions run in the same QuickJS. |
| De-duplicate Text | `deduplicator` | None | Says how many lines were kept and removed. |
| Fix Link Embeds | `selected`, `clipboard`, `args` | None | Instagram posts go to `fxig.seria.moe` and Reddit to `vxreddit.com`, because the hosts upstream uses no longer work, see below. |
| Invisible Text Detector | `open-invisible-text-detector`, `fix-invisible-characters`, `analyze-clipboard-invisible-characters` | None | Also finds word joiners, tag characters and more variation selectors. Emoji stay whole. "All Unicode" refuses a text that would lose most of its letters, such as Russian or Chinese. |
| Large Type | `index`, `show-clipboard`, `show-selected-text` | None | Draws PNG pictures with the fonts of the system. |
| NATO Phonetic Alphabet | `full-alphabet`, `spell` | None | |
| UTM Campaign Builder | `index` | None | Keeps the path, the other parameters and the `#part` of the address; upstream dropped the parameters. Remembers the last address, unless it holds a password. |
| Wiggle Text | `index` | None | |

## Services behind Fix Link Embeds

Checked with a few public requests on 24 December 2026.

- `ddinstagram.com` (upstream, Instagram posts) is gone: DNS answers NXDOMAIN and the registry lists the domain as "client hold".
- `redditez.com` (upstream, Reddit) now redirects to a download page of `embedez.com`. `vxreddit.com` answers with preview data.
- `fxtwitter.com`, `tnktok.com` and `fxbsky.app` answer. `fxig.seria.moe` is up, but every Instagram address tried gave 404, so a working preview was not seen.

## Gaps

- **Append Clipboard, `merge-clipboard`**: does nothing useful. Tezbar gives extensions only the current clipboard, not its history.
- **Clipboard Utilities**: for the same reason the list starts with the current clipboard only. It adds what is copied while the command is open and looks once a second, so faster copies can be missed. Items can also be typed.
- **Clean Text**: no "Create Quicklink", because extensions have no call for it. "Pop to Root" of the two combinations has no effect, as they have no window.
- **Large Type**: Tezbar shows a picture at most 640 by 320 points large, not across the screen. A long text becomes up to 20 pictures below each other. The colors are for a dark card in both themes, because extensions are not told the theme.
- **Advanced Replace**: the quick slots show no rule name in the main search, because extensions cannot change a command's subtitle. A rule works on up to 4 MB of text, less if the pattern is slow.
- The screens were not checked by eye in Tezbar, and reading a selection or pasting was tested only with made-up replies of the app.
